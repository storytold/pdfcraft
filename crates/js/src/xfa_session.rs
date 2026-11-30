//! One script engine for a whole form event. Every script of the event runs on one thread
//! (with the script stack), on a fresh copy of the form as the caller holds it: what a script
//! changed in the form (up to its error, when it failed) reaches the next one only through the
//! caller, which applies the effects and sends the form as it then is. The scripts that name a
//! script object share one JavaScript context while the form keeps its structure, as Acrobat's
//! do: the objects are built once for them and keep their state, and a global such a script sets
//! without declaring it is there for the next (what a script declares stays its own). Every other
//! script runs in a fresh context, so nothing it sets or changes outlives it. Before,
//! every script also got a thread of its own and the caller rebuilt the form for each: a form
//! with hundreds of calculations spent its open-time budget on that.
//!
//! A script that runs past its time limit is abandoned on the thread and the session is dead
//! from then on. A script that fails from a fault in the engine (a panic) loses only itself:
//! the thread is replaced for the next script. On wasm there are no threads: scripts run here.

use crate::Limits;
use crate::xfa::{XfaDoc, XfaEvent, XfaNode, XfaOutcome};

/// Tests: milliseconds the engine is made to take before it is ready for a script.
#[cfg(test)]
pub(crate) static START_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

std::thread_local! {
    static ENGINES_STARTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many script engine threads the sessions made on this thread have started, for
/// diagnostics and tests: an event's scripts share one, so opening a form with hundreds of
/// calculations starts one. Per thread, so a caller counting its own events is not disturbed
/// by forms on other threads. Always 0 on wasm, where the scripts run on the caller's thread.
pub fn engines_started() -> u64 {
    ENGINES_STARTED.with(std::cell::Cell::get)
}

/// What one script run needs.
#[derive(Clone, Debug)]
pub struct Script {
    /// The script objects the source can reach by name, compiled when it first uses one (part of the form, not a script to
    /// size up on its own: bounded by [`crate::xfa::MAX_LOADED_BYTES`]).
    pub objects: Vec<crate::xfa::ScriptObjectCode>,
    pub source: String,
    pub formcalc: bool,
    pub event: XfaEvent,
    /// The form as the caller holds it now. Send the same `Arc` while the form is unchanged:
    /// the next script then starts from the copy the last one was given, without flattening the
    /// form again.
    pub root: std::sync::Arc<XfaNode>,
    pub limits: Limits,
    pub timeout: std::time::Duration,
}

/// A new session's number.
fn next_session() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Run `s` here: a fresh context (JavaScript) or interpreter (FormCalc) on its copy of the
/// form. `started` is called once the engine is ready for the script (its context built), so
/// a time limit on the script runs from then, not from when it was asked for.
fn run_script(s: Script, doc: &XfaDoc, session: u64, started: &dyn Fn()) -> XfaOutcome {
    // Tests make the engine slow to be ready, to see that the time isn't the script's.
    #[cfg(test)]
    let started = &|| {
        let ms = START_DELAY_MS.load(std::sync::atomic::Ordering::Relaxed);
        if ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        started();
    };
    if s.formcalc {
        // FormCalc has no engine to start: its time (and its own deadline) begins at once.
        started();
        return crate::formcalc::run_formcalc_at(&s.source, &s.event, doc, s.root, true, s.limits, Some(s.timeout));
    }
    if let Some(why) = crate::refuse(&s.source) {
        started();
        return XfaOutcome { error: Some(why), ..Default::default() };
    }
    let reach = crate::xfa::Reach { objects: s.objects, reuse: true, session };
    crate::xfa::run_here_with(&s.source, reach, &s.event, doc, s.root, s.limits, started)
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant};

    use super::{Script, run_script};
    use crate::interaction::{InteractiveEvent, MAX_PROMPTS, Prompt};
    use crate::xfa::{ENGINE_START_LIMIT, XfaDoc, XfaOutcome};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Longest a script waits for the user to answer one message box, as an AcroForm script's
    /// prompt waits; then it gets the buttons' safe default.
    const PROMPT_LIMIT: Duration = Duration::from_secs(300);

    enum Reply {
        /// The thread is up.
        Ready,
        /// The engine is ready for the script just sent: its time starts now.
        Started,
        /// The script asks the user (a message box) and waits for the answer.
        Prompt(Prompt, Sender<Option<String>>),
        Outcome(Box<XfaOutcome>),
    }

    /// The engine's thread, started for the first script and kept for the event.
    struct Worker {
        to: Sender<Box<Script>>,
        from: Receiver<Reply>,
    }

    /// The scripts of one event, run on one thread.
    pub struct XfaSession {
        doc: XfaDoc,
        worker: Option<Worker>,
        /// A script ran past its limit: its thread is left to it and nothing more runs.
        dead: Option<String>,
        /// How long the engine has to be ready for a script ([`ENGINE_START_LIMIT`] by default).
        start_limit: Duration,
        /// Where the scripts' questions go, when the viewer can ask the user
        /// ([`XfaSession::with_prompts`]), and how many the event has asked.
        prompts: Option<(Sender<InteractiveEvent>, Arc<AtomicUsize>)>,
        /// Which session this is, for the engine its scripts keep.
        id: u64,
    }

    impl XfaSession {
        pub fn new(doc: XfaDoc) -> XfaSession {
            XfaSession { doc, worker: None, dead: None, start_limit: ENGINE_START_LIMIT, prompts: None, id: super::next_session() }
        }

        /// Let the scripts' message boxes ask the user: each question goes to `prompts` with a
        /// sender for the answer, and the script waits on its thread (at most [`PROMPT_LIMIT`]
        /// for each), its time limit stopped meanwhile. `asked` counts the event's questions,
        /// across every session the event uses (a script turning field highlighting on or off
        /// starts a new one): past [`MAX_PROMPTS`] nobody is asked and each message box gets its
        /// buttons' safe default, so a form can't keep the user answering. Without it a message
        /// box takes the event's answers, then its buttons' safe default.
        pub fn with_prompts(mut self, prompts: Sender<InteractiveEvent>, asked: Arc<AtomicUsize>) -> XfaSession {
            self.prompts = Some((prompts, asked));
            self
        }

        /// Multiply the time the engine has to be ready for a script by `factor` (a script's
        /// own time is [`Script::timeout`]).
        pub fn with_time_scale(mut self, factor: u32) -> XfaSession {
            self.start_limit = ENGINE_START_LIMIT.saturating_mul(factor);
            self
        }

        /// Why nothing more runs, once a script was abandoned.
        pub fn dead(&self) -> Option<&str> {
            self.dead.as_deref()
        }

        /// The thread, started now when there is none (the first script, or after one failed
        /// with a fault in the engine). `Err`: it could not start.
        fn worker(&mut self) -> Result<&mut Worker, String> {
            if self.worker.is_none() {
                let (to, inbox) = channel::<Box<Script>>();
                let (reply, from) = channel::<Reply>();
                let doc = self.doc.clone();
                let asking = self.prompts.is_some();
                let id = self.id;
                let spawned = std::thread::Builder::new().name("pdfcraft-xfa-session".into()).stack_size(crate::SCRIPT_STACK).spawn(move || {
                    // The scripts' questions reach the session (which passes them on and stops
                    // the clock while the user answers) through the reply channel. The host is
                    // set once for the thread, so the prompt limit holds for the whole event.
                    if asking {
                        let (questions, asked) = channel::<InteractiveEvent>();
                        let forward = reply.clone();
                        let forwarder = std::thread::Builder::new().name("pdfcraft-xfa-prompts".into()).spawn(move || {
                            while let Ok(InteractiveEvent::Prompt(prompt, answer)) = asked.recv() {
                                if forward.send(Reply::Prompt(prompt, answer)).is_err() {
                                    break;
                                }
                            }
                        });
                        // Without the forwarder nobody would answer: the scripts don't ask.
                        if forwarder.is_ok() {
                            crate::interaction::set_host(Some(questions));
                        }
                    }
                    crate::xfa::warm_up();
                    // The caller is gone when a send fails: nothing to report then.
                    let _ = reply.send(Reply::Ready);
                    while let Ok(s) = inbox.recv() {
                        let started = reply.clone();
                        let o = run_script(*s, &doc, id, &move || {
                            let _ = started.send(Reply::Started);
                        });
                        let _ = reply.send(Reply::Outcome(Box::new(o)));
                    }
                    crate::xfa::drop_kept(id);
                });
                spawned.map_err(|e| format!("the script engine could not start: {e}"))?;
                super::ENGINES_STARTED.with(|n| n.set(n.get().saturating_add(1)));
                match from.recv_timeout(self.start_limit) {
                    Ok(Reply::Ready) => {}
                    Ok(_) => return Err("the script engine answered out of turn".into()),
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(format!("the script engine took longer than {:.0} s to start", self.start_limit.as_secs_f64()));
                    }
                    Err(RecvTimeoutError::Disconnected) => return Err("the script engine stopped with an internal error".into()),
                }
                self.worker = Some(Worker { to, from });
            }
            self.worker.as_mut().ok_or_else(|| "the script engine is not running".into())
        }

        /// Run one script, waiting at most its `timeout` from when the engine is ready for it
        /// (the engine itself gets [`ENGINE_START_LIMIT`] to be ready, unless
        /// [`XfaSession::with_time_scale`] changed it); past that it is abandoned on its thread
        /// and the session is dead.
        pub fn run(&mut self, script: Script) -> XfaOutcome {
            let abandoned = |why: String| XfaOutcome { error: Some(why), abandoned: true, ..Default::default() };
            let failed = |why: String| XfaOutcome { error: Some(why), ..Default::default() };
            if let Some(why) = &self.dead {
                return abandoned(why.clone());
            }
            let timeout = script.timeout;
            let start_limit = self.start_limit;
            let prompts = self.prompts.clone();
            let worker = match self.worker() {
                Ok(w) => w,
                Err(why) => return failed(why),
            };
            if worker.to.send(Box::new(script)).is_err() {
                // The thread is gone (a fault in the engine): the next script gets a new one.
                self.worker = None;
                return failed("the script engine stopped with an internal error".into());
            }
            // The engine's start, then the script's own time.
            let (mut running, mut limit) = (false, start_limit);
            let mut deadline = Instant::now().checked_add(limit);
            let mut waited = Duration::ZERO;
            loop {
                let left = deadline.map_or(limit, |d| d.saturating_duration_since(Instant::now()));
                match worker.from.recv_timeout(left) {
                    Ok(Reply::Outcome(mut o)) => {
                        // A FormCalc script its own clock stopped reports as abandoned: the
                        // session ends as it does when the wait runs out first.
                        if o.abandoned {
                            self.dead = o.error.clone();
                            self.worker = None;
                        }
                        o.waited = waited;
                        return *o;
                    }
                    Ok(Reply::Prompt(prompt, answer)) => {
                        // The user's time isn't the script's: its clock stops until the answer.
                        let asked = Instant::now();
                        let (give, given) = channel();
                        let sent = prompts.as_ref().is_some_and(|(p, asked)| {
                            asked.fetch_add(1, Ordering::Relaxed) < MAX_PROMPTS && p.send(InteractiveEvent::Prompt(prompt, give)).is_ok()
                        });
                        let reply = if sent { given.recv_timeout(PROMPT_LIMIT).ok().flatten() } else { None };
                        // The script's own wait may have ended first: then it took the default.
                        let _ = answer.send(reply);
                        let paused = asked.elapsed();
                        waited = waited.saturating_add(paused);
                        deadline = deadline.and_then(|d| d.checked_add(paused));
                    }
                    Ok(Reply::Started) => {
                        // A second call changes nothing: the script's time has already begun.
                        if !running {
                            (running, limit) = (true, timeout);
                            deadline = Instant::now().checked_add(limit);
                        }
                    }
                    // Not expected here: wait on for the outcome.
                    Ok(Reply::Ready) => continue,
                    Err(RecvTimeoutError::Timeout) => {
                        let why = if running {
                            format!("the script ran longer than {:.1} s and was abandoned", timeout.as_secs_f64())
                        } else {
                            format!("the script engine took longer than {:.0} s to start", start_limit.as_secs_f64())
                        };
                        self.dead = Some(why.clone());
                        // Dropping the sender ends the thread's loop once the script is done.
                        self.worker = None;
                        return abandoned(why);
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        self.worker = None;
                        return failed("the script stopped with an internal error".into());
                    }
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use super::{Script, run_script};
    use crate::xfa::{XfaDoc, XfaOutcome};

    /// The scripts of one event, run here (no threads on wasm: a script's own limits bound it).
    pub struct XfaSession {
        doc: XfaDoc,
        /// Which session this is: each keeps its own engine, though all run on this thread.
        id: u64,
    }

    impl XfaSession {
        pub fn new(doc: XfaDoc) -> XfaSession {
            XfaSession { doc, id: super::next_session() }
        }

        /// No engine to start on wasm: nothing to scale.
        pub fn with_time_scale(self, _factor: u32) -> XfaSession {
            self
        }

        pub fn dead(&self) -> Option<&str> {
            None
        }

        pub fn run(&mut self, script: Script) -> XfaOutcome {
            run_script(script, &self.doc, self.id, &|| {})
        }
    }

    impl Drop for XfaSession {
        /// The scripts ran on this thread: the form they started from is let go of with the
        /// event (on other targets it goes with the session's thread).
        fn drop(&mut self) {
            crate::xfa::forget_base();
            crate::xfa::drop_kept(self.id);
        }
    }
}

pub use native::XfaSession;
