use super::model::{DocInfo, FieldState, FieldType, Request};
use super::run::MAX_ARRAY_LENGTH;
use super::{
    Arc, BTreeSet, Context, FunctionObjectBuilder, JsArray, JsError, JsFunction, JsNativeError, JsResult, JsString, JsValue, Message, NativeFunction,
    RefCell, xfa,
};

/// Result of inspecting an object's property along its prototype chain without invoking getters.
#[derive(Clone, Debug, Default)]
pub(crate) enum PropSlot {
    /// Own or inherited data property with its current value.
    Data(JsValue),
    /// Property is absent along the entire prototype chain or has only a setter.
    #[default]
    Absent,
    /// Own or inherited accessor property with a callable getter.
    Getter(JsValue),
    /// Cycle or inaccessible object prevented a clean inspection.
    Unknown,
}

fn desc_to_prop_slot(desc: &boa_engine::property::PropertyDescriptor) -> PropSlot {
    match desc.value() {
        Some(v) => PropSlot::Data(v.clone()),
        None => match desc.get() {
            Some(g) if g.is_callable() => PropSlot::Getter(g.clone()),
            _ => PropSlot::Absent,
        },
    }
}

fn own_prop_slot(obj: &super::JsObject, key: &boa_engine::property::PropertyKey) -> Result<(Option<PropSlot>, Option<super::JsObject>), ()> {
    if obj.is::<boa_engine::builtins::proxy::Proxy>() {
        return Err(());
    }
    let borrowed = obj.try_borrow().map_err(|_| ())?;
    if let Some(desc) = borrowed.properties().get(key) {
        return Ok((Some(desc_to_prop_slot(&desc)), None));
    }
    Ok((None, borrowed.prototype().clone()))
}

fn next_proto(obj: Option<super::JsObject>) -> Option<super::JsObject> {
    obj.and_then(|o| o.try_borrow().ok().and_then(|b| b.prototype().clone()))
}

/// Inspect `obj.<name>` along ordinary prototype chains of arbitrary depth without invoking getters.
pub(crate) fn prop_slot(obj: &super::JsObject, name: &JsString) -> PropSlot {
    let key = name.clone().into();
    let mut slow = Some(obj.clone());
    let mut fast = Some(obj.clone());
    let mut steps = 0usize;
    while let Some(o) = slow {
        let Ok((found, next_slow)) = own_prop_slot(&o, &key) else {
            return PropSlot::Unknown;
        };
        if let Some(slot) = found {
            return slot;
        }
        if steps > 0 && fast.as_ref().is_some_and(|f| &o == f) {
            let mut walk = next_slow;
            while let Some(w) = walk {
                if w == o {
                    return PropSlot::Unknown;
                }
                let Ok((found, next_w)) = own_prop_slot(&w, &key) else {
                    return PropSlot::Unknown;
                };
                if let Some(slot) = found {
                    return slot;
                }
                walk = next_w;
            }
            return PropSlot::Unknown;
        }
        slow = next_slow;
        fast = next_proto(next_proto(fast));
        steps += 1;
    }
    PropSlot::Absent
}

/// Return whether two [`PropSlot`] snapshots represent the same observable property descriptor
/// state without calling getters.
pub(crate) fn prop_slot_same(a: &PropSlot, b: &PropSlot) -> bool {
    match (a, b) {
        (PropSlot::Absent, PropSlot::Absent) | (PropSlot::Unknown, PropSlot::Unknown) => true,
        (PropSlot::Data(x), PropSlot::Data(y)) | (PropSlot::Getter(x), PropSlot::Getter(y)) => JsValue::same_value(x, y),
        _ => false,
    }
}

pub(crate) fn prop_writes(store: Option<&super::JsObject>, ctx: &mut Context) -> JsResult<i32> {
    match store {
        Some(s) => s.get(super::js_string!("writes"), ctx)?.to_i32(ctx),
        None => Ok(0),
    }
}

const MAX_FINGERPRINT_OBJECTS: usize = 128;
pub(crate) const MAX_ROLLBACK_WORK: usize = 1 << 16;

#[cfg(not(target_arch = "wasm32"))]
std::thread_local! {
    static CANCEL_FLAG: RefCell<Option<Arc<std::sync::atomic::AtomicBool>>> = const { RefCell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn set_cancel_flag(flag: Option<Arc<std::sync::atomic::AtomicBool>>) {
    CANCEL_FLAG.with(|cell| *cell.borrow_mut() = flag);
}

pub(crate) fn is_cancelled() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        CANCEL_FLAG.with(|cell| cell.borrow().as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)))
    }
    #[cfg(target_arch = "wasm32")]
    {
        false
    }
}

fn charge_rollback_work(ctx: &Context, units: usize) -> JsResult<()> {
    if is_cancelled() {
        return Err(error("script worker did not complete within its limit"));
    }
    let shared = host(ctx)?;
    let mut h = shared.borrow_mut();
    h.rollback_work = h.rollback_work.saturating_add(units);
    let exhausted = h.rollback_work > MAX_ROLLBACK_WORK;
    h.calculation_limit_exceeded |= exhausted;
    drop(h);
    if exhausted {
        return Err(error("script calculation work limit exceeded"));
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct FingerprintNode {
    obj: super::JsObject,
    proto: boa_engine::object::JsPrototype,
    props: Vec<(boa_engine::property::PropertyKey, PropSlot)>,
}

#[derive(Clone, Debug)]
pub(crate) struct ObjectFingerprint {
    nodes: Vec<FingerprintNode>,
    truncated: bool,
    skipped: bool,
}

fn fingerprint_nodes_same(a: &[FingerprintNode], b: &[FingerprintNode]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(na, nb)| {
        na.obj == nb.obj
            && na.proto == nb.proto
            && na.props.len() == nb.props.len()
            && na.props.iter().zip(&nb.props).all(|((k1, s1), (k2, s2))| k1 == k2 && prop_slot_same(s1, s2))
    })
}

pub(crate) fn fingerprint_same(a: &Option<ObjectFingerprint>, b: &Option<ObjectFingerprint>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    !a.truncated && !b.truncated && !a.skipped && !b.skipped && fingerprint_nodes_same(&a.nodes, &b.nodes)
}

pub(crate) fn fingerprint_truncated(a: &Option<ObjectFingerprint>) -> bool {
    matches!(a, Some(fp) if fp.truncated)
}

fn push_unique_obj(
    queue: &mut Vec<super::JsObject>,
    seen: &mut std::collections::HashSet<super::JsObject>,
    obj: super::JsObject,
    include_callables: bool,
    limit: Option<usize>,
) -> bool {
    if (!include_callables && obj.is_callable()) || seen.contains(&obj) {
        return true;
    }
    if limit.is_some_and(|max| queue.len() >= max) {
        return false;
    }
    seen.insert(obj.clone());
    queue.push(obj);
    true
}

pub(crate) fn object_fingerprint(ctx: &mut Context, val: &JsValue) -> Option<ObjectFingerprint> {
    let Some(root) = val.as_object() else {
        return Some(ObjectFingerprint { nodes: Vec::new(), truncated: false, skipped: false });
    };
    fingerprint_roots_with_limit(ctx, std::slice::from_ref(&root), true, Some(MAX_FINGERPRINT_OBJECTS), false, false).ok().flatten()
}

fn rollback_object_fingerprint(ctx: &mut Context, val: &JsValue) -> JsResult<Option<ObjectFingerprint>> {
    let Some(root) = val.as_object() else {
        return Ok(Some(ObjectFingerprint { nodes: Vec::new(), truncated: false, skipped: false }));
    };
    fingerprint_roots_with_limit(ctx, std::slice::from_ref(&root), true, None, true, true)
}

fn is_unverifiable_rollback_object(obj: &super::JsObject) -> bool {
    use boa_engine::object::builtins::{JsMap, JsRegExp, JsSet, JsWeakMap, JsWeakSet};
    obj.is::<boa_engine::builtins::proxy::Proxy>()
        || obj.is::<boa_engine::builtins::typed_array::TypedArray>()
        || obj.is::<boa_engine::builtins::array_buffer::ArrayBuffer>()
        || obj.is::<boa_engine::builtins::array_buffer::SharedArrayBuffer>()
        || obj.is::<boa_engine::builtins::dataview::DataView>()
        || obj.is::<boa_engine::builtins::date::Date>()
        || JsMap::from_object(obj.clone()).is_ok()
        || JsSet::from_object(obj.clone()).is_ok()
        || JsWeakMap::from_object(obj.clone()).is_ok()
        || JsWeakSet::from_object(obj.clone()).is_ok()
        || JsRegExp::from_object(obj.clone()).is_ok()
}

fn extract_prop_slot(desc: &boa_engine::property::PropertyDescriptor, include_callables: bool, children: &mut Vec<super::JsObject>) -> PropSlot {
    match desc.value() {
        Some(v) => {
            if let Some(child) = v.as_object() {
                children.push(child.clone());
            }
            PropSlot::Data(v.clone())
        }
        None => match desc.get() {
            Some(g) if g.is_callable() => {
                if include_callables && let Some(go) = g.as_object() {
                    children.push(go.clone());
                }
                PropSlot::Getter(g.clone())
            }
            _ => PropSlot::Absent,
        },
    }
}

fn fingerprint_roots_with_limit(
    ctx: &mut Context,
    roots: &[super::JsObject],
    include_callables: bool,
    limit: Option<usize>,
    reject_unverifiable: bool,
    charge_rollback: bool,
) -> JsResult<Option<ObjectFingerprint>> {
    let mut queue = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut truncated = false;
    for r in roots {
        if !push_unique_obj(&mut queue, &mut seen, r.clone(), include_callables, limit) {
            truncated = true;
        }
    }
    let mut nodes = Vec::new();
    let mut skipped = false;
    let mut cursor = 0usize;
    while cursor < queue.len() {
        if charge_rollback {
            charge_rollback_work(ctx, 1)?;
        }
        let obj = queue[cursor].clone();
        cursor += 1;
        if is_unverifiable_rollback_object(&obj) {
            if reject_unverifiable {
                return Ok(None);
            }
            if obj.is::<boa_engine::builtins::proxy::Proxy>() {
                nodes.push(FingerprintNode { obj, proto: None, props: Vec::new() });
                continue;
            }
            truncated = true;
            skipped = true;
        }
        let (proto, props, children) = {
            let Ok(borrowed) = obj.try_borrow() else {
                return Ok(None);
            };
            let indexed_len = borrowed.properties().index_property_keys().len();
            if charge_rollback {
                charge_rollback_work(ctx, indexed_len)?;
            } else if indexed_len > MAX_ROLLBACK_WORK {
                truncated = true;
                skipped = true;
                continue;
            }
            let shape_keys = borrowed.shape().keys();
            if charge_rollback {
                charge_rollback_work(ctx, shape_keys.len())?;
            }
            let proto = borrowed.prototype().clone();
            let mut children = Vec::new();
            let mut indexed: Vec<(u32, PropSlot)> = borrowed
                .properties()
                .index_properties()
                .map(|(idx, desc)| (idx, extract_prop_slot(&desc, include_callables, &mut children)))
                .collect();
            indexed.sort_unstable_by_key(|(idx, _)| *idx);
            let mut props = Vec::with_capacity(indexed.len().saturating_add(shape_keys.len()));
            for (idx, slot) in indexed {
                props.push((boa_engine::property::PropertyKey::from(idx), slot));
            }
            for k in shape_keys {
                if let Some(desc) = borrowed.properties().get(&k) {
                    props.push((k, extract_prop_slot(&desc, include_callables, &mut children)));
                }
            }
            (proto, props, children)
        };
        if let Some(p) = proto.clone()
            && !push_unique_obj(&mut queue, &mut seen, p, include_callables, limit)
        {
            truncated = true;
        }
        for child in children {
            if !push_unique_obj(&mut queue, &mut seen, child, include_callables, limit) {
                truncated = true;
            }
        }
        nodes.push(FingerprintNode { obj, proto, props });
    }
    Ok(Some(ObjectFingerprint { nodes, truncated, skipped }))
}

#[derive(Clone)]
pub(crate) struct WorldFingerprint {
    objects: Option<ObjectFingerprint>,
    key_slot: PropSlot,
    store_values: Vec<(JsValue, bool)>,
    fields_ptr: usize,
    changed: BTreeSet<usize>,
    formatted: BTreeSet<usize>,
    requests_len: usize,
    request_bytes: usize,
    layers: BTreeSet<usize>,
    retained: usize,
}

pub(crate) fn world_fingerprint(
    ctx: &mut Context,
    object: &super::JsObject,
    key: &JsString,
    val: &JsValue,
    write_store: Option<&super::JsObject>,
) -> WorldFingerprint {
    let mut roots = vec![ctx.global_object()];
    if let Some(o) = val.as_object()
        && !o.is_callable()
    {
        roots.push(o.clone());
    }
    let key_slot = prop_slot(object, key);
    let mut store_values = Vec::new();
    if let Some(store) = write_store {
        let v = store.get(super::js_string!("value"), ctx).unwrap_or_default();
        let is_set = store.get(super::js_string!("set"), ctx).is_ok_and(|b| b.to_boolean());
        if let Some(o) = v.as_object()
            && !o.is_callable()
        {
            roots.push(o.clone());
        }
        store_values.push((v, is_set));
    }
    let (fields_ptr, changed, formatted, requests_len, request_bytes, layers, retained) = match host(ctx) {
        Ok(shared) => {
            let h = shared.borrow();
            let req_bytes = h.requests.iter().map(Host::request_bytes).sum();
            (
                Arc::as_ptr(&h.fields) as usize,
                h.changed.clone(),
                h.formatted.clone(),
                h.requests.len(),
                req_bytes,
                h.layers_changed.clone(),
                h.retained,
            )
        }
        Err(_) => (0, BTreeSet::new(), BTreeSet::new(), 0, 0, BTreeSet::new(), 0),
    };
    let objects = fingerprint_roots_with_limit(ctx, &roots, false, Some(MAX_FINGERPRINT_OBJECTS), false, false).ok().flatten();
    WorldFingerprint { objects, key_slot, store_values, fields_ptr, changed, formatted, requests_len, request_bytes, layers, retained }
}

fn world_meta_same_ref(a: &WorldFingerprint, b: &WorldFingerprint) -> bool {
    prop_slot_same(&a.key_slot, &b.key_slot)
        && a.store_values.len() == b.store_values.len()
        && a.store_values.iter().zip(&b.store_values).all(|((va, sa), (vb, sb))| sa == sb && JsValue::same_value(va, vb))
        && a.fields_ptr == b.fields_ptr
        && a.changed == b.changed
        && a.formatted == b.formatted
        && a.requests_len == b.requests_len
        && a.request_bytes == b.request_bytes
        && a.layers == b.layers
        && a.retained == b.retained
}

pub(crate) fn world_truncated_and_covered_same(a: &Option<WorldFingerprint>, b: &Option<WorldFingerprint>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    let (Some(oa), Some(ob)) = (&a.objects, &b.objects) else {
        return false;
    };
    !oa.skipped && !ob.skipped && (oa.truncated || ob.truncated) && world_meta_same_ref(a, b) && fingerprint_nodes_same(&oa.nodes, &ob.nodes)
}

pub(crate) fn world_same(a: &Option<WorldFingerprint>, b: &Option<WorldFingerprint>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    world_meta_same_ref(a, b) && fingerprint_same(&a.objects, &b.objects)
}

struct ProtoLink {
    obj: super::JsObject,
    proto: boa_engine::object::JsPrototype,
    desc: Option<boa_engine::property::PropertyDescriptor>,
}

struct PropSnapshot {
    key: JsString,
    own: Option<boa_engine::property::PropertyDescriptor>,
    chain: Option<Vec<ProtoLink>>,
    expected_holder: Option<(super::JsObject, boa_engine::property::PropertyDescriptor)>,
    effective: PropSlot,
    effective_graph: Option<ObjectFingerprint>,
}

pub(crate) struct EventStoreSnapshot {
    event: super::JsObject,
    store: super::JsObject,
    proto: boa_engine::object::JsPrototype,
    value: JsValue,
    value_graph: Option<ObjectFingerprint>,
    set: JsValue,
    writes: JsValue,
    props: [PropSnapshot; 3],
}

fn opt_js_val_same(a: Option<&JsValue>, b: Option<&JsValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => JsValue::same_value(x, y),
        _ => false,
    }
}

fn prop_desc_same(a: &boa_engine::property::PropertyDescriptor, b: &boa_engine::property::PropertyDescriptor) -> bool {
    a.writable() == b.writable()
        && a.enumerable() == b.enumerable()
        && a.configurable() == b.configurable()
        && opt_js_val_same(a.value(), b.value())
        && opt_js_val_same(a.get(), b.get())
        && opt_js_val_same(a.set(), b.set())
}

fn own_prop_descriptor(obj: &super::JsObject, key: &JsString) -> JsResult<Option<boa_engine::property::PropertyDescriptor>> {
    let borrowed = obj.try_borrow().map_err(|_| JsError::from(JsNativeError::typ().with_message("event object is busy")))?;
    Ok(borrowed.properties().get(&key.clone().into()))
}

enum InheritedProp {
    Found(super::JsObject, boa_engine::property::PropertyDescriptor),
    Absent,
    Unknown,
}

fn inherited_prop_descriptor(ctx: &Context, obj: &super::JsObject, key: &JsString) -> JsResult<InheritedProp> {
    let prop_key = key.clone().into();
    let mut slow = obj.prototype();
    let mut fast = slow.clone();
    let mut steps = 0usize;
    while let Some(o) = slow {
        charge_rollback_work(ctx, 1)?;
        if o.is::<boa_engine::builtins::proxy::Proxy>() {
            return Ok(InheritedProp::Unknown);
        }
        let Ok(borrowed) = o.try_borrow() else {
            return Ok(InheritedProp::Unknown);
        };
        if let Some(desc) = borrowed.properties().get(&prop_key) {
            return Ok(InheritedProp::Found(o.clone(), desc));
        }
        let next_slow = borrowed.prototype().clone();
        drop(borrowed);
        if steps > 0 && fast.as_ref().is_some_and(|f| &o == f) {
            return Ok(InheritedProp::Unknown);
        }
        slow = next_slow;
        fast = next_proto(next_proto(fast));
        steps += 1;
    }
    Ok(InheritedProp::Absent)
}

fn snapshot_prop_chain(ctx: &Context, obj: &super::JsObject, key: &JsString) -> JsResult<Option<Vec<ProtoLink>>> {
    let prop_key = key.clone().into();
    let mut links = Vec::new();
    let mut slow = obj.prototype();
    let mut fast = slow.clone();
    let mut steps = 0usize;
    while let Some(o) = slow {
        charge_rollback_work(ctx, 1)?;
        if o.is::<boa_engine::builtins::proxy::Proxy>() {
            return Ok(None);
        }
        let Ok(borrowed) = o.try_borrow() else {
            return Ok(None);
        };
        let proto = borrowed.prototype().clone();
        let desc = borrowed.properties().get(&prop_key);
        drop(borrowed);
        let found = desc.is_some();
        links.push(ProtoLink { obj: o.clone(), proto: proto.clone(), desc });
        if found {
            return Ok(Some(links));
        }
        if steps > 0 && fast.as_ref().is_some_and(|f| &o == f) {
            return Ok(None);
        }
        slow = proto;
        fast = next_proto(next_proto(fast));
        steps += 1;
    }
    Ok(Some(links))
}

fn snapshot_prop(ctx: &mut Context, event: &super::JsObject, key: JsString) -> JsResult<PropSnapshot> {
    let own = own_prop_descriptor(event, &key)?;
    let (chain, expected_holder, effective) = match &own {
        Some(d) => (None, None, desc_to_prop_slot(d)),
        None => {
            let chain = snapshot_prop_chain(ctx, event, &key)?;
            let expected_holder = chain.as_ref().and_then(|links| links.last().and_then(|l| l.desc.as_ref().map(|d| (l.obj.clone(), d.clone()))));
            let effective = match (&chain, &expected_holder) {
                (None, _) => PropSlot::Unknown,
                (Some(_), Some((_, d))) => desc_to_prop_slot(d),
                (Some(_), None) => PropSlot::Absent,
            };
            (chain, expected_holder, effective)
        }
    };
    let effective_graph = match &effective {
        PropSlot::Data(v) => rollback_object_fingerprint(ctx, v)?,
        _ => None,
    };
    Ok(PropSnapshot { key, own, chain, expected_holder, effective, effective_graph })
}

pub(crate) fn snapshot_event_stores(ctx: &mut Context, frames: &[(super::JsObject, super::JsObject)]) -> JsResult<Vec<EventStoreSnapshot>> {
    frames
        .iter()
        .map(|(event, store)| {
            charge_rollback_work(ctx, 1)?;
            let value = store.get(super::js_string!("value"), ctx)?;
            let value_graph = rollback_object_fingerprint(ctx, &value)?;
            Ok(EventStoreSnapshot {
                event: event.clone(),
                store: store.clone(),
                proto: event.prototype(),
                value,
                value_graph,
                set: store.get(super::js_string!("set"), ctx)?,
                writes: store.get(super::js_string!("writes"), ctx)?,
                props: [
                    snapshot_prop(ctx, event, super::js_string!("value"))?,
                    snapshot_prop(ctx, event, super::js_string!("rc"))?,
                    snapshot_prop(ctx, event, super::js_string!("change"))?,
                ],
            })
        })
        .collect()
}

enum ProtoRestore {
    Restored,
    BlockedByCycle,
    Failed,
}

fn would_create_proto_cycle(ctx: &Context, obj: &super::JsObject, target: &super::JsObject) -> JsResult<bool> {
    let mut slow = Some(target.clone());
    let mut fast = slow.clone();
    let mut steps = 0usize;
    while let Some(o) = slow {
        charge_rollback_work(ctx, 1)?;
        if &o == obj || o.is::<boa_engine::builtins::proxy::Proxy>() {
            return Ok(true);
        }
        let Ok(borrowed) = o.try_borrow() else {
            return Ok(true);
        };
        let next_slow = borrowed.prototype().clone();
        drop(borrowed);
        if steps > 0 && fast.as_ref().is_some_and(|f| &o == f) {
            return Ok(true);
        }
        slow = next_slow;
        fast = next_proto(next_proto(fast));
        steps += 1;
    }
    Ok(false)
}

fn try_set_prototype_acyclic(ctx: &Context, obj: &super::JsObject, proto: &boa_engine::object::JsPrototype) -> JsResult<ProtoRestore> {
    if obj.prototype() == *proto {
        return Ok(ProtoRestore::Restored);
    }
    if obj.is::<boa_engine::builtins::proxy::Proxy>() {
        return Ok(ProtoRestore::Failed);
    }
    if let Some(target) = proto
        && would_create_proto_cycle(ctx, obj, target)?
    {
        return Ok(ProtoRestore::BlockedByCycle);
    }
    Ok(if obj.set_prototype(proto.clone()) { ProtoRestore::Restored } else { ProtoRestore::Failed })
}

fn restore_prototypes(ctx: &Context, snapshots: &[EventStoreSnapshot], first_err: &mut Option<JsError>) -> JsResult<()> {
    let mut pending = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for snap in snapshots {
        if seen.insert(snap.event.clone()) {
            pending.push((snap.event.clone(), snap.proto.clone()));
        }
        for p in &snap.props {
            if p.own.is_none()
                && let Some(chain) = &p.chain
            {
                for link in chain {
                    if seen.insert(link.obj.clone()) {
                        pending.push((link.obj.clone(), link.proto.clone()));
                    }
                }
            }
        }
    }
    while !pending.is_empty() {
        let mut next_pending = Vec::new();
        let mut progress = false;
        for (obj, proto) in pending.into_iter().rev() {
            match try_set_prototype_acyclic(ctx, &obj, &proto)? {
                ProtoRestore::Restored => progress = true,
                ProtoRestore::BlockedByCycle => next_pending.push((obj, proto)),
                ProtoRestore::Failed => {
                    first_err.get_or_insert_with(|| error("cannot restore event prototype chain"));
                }
            }
        }
        if !progress {
            if !next_pending.is_empty() {
                first_err.get_or_insert_with(|| error("cannot restore event prototype chain"));
            }
            break;
        }
        next_pending.reverse();
        pending = next_pending;
    }
    Ok(())
}

pub(crate) fn restore_event_stores(ctx: &mut Context, snapshots: &[EventStoreSnapshot]) -> JsResult<()> {
    let mut first_err: Option<JsError> = None;
    for snap in snapshots {
        if let Err(e) = snap
            .store
            .set(super::js_string!("value"), snap.value.clone(), false, ctx)
            .and_then(|_| snap.store.set(super::js_string!("set"), snap.set.clone(), false, ctx))
            .and_then(|_| snap.store.set(super::js_string!("writes"), snap.writes.clone(), false, ctx))
        {
            first_err.get_or_insert(e);
        }
    }
    restore_prototypes(ctx, snapshots, &mut first_err)?;
    for snap in snapshots {
        for p in &snap.props {
            if p.own.is_none() {
                if let Some(chain) = &p.chain {
                    for link in chain {
                        let link_res = match &link.desc {
                            Some(d) => link.obj.define_property_or_throw(p.key.clone(), d.clone(), ctx).map(|_| ()),
                            None => link.obj.delete_property_or_throw(p.key.clone(), ctx).map(|_| ()),
                        };
                        if let Err(e) = link_res {
                            first_err.get_or_insert(e);
                        }
                    }
                } else {
                    first_err.get_or_insert_with(|| error("cannot restore inherited event property"));
                }
            }
            let res = match &p.own {
                Some(d) => snap.event.define_property_or_throw(p.key.clone(), d.clone(), ctx).map(|_| ()),
                None => snap.event.delete_property_or_throw(p.key.clone(), ctx).map(|_| ()),
            };
            if let Err(e) = res {
                first_err.get_or_insert(e);
            }
            let verified = match (&p.own, own_prop_descriptor(&snap.event, &p.key)) {
                (Some(exp_own), Ok(Some(res_own))) => prop_desc_same(&res_own, exp_own),
                (None, Ok(None)) => match (&p.expected_holder, inherited_prop_descriptor(ctx, &snap.event, &p.key)?) {
                    (Some((exp_holder, exp_desc)), InheritedProp::Found(res_holder, res_desc)) => {
                        res_holder == *exp_holder && prop_desc_same(&res_desc, exp_desc)
                    }
                    (None, InheritedProp::Absent) => p.chain.is_some(),
                    _ => false,
                },
                _ => false,
            };
            if !verified {
                first_err.get_or_insert_with(|| error("cannot restore inherited event property"));
            }
        }
    }
    if first_err.is_none() {
        for snap in snapshots {
            if !fingerprint_same(&rollback_object_fingerprint(ctx, &snap.value)?, &snap.value_graph) {
                first_err.get_or_insert_with(|| error("cannot restore mutated event value object"));
                break;
            }
            for p in &snap.props {
                if let PropSlot::Data(v) = &p.effective
                    && !fingerprint_same(&rollback_object_fingerprint(ctx, v)?, &p.effective_graph)
                {
                    first_err.get_or_insert_with(|| error("cannot restore mutated event property object"));
                    break;
                }
            }
            if first_err.is_some() {
                break;
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

pub(crate) struct Host {
    pub(crate) event_name: String,
    pub(crate) fields: Arc<Vec<FieldState>>,
    pub(crate) icons: Vec<(super::JsObject, u64)>,
    pub(crate) objects: std::collections::HashMap<(String, Option<u64>, u64), super::JsObject>,
    pub(crate) field_keys: std::collections::HashSet<(String, Option<u64>, u64)>,
    pub(crate) changed: BTreeSet<usize>,
    pub(crate) formatted: BTreeSet<usize>,
    pub(crate) alerts: Vec<Message>,
    pub(crate) console: Vec<String>,
    pub(crate) requests: Vec<Request>,
    pub(crate) doc: DocInfo,
    pub(crate) calculations: Vec<(usize, String)>,
    pub(crate) calculate_depth: usize,
    pub(crate) calculation_evaluations: usize,
    pub(crate) calculation_limit_exceeded: bool,
    pub(crate) calculation_work: usize,
    pub(crate) rollback_work: usize,
    pub(crate) current_event: JsValue,
    pub(crate) event_stores: Vec<(super::JsObject, super::JsObject)>,
    pub(crate) reset_calls: usize,
    pub(crate) reset_limit_exceeded: bool,
    pub(crate) rollback_failed: Option<String>,
    /// Bytes of text kept in alerts, console lines and requests, against [`xfa::MAX_PAYLOAD`].
    pub(crate) kept: usize,
    /// Bytes of text the script has added to the fields' values and colours, net of what it
    /// replaced, against [`xfa::MAX_PAYLOAD`]: each assignment alone is capped, so without this
    /// many fields could each hold a maximal array.
    pub(crate) retained: usize,
    /// Alerts, console lines and requests the limits left out.
    pub(crate) dropped: usize,
    /// Layers a script turned on or off (`ocg.state`), by their places in [`DocInfo::layers`].
    pub(crate) layers_changed: BTreeSet<usize>,
}

impl Host {
    /// Room for `bytes` more bytes of kept text: charged when there is, a drop counted when not.
    fn room(&mut self, bytes: usize) -> bool {
        match self.kept.checked_add(bytes).filter(|k| *k <= xfa::MAX_PAYLOAD) {
            Some(k) => {
                self.kept = k;
                true
            }
            None => {
                self.dropped = self.dropped.saturating_add(1);
                false
            }
        }
    }

    /// Keep message `m`, its text and title charged to the run's byte budget, up to
    /// [`xfa::MAX_ALERTS`] messages.
    pub(crate) fn alert(&mut self, m: Message) {
        if self.alerts.len() >= xfa::MAX_ALERTS {
            self.dropped = self.dropped.saturating_add(1);
        } else if self.room(m.bytes()) {
            self.alerts.push(m);
        }
    }

    pub(crate) fn print(&mut self, m: String) {
        if self.console.len() >= xfa::MAX_CONSOLE {
            self.dropped = self.dropped.saturating_add(1);
        } else if self.room(m.len()) {
            self.console.push(m);
        }
    }

    /// A fixed notice from the host itself, kept in the console without a charge to the run's byte
    /// budget, so it cannot displace a request or text a script's own calls would have kept; only
    /// the console's line limit applies.
    pub(crate) fn notice(&mut self, m: &'static str) {
        if self.console.len() >= xfa::MAX_CONSOLE {
            self.dropped = self.dropped.saturating_add(1);
        } else {
            self.console.push(m.into());
        }
    }

    /// Record `r`, its names and URLs cut to a message's length, up to [`xfa::MAX_EFFECTS`]
    /// requests and the run's byte budget.
    pub(crate) fn request(&mut self, r: Request) -> bool {
        if self.requests.len() >= xfa::MAX_EFFECTS {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        let r = match r {
            Request::Reset(names) => Request::Reset(names.into_iter().map(xfa::clip).collect()),
            Request::LaunchUrl(u) => Request::LaunchUrl(xfa::clip(u)),
            Request::Submit(u) => Request::Submit(xfa::clip(u)),
            Request::Focus(n) => Request::Focus(xfa::clip(n)),
            Request::OpenDoc(p) => Request::OpenDoc(xfa::clip(p)),
            // Template names are looked up exactly, so they are never clipped: a cut name could
            // name another template. Their whole length is charged below.
            Request::FocusField { name, object_id } => Request::FocusField { name: xfa::clip(name), object_id },
            other => other,
        };
        let bytes = Self::request_bytes(&r);
        let kept = self.room(bytes);
        if kept {
            self.requests.push(r);
        }
        kept
    }

    pub(crate) fn request_bytes(r: &Request) -> usize {
        match r {
            Request::Reset(names) => names.iter().fold(0usize, |n, s| n.saturating_add(s.len()).saturating_add(std::mem::size_of::<String>())),
            Request::LaunchUrl(u) | Request::Submit(u) | Request::Focus(u) | Request::OpenDoc(u) => u.len(),
            Request::SpawnTemplate { name, .. } | Request::SetTemplateHidden { name, .. } | Request::OpenAttachment { name, .. } => name.len(),
            Request::FocusField { name, .. } => name.len(),
            _ => 0,
        }
    }

    pub(crate) fn refund_requests(&mut self, previous: &[Request]) {
        let kept_bytes: usize = previous.iter().map(Self::request_bytes).sum();
        let current_bytes: usize = self.requests.iter().map(Self::request_bytes).sum();
        self.kept = self.kept.saturating_sub(current_bytes).saturating_add(kept_bytes);
    }
}

pub(crate) type Shared = RefCell<Host>;

/// The host state, installed before scripts run.
pub(crate) fn host(ctx: &Context) -> JsResult<&Shared> {
    ctx.get_data::<Shared>().ok_or_else(|| error("the script host is not set up"))
}

pub(crate) fn s(v: &str) -> JsValue {
    JsValue::from(JsString::from(v))
}

pub(crate) fn text(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
    if v.is_undefined() || v.is_null() {
        return Ok(String::new());
    }
    Ok(v.to_string(ctx)?.to_std_string_escaped())
}

/// [`text`] cut to a message's length ([`xfa::clip`]), without first copying all of a longer
/// string.
pub(crate) fn text_line(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
    if v.is_undefined() || v.is_null() {
        return Ok(String::new());
    }
    let js = v.to_string(ctx)?;
    // Two UTF-16 units per character at most: the clip still sees more than a line's worth.
    let keep = xfa::MAX_LINE.saturating_add(1).saturating_mul(2);
    let js = if js.len() > keep { js.get(..keep).unwrap_or_default() } else { js };
    Ok(xfa::clip(js.to_std_string_escaped()))
}

pub(crate) fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

pub(crate) fn error(msg: impl Into<String>) -> JsError {
    JsNativeError::typ().with_message(msg.into()).into()
}

/// A JavaScript number for a text value that reads as one, as Acrobat's `field.value` gives.
pub(crate) fn as_number(t: &str) -> Option<f64> {
    let t = t.trim();
    if t.is_empty() || t.starts_with('+') || t.len() > 1 && t.starts_with('0') && !t.starts_with("0.") {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

pub(crate) fn function(ctx: &mut Context, f: NativeFunction) -> JsFunction {
    FunctionObjectBuilder::new(ctx.realm(), f).build()
}

/// Format exactly the escaped UTF-8 representation used by `text`, refusing a
/// write before it exceeds the remaining aggregate budget. No full Rust copy of
/// an oversized JavaScript string is made just to discover its byte length.
pub(crate) fn text_with_budget(v: &JsValue, ctx: &mut Context, remaining: usize, limit_error: &str) -> JsResult<String> {
    use std::fmt::Write;
    if v.is_undefined() || v.is_null() {
        return Ok(String::new());
    }
    let js = v.to_string(ctx)?;
    let exceeded = || error(limit_error);
    // Every UTF-16 unit contributes at least one byte in the escaped UTF-8 output.
    if js.len() > remaining {
        return Err(exceeded());
    }
    struct BoundedText {
        text: String,
        limit: usize,
    }
    impl std::fmt::Write for BoundedText {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            if self.text.len().checked_add(text.len()).is_none_or(|len| len > self.limit) {
                return Err(std::fmt::Error);
            }
            self.text.push_str(text);
            Ok(())
        }
    }
    let mut out = BoundedText { text: String::new(), limit: remaining };
    write!(&mut out, "{}", js.display_escaped()).map_err(|_| exceeded())?;
    Ok(out.text)
}

pub(crate) fn strings(v: &JsValue, ctx: &mut Context) -> JsResult<Vec<String>> {
    if let Some(o) = v.as_object()
        && o.is_array()
    {
        let a = JsArray::from_object(o.clone())?;
        let n = a.length(ctx)?;
        if n > MAX_ARRAY_LENGTH {
            return Err(error(format!("array length exceeds {MAX_ARRAY_LENGTH}")));
        }
        let mut out = Vec::new();
        let mut remaining = xfa::MAX_PAYLOAD;
        for i in 0..n {
            let x = a.get(i, ctx)?;
            let value = text_with_budget(&x, ctx, remaining, "string array byte limit exceeded")?;
            remaining = remaining.saturating_sub(value.len());
            out.push(value);
        }
        return Ok(out);
    }
    Ok(if v.is_undefined() || v.is_null() {
        Vec::new()
    } else {
        vec![text_with_budget(v, ctx, xfa::MAX_PAYLOAD, "string array byte limit exceeded")?]
    })
}

pub(crate) fn colour(c: Option<&[String]>, ctx: &mut Context) -> JsValue {
    match c {
        None => JsArray::from_iter([s("T")], ctx).into(),
        Some(parts) => {
            let vals: Vec<JsValue> =
                parts.iter().enumerate().map(|(i, p)| if i == 0 { s(p) } else { JsValue::from(p.parse::<f64>().unwrap_or(0.0)) }).collect();
            JsArray::from_iter(vals, ctx).into()
        }
    }
}

// ── field objects ───────────────────────────────────────────────────────────────────────────

pub(crate) type FieldKey = (JsString, Option<u64>, u64);

/// PDF identities survive renames; name-only synthetic fields retain name lookup semantics.
pub(crate) fn field_cache_key(name: &str, id: Option<u64>, token: u64) -> (String, Option<u64>, u64) {
    (if id.is_some() { String::new() } else { name.to_string() }, id, token)
}

fn field_index(ctx: &Context, name: &FieldKey) -> JsResult<usize> {
    let n = name.0.to_std_string_escaped();
    host(ctx)?
        .borrow()
        .fields
        .iter()
        .position(|f| name.1.map_or(f.name == n, |id| f.object_id == Some(id) && f.instance_id == name.2))
        .ok_or_else(|| error(format!("no field named {n}")))
}

pub(crate) fn read(ctx: &Context, name: &FieldKey) -> JsResult<FieldState> {
    let i = field_index(ctx, name)?;
    Ok(host(ctx)?.borrow().fields[i].clone())
}

pub(crate) fn write(ctx: &Context, name: &FieldKey, change: impl FnOnce(&mut FieldState)) -> JsResult<()> {
    write_index(ctx, name, change).map(|_| ())
}

/// [`write`] a new value, which the field shows through its Format script, as it shows a
/// calculated one.
pub(crate) fn write_value(ctx: &Context, name: &FieldKey, vals: Vec<String>) -> JsResult<()> {
    let i = write_index(ctx, name, |f| f.value = vals)?;
    host(ctx)?.borrow_mut().formatted.insert(i);
    Ok(())
}

fn write_index(ctx: &Context, name: &FieldKey, change: impl FnOnce(&mut FieldState)) -> JsResult<usize> {
    let i = field_index(ctx, name)?;
    let mut h = host(ctx)?.borrow_mut();
    let field = Arc::make_mut(&mut h.fields).get_mut(i).ok_or_else(|| error("the field is no longer available"))?;
    change(field);
    h.changed.insert(i);
    Ok(i)
}

pub(crate) fn value_of(f: &FieldState, ctx: &mut Context) -> JsValue {
    match f.kind {
        FieldType::CheckBox | FieldType::RadioButton => s(f.value.first().map_or("Off", String::as_str)),
        FieldType::ListBox if f.value.len() > 1 => {
            let vals: Vec<JsValue> = f.value.iter().map(|v| s(v)).collect();
            JsArray::from_iter(vals, ctx).into()
        }
        _ => {
            let v = f.single();
            as_number(&v).map_or_else(|| s(&v), JsValue::from)
        }
    }
}

/// Bytes of text in `v`, counting each string's heap size and its handle.
pub(crate) fn text_bytes(v: &[String]) -> usize {
    v.iter().fold(0usize, |n, t| n.saturating_add(t.len()).saturating_add(std::mem::size_of::<String>()))
}

/// Charge the replacement of the text `old` selects from field `name` with `new_bytes` of text to
/// the run's retained-text budget; an assignment the budget has no room for is an error and
/// charges nothing.
pub(crate) fn charge(ctx: &Context, name: &FieldKey, old: impl FnOnce(&FieldState) -> usize, new_bytes: usize) -> JsResult<()> {
    let i = field_index(ctx, name)?;
    let mut h = host(ctx)?.borrow_mut();
    let freed = old(&h.fields[i]);
    let total = h.retained.saturating_sub(freed).saturating_add(new_bytes);
    if total > xfa::MAX_PAYLOAD {
        return Err(error(format!("the fields' values and colours hold more than {} bytes of text", xfa::MAX_PAYLOAD)));
    }
    h.retained = total;
    Ok(())
}

pub(crate) fn kind_of(ctx: &Context, name: &FieldKey) -> JsResult<FieldType> {
    let i = field_index(ctx, name)?;
    Ok(host(ctx)?.borrow().fields[i].kind)
}

/// What a field of `kind` keeps of the values assigned to it.
pub(crate) fn value_for(kind: FieldType, vals: Vec<String>) -> Vec<String> {
    match kind {
        FieldType::CheckBox | FieldType::RadioButton => vals.into_iter().filter(|v| v != "Off" && !v.is_empty()).take(1).collect(),
        FieldType::ListBox => vals,
        _ => vals.into_iter().take(1).collect(),
    }
}

pub(crate) fn set_value(f: &mut FieldState, vals: Vec<String>) {
    f.value = value_for(f.kind, vals);
}

#[cfg(test)]
mod string_budget_review_tests {
    use super::*;
    #[test]
    fn escaped_text_budget_counts_exact_utf8_bytes() {
        let mut ctx = Context::default();
        for (script, bytes) in [("'ascii'", 5), ("'é'", 2), ("'😀'", 4), ("'\\uD800'", 6)] {
            let value = ctx.eval(boa_engine::Source::from_bytes(script)).unwrap();
            let expected = text(&value, &mut ctx).unwrap();
            assert_eq!(expected.len(), bytes);
            assert_eq!(text_with_budget(&value, &mut ctx, bytes, "text limit").unwrap(), expected);
            assert!(text_with_budget(&value, &mut ctx, bytes - 1, "text limit").is_err());
        }
        assert_eq!(text_with_budget(&JsValue::null(), &mut ctx, 0, "text limit").unwrap(), "");
    }
}
