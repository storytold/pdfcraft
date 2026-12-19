use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use boa_engine::builtins::promise::{OperationType, Promise, PromiseState};
use boa_engine::context::HostHooks;
use boa_engine::context::intrinsics::Intrinsics;
use boa_engine::job::{Job, JobCallback, JobExecutor};
use boa_engine::object::builtins::{JsFunction, JsPromise, JsWeakMap};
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

    fn has_pending(&self) -> bool {
        !self.pending.borrow().is_empty()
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
        // In Boa 0.22, `FinalizationRegistryCleanupJob` is a `NativeAsyncJob` enqueued on registry
        // construction that suspends waiting for GC; ECMAScript makes cleanup callbacks optional,
        // so ignoring it avoids failing `new FinalizationRegistry(...)` in this synchronous sandbox.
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

struct SavedRejectionScope {
    id: u64,
    unhandled: Vec<JsObject<Promise>>,
    overflow: usize,
}

/// Tracks unhandled promise rejections across bounded nested scopes.
#[derive(Default)]
struct RejectionTracker {
    next_scope_id: Cell<u64>,
    current_scope_id: Cell<u64>,
    unhandled: RefCell<Vec<JsObject<Promise>>>,
    unhandled_overflow: Cell<usize>,
    scopes: RefCell<Vec<SavedRejectionScope>>,
    /// Weakly maps overflowed rejected promises to the scope ID in which they rejected so handling
    /// a promise from an earlier run or different scope never consumes another scope's overflow.
    overflow_map: RefCell<Option<JsWeakMap>>,
}

impl RejectionTracker {
    fn alloc_scope_id(&self) -> u64 {
        let id = self.next_scope_id.get().saturating_add(1);
        self.next_scope_id.set(id);
        id
    }

    fn reset(&self) {
        self.unhandled.borrow_mut().clear();
        self.unhandled_overflow.set(0);
        self.scopes.borrow_mut().clear();
        self.overflow_map.borrow_mut().take();
        let id = self.alloc_scope_id();
        self.current_scope_id.set(id);
    }

    fn push_scope(&self) {
        let outer = SavedRejectionScope {
            id: self.current_scope_id.get(),
            unhandled: std::mem::take(&mut *self.unhandled.borrow_mut()),
            overflow: self.unhandled_overflow.replace(0),
        };
        self.scopes.borrow_mut().push(outer);
        let id = self.alloc_scope_id();
        self.current_scope_id.set(id);
    }

    fn pop_scope(&self) {
        self.unhandled.borrow_mut().clear();
        self.unhandled_overflow.set(0);
        if let Some(outer) = self.scopes.borrow_mut().pop() {
            self.current_scope_id.set(outer.id);
            *self.unhandled.borrow_mut() = outer.unhandled;
            self.unhandled_overflow.set(outer.overflow);
        }
    }

    fn track(&self, promise: &JsObject<Promise>, operation: OperationType, context: &mut Context) {
        match operation {
            OperationType::Reject => {
                {
                    let mut list = self.unhandled.borrow_mut();
                    if list.iter().any(|existing| JsObject::equals(existing, promise)) {
                        return;
                    }
                    if list.len() < MAX_UNHANDLED_REJECTIONS {
                        list.push(promise.clone());
                        return;
                    }
                }
                let map = {
                    let mut slot = self.overflow_map.borrow_mut();
                    slot.get_or_insert_with(|| JsWeakMap::new(context)).clone()
                };
                let key = promise.clone().upcast();
                let scope_id = self.current_scope_id.get();
                if map.get(&key, context).ok().and_then(|v| v.as_number()).is_some_and(|n| n as u64 == scope_id) {
                    return;
                }
                if map.set(&key, JsValue::from(scope_id as f64), context).is_ok() {
                    self.unhandled_overflow.set(self.unhandled_overflow.get().saturating_add(1));
                }
            }
            OperationType::Handle => {
                let removed = {
                    let mut list = self.unhandled.borrow_mut();
                    let before = list.len();
                    list.retain(|existing| !JsObject::equals(existing, promise));
                    list.len() < before
                };
                if removed {
                    return;
                }
                // Removing from saved outer scopes prevents `pop_scope()` from restoring a rejection
                // that an inner step caught.
                let removed_outer = {
                    let mut scopes = self.scopes.borrow_mut();
                    let mut found = false;
                    for scope in scopes.iter_mut().rev() {
                        let before = scope.unhandled.len();
                        scope.unhandled.retain(|existing| !JsObject::equals(existing, promise));
                        if scope.unhandled.len() < before {
                            found = true;
                            break;
                        }
                    }
                    found
                };
                if removed_outer {
                    return;
                }
                let Some(map) = self.overflow_map.borrow().clone() else {
                    return;
                };
                let key = promise.clone().upcast();
                let recorded_id = map.get(&key, context).ok().and_then(|v| v.as_number()).map(|n| n as u64);
                if let Some(recorded_id) = recorded_id {
                    let _ = map.delete(&key, context);
                    if recorded_id == self.current_scope_id.get() {
                        self.unhandled_overflow.set(self.unhandled_overflow.get().saturating_sub(1));
                    } else if let Some(outer) = self.scopes.borrow_mut().iter_mut().rev().find(|scope| scope.id == recorded_id) {
                        outer.overflow = outer.overflow.saturating_sub(1);
                    }
                }
            }
        }
    }

    fn take_first_error(&self) -> Option<JsError> {
        let mut list = self.unhandled.borrow_mut();
        let first = list.first().cloned();
        list.clear();
        let overflow = self.unhandled_overflow.replace(0);
        let message = if let Some(promise) = first {
            Some(match JsPromise::from_object(promise.upcast()) {
                Ok(promise) => match promise.state() {
                    PromiseState::Rejected(reason) => format!("unhandled promise rejection: {}", JsError::from_opaque(reason)),
                    _ => "unhandled promise rejection".to_string(),
                },
                Err(_) => "unhandled promise rejection".to_string(),
            })
        } else {
            (overflow > 0).then(|| "script unhandled promise rejection tracking limit exceeded".to_string())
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
        self.tracker.track(promise, operation, context);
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
    /// Monotonic counter bumped whenever any JS callback or microtask runs during outcome settlement.
    activity: Rc<Cell<usize>>,
}

/// Build an AcroForm Boa context with bounded Promise job execution and caller-supplied [`HostHooks`].
pub(crate) fn build_context(inner_hooks: Rc<dyn HostHooks>) -> JsResult<Context> {
    let queue = Rc::new(BoundedJobQueue::default());
    let tracker = Rc::new(RejectionTracker::default());
    let hooks = Rc::new(ScriptHostHooks { inner: inner_hooks, tracker: tracker.clone() });
    let mut ctx = Context::builder().host_hooks(hooks).job_executor(queue.clone()).build()?;
    ctx.insert_data(JobState { queue, tracker, activity: Rc::new(Cell::new(0)) });
    Ok(ctx)
}

/// Clear any queued microtasks, unhandled promise rejections, and temporary kept objects from `ctx`.
pub(crate) fn reset_jobs(ctx: &mut Context) {
    if let Some(state) = ctx.get_data::<JobState>() {
        state.queue.reset();
        state.tracker.reset();
        state.activity.set(0);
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
pub(crate) const MAX_VALUE_REFRESHES: usize = 8;

pub(crate) fn executed_count(ctx: &Context) -> usize {
    ctx.get_data::<JobState>().map_or(0, |state| state.queue.executed.get())
}

fn js_activity(ctx: &Context) -> usize {
    ctx.get_data::<JobState>().map_or(0, |state| state.queue.executed.get().saturating_add(state.activity.get()))
}

pub(crate) fn bump_activity(ctx: &Context) {
    if let Some(state) = ctx.get_data::<JobState>() {
        state.activity.set(state.activity.get().saturating_add(1));
    }
}

fn has_pending_jobs(ctx: &Context) -> bool {
    ctx.get_data::<JobState>().is_some_and(|state| state.queue.has_pending())
}

/// Tracks the last observed `event.rc` descriptor and job count so [`sync_rc_slot`] keeps a single
/// getter read when no jobs ran, while re-reading an accessor if queued jobs may have changed it.
pub(crate) struct RcState {
    slot: crate::host::PropSlot,
    executed_at_read: usize,
    read: bool,
}

impl Default for RcState {
    fn default() -> Self {
        Self { slot: crate::host::PropSlot::Data(JsValue::undefined()), executed_at_read: 0, read: false }
    }
}

impl RcState {
    pub(crate) fn record_read(&mut self, slot: crate::host::PropSlot, ctx: &Context) {
        self.slot = slot;
        self.executed_at_read = executed_count(ctx);
        self.read = true;
    }
}

/// Synchronize `rc` from `object.rc`, re-reading an accessor (bounded by `MAX_VALUE_REFRESHES`)
/// when its descriptor changed or queued microtasks ran since the previous read, while keeping a
/// single getter read when no job ran.
pub(crate) fn sync_rc_slot(
    ctx: &mut Context,
    object: &JsObject,
    state: &mut RcState,
    rc: &mut bool,
    allow_accessor: bool,
    propagate: bool,
) -> JsResult<()> {
    let key = crate::js_string!("rc");
    for _ in 0..=MAX_VALUE_REFRESHES {
        let cur = crate::host::prop_slot(object, &key);
        match &cur {
            crate::host::PropSlot::Data(v) => {
                *rc = v.to_boolean();
                state.record_read(cur, ctx);
                return Ok(());
            }
            crate::host::PropSlot::Absent => {
                *rc = false;
                state.record_read(cur, ctx);
                return Ok(());
            }
            crate::host::PropSlot::Getter(_) | crate::host::PropSlot::Unknown => {
                let jobs_ran_since_read = !state.read || executed_count(ctx) != state.executed_at_read;
                if !allow_accessor || (crate::host::prop_slot_same(&state.slot, &cur) && !jobs_ran_since_read) {
                    return Ok(());
                }
                bump_activity(ctx);
                match object.get(key.clone(), ctx) {
                    Ok(val) => {
                        *rc = val.to_boolean();
                        state.record_read(cur, ctx);
                        if !propagate {
                            return Ok(());
                        }
                        let before_drain = executed_count(ctx);
                        run_pending_jobs(ctx)?;
                        let after_drain = executed_count(ctx);
                        let after_slot = crate::host::prop_slot(object, &key);
                        if after_drain == before_drain && crate::host::prop_slot_same(&state.slot, &after_slot) {
                            return Ok(());
                        }
                    }
                    Err(e) if propagate => return Err(e),
                    Err(_) => return Ok(()),
                }
            }
        }
    }
    if propagate { Err(JsNativeError::range().with_message("event.rc conversion did not settle").into()) } else { Ok(()) }
}

/// Cached property settlement across microtasks so repeated checks on an unchanged object
/// reuse its already-converted text without invoking `toString()` again.
#[derive(Default)]
pub(crate) struct SettledProp {
    raw: JsValue,
    slot: crate::host::PropSlot,
    writes: i32,
    store_val: JsValue,
    store_set: bool,
    obj_graph: Option<crate::host::ObjectFingerprint>,
    text: String,
    activity_at_settle: usize,
    has_value: bool,
}

fn is_custom_getter(ctx: &mut Context, write_store: Option<&JsObject>, slot: &crate::host::PropSlot) -> bool {
    match slot {
        crate::host::PropSlot::Unknown => true,
        crate::host::PropSlot::Getter(g) => match write_store {
            Some(s) => !s.get(crate::js_string!("getter"), ctx).ok().is_some_and(|native| JsValue::same_value(&native, g)),
            None => true,
        },
        crate::host::PropSlot::Data(_) | crate::host::PropSlot::Absent => false,
    }
}

impl SettledProp {
    pub(crate) fn is_current(&self, ctx: &mut Context, object: &JsObject, key: &JsString, write_store: Option<&JsObject>) -> JsResult<bool> {
        if !self.has_value {
            return Ok(false);
        }
        let cur_slot = crate::host::prop_slot(object, key);
        if !crate::host::prop_slot_same(&cur_slot, &self.slot) {
            return Ok(false);
        }
        if let Some(s) = write_store {
            let cur_val = s.get(crate::js_string!("value"), ctx)?;
            let cur_set = s.get(crate::js_string!("set"), ctx)?.to_boolean();
            let cur_writes = crate::host::prop_writes(write_store, ctx)?;
            if !JsValue::same_value(&cur_val, &self.store_val) || cur_set != self.store_set || (cur_val.is_object() && cur_writes != self.writes) {
                return Ok(false);
            }
        }
        let cur_graph = crate::host::object_fingerprint(ctx, &self.raw);
        let activity_same = js_activity(ctx) == self.activity_at_settle;
        if !crate::host::fingerprint_same(&cur_graph, &self.obj_graph) && !(activity_same && crate::host::fingerprint_truncated(&self.obj_graph)) {
            return Ok(false);
        }
        Ok(activity_same || !is_custom_getter(ctx, write_store, &cur_slot))
    }

    /// Settle `object.<key>` after microtasks: returns immediately when neither the read nor its
    /// conversion mutates state via queued jobs; reuses cached text when descriptor, backing
    /// writes, object properties, and `SameValue` hold; and errors if the property keeps changing
    /// past `MAX_VALUE_REFRESHES`.
    pub(crate) fn settle(&mut self, ctx: &mut Context, object: &JsObject, key: JsString, write_store: Option<&JsObject>) -> JsResult<String> {
        let mut candidate: Option<JsValue> = None;
        let mut prev_conv_text: Option<String> = None;
        for refreshes in 0..=MAX_VALUE_REFRESHES {
            let before_slot = crate::host::prop_slot(object, &key);
            let before_writes = crate::host::prop_writes(write_store, ctx)?;
            let before_get = executed_count(ctx);
            let custom_get_world = is_custom_getter(ctx, write_store, &before_slot)
                .then(|| crate::host::world_fingerprint(ctx, object, &key, &JsValue::undefined(), write_store));
            let mut next = object.get(key.clone(), ctx)?;
            if let Some(w) = custom_get_world {
                let before_w = Some(w);
                let after_custom_get_world = Some(crate::host::world_fingerprint(ctx, object, &key, &JsValue::undefined(), write_store));
                let unchanged = crate::host::world_same(&before_w, &after_custom_get_world)
                    || crate::host::world_truncated_and_covered_same(&before_w, &after_custom_get_world);
                if !unchanged {
                    bump_activity(ctx);
                }
            }
            let before_get_world = has_pending_jobs(ctx).then(|| crate::host::world_fingerprint(ctx, object, &key, &next, write_store));
            run_pending_jobs(ctx)?;
            let after_slot = crate::host::prop_slot(object, &key);
            if executed_count(ctx) != before_get {
                let after_writes = crate::host::prop_writes(write_store, ctx)?;
                match &after_slot {
                    crate::host::PropSlot::Data(v) => next = v.clone(),
                    crate::host::PropSlot::Absent => next = JsValue::undefined(),
                    crate::host::PropSlot::Getter(_) | crate::host::PropSlot::Unknown => {
                        let after_get_world = Some(crate::host::world_fingerprint(ctx, object, &key, &next, write_store));
                        let world_unchanged = crate::host::world_same(&before_get_world, &after_get_world);
                        let same_slot = crate::host::prop_slot_same(&before_slot, &after_slot);
                        let same_writes = after_writes == before_writes;
                        let stabilized =
                            same_slot && same_writes && (world_unchanged || candidate.as_ref().is_some_and(|prev| JsValue::same_value(&next, prev)));
                        if !stabilized {
                            if refreshes == MAX_VALUE_REFRESHES {
                                break;
                            }
                            candidate = if same_slot && same_writes { Some(next) } else { None };
                            continue;
                        }
                    }
                }
            } else if matches!(before_slot, crate::host::PropSlot::Getter(_) | crate::host::PropSlot::Unknown) {
                match &after_slot {
                    crate::host::PropSlot::Data(v) => next = v.clone(),
                    crate::host::PropSlot::Absent => next = JsValue::undefined(),
                    crate::host::PropSlot::Getter(_) | crate::host::PropSlot::Unknown => {}
                }
            }
            candidate = None;
            let current_slot = crate::host::prop_slot(object, &key);
            let current_writes = crate::host::prop_writes(write_store, ctx)?;
            let next_graph = crate::host::object_fingerprint(ctx, &next);
            if self.has_value
                && current_writes == self.writes
                && crate::host::prop_slot_same(&current_slot, &self.slot)
                && JsValue::same_value(&next, &self.raw)
                && crate::host::fingerprint_same(&next_graph, &self.obj_graph)
            {
                self.activity_at_settle = js_activity(ctx);
                return Ok(self.text.clone());
            }
            if refreshes == MAX_VALUE_REFRESHES && self.has_value {
                break;
            }
            self.raw = next;
            self.slot = current_slot;
            self.writes = current_writes;
            if let Some(s) = write_store {
                self.store_val = s.get(crate::js_string!("value"), ctx)?;
                self.store_set = s.get(crate::js_string!("set"), ctx)?.to_boolean();
            }
            let before_conv = executed_count(ctx);
            if self.raw.is_object() || self.raw.is_symbol() {
                bump_activity(ctx);
            }
            self.text = crate::text(&self.raw, ctx)?;
            self.obj_graph = crate::host::object_fingerprint(ctx, &self.raw);
            let before_conv_world = has_pending_jobs(ctx).then(|| crate::host::world_fingerprint(ctx, object, &key, &self.raw, write_store));
            run_pending_jobs(ctx)?;
            let after_conv_slot = crate::host::prop_slot(object, &key);
            let after_conv_writes = crate::host::prop_writes(write_store, ctx)?;
            let conv_ran_jobs = executed_count(ctx) != before_conv;
            let custom_getter = is_custom_getter(ctx, write_store, &after_conv_slot);
            let after_conv_world = conv_ran_jobs.then(|| crate::host::world_fingerprint(ctx, object, &key, &self.raw, write_store));
            let conv_world_unchanged = !conv_ran_jobs || crate::host::world_same(&before_conv_world, &after_conv_world);
            let slot_and_writes_same = after_conv_writes == self.writes && crate::host::prop_slot_same(&after_conv_slot, &self.slot);
            self.has_value = conv_world_unchanged;
            if conv_world_unchanged && !(conv_ran_jobs && custom_getter) && slot_and_writes_same {
                self.activity_at_settle = js_activity(ctx);
                return Ok(self.text.clone());
            }
            if conv_ran_jobs && slot_and_writes_same && crate::host::world_truncated_and_covered_same(&before_conv_world, &after_conv_world) {
                let after_obj_graph = crate::host::object_fingerprint(ctx, &self.raw);
                let obj_unchanged = crate::host::fingerprint_same(&self.obj_graph, &after_obj_graph);
                if obj_unchanged {
                    if prev_conv_text.as_deref() == Some(self.text.as_str()) {
                        self.has_value = true;
                        self.activity_at_settle = js_activity(ctx);
                        return Ok(self.text.clone());
                    }
                    prev_conv_text = Some(self.text.clone());
                } else {
                    prev_conv_text = None;
                }
            } else {
                prev_conv_text = None;
            }
        }
        Err(JsNativeError::range().with_message("event value conversion did not settle").into())
    }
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
