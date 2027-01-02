//! Cooperative interruption for Boa's outer asynchronous evaluation loop.
//!
//! The host checks the stop flag and the allowance when an evaluation yields.
//! A poll can include synchronous native work, nested callbacks, or direct eval.
//! The host cannot count the inner cycles or stop that work before the poll returns.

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

/// Cycle budget requested for an outer poll.
const STEP: u32 = 1024;

/// Maximum yields for one evaluation. Initializers and the action each have a separate allowance.
pub(crate) const MAX_STEPS: u64 = 1 << 21;

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// Set by whoever stops waiting for this thread's script (see [`set_stop`]).
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Set or clear the native worker's stop flag.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn set_stop(flag: Option<Arc<AtomicBool>>) {
    STOP.with(|s| *s.borrow_mut() = flag);
}

#[cfg(not(target_arch = "wasm32"))]
fn stopped() -> bool {
    STOP.with(|s| s.borrow().as_ref().is_some_and(|f| f.load(Ordering::Relaxed)))
}

/// The browser build has no cross-thread stop flag.
#[cfg(target_arch = "wasm32")]
fn stopped() -> bool {
    false
}

/// Evaluate the source with this thread's stop flag and a new yield allowance.
/// Discard the context if the host drops a pending evaluation.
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_completed_vm_limit_is_not_a_dropped_evaluation() {
        let source = b"var n = 0; for (var i = 0; i < 1000; i++) n += i; n";
        let mut ctx = Context::default();
        assert_eq!(eval_within(&mut ctx, source, MAX_STEPS).unwrap().as_number(), Some(499500.0));

        let mut interrupted = false;
        assert!(eval_observed(&mut ctx, b"throw 42", MAX_STEPS, &mut interrupted).is_err());
        assert!(!interrupted);
        ctx.runtime_limits_mut().set_loop_iteration_limit(1);
        let err = eval_observed(&mut ctx, source, MAX_STEPS, &mut interrupted).unwrap_err();
        assert!(err.as_engine().is_some_and(|e| matches!(e, boa_engine::error::EngineError::RuntimeLimit(_))));
        assert!(!interrupted);

        let mut ctx = Context::default();
        assert!(eval_observed(&mut ctx, source, 1, &mut interrupted).is_err());
        assert!(interrupted);

        let mut ctx = Context::default();
        set_stop(Some(Arc::new(AtomicBool::new(true))));
        let result = eval_observed(&mut ctx, source, MAX_STEPS, &mut interrupted);
        set_stop(None);
        assert!(result.is_err() && interrupted);
    }
}
