use std::sync::Arc;

use super::globals::install;
use super::host::{Shared, XHost};
use super::model::{XfaDoc, XfaEvent, XfaNode, XfaOutcome, clip_result};
use super::{Context, JsResult, Limits, RefCell, Source, refuse, text};

/// Run `script` for `event` on the form `root` (the root subform), from node `event.target`.
pub fn run_xfa(script: &str, event: &XfaEvent, doc: &XfaDoc, root: &XfaNode, limits: Limits) -> XfaOutcome {
    let failed = |why: String| XfaOutcome { error: Some(why), ..Default::default() };
    if let Some(why) = refuse(script) {
        return failed(why);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::scope(|scope| {
            let spawned = std::thread::Builder::new()
                .name("pdfcraft-xfa-js".into())
                .stack_size(crate::SCRIPT_STACK)
                .spawn_scoped(scope, || run_here(script, event, doc, Arc::new(root.clone()), false, limits, &|| {}));
            match spawned {
                Ok(thread) => thread.join().unwrap_or_else(|_| failed("the script stopped with an internal error".into())),
                Err(e) => failed(format!("the script engine could not start: {e}")),
            }
        })
    }
    #[cfg(target_arch = "wasm32")]
    run_here(script, event, doc, Arc::new(root.clone()), false, limits, &|| {})
}

/// On native targets, `timeout` starts when the engine is ready. If it expires, return an abandoned outcome.
/// The worker checks the stop flag between evaluator polls. A poll has no time limit.
/// On wasm, evaluation runs on the caller's thread without a wall-clock timeout.
pub fn run_xfa_within(script: &str, event: &XfaEvent, doc: &XfaDoc, root: XfaNode, limits: Limits, timeout: std::time::Duration) -> XfaOutcome {
    if let Some(why) = refuse(script) {
        return XfaOutcome { error: Some(why), ..Default::default() };
    }
    let (script, event, doc) = (script.to_string(), event.clone(), doc.clone());
    run_within("pdfcraft-xfa-js", timeout, move |started| run_here(&script, &event, &doc, Arc::new(root), false, limits, started))
}

/// Longest the script engine may take to be ready for a script (its thread and context, and
/// for the first script in a process the engine's own set-up) before the script is abandoned.
/// It doesn't count against the script's time: on a busy machine the start alone can take
/// longer than the tightest limit, and abandoning a script turns the form's scripts off.
pub(crate) const ENGINE_START_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Run `script` on its own thread (with the script stack) and wait at most `timeout` for its
/// outcome, counted from when it calls `started` (once the engine is ready); past that the
/// thread is abandoned and the outcome says so. On wasm there are no threads: the script runs
/// here.
pub(crate) fn run_within(name: &str, timeout: std::time::Duration, script: impl FnOnce(&dyn Fn()) -> XfaOutcome + Send + 'static) -> XfaOutcome {
    run_within_limits(name, ENGINE_START_LIMIT, timeout, script)
}

/// [`run_within`] with the engine's start-up limit given.
pub(crate) fn run_within_limits(
    name: &str,
    start_limit: std::time::Duration,
    timeout: std::time::Duration,
    script: impl FnOnce(&dyn Fn()) -> XfaOutcome + Send + 'static,
) -> XfaOutcome {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::Instant;
        enum Step {
            Started,
            Done(XfaOutcome),
        }
        let failed = |why: String| XfaOutcome { error: Some(why), ..Default::default() };
        let abandoned = |why: String| XfaOutcome { error: Some(why), abandoned: true, ..Default::default() };
        let (tx, rx) = std::sync::mpsc::channel();
        // The JavaScript evaluator checks this flag between polls.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let spawned = std::thread::Builder::new().name(name.into()).stack_size(crate::SCRIPT_STACK).spawn(move || {
            crate::interrupt::set_stop(Some(stopping));
            // The receiver is gone when the caller stopped waiting: nothing to report then.
            let started = tx.clone();
            let outcome = script(&move || {
                let _ = started.send(Step::Started);
            });
            let _ = tx.send(Step::Done(outcome));
        });
        if let Err(e) = spawned {
            return failed(format!("the script engine could not start: {e}"));
        }
        // Wait for the engine within its start-up limit, then for the script within its own.
        let (mut running, mut limit) = (false, start_limit);
        let mut deadline = Instant::now().checked_add(limit);
        loop {
            let left = deadline.map_or(limit, |d| d.saturating_duration_since(Instant::now()));
            match rx.recv_timeout(left) {
                Ok(Step::Done(o)) => return o,
                Ok(Step::Started) => {
                    // A second call changes nothing: the script's time has already begun.
                    if !running {
                        (running, limit) = (true, timeout);
                        deadline = Instant::now().checked_add(limit);
                    }
                }
                Err(RecvTimeoutError::Timeout) if running => {
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                    return abandoned(format!("the script ran longer than {:.1} s and was abandoned", timeout.as_secs_f64()));
                }
                Err(RecvTimeoutError::Timeout) => {
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                    return abandoned(format!("the script engine took longer than {:.0} s to start", start_limit.as_secs_f64()));
                }
                Err(RecvTimeoutError::Disconnected) => return failed("the script stopped with an internal error".into()),
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (name, start_limit, timeout);
        script(&|| {})
    }
}

/// The first script in a process sets the engine up (its built-ins, parser and compiler come
/// into use): a trivial script takes that on, so a form's script is never timed with it.
pub(crate) fn warm_up() {
    static WARM: std::sync::Once = std::sync::Once::new();
    // `call_once_force`: a poisoned `Once` (a panic while warming up) only means warming up again.
    WARM.call_once_force(|_| {
        let mut ctx = Context::default();
        let _ = ctx.eval(Source::from_bytes(b"(function () { return eval('0'); }).call({})"));
    });
}

/// `started` is called once the engine is ready: a time limit on the script runs from then.
pub(crate) fn run_here(
    script: &str,
    event: &XfaEvent,
    doc: &XfaDoc,
    root: Arc<XfaNode>,
    reuse: bool,
    limits: Limits,
    started: &dyn Fn(),
) -> XfaOutcome {
    warm_up();
    let mut ctx = match Context::builder().host_hooks(std::rc::Rc::new(crate::CheckedCodeFromStrings)).build() {
        Ok(ctx) => ctx,
        Err(e) => return XfaOutcome { error: Some(format!("the script engine could not start: {e}")), ..Default::default() },
    };
    ctx.runtime_limits_mut().set_loop_iteration_limit(limits.loop_iterations);
    ctx.runtime_limits_mut().set_recursion_limit(limits.recursion);
    let mut host_state = XHost::new(root, reuse, &event.target, doc);
    host_state.answers = event.answers.clone();
    let current = host_state.current;
    ctx.insert_data(RefCell::new(host_state));
    let mut out = XfaOutcome::default();
    let mut interrupted = false;
    let result = (|| -> JsResult<()> {
        install(&mut ctx, event, doc, current)?;
        // Ready for the script: its time starts now, the set-up above not charged to it.
        started();
        // Evaluate the source itself: native Function.call and direct eval
        // would both run it synchronously inside a single poll.
        let r = crate::interrupt::eval_observed(&mut ctx, script.as_bytes(), crate::interrupt::MAX_STEPS, &mut interrupted)?;
        if !r.is_undefined() {
            // Best effort: a value that can't be made text (a symbol, say) is no failure.
            out.result = Some(text(&r, &mut ctx).unwrap_or_default());
            if r.is_boolean() {
                out.result_bool = Some(r.to_boolean());
            } else if r.is_null() {
                out.result = Some(String::new());
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        if interrupted {
            return XfaOutcome { abandoned: true, error: Some("the XFA script was interrupted".into()), ..Default::default() };
        }
        out.error = Some(e.to_string());
    }
    if let Some(h) = ctx.remove_data::<Shared>() {
        let h = h.into_inner();
        out.notes = h.notes();
        out.effects = h.effects;
        out.console = h.console;
        out.messages = h.messages;
    }
    clip_result(&mut out);
    out
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::interaction::{InteractiveEvent, set_host};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn only_completed_errors_keep_xfa_effects() {
        fn run(source: &str) -> XfaOutcome {
            run_here(source, &XfaEvent::default(), &XfaDoc::default(), Arc::new(XfaNode::default()), false, Limits::default(), &|| {})
        }
        let completed = run("xfa.host.resetData('amount'); throw 7;");
        assert!(completed.error.is_some() && !completed.abandoned);
        assert_eq!(completed.effects.len(), 1);

        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        crate::interrupt::set_stop(Some(stop.clone()));
        set_host(Some(tx));
        let answer = std::thread::spawn(move || {
            let Ok(InteractiveEvent::Prompt(_, reply)) = rx.recv_timeout(std::time::Duration::from_secs(5)) else { return false };
            stop.store(true, Ordering::SeqCst);
            reply.send(None).is_ok()
        });
        let stopped = run("xfa.host.resetData('amount'); app.alert('Continue'); var n = 0; for (var i = 0; i < 2048; i++) n += i; n");
        set_host(None);
        crate::interrupt::set_stop(None);
        assert!(answer.join().unwrap());
        assert!(stopped.abandoned && stopped.error.is_some());
        assert!(stopped.effects.is_empty() && stopped.result.is_none());
        assert_eq!(stopped.messages, 0);
    }
}
