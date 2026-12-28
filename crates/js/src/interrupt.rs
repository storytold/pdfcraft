//! Cooperative interruption for Boa’s asynchronous evaluation loop.
//!
//! A script's own limits count loop iterations and recursion per call frame, so scripts that
//! branch into many calls run far longer than any one limit suggests, and a worker whose caller
//! gave up on it would run on until they ended. A script evaluated here runs in steps the engine
//! hands back between (`Script::evaluate_async_with_budget`): after each, the thread's stop flag
//! ([`set_stop`]) and a total allowance of steps are checked, and the script is dropped when
//! either says so. Boa 0.22 runs native builtins, their nested JS callbacks
//! and direct eval synchronously. Those calls cannot yield to this check and
//! their inner cycles do not count toward the step allowance.

use std::future::Future;
use std::task::{Context as TaskContext, Poll, Waker};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use boa_engine::error::RuntimeLimitError;
use boa_engine::{Context, JsResult, JsValue, Script, Source};

/// Engine cycles run between two checks.
const STEP: u32 = 1024;

/// Steps one script may take in all: about two billion engine cycles, which the loop-iteration and
/// recursion limits of a script that does real work never reach.
pub(crate) const MAX_STEPS: u64 = 1 << 21;

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// Set by whoever stops waiting for this thread's script (see [`set_stop`]).
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Make the scripts this thread runs from now on stop when `flag` is set. `None` clears it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn set_stop(flag: Option<Arc<AtomicBool>>) {
    STOP.with(|s| *s.borrow_mut() = flag);
}

#[cfg(not(target_arch = "wasm32"))]
fn stopped() -> bool {
    STOP.with(|s| s.borrow().as_ref().is_some_and(|f| f.load(Ordering::Relaxed)))
}

/// No threads in the browser build: only the step allowance ends a script there.
#[cfg(target_arch = "wasm32")]
fn stopped() -> bool {
    false
}

/// `ctx.eval(Source::from_bytes(source))`, but in steps: it ends with a runtime-limit error once
/// this thread's stop flag is set or [`MAX_STEPS`] steps are used. The context is not used again
/// after that, as when any limit ends a script part-way.
pub(crate) fn eval(ctx: &mut Context, source: impl AsRef<[u8]>) -> JsResult<JsValue> {
    eval_within(ctx, source.as_ref(), MAX_STEPS)
}

fn eval_within(ctx: &mut Context, source: &[u8], max_steps: u64) -> JsResult<JsValue> {
    eval_observed(ctx, source, max_steps, &mut false)
}

/// A completed script may itself throw a loop-limit error. Only abandoning a
/// pending future leaves Boa's script frame installed on the context.
pub(crate) fn eval_observed(ctx: &mut Context, source: &[u8], max_steps: u64, interrupted: &mut bool) -> JsResult<JsValue> {
    *interrupted = false;
    let script = Script::parse(Source::from_bytes(source), None, ctx)?;
    let mut run = std::pin::pin!(script.evaluate_async_with_budget(ctx, STEP));
    let mut cx = TaskContext::from_waker(Waker::noop());
    let mut steps = 0u64;
    loop {
        match run.as_mut().poll(&mut cx) {
            Poll::Ready(result) => return result,
            Poll::Pending => {
                steps += 1;
                if steps >= max_steps || stopped() {
                    *interrupted = true;
                    return Err(RuntimeLimitError::LoopIteration.into());
                }
            }
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;

    /// Many calls, each within the per-frame loop limit, add up to far more than any one limit;
    /// the step allowance ends them, and so does the stop flag.
    #[test]
    fn a_script_stops_at_its_step_allowance_and_when_told_to() {
        let mut ctx = Context::default();
        assert_eq!(eval_within(&mut ctx, b"var a = 0; for (var i = 0; i < 100; i++) a += i; a", 1 << 20).unwrap().to_i32(&mut ctx).unwrap(), 4950);
        let forever = b"function f() { for (;;) {} } f()";
        let mut ctx = Context::default();
        let mut interrupted = false;
        assert!(eval_observed(&mut ctx, b"throw 42", 50, &mut interrupted).is_err());
        assert!(!interrupted);
        let err = eval_observed(&mut ctx, forever, 50, &mut interrupted).unwrap_err();
        assert!(interrupted);
        assert!(err.as_engine().is_some_and(|e| matches!(e, boa_engine::error::EngineError::RuntimeLimit(_))), "{err}");
        let flag = Arc::new(AtomicBool::new(true));
        set_stop(Some(flag));
        let mut ctx = Context::default();
        assert!(eval_within(&mut ctx, forever, u64::MAX).is_err());
        set_stop(None);
    }
}
