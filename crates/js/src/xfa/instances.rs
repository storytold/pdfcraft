use std::sync::Arc;

use super::host::{HNode, XHost, host};
use super::model::{MAX_ADDED, MAX_DEPTH, MAX_NODES, XfaEffect, payload};
use super::nodes::{instances, node_object};
use super::props::{OCCUR, prop_object};
use super::{
    Attribute, Context, JsArray, JsObject, JsResult, JsValue, NativeFunction, ObjectInitializer, XfaKind, arg, function, js_string, s, text,
};

pub(super) fn list_object(ctx: &mut Context, items: &[usize]) -> JsResult<JsValue> {
    let vals: Vec<JsValue> = items.iter().map(|i| JsValue::from(*i as f64)).collect();
    let arr = JsArray::from_iter(vals, ctx);
    let arr_obj: JsObject = arr.into();
    fn item(_: &JsValue, args: &[JsValue], arr: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let i = arg(args, 0).to_number(ctx)?;
        if !i.is_finite() || i < 0.0 {
            return Ok(JsValue::null());
        }
        let v = JsArray::from_object(arr.clone())?.get(i as u64, ctx)?;
        if v.is_undefined() {
            return Ok(JsValue::null());
        }
        let idx = v.to_number(ctx)? as usize;
        node_object(ctx, idx)
    }
    let item_fn = function(ctx, NativeFunction::from_copy_closure_with_captures(item, arr_obj));
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("length"), JsValue::from(items.len() as f64), Attribute::READONLY)
        .property(js_string!("item"), item_fn, Attribute::all())
        .build()
        .into())
}

/// The attributes of `occur` a script may set (XFA 3.3 p. 786).
pub(crate) const OCCUR_ATTRS: &[&str] = &["min", "max", "initial"];

/// The largest count an `occur` write keeps: the most the template's own are read as.
const MAX_OCCUR: i64 = 1_000;

/// The instance whose `occur` the instance manager of `name` under `parent` reads: its first
/// live instance that repeats (a subform that occurs once may come first under the same name),
/// else its first.
fn managed(h: &XHost, parent: usize, name: &str) -> Option<usize> {
    let live = instances(h, parent, name);
    live.iter().copied().find(|&i| h.nodes.get(i).is_some_and(|n| n.repeatable)).or_else(|| live.first().copied())
}

/// The instance manager of the subform named `name` under `parent`.
pub(super) fn instance_manager(ctx: &mut Context, parent: usize, name: &str) -> JsResult<JsValue> {
    let key = ObjectInitializer::new(ctx)
        .property(js_string!("parent"), JsValue::from(parent as f64), Attribute::READONLY)
        .property(js_string!("name"), s(name), Attribute::READONLY)
        .build();
    fn target_of(key: &JsObject, ctx: &mut Context) -> JsResult<(usize, String)> {
        let p = key.get(js_string!("parent"), ctx)?.to_number(ctx)? as usize;
        let n = text(&key.get(js_string!("name"), ctx)?, ctx)?;
        Ok((p, n))
    }
    fn add_instance(_: &JsValue, _: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        match add_instance_of(ctx, p, &n)? {
            Some(i) => node_object(ctx, i),
            None => Ok(JsValue::null()),
        }
    }
    fn insert_instance(this: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        add_instance(this, args, key, ctx)
    }
    fn remove_instance(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        let i = arg(args, 0).to_number(ctx)?;
        if i.is_finite() && i >= 0.0 {
            remove_instance_of(ctx, p, &n, i as usize)?;
        }
        Ok(JsValue::undefined())
    }
    fn set_instances(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        let want = arg(args, 0).to_number(ctx)?;
        if !want.is_finite() || want < 0.0 {
            return Ok(JsValue::undefined());
        }
        host(ctx)?.borrow_mut().set_instances(p, &n, want as usize);
        Ok(JsValue::undefined())
    }
    fn move_instance(_: &JsValue, _: &[JsValue], _: &JsObject, _: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::undefined())
    }
    fn count_get(_: &JsValue, _: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        let c = instances(&host(ctx)?.borrow(), p, &n).len();
        Ok(JsValue::from(c as f64))
    }
    fn count_set(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        set_instances(&JsValue::undefined(), args, key, ctx)
    }
    // `min` and `max` read the managed subform's `occur` as it is now: a script may change it.
    fn min_get(_: &JsValue, _: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        let h = host(ctx)?.borrow();
        Ok(JsValue::from(managed(&h, p, &n).and_then(|i| h.nodes.get(i)).map_or(0, |n| n.occur_min) as f64))
    }
    fn max_get(_: &JsValue, _: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        let h = host(ctx)?.borrow();
        let max = managed(&h, p, &n).and_then(|i| h.nodes.get(i)).and_then(|n| n.occur_max);
        Ok(max.map_or(JsValue::from(-1.0), |m| JsValue::from(m as f64)))
    }
    /// `occur`: the managed subform's `occur` property, which each instance's is a synonym for
    /// (XFA 3.3 p. 354); null when no instance is left to manage.
    fn occur_get(_: &JsValue, _: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let (p, n) = target_of(key, ctx)?;
        let managed = managed(&host(ctx)?.borrow(), p, &n);
        match managed {
            Some(i) => prop_object(ctx, i, OCCUR),
            None => Ok(JsValue::null()),
        }
    }
    let count_g = function(ctx, NativeFunction::from_copy_closure_with_captures(count_get, key.clone()));
    let count_s = function(ctx, NativeFunction::from_copy_closure_with_captures(count_set, key.clone()));
    let add = function(ctx, NativeFunction::from_copy_closure_with_captures(add_instance, key.clone()));
    let insert = function(ctx, NativeFunction::from_copy_closure_with_captures(insert_instance, key.clone()));
    let remove = function(ctx, NativeFunction::from_copy_closure_with_captures(remove_instance, key.clone()));
    let set = function(ctx, NativeFunction::from_copy_closure_with_captures(set_instances, key.clone()));
    let min_g = function(ctx, NativeFunction::from_copy_closure_with_captures(min_get, key.clone()));
    let max_g = function(ctx, NativeFunction::from_copy_closure_with_captures(max_get, key.clone()));
    let occur_g = function(ctx, NativeFunction::from_copy_closure_with_captures(occur_get, key.clone()));
    let mv = function(ctx, NativeFunction::from_copy_closure_with_captures(move_instance, key));
    let o = ObjectInitializer::new(ctx)
        .property(js_string!("addInstance"), add, Attribute::all())
        .property(js_string!("insertInstance"), insert, Attribute::all())
        .property(js_string!("removeInstance"), remove, Attribute::all())
        .property(js_string!("setInstances"), set, Attribute::all())
        .property(js_string!("moveInstance"), mv, Attribute::all())
        .property(js_string!("className"), s("instanceManager"), Attribute::READONLY)
        .build();
    use boa_engine::property::PropertyDescriptor;
    o.define_property_or_throw(js_string!("count"), PropertyDescriptor::builder().get(count_g).set(count_s).configurable(true), ctx)?;
    for (name, get) in [(js_string!("min"), min_g), (js_string!("max"), max_g), (js_string!("occur"), occur_g)] {
        o.define_property_or_throw(name, PropertyDescriptor::builder().get(get).configurable(true), ctx)?;
    }
    Ok(o.into())
}

/// Re-derive the SOM of `idx` and everything under it from its parent and index.
fn renumber(h: &mut XHost, idx: usize, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let (parent_som, name, index, kids) = {
        let Some(n) = h.nodes.get(idx) else { return };
        let parent_som = n.parent.and_then(|p| h.nodes.get(p)).map(|p| p.som.to_string()).unwrap_or_default();
        (parent_som, n.name.clone(), n.index, n.children.clone())
    };
    let som = child_som(parent_som, &name, index);
    if let Some(n) = h.nodes.get_mut(idx) {
        n.som = som.into();
    }
    for k in kids.iter().copied() {
        renumber(h, k, depth + 1);
    }
}

/// The SOM of instance `index` of the node `name` under a parent at `parent_som`.
fn child_som(parent_som: String, name: &str, index: usize) -> String {
    if name.starts_with('#') || name.is_empty() {
        parent_som
    } else if parent_som.is_empty() {
        format!("{name}[{index}]")
    } else {
        format!("{parent_som}.{name}[{index}]")
    }
}

/// Bytes a copy of `src`'s subtree keeps: a node, its name and its SOM (the copy's SOMs differ
/// in their indices only) for every node [`clone_subtree`] copies.
fn subtree_bytes(h: &XHost, src: usize, depth: usize) -> usize {
    let Some(n) = h.nodes.get(src).filter(|_| depth <= MAX_DEPTH) else { return 0 };
    let own = std::mem::size_of::<HNode>().saturating_add(n.name.len()).saturating_add(n.som.len());
    n.children
        .iter()
        .filter(|&&k| !h.nodes.get(k).is_some_and(|c| c.gone || c.repeatable && c.index > 0))
        .fold(own, |sum, &k| sum.saturating_add(subtree_bytes(h, k, depth + 1)))
}

/// A copy of `src`'s subtree (values cleared) under `parent`, returning the copy's index.
fn clone_subtree(h: &mut XHost, src: usize, parent: Option<usize>, depth: usize) -> Option<usize> {
    if depth > MAX_DEPTH || h.nodes.len() >= MAX_NODES {
        return None;
    }
    let (template, kids) = {
        let n = h.nodes.get(src)?;
        (
            HNode {
                name: n.name.clone(),
                som: "".into(),
                kind: n.kind,
                value: String::new(),
                numeric: n.numeric,
                presence: n.presence.clone(),
                access: n.access.clone(),
                repeatable: n.repeatable,
                occur_min: n.occur_min,
                occur_max: n.occur_max,
                occur_initial: n.occur_initial,
                index: n.index,
                parent,
                children: Arc::from([]),
                gone: false,
                // The copy holds no value, so nothing is shown in its picture either.
                formatted: None,
                props: std::sync::Arc::clone(&n.props),
                // A new instance lists what the template lists.
                items: None,
            },
            n.children.clone(),
        )
    };
    let idx = h.nodes.len();
    h.nodes.push(template);
    let mut copied = Vec::new();
    for k in kids.iter().copied() {
        // Nested repeating subforms copy their first instance only.
        let skip = h.nodes.get(k).is_some_and(|c| c.gone || c.repeatable && c.index > 0);
        if skip {
            continue;
        }
        if let Some(ci) = clone_subtree(h, k, Some(idx), depth + 1) {
            copied.push(ci);
        }
    }
    if let Some(n) = h.nodes.get_mut(idx) {
        n.children = copied.into();
    }
    Some(idx)
}

fn add_instance_of(ctx: &mut Context, parent: usize, name: &str) -> JsResult<Option<usize>> {
    let mut h = host(ctx)?.borrow_mut();
    Ok(h.add_instance(parent, name))
}

fn remove_instance_of(ctx: &mut Context, parent: usize, name: &str, i: usize) -> JsResult<()> {
    let mut h = host(ctx)?.borrow_mut();
    h.remove_instance(parent, name, i);
    Ok(())
}

impl XHost {
    /// A new instance of the subform `name` under `parent`, after the last one; `None` when the
    /// subform doesn't repeat, is at its maximum, or the run added its limit.
    pub(crate) fn add_instance(&mut self, parent: usize, name: &str) -> Option<usize> {
        let h = self;
        let live = instances(h, parent, name);
        let &first = live.first()?;
        let (repeatable, max) = h.nodes.get(first).map(|n| (n.repeatable, n.occur_max)).unwrap_or((false, Some(1)));
        if !repeatable || max.is_some_and(|m| live.len() >= m) || h.added >= MAX_ADDED || h.nodes.len() >= MAX_NODES {
            return None;
        }
        // The copy's SOM, as `renumber` will give it, so its effect is reserved before the copy.
        let name = h.nodes.get(first).map(|n| n.name.to_string()).unwrap_or_default();
        let parent_som = h.nodes.get(parent).map(|p| p.som.to_string()).unwrap_or_default();
        let som = child_som(parent_som, &name, live.len());
        // The copy's nodes, their names and SOMs, are charged to the run's byte budget before
        // they are made: a subtree with long names must not be copied past it.
        let copied = subtree_bytes(h, first, 0);
        if !h.reserve(&XfaEffect::AddInstance { som: String::new() }, som.len().saturating_add(copied)) {
            return None;
        }
        let new = clone_subtree(h, first, Some(parent), 0)?;
        let last = live.last().copied().unwrap_or(first);
        if let Some(n) = h.nodes.get_mut(new) {
            n.index = live.len();
        }
        // Keep instances together: right after the last one.
        if let Some(p) = h.nodes.get_mut(parent) {
            let mut kids = p.children.to_vec();
            let pos = kids.iter().position(|&c| c == last).map_or(kids.len(), |i| i + 1);
            kids.insert(pos, new);
            p.children = kids.into();
        }
        renumber(h, new, 0);
        h.added += 1;
        h.record(XfaEffect::AddInstance { som });
        Some(new)
    }

    /// Add or remove instances of the subform `name` under `parent` until there are `want`.
    /// Bounded: adding stops at the cap or the maximum, removing at the floor, and a step that
    /// changes nothing ends the loop.
    pub(crate) fn set_instances(&mut self, parent: usize, name: &str, want: usize) {
        let want = want.min(MAX_ADDED);
        for _ in 0..=MAX_ADDED {
            let have = instances(self, parent, name).len();
            if have < want {
                if self.add_instance(parent, name).is_none() {
                    break;
                }
            } else if have > want && have > 0 {
                self.remove_instance(parent, name, have - 1);
                if instances(self, parent, name).len() == have {
                    break;
                }
            } else {
                break;
            }
        }
    }

    /// Remove instance `i` of the subform `name` under `parent` (never below the minimum, or
    /// below one).
    pub(crate) fn remove_instance(&mut self, parent: usize, name: &str, i: usize) {
        let h = self;
        let live = instances(h, parent, name);
        let Some(&gone) = live.get(i) else { return };
        let min = h.nodes.get(gone).map_or(0, |n| n.occur_min).max(1);
        if live.len() <= min {
            return;
        }
        let som = h.nodes.get(gone).map(|n| n.som.to_string()).unwrap_or_default();
        if !h.reserve(&XfaEffect::RemoveInstance { som: String::new() }, som.len()) {
            return;
        }
        if let Some(n) = h.nodes.get_mut(gone) {
            n.gone = true;
        }
        // Later instances move down one.
        for (k, &inst) in live.iter().enumerate().skip(i + 1) {
            if let Some(n) = h.nodes.get_mut(inst) {
                n.index = k - 1;
            }
            renumber(h, inst, 0);
        }
        h.record(XfaEffect::RemoveInstance { som });
    }
}

impl XHost {
    /// A script set attribute `attr` of the `occur` of subform `node` to `value`. The change is
    /// the instance manager's (XFA 3.3 p. 354): every live instance reads it, the manager adds
    /// and removes instances within it, and it is kept for the next layout
    /// ([`XfaEffect::SetOccur`]). Left out (and counted): a value that is not a whole number of
    /// instances (`-1` for no maximum, p. 786), a maximum that would make a subform start or
    /// stop repeating (its instances and the objects numbered after it would take other SOM
    /// paths), and an unnamed subform, which has no instance manager.
    pub(crate) fn write_occur(&mut self, node: usize, attr: &str, value: &str) {
        let Some(n) = self.nodes.get(node) else { return };
        let (name, repeats) = (n.name.to_string(), n.repeatable);
        let to_i64 = |c: usize| i64::try_from(c).unwrap_or(MAX_OCCUR);
        let mut raw = (to_i64(n.occur_min), n.occur_max.map_or(-1, to_i64), to_i64(n.occur_initial));
        let named = !name.is_empty() && !name.starts_with('#');
        let v = value.trim().parse::<i64>().ok().filter(|_| named);
        let slot = match (attr, v) {
            ("max", Some(m)) if m == -1 || m >= 1 => Some((&mut raw.1, m)),
            ("min", Some(m)) if m >= 0 => Some((&mut raw.0, m)),
            ("initial", Some(m)) if m >= 0 => Some((&mut raw.2, m)),
            _ => None,
        };
        let written = slot.map(|(slot, m)| *slot = m).is_some();
        // The limits the change gives, read as a template's attributes are: the maximum never
        // below the minimum, the initial count between them. They must leave the subform
        // repeating as it did.
        let limits = occur_of(raw);
        let Some(limits) = Some(limits).filter(|l| written && (l.1 != Some(1)) == repeats) else {
            self.refused_occur = self.refused_occur.saturating_add(1);
            return;
        };
        let now = self.nodes.get(node).map(|n| (n.occur_min, n.occur_max, n.occur_initial));
        if now == Some(limits) {
            return;
        }
        // Every live instance of the template's subform takes the change, under every instance
        // of the subforms around it.
        let som = self.template_som(node);
        let live: Vec<usize> = (0..self.nodes.len())
            .filter(|&i| self.nodes.get(i).is_some_and(|c| !c.gone && c.kind == XfaKind::Subform && *c.name == *name))
            .filter(|&i| i == node || self.template_som(i) == som)
            .collect();
        let effect = XfaEffect::SetOccur { som, min: to_i64(limits.0), max: limits.1.map_or(-1, to_i64), initial: to_i64(limits.2) };
        let text = value.trim().to_string();
        // The effect and each instance's copy of the attribute are charged together.
        let each = OCCUR.len().saturating_add(attr.len()).saturating_add(text.len());
        if !self.reserve(&effect, payload(&effect).saturating_add(each.saturating_mul(live.len()))) {
            return;
        }
        for i in live {
            self.put_prop(i, OCCUR, Some(attr), text.clone());
            if let Some(n) = self.nodes.get_mut(i) {
                (n.occur_min, n.occur_max, n.occur_initial) = limits;
            }
        }
        self.record(effect);
    }

    /// The SOM path of subform `node` as the template has it: each step of a repeating subform
    /// at its first instance (the one its instance manager reads), whatever instance of it the
    /// path runs through. The first instance is read under the node's own ancestors, since every
    /// parent numbers its instances from the same place: a subform that has no instance under
    /// the first instance of a subform around it still gets the template's path. Its own path when
    /// the node has no ancestry to follow.
    fn template_som(&self, node: usize) -> String {
        let own = || self.nodes.get(node).map(|n| n.som.to_string()).unwrap_or_default();
        let mut path = Vec::new();
        let mut at = Some(node);
        while let Some(i) = at {
            if path.len() > MAX_DEPTH {
                return own();
            }
            path.push(i);
            at = self.nodes.get(i).and_then(|n| n.parent);
        }
        path.reverse();
        let mut steps = path.into_iter();
        let Some(mut parent) = steps.next() else { return own() };
        let Some(mut som) = self.nodes.get(parent).map(|n| n.som.to_string()) else { return own() };
        for i in steps {
            let Some(n) = self.nodes.get(i) else { return own() };
            let index =
                if n.repeatable { managed(self, parent, &n.name).and_then(|f| self.nodes.get(f)).map_or(n.index, |f| f.index) } else { n.index };
            som = child_som(som, &n.name, index);
            parent = i;
        }
        som
    }
}

/// The limits `occur`'s `min`, `max` (`-1`: none) and `initial` give, read as the template's
/// are (XFA 3.3 p. 786): counts within [`MAX_OCCUR`], the maximum never below the minimum, the
/// initial count between them.
fn occur_of((min, max, initial): (i64, i64, i64)) -> (usize, Option<usize>, usize) {
    let count = |v: i64| usize::try_from(v.clamp(0, MAX_OCCUR)).unwrap_or(0);
    let min = count(min);
    let max = (max >= 0).then(|| count(max).max(min));
    let initial = count(initial).max(min);
    (min, max, max.map_or(initial, |m| initial.min(m)))
}

#[cfg(test)]
#[path = "occur_tests.rs"]
mod tests;
