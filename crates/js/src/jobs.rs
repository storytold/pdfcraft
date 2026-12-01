use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use boa_engine::builtins::promise::{OperationType, Promise, PromiseState};
use boa_engine::context::HostHooks;
use boa_engine::job::{Job, JobExecutor};
use boa_engine::object::builtins::JsPromise;
use boa_engine::realm::Realm;
use boa_engine::{Context, JsError, JsNativeError, JsObject, JsResult, JsString};

/// Maximum microtask jobs executed per script evaluation.
pub(crate) const MAX_PROMISE_JOBS: usize = 4096;

/// Maximum unhandled promise rejections retained per evaluation.
const MAX_UNHANDLED_REJECTIONS: usize = 64;

/// Bounded FIFO job queue for AcroForm Promise and generic microtask jobs.
#[derive(Default)]
struct BoundedJobQueue {
    pending: RefCell<VecDeque<Job>>,
    scopes: RefCell<Vec<VecDeque<Job>>>,
    total_pending: Cell<usize>,
    executed: Cell<usize>,
    limit_exceeded: Cell<bool>,
}

impl BoundedJobQueue {
    fn reset(&self) {
        self.pending.borrow_mut().clear();
        self.scopes.borrow_mut().clear();
        self.total_pending.set(0);
        self.executed.set(0);
        self.limit_exceeded.set(false);
    }

    fn clear_current(&self) {
        let mut pending = self.pending.borrow_mut();
        let cleared = pending.len();
        pending.clear();
        self.total_pending.set(self.total_pending.get().saturating_sub(cleared));
    }

    fn push_scope(&self) {
        let outer = std::mem::take(&mut *self.pending.borrow_mut());
        self.scopes.borrow_mut().push(outer);
    }

    fn pop_scope(&self) {
        self.clear_current();
        if let Some(outer) = self.scopes.borrow_mut().pop() {
            *self.pending.borrow_mut() = outer;
        }
    }

    fn limit_error(&self) -> JsError {
        self.limit_exceeded.set(true);
        self.clear_current();
        JsNativeError::range().with_message("script promise job limit exceeded").into()
    }
}

impl JobExecutor for BoundedJobQueue {
    fn enqueue_job(self: Rc<Self>, job: Job, _: &mut Context) {
        if matches!(job, Job::FinalizationRegistryCleanupJob(_)) {
            return;
        }
        if self.limit_exceeded.get() || self.executed.get().saturating_add(self.total_pending.get()) >= MAX_PROMISE_JOBS {
            self.limit_exceeded.set(true);
            return;
        }
        self.pending.borrow_mut().push_back(job);
        self.total_pending.set(self.total_pending.get().saturating_add(1));
    }

    fn run_jobs(self: Rc<Self>, context: &mut Context) -> JsResult<()> {
        loop {
            if self.limit_exceeded.get() {
                return Err(self.limit_error());
            }
            let Some(job) = self.pending.borrow_mut().pop_front() else {
                return Ok(());
            };
            self.total_pending.set(self.total_pending.get().saturating_sub(1));
            if self.executed.get() >= MAX_PROMISE_JOBS {
                return Err(self.limit_error());
            }
            self.executed.set(self.executed.get().saturating_add(1));
            let result = match job {
                Job::PromiseJob(job) => job.call(context),
                Job::GenericJob(job) => job.call(context),
                _ => Err(JsNativeError::typ().with_message("async host jobs are not supported").into()),
            };
            // Release Boa's temporary WeakRef kept-alive roots at the outer job boundary.
            if self.scopes.borrow().is_empty() {
                context.clear_kept_objects();
            }
            if let Err(err) = result {
                self.clear_current();
                return Err(err);
            }
        }
    }
}

/// Host hooks for AcroForm realms: refuse string compilation and track unhandled rejections.
#[derive(Default)]
struct ScriptHostHooks {
    unhandled: RefCell<Vec<JsObject<Promise>>>,
    unhandled_overflow: Cell<bool>,
    scopes: RefCell<Vec<(Vec<JsObject<Promise>>, bool)>>,
}

impl ScriptHostHooks {
    fn reset(&self) {
        self.unhandled.borrow_mut().clear();
        self.unhandled_overflow.set(false);
        self.scopes.borrow_mut().clear();
    }

    fn push_scope(&self) {
        let outer = std::mem::take(&mut *self.unhandled.borrow_mut());
        let overflow = self.unhandled_overflow.replace(false);
        self.scopes.borrow_mut().push((outer, overflow));
    }

    fn pop_scope(&self) {
        self.unhandled.borrow_mut().clear();
        self.unhandled_overflow.set(false);
        if let Some((outer, overflow)) = self.scopes.borrow_mut().pop() {
            *self.unhandled.borrow_mut() = outer;
            self.unhandled_overflow.set(overflow);
        }
    }

    fn take_first_unhandled(&self) -> Option<String> {
        let mut list = self.unhandled.borrow_mut();
        let first = list.first().cloned();
        list.clear();
        let overflow = self.unhandled_overflow.replace(false);
        if let Some(promise) = first {
            return Some(match JsPromise::from_object(promise.upcast()) {
                Ok(promise) => match promise.state() {
                    PromiseState::Rejected(reason) => format!("unhandled promise rejection: {}", JsError::from_opaque(reason)),
                    _ => "unhandled promise rejection".to_string(),
                },
                Err(_) => "unhandled promise rejection".to_string(),
            });
        }
        overflow.then(|| "script unhandled promise rejection tracking limit exceeded".to_string())
    }
}

impl HostHooks for ScriptHostHooks {
    fn ensure_can_compile_strings(&self, _: Realm, _: &[JsString], _: &JsString, _: bool, _: &mut Context) -> JsResult<()> {
        Err(JsNativeError::typ().with_message("scripts can't compile code from strings (eval, Function)").into())
    }

    fn promise_rejection_tracker(&self, promise: &JsObject<Promise>, operation: OperationType, _: &mut Context) {
        match operation {
            OperationType::Reject => {
                let mut list = self.unhandled.borrow_mut();
                if list.iter().any(|existing| JsObject::equals(existing, promise)) {
                    return;
                }
                if list.len() < MAX_UNHANDLED_REJECTIONS {
                    list.push(promise.clone());
                } else {
                    self.unhandled_overflow.set(true);
                }
            }
            OperationType::Handle => {
                self.unhandled.borrow_mut().retain(|existing| !JsObject::equals(existing, promise));
            }
        }
    }
}

/// Context-attached handles for resetting and draining queued microtasks per script evaluation.
#[derive(Clone)]
struct JobState {
    queue: Rc<BoundedJobQueue>,
    hooks: Rc<ScriptHostHooks>,
}

/// Build an AcroForm Boa context with bounded Promise job execution and string-compile refusal.
pub(crate) fn build_context() -> JsResult<Context> {
    let queue = Rc::new(BoundedJobQueue::default());
    let hooks = Rc::new(ScriptHostHooks::default());
    let mut ctx = Context::builder().host_hooks(hooks.clone()).job_executor(queue.clone()).build()?;
    ctx.insert_data(JobState { queue, hooks });
    Ok(ctx)
}

/// Clear any queued microtasks, unhandled promise rejections, and temporary kept objects from `ctx`.
pub(crate) fn reset_jobs(ctx: &mut Context) {
    if let Some(state) = ctx.get_data::<JobState>() {
        state.queue.reset();
        state.hooks.reset();
    }
    ctx.clear_kept_objects();
}

/// Return whether this run has already exhausted `MAX_PROMISE_JOBS`.
pub(crate) fn limit_exceeded(ctx: &Context) -> bool {
    ctx.get_data::<JobState>().is_some_and(|state| state.queue.limit_exceeded.get())
}

/// Isolate queued microtasks and unhandled rejections for a nested step (such as `calculateNow`)
/// while preserving outer queued jobs and sharing the run's `MAX_PROMISE_JOBS` budget.
pub(crate) fn with_scope<T>(ctx: &mut Context, f: impl FnOnce(&mut Context) -> JsResult<T>) -> JsResult<T> {
    let state = ctx.get_data::<JobState>().cloned();
    if let Some(state) = &state {
        state.queue.push_scope();
        state.hooks.push_scope();
    }
    let result = f(ctx);
    if let Some(state) = &state {
        state.queue.pop_scope();
        state.hooks.pop_scope();
    }
    result
}

/// Drain all queued Promise jobs and report any remaining unhandled promise rejection as an error.
pub(crate) fn drain_jobs(ctx: &mut Context) -> JsResult<()> {
    let Some(state) = ctx.get_data::<JobState>().cloned() else {
        return Ok(());
    };
    ctx.run_jobs()?;
    if let Some(msg) = state.hooks.take_first_unhandled() {
        return Err(JsNativeError::error().with_message(msg).into());
    }
    Ok(())
}
