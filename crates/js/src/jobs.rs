use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use boa_engine::builtins::promise::{OperationType, Promise, PromiseState};
use boa_engine::context::HostHooks;
use boa_engine::context::intrinsics::Intrinsics;
use boa_engine::job::{Job, JobCallback, JobExecutor};
use boa_engine::object::builtins::{JsFunction, JsPromise};
use boa_engine::realm::Realm;
use boa_engine::{Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue};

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

/// Tracks unhandled promise rejections across bounded nested scopes.
#[derive(Default)]
struct RejectionTracker {
    unhandled: RefCell<Vec<JsObject<Promise>>>,
    unhandled_overflow: Cell<bool>,
    scopes: RefCell<Vec<(Vec<JsObject<Promise>>, bool)>>,
}

impl RejectionTracker {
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

    fn track(&self, promise: &JsObject<Promise>, operation: OperationType) {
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
                // Removing from saved outer scopes prevents `pop_scope()` from restoring a rejection
                // that an inner step caught.
                for (outer, _) in self.scopes.borrow_mut().iter_mut() {
                    outer.retain(|existing| !JsObject::equals(existing, promise));
                }
            }
        }
    }

    fn take_first_error(&self) -> Option<JsError> {
        let mut list = self.unhandled.borrow_mut();
        let first = list.first().cloned();
        list.clear();
        let overflow = self.unhandled_overflow.replace(false);
        let message = if let Some(promise) = first {
            Some(match JsPromise::from_object(promise.upcast()) {
                Ok(promise) => match promise.state() {
                    PromiseState::Rejected(reason) => format!("unhandled promise rejection: {}", JsError::from_opaque(reason)),
                    _ => "unhandled promise rejection".to_string(),
                },
                Err(_) => "unhandled promise rejection".to_string(),
            })
        } else {
            overflow.then(|| "script unhandled promise rejection tracking limit exceeded".to_string())
        };
        message.map(|msg| JsNativeError::error().with_message(msg).into())
    }
}

/// Host hooks wrapper that tracks unhandled promise rejections while forwarding all host policies
/// (such as string-compilation rules and buffer limits) to an inner [`HostHooks`] implementation.
struct ScriptHostHooks {
    inner: Rc<dyn HostHooks>,
    tracker: Rc<RejectionTracker>,
}

impl HostHooks for ScriptHostHooks {
    fn make_job_callback(&self, callback: JsFunction, context: &mut Context) -> JobCallback {
        self.inner.make_job_callback(callback, context)
    }

    fn call_job_callback(&self, job: &JobCallback, this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        self.inner.call_job_callback(job, this, args, context)
    }

    fn promise_rejection_tracker(&self, promise: &JsObject<Promise>, operation: OperationType, context: &mut Context) {
        self.tracker.track(promise, operation);
        self.inner.promise_rejection_tracker(promise, operation, context);
    }

    fn ensure_can_compile_strings(
        &self,
        realm: Realm,
        parameters: &[JsString],
        body: &JsString,
        direct: bool,
        context: &mut Context,
    ) -> JsResult<()> {
        self.inner.ensure_can_compile_strings(realm, parameters, body, direct, context)
    }

    fn has_source_text_available(&self, function: &JsFunction, context: &mut Context) -> bool {
        self.inner.has_source_text_available(function, context)
    }

    fn ensure_can_add_private_element(&self, o: &JsObject, context: &mut Context) -> JsResult<()> {
        self.inner.ensure_can_add_private_element(o, context)
    }

    fn create_global_object(&self, intrinsics: &Intrinsics) -> JsObject {
        self.inner.create_global_object(intrinsics)
    }

    fn create_global_this(&self, intrinsics: &Intrinsics) -> Option<JsObject> {
        self.inner.create_global_this(intrinsics)
    }

    fn local_timezone_offset_seconds(&self, unix_time_seconds: i64) -> i32 {
        self.inner.local_timezone_offset_seconds(unix_time_seconds)
    }

    fn max_buffer_size(&self, context: &mut Context) -> u64 {
        self.inner.max_buffer_size(context)
    }
}

/// Context-attached handles for resetting and draining queued microtasks per script evaluation.
#[derive(Clone)]
struct JobState {
    queue: Rc<BoundedJobQueue>,
    tracker: Rc<RejectionTracker>,
}

/// Build an AcroForm Boa context with bounded Promise job execution and caller-supplied [`HostHooks`].
pub(crate) fn build_context(inner_hooks: Rc<dyn HostHooks>) -> JsResult<Context> {
    let queue = Rc::new(BoundedJobQueue::default());
    let tracker = Rc::new(RejectionTracker::default());
    let hooks = Rc::new(ScriptHostHooks { inner: inner_hooks, tracker: tracker.clone() });
    let mut ctx = Context::builder().host_hooks(hooks).job_executor(queue.clone()).build()?;
    ctx.insert_data(JobState { queue, tracker });
    Ok(ctx)
}

/// Clear any queued microtasks, unhandled promise rejections, and temporary kept objects from `ctx`.
pub(crate) fn reset_jobs(ctx: &mut Context) {
    if let Some(state) = ctx.get_data::<JobState>() {
        state.queue.reset();
        state.tracker.reset();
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
        state.tracker.push_scope();
    }
    let result = f(ctx);
    if let Some(state) = &state {
        state.queue.pop_scope();
        state.tracker.pop_scope();
    }
    result
}

/// Most times a conversion job may replace the property being read before its value is taken as is.
const MAX_VALUE_REFRESHES: usize = 8;

/// The text of `object.<key>`, settled after microtasks: the value is converted once, queued jobs
/// run, and a value those jobs replaced with another is converted in its place. A value the jobs
/// left alone is not converted again.
pub(crate) fn settled_text(ctx: &mut Context, object: &JsObject, key: JsString) -> JsResult<String> {
    let mut raw = object.get(key.clone(), ctx)?;
    let mut converted = crate::text(&raw, ctx)?;
    run_pending_jobs(ctx)?;
    for _ in 0..MAX_VALUE_REFRESHES {
        let now = object.get(key.clone(), ctx)?;
        if now.strict_equals(&raw) {
            break;
        }
        raw = now;
        converted = crate::text(&raw, ctx)?;
        run_pending_jobs(ctx)?;
    }
    Ok(converted)
}

/// Run queued microtask jobs in the current scope without failing on unhandled rejections yet.
pub(crate) fn run_pending_jobs(ctx: &mut Context) -> JsResult<()> {
    ctx.run_jobs()
}

/// Take and clear the first remaining unhandled promise rejection (or tracking overflow) as an error.
pub(crate) fn take_unhandled_rejection(ctx: &Context) -> Option<JsError> {
    ctx.get_data::<JobState>().and_then(|state| state.tracker.take_first_error())
}

/// Drain all queued Promise jobs and report any remaining unhandled promise rejection as an error.
pub(crate) fn drain_jobs(ctx: &mut Context) -> JsResult<()> {
    run_pending_jobs(ctx)?;
    if let Some(err) = take_unhandled_rejection(ctx) {
        return Err(err);
    }
    Ok(())
}
