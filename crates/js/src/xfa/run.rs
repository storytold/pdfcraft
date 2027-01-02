use std::sync::Arc;

use super::globals::install;
use super::host::{Shared, XHost};
use super::model::{XfaDoc, XfaEffect, XfaEvent, XfaNode, XfaOutcome, clip_result};
use super::{Attribute, Context, JsResult, Limits, RefCell, Source, js_string, refuse, s, text};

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

/// [`run_xfa`] with a time limit: a script still running `timeout` after the engine is ready
/// (loops inside nested function calls can run for hours within the engine's per-frame loop
/// limit) is left on its thread, which ends when the engine's own limits stop it, and an
/// outcome with `abandoned` set comes back at once. In the browser build there are no
/// threads: the script runs to its limits.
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
        let spawned = std::thread::Builder::new().name(name.into()).stack_size(crate::SCRIPT_STACK).spawn(move || {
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
                    return abandoned(format!("the script ran longer than {:.1} s and was abandoned", timeout.as_secs_f64()));
                }
                Err(RecvTimeoutError::Timeout) => {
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
    host_state.activity = event.activity.clone();
    host_state.answers = event.answers.clone();
    let current = host_state.current;
    ctx.insert_data(RefCell::new(host_state));
    // The document's fields, for `event.target.getField(…)`: the form object model's own field
    // objects, writing through to the XFA form.
    ctx.insert_data(RefCell::new(crate::host::Host {
        // The XFA activity (`initialize`, `click`, …): never AcroForm's "Format", so field
        // objects reached through `event.target` keep `buttonSetCaption`.
        event_name: event.activity.clone(),
        fields: std::sync::Arc::clone(&doc.fields),
        // No document icons (`getIcon`) and no field objects cached from an earlier run: each
        // XFA script run makes its own field objects. `field_keys` stays empty so none is kept.
        icons: Vec::new(),
        objects: Default::default(),
        field_keys: Default::default(),
        changed: Default::default(),
        formatted: Default::default(),
        alerts: Vec::new(),
        console: Vec::new(),
        requests: Vec::new(),
        doc: crate::DocInfo {
            file_name: doc.file_name.clone(),
            num_pages: doc.page_count,
            page: doc.page,
            info: Vec::new(),
            // The XFA event target has no `getPageBox`, so its field objects need no boxes.
            page_boxes: Vec::new(),
            page_rotations: Vec::new(),
            xfa: true,
            // Zoom is not an XFA event target member; the AcroForm default.
            zoom: 100.0,
            runtime_highlight: doc.highlight,
            // No icons in an XFA script run (`icons` below is empty).
            icon_epoch: 0,
            icon_versions: Default::default(),
            // `getOCGs` is not an XFA event target member: no layers.
            layers: Vec::new(),
            // Nor are page templates (`templates`).
            templates: Vec::new(),
        },
        // `calculateNow()` belongs to the AcroForm document; an XFA form recalculates itself.
        // `resetForm` through the event target is the XFA reset (`reset_form` in xfa/globals),
        // not the AcroForm one, so the AcroForm reset budget starts unused.
        calculations: Default::default(),
        calculate_depth: 0,
        calculation_evaluations: 0,
        calculation_limit_exceeded: false,
        calculation_work: 0,
        current_event: boa_engine::JsValue::undefined(),
        reset_calls: 0,
        reset_limit_exceeded: false,
        kept: 0,
        // Each XFA script run starts with no field text charged, as an AcroForm run does.
        retained: 0,
        dropped: 0,
        xfa: true,
        layers_changed: Default::default(),
        // `getOCGs` is not an XFA event target member: nothing to notice.
        ocg_filter_noticed: false,
        // The event target's document, set when `install` makes it: field objects name it as
        // their `doc`.
        document: None,
    }));
    let mut out = XfaOutcome::default();
    let result = (|| -> JsResult<()> {
        install(&mut ctx, event, doc, current)?;
        // Ready for the script: its time starts now, the set-up above not charged to it.
        started();
        ctx.register_global_property(js_string!("__xfa_src"), s(script), Attribute::CONFIGURABLE)?;
        // Direct eval inside a function called on the node: `this` is the node and the
        // completion value is the script's last expression (what a calculate script yields).
        let r = ctx.eval(Source::from_bytes(b"(function () { return eval(__xfa_src); }).call(__xfa_this)"))?;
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
        out.error = Some(e.to_string());
    }
    // `field.setFocus()` on a field from `getField` asks to focus its XFA field, by the field's
    // name (its SOM expression): fields the engine hands in carry their object ids, so the
    // request is `FocusField`; the XFA field is named the same either way.
    if let Some(fields) = ctx.remove_data::<crate::host::Shared>()
        && let Ok(h) = super::host::host(&ctx)
    {
        let mut h = h.borrow_mut();
        for r in fields.into_inner().requests {
            if let crate::Request::Focus(som) | crate::Request::FocusField { name: som, .. } = r {
                h.push(XfaEffect::SetFocus(som));
            }
        }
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
