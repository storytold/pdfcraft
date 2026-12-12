//! Scripts that change which property elements an object has: `xfa.form.createNode(class,
//! name)`, a list's `append`, `insert` and `remove` (`nodes.append(…)`), a property's
//! `clone(deep)`, and `setAttribute` on an object itself.
//!
//! XFA 3.3 ch. 3, "The Form DOM" (pp. 81-82): the form a script works on is the merged form,
//! sparse in Adobe's implementation (properties exist once used), and "modifications made to
//! the Form DOM by scripts" are what an application may keep. Here they are kept in the run:
//! the object's property elements become a copy of its own (copy on write, charged to the
//! run's copy budget), so the reads that follow (`fill.oneOfChild`, `assist.toolTip`,
//! `extras.nodes`, `isPropertySpecified`) see the change. A node `createNode` makes stands on
//! its own until a list takes it: it is a holder object outside the form, and once appended,
//! the script's reference to it follows it into the form.

use std::collections::{HashMap, HashSet};

use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, js_string};

use super::super::host::host;
use super::super::nodes::node_object;
use super::super::{XHost, XfaKind};
use super::{
    MAX_COPIED, MAX_MULTI, MAX_PATH, XfaProp, XfaProps, copy_of_element, general_error, join, method, prop_object, prop_ref, schema, steps, tag_of,
    template_prop_at,
};
use crate::arg;
use crate::host::text_line;

/// Most objects `createNode` and `clone` may make in one run.
pub(crate) const MAX_CREATED: usize = 10_000;

/// Longest class name `createNode` takes; the spec's longest is under 20 characters.
const MAX_CLASS: usize = 64;

/// The classes `createNode` makes here: the property elements of a template object (XFA 3.3
/// ch. 17). Containers and data nodes change the layout or the data, which a script run here
/// doesn't make; asking for one is an error the script can catch.
fn is_property_class(class: &str) -> bool {
    !class.is_empty()
        && class.len() <= MAX_CLASS
        && class.chars().all(|c| c.is_ascii_alphanumeric())
        && class.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && !matches!(
            class,
            "subform"
                | "subformSet"
                | "field"
                | "draw"
                | "exclGroup"
                | "area"
                | "pageArea"
                | "pageSet"
                | "contentArea"
                | "template"
                | "form"
                | "dataGroup"
                | "dataValue"
                | "datasets"
                | "data"
                | "instanceManager"
                | "variables"
                | "proto"
        )
}

/// What the run did to objects' property elements.
#[derive(Default)]
pub(crate) struct Structure {
    /// Holder objects `createNode` and `clone` made that a list has taken since: holder →
    /// (the holder's element path, the node and path it is at now).
    moved: HashMap<usize, (String, usize, String)>,
    /// The holder objects made in this run.
    holders: HashSet<usize>,
    /// Objects made in this run, against [`MAX_CREATED`].
    created: usize,
}

/// Bytes an element and everything under it take, to [`MAX_PATH`] levels.
fn element_bytes(p: &XfaProp, depth: usize) -> usize {
    let own = std::mem::size_of::<XfaProp>()
        .saturating_add(p.tag.len())
        .saturating_add(p.attrs.iter().fold(0usize, |n, (k, v)| n.saturating_add(k.len()).saturating_add(v.len())))
        .saturating_add(p.text.as_ref().map_or(0, |t| t.len()));
    if depth >= MAX_PATH {
        return own;
    }
    p.children.iter().fold(own, |n, c| n.saturating_add(element_bytes(c, depth + 1)))
}

/// The elements directly under `path` in `props`, `None` when the path names no element there.
fn children_mut<'a>(props: &'a mut XfaProps, path: &str) -> Option<&'a mut Vec<XfaProp>> {
    let mut list = &mut props.elements;
    for (tag, index) in steps(path) {
        let p = list.iter_mut().filter(|p| p.tag == tag).nth(index)?;
        list = &mut p.children;
    }
    Some(list)
}

/// [`children_mut`], making the elements the path names first where `props` lacks them (the
/// sparse form's properties come into being once used, XFA 3.3 p. 81). `None` past
/// [`MAX_PATH`] steps or [`MAX_MULTI`] occurrences.
fn ensure_children<'a>(props: &'a mut XfaProps, path: &str) -> Option<&'a mut Vec<XfaProp>> {
    let st = steps(path);
    if st.len() > MAX_PATH {
        return None;
    }
    let mut list = &mut props.elements;
    for (tag, index) in st {
        if index >= MAX_MULTI {
            return None;
        }
        let have = list.iter().filter(|p| p.tag == tag).count();
        for _ in have..=index {
            list.push(XfaProp { tag: tag.to_string(), ..XfaProp::default() });
        }
        let p = list.iter_mut().filter(|p| p.tag == tag).nth(index)?;
        list = &mut p.children;
    }
    Some(list)
}

/// `path` with its step directly under `parent` (an element `tag`) moved by `delta` when that
/// step's occurrence is at least `from`; `None` when the path doesn't run through such a step.
fn shifted(path: &str, parent: &str, tag: &str, from: usize, delta: isize) -> Option<String> {
    let rest = if parent.is_empty() { path } else { path.strip_prefix(parent)?.strip_prefix('/')? };
    let (step, below) = match rest.split_once('/') {
        Some((s, b)) => (s, Some(b)),
        None => (rest, None),
    };
    let (t, i) = step.rsplit_once('#')?;
    let i: usize = i.parse().ok()?;
    if t != tag || i < from {
        return None;
    }
    let i = i.checked_add_signed(delta)?;
    let moved = join(parent, tag, i);
    Some(match below {
        Some(b) => format!("{moved}/{b}"),
        None => moved,
    })
}

/// The path of the element `path` is directly under (empty for the node itself).
fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(up, _)| up)
}

/// Whether `path` is `at` or below it.
fn within(path: &str, at: &str) -> bool {
    path == at || path.strip_prefix(at).is_some_and(|r| r.starts_with('/'))
}

/// `path` with its leading `from` replaced by `to` (`path` [`within`] `from`).
fn rebase(path: &str, from: &str, to: &str) -> String {
    let rest = path.get(from.len()..).unwrap_or_default();
    format!("{to}{rest}")
}

impl XHost {
    /// The node and path a script's reference to the property at `path` of node `node` stands
    /// for now: a holder a list took is followed to where it went.
    pub(crate) fn follow(&self, node: usize, path: &str) -> (usize, String) {
        let (mut node, mut path) = (node, path.to_string());
        for _ in 0..super::super::model::MAX_DEPTH {
            match self.structure.moved.get(&node) {
                Some((root, to, at)) if within(&path, root) => {
                    path = rebase(&path, root, at);
                    node = *to;
                }
                _ => break,
            }
        }
        (node, path)
    }

    /// Node `node`'s property elements, its own copy (charged to [`MAX_COPIED`] when one is
    /// made): `None` past the budget or for a node that doesn't exist.
    fn own_props(&mut self, node: usize) -> Option<&mut XfaProps> {
        let shared = std::sync::Arc::strong_count(&self.nodes.get(node)?.props) > 1;
        if shared {
            let bytes = self.nodes.get(node)?.props.elements.iter().fold(0usize, |n, p| n.saturating_add(element_bytes(p, 0)));
            self.copied = self.copied.checked_add(bytes).filter(|c| *c <= MAX_COPIED)?;
        }
        Some(std::sync::Arc::make_mut(&mut self.nodes.get_mut(node)?.props))
    }

    /// Move every reference below `parent` to an element `tag` from occurrence `from` on by
    /// `delta`: the run's writes and the holders a list took.
    fn shift(&mut self, node: usize, parent: &str, tag: &str, from: usize, delta: isize) {
        if let Some(writes) = self.prop_writes.get_mut(&node) {
            // Every key moved is taken out before any is put back, and the place the first one
            // moves into is free (the element taken out, or the one not put in yet), so no key
            // overwrites another.
            let keys: Vec<(String, String)> = writes.keys().filter_map(|k| shifted(k, parent, tag, from, delta).map(|to| (k.clone(), to))).collect();
            let moved: Vec<(String, super::PropWrite)> = keys.into_iter().filter_map(|(k, to)| writes.remove(&k).map(|w| (to, w))).collect();
            writes.extend(moved);
        }
        for (_, to, at) in self.structure.moved.values_mut() {
            if *to == node
                && let Some(s) = shifted(at, parent, tag, from, delta)
            {
                *at = s;
            }
        }
    }

    /// Take the element at `path` of node `node` out: from the object's elements when it has
    /// it there, with the run's writes at it and below. Later elements of its class under the
    /// same parent move up one. Returns the element as it was, the writes as paths below it.
    fn take(&mut self, node: usize, path: &str) -> Option<(XfaProp, Vec<(String, super::PropWrite)>)> {
        let (parent, step) = path.rsplit_once('/').unwrap_or(("", path));
        let (tag, index) = step.rsplit_once('#')?;
        let index: usize = index.parse().ok()?;
        let in_tree = template_prop_at(self, node, path).is_some();
        let occupies = self.occupies(node, path);
        let element = if in_tree {
            let list = children_mut(self.own_props(node)?, parent)?;
            let at = list.iter().enumerate().filter(|(_, p)| p.tag == tag).nth(index).map(|(i, _)| i)?;
            list.remove(at)
        } else {
            XfaProp { tag: tag.to_string(), ..XfaProp::default() }
        };
        let mut writes = Vec::new();
        if let Some(all) = self.prop_writes.get_mut(&node) {
            let keys: Vec<String> = all.keys().filter(|k| within(k, path)).cloned().collect();
            for k in keys {
                if let Some(w) = all.remove(&k) {
                    writes.push((k.get(path.len()..).unwrap_or_default().to_string(), w));
                }
            }
        }
        // Later elements of the class move up one when there was an element to take out: the
        // object's, or one only this run's writes made. A default nothing made leaves the list
        // as it is.
        if occupies {
            self.shift(node, parent, tag, index.saturating_add(1), -1);
        }
        Some((element, writes))
    }

    /// Whether there is an element at `path` of node `node` to take out, so that taking it out
    /// moves the later ones of its class up ([`Self::take`]): one in the object's elements, or
    /// one this run's writes made at or below it.
    fn occupies(&self, node: usize, path: &str) -> bool {
        template_prop_at(self, node, path).is_some() || self.prop_writes.get(&node).is_some_and(|w| w.keys().any(|k| within(k, path)))
    }

    /// Put `element` (with the run's `writes` below it) under `parent` of node `node`: before
    /// the element at `before` when given, else after the last. An element that is one of the
    /// parent's one-of properties (a fill's `solid`) takes the place of the one there. Returns
    /// the path it is at, `None` when the parent can't be made.
    fn put(&mut self, node: usize, parent: &str, before: Option<&str>, element: XfaProp, writes: Vec<(String, super::PropWrite)>) -> Option<String> {
        if steps(parent).len() >= MAX_PATH {
            return None;
        }
        let tag = element.tag.clone();
        if schema(tag_of(parent)).is_some_and(|s| s.one_of.contains(&tag.as_str())) {
            // The type there now: the object's, or one only this run's writes made.
            let mut others: Vec<String> = template_children_tags(self, node, parent);
            others.extend(written_children_tags(self, node, parent));
            others.retain(|t| schema(tag_of(parent)).is_some_and(|s| s.one_of.contains(&t.as_str())));
            others.sort();
            others.dedup();
            for t in others {
                // A holder appended earlier goes back to standing on its own, as it now is.
                self.release(node, &join(parent, &t, 0))?;
            }
        }
        let list = ensure_children(self.own_props(node)?, parent)?;
        let pos = before
            .and_then(|b| b.rsplit_once('/').map_or(Some(b), |(up, s)| (up == parent).then_some(s)))
            .and_then(|s| s.rsplit_once('#'))
            .and_then(|(t, i)| {
                let i: usize = i.parse().ok()?;
                list.iter().enumerate().filter(|(_, p)| p.tag == t).nth(i).map(|(at, _)| at)
            })
            .unwrap_or(list.len());
        let index = list.iter().take(pos).filter(|p| p.tag == tag).count();
        if index >= MAX_MULTI {
            return None;
        }
        list.insert(pos, element);
        // What the run made of this class past the elements the object has (writes alone) keeps
        // its place after the new one.
        self.shift(node, parent, &tag, index, 1);
        let at = join(parent, &tag, index);
        if !writes.is_empty() {
            let all = self.prop_writes.entry(node).or_default();
            for (below, w) in writes {
                all.insert(format!("{at}{below}"), w);
            }
        }
        Some(at)
    }

    /// Take the element at `path` of node `node` out of its list, as `list.remove` does: a
    /// holder that was taken in goes back to being on its own, as it now is, with the holders
    /// appended into it; holders appended into an element of the object's own lose their place
    /// with it and read as they were made. `None`, with nothing changed, when the element can't
    /// be taken out (the object's elements can't be copied within [`MAX_COPIED`]).
    fn release(&mut self, node: usize, path: &str) -> Option<()> {
        // Found before the elements after it move up into its place.
        let holder = self.structure.moved.iter().find(|(_, (_, to, at))| *to == node && at == path).map(|(k, (root, _, _))| (*k, root.clone()));
        let inside: Vec<(usize, String)> = self
            .structure
            .moved
            .iter()
            .filter(|(k, (_, to, at))| *to == node && within(at, path) && holder.as_ref().is_none_or(|(hk, _)| hk != *k))
            .map(|(k, (_, _, at))| (*k, at.get(path.len()..).unwrap_or_default().to_string()))
            .collect();
        let (element, writes) = self.take(node, path)?;
        match holder {
            Some((k, root)) => {
                self.structure.moved.remove(&k);
                if let Some(hn) = self.nodes.get_mut(k) {
                    hn.props = std::sync::Arc::new(XfaProps { attrs: Vec::new(), elements: vec![element] });
                }
                if !writes.is_empty() {
                    let all = self.prop_writes.entry(k).or_default();
                    for (below, w) in writes {
                        all.insert(format!("{root}{below}"), w);
                    }
                }
                for (inner, rest) in inside {
                    if let Some(e) = self.structure.moved.get_mut(&inner) {
                        e.1 = k;
                        e.2 = format!("{root}{rest}");
                    }
                }
            }
            None => {
                for (inner, _) in inside {
                    self.structure.moved.remove(&inner);
                }
            }
        }
        Some(())
    }

    /// Move the element at `src` (node, path) under `parent` of node `node`, before `before`
    /// when given. A holder's reference follows it. `Err` with the reason when it can't move.
    fn move_element(&mut self, src: (usize, String), node: usize, parent: &str, before: Option<&str>) -> Result<String, &'static str> {
        let (from, path) = src;
        if path.is_empty() {
            return Err("the object is not a property");
        }
        if from == node && within(parent, &path) {
            return Err("an object can't be put inside itself");
        }
        // Whether the list can take it is known before anything moves, from the places as they
        // are now: the element and everything under it within [`MAX_PATH`] steps of the node,
        // the parent within [`MAX_MULTI`] occurrences, room for one more of the class (the
        // element itself counts once when it moves within its own list), and both objects' own
        // copies of their elements within the copy budget.
        let tag = tag_of(&path).to_string();
        let same_list = from == node && parent_of(&path) == parent;
        let have = template_children_tags(self, node, parent).iter().filter(|t| **t == tag).count();
        let fits = steps(parent).len().saturating_add(1).saturating_add(self.height(from, &path)) <= MAX_PATH
            && steps(parent).iter().all(|(_, i)| *i < MAX_MULTI)
            && have.saturating_sub(usize::from(same_list && template_prop_at(self, from, &path).is_some())) < MAX_MULTI;
        if !fits || self.own_props(node).is_none() || self.own_props(from).is_none() {
            return Err("the list can't take more");
        }
        // A sibling named as the place to insert before is found again after the move takes
        // the element out (its own occurrence may move up one, when the take moves anything).
        let shifts = from == node && self.occupies(from, &path);
        let before = before.map(|b| {
            if !shifts {
                return b.to_string();
            }
            let (up, step) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
            let (tag, i) = step.rsplit_once('#').unwrap_or((step, "0"));
            let i: usize = i.parse().unwrap_or(0);
            shifted(b, up, tag, i.saturating_add(1), -1).unwrap_or_else(|| b.to_string())
        });
        // The parent may sit after the element under the same grandparent: its path moves too.
        let parent = if shifts {
            let (up, step) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
            let (tag, i) = step.rsplit_once('#').unwrap_or((step, "0"));
            let i: usize = i.parse().unwrap_or(0);
            shifted(parent, up, tag, i.saturating_add(1), -1).unwrap_or_else(|| parent.to_string())
        } else {
            parent.to_string()
        };
        // References into the element (holders appended into it before) are set aside, so the
        // places the move shifts don't touch them, and follow it after.
        let inside: Vec<(usize, String)> = self
            .structure
            .moved
            .iter()
            .filter(|(_, (_, to, here))| *to == from && within(here, &path))
            .map(|(k, (_, _, here))| (*k, here.get(path.len()..).unwrap_or_default().to_string()))
            .collect();
        let (element, writes) = self.take(from, &path).ok_or("the object is not in the form")?;
        let up = parent_of(&path).to_string();
        let Some(at) = self.put(node, &parent, before.as_deref(), element.clone(), writes.clone()) else {
            // Not reached after the checks above; should it be, the element goes back under
            // the parent it was taken from rather than being lost.
            let _ = self.put(from, &up, None, element, writes);
            return Err("the list can't take more");
        };
        for (k, rest) in inside {
            if let Some(e) = self.structure.moved.get_mut(&k) {
                e.1 = node;
                e.2 = format!("{at}{rest}");
            }
        }
        // Only a holder's own element takes the holder's references along; an element under
        // it leaves the rest of the holder where it is.
        if self.structure.holders.contains(&from) && !path.contains('/') {
            self.structure.moved.insert(from, (path, node, at.clone()));
        }
        Ok(at)
    }

    /// How many levels the element at `path` of node `node` has under it: in the object's
    /// elements and in what the run wrote below it.
    fn height(&self, node: usize, path: &str) -> usize {
        fn below(p: &XfaProp, depth: usize) -> usize {
            if depth >= MAX_PATH {
                return depth;
            }
            p.children.iter().map(|c| below(c, depth + 1)).max().unwrap_or(depth)
        }
        let tree = template_prop_at(self, node, path).map_or(0, |p| below(p, 0));
        let own = steps(path).len();
        let written = self
            .prop_writes
            .get(&node)
            .map_or(0, |w| w.keys().filter(|k| within(k, path)).map(|k| steps(k).len().saturating_sub(own)).max().unwrap_or(0));
        tree.max(written)
    }

    /// A holder object outside the form for `element`: its index, `None` past the run's limits.
    fn holder(&mut self, element: XfaProp) -> Option<usize> {
        if self.structure.created >= MAX_CREATED || self.nodes.len() >= super::super::model::MAX_NODES {
            return None;
        }
        let bytes = element_bytes(&element, 0);
        self.copied = self.copied.checked_add(bytes).filter(|c| *c <= MAX_COPIED)?;
        self.structure.created = self.structure.created.saturating_add(1);
        let idx = self.nodes.len();
        self.structure.holders.insert(idx);
        self.nodes.push(super::super::host::HNode {
            name: "".into(),
            som: "".into(),
            // Outside the form: no SOM reaches it, no layout sees it.
            kind: XfaKind::Draw,
            value: String::new(),
            numeric: false,
            presence: "visible".into(),
            access: "open".into(),
            repeatable: false,
            occur_min: 0,
            occur_max: None,
            index: 0,
            parent: None,
            children: std::sync::Arc::from([]),
            gone: true,
            formatted: None,
            props: std::sync::Arc::new(XfaProps { attrs: Vec::new(), elements: vec![element] }),
            items: None,
        });
        Some(idx)
    }
}

/// The tags of the elements directly under `path` of node `node`.
fn template_children_tags(h: &XHost, node: usize, path: &str) -> Vec<String> {
    super::template_children(h, node, path).iter().map(|p| p.tag.clone()).collect()
}

/// The tags of the elements directly under `path` of node `node` that this run's writes made
/// (a write at or below `path/tag#i`), in no particular order.
fn written_children_tags(h: &XHost, node: usize, path: &str) -> Vec<String> {
    let Some(writes) = h.prop_writes.get(&node) else { return Vec::new() };
    writes
        .keys()
        .filter_map(|k| {
            let rest = if path.is_empty() { k.as_str() } else { k.strip_prefix(path)?.strip_prefix('/')? };
            let step = rest.split('/').next()?;
            step.rsplit_once('#').map(|(tag, _)| tag.to_string())
        })
        .collect()
}

/// `xfa.form.createNode(class[, name[, namespace]])`: a new property element of that class,
/// named `name` when one is given, outside the form until a list takes it.
pub(crate) fn create_node(_: &JsValue, args: &[JsValue], _: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let class = text_line(&arg(args, 0), ctx)?;
    let name = text_line(&arg(args, 1), ctx)?;
    if !is_property_class(&class) {
        return Err(general_error(ctx, &format!("createNode can't make a {} here", class.chars().take(MAX_CLASS).collect::<String>())));
    }
    let attrs = if name.is_empty() { Vec::new() } else { vec![("name".to_string(), name)] };
    let made = host(ctx)?.borrow_mut().holder(XfaProp { tag: class.clone(), attrs, text: None, children: Vec::new() });
    match made {
        Some(i) => prop_object(ctx, i, &join("", &class, 0)),
        None => Err(general_error(ctx, "the script made too many objects")),
    }
}

/// `clone(deep)` on a property: a copy outside the form, with what the template and this run
/// give it; its own elements too when `deep` is true.
pub(crate) fn clone_prop(_: &JsValue, args: &[JsValue], r: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let (node, path) = prop_ref(r, ctx)?;
    let deep = arg(args, 0).to_boolean();
    let tag = tag_of(&path).to_string();
    if tag.is_empty() {
        return Ok(JsValue::null());
    }
    let made = {
        let mut h = host(ctx)?.borrow_mut();
        let mut copied = super::Copied::new();
        copy_of_element(&h, node, &path, "", &mut copied, 0);
        // A property the template leaves out: what this run wrote to it and under it.
        if copied.is_empty()
            && let Some(writes) = h.prop_writes.get(&node)
        {
            let mut made: Vec<(&String, &super::PropWrite)> = writes.iter().filter(|(k, _)| within(k, &path)).collect();
            made.sort_by(|a, b| a.0.cmp(b.0));
            for (k, w) in made {
                let below = k.get(path.len()..).unwrap_or_default().trim_start_matches('/').to_string();
                copied.push((below, w.attrs.clone(), w.text.clone()));
            }
        }
        let mut root = XfaProps::default();
        let mut empty = true;
        for (below, attrs, text) in copied {
            if !deep && !below.is_empty() {
                continue;
            }
            let at = if below.is_empty() { join("", &tag, 0) } else { format!("{}/{below}", join("", &tag, 0)) };
            let (up, step) = at.rsplit_once('/').unwrap_or(("", at.as_str()));
            let (t, i) = step.rsplit_once('#').unwrap_or((step, "0"));
            let i: usize = i.parse().unwrap_or(0);
            let Some(list) = ensure_children(&mut root, up) else { continue };
            if i >= MAX_MULTI {
                continue;
            }
            while list.iter().filter(|p| p.tag == t).count() <= i {
                list.push(XfaProp { tag: t.to_string(), ..XfaProp::default() });
            }
            if let Some(p) = list.iter_mut().filter(|p| p.tag == t).nth(i) {
                p.attrs = attrs;
                p.text = text.map(|t| std::sync::Arc::from(t.as_str()));
            }
            empty = false;
        }
        // A property the template leaves out copies as one of its class with nothing set.
        let element = match (empty, root.elements.pop()) {
            (false, Some(e)) => e,
            _ => XfaProp { tag: tag.clone(), ..XfaProp::default() },
        };
        h.holder(element)
    };
    match made {
        Some(i) => prop_object(ctx, i, &join("", &tag, 0)),
        None => Err(general_error(ctx, "the script made too many objects")),
    }
}

/// The property a list method was handed: its node and path as they stand now. A form object
/// (a field, a subform) is not one: adding or taking those out changes the layout, which a
/// script run here doesn't do.
fn property_arg(v: &JsValue, ctx: &mut Context) -> JsResult<Option<(usize, String)>> {
    // A node's Proxy reads no property reference (and a property's reads one).
    let Some(o) = v.as_object() else { return Ok(None) };
    Ok(prop_ref(&o, ctx).ok())
}

fn put_into(args: &[JsValue], r: &JsObject, ctx: &mut Context, before: bool) -> JsResult<JsValue> {
    let (node, parent) = prop_ref(r, ctx)?;
    let Some(src) = property_arg(&arg(args, 0), ctx)? else {
        return Err(general_error(ctx, "the list takes property objects only"));
    };
    let at = if before {
        match property_arg(&arg(args, 1), ctx)? {
            // One the list has: a default it doesn't have yet is no place to insert before.
            Some((n, p)) if n == node && parent_of(&p) == parent && template_prop_at(&host(ctx)?.borrow(), n, &p).is_some() => Some(p),
            _ => return Err(general_error(ctx, "the object to insert before is not in this list")),
        }
    } else {
        None
    };
    let moved = host(ctx)?.borrow_mut().move_element(src, node, &parent, at.as_deref());
    match moved {
        Ok(_) => Ok(JsValue::undefined()),
        Err(why) => Err(general_error(ctx, why)),
    }
}

/// `list.append(node)`: the property goes after the list's last element (from wherever it was).
pub(crate) fn list_append(_: &JsValue, args: &[JsValue], r: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    put_into(args, r, ctx, false)
}

/// `list.insert(node, before)`: the property goes before `before`, which must be in the list.
pub(crate) fn list_insert(_: &JsValue, args: &[JsValue], r: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    put_into(args, r, ctx, true)
}

/// `list.remove(node)`: the property leaves the object, which then reads it as the template's
/// default; the script's reference stays usable outside the form.
pub(crate) fn list_remove(_: &JsValue, args: &[JsValue], r: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let (node, parent) = prop_ref(r, ctx)?;
    let Some((n, path)) = property_arg(&arg(args, 0), ctx)? else {
        return Err(general_error(ctx, "the list takes property objects only"));
    };
    if n != node || path.is_empty() || parent_of(&path) != parent {
        return Err(general_error(ctx, "the object is not in this list"));
    }
    let released = host(ctx)?.borrow_mut().release(node, &path);
    if released.is_none() {
        return Err(general_error(ctx, "the object's properties are too large to change"));
    }
    Ok(JsValue::undefined())
}

/// Give the list object `list` (a property's or a node's `nodes`) its `append`, `insert` and
/// `remove`, bound to the node and path whose elements it lists.
pub(crate) fn list_methods(ctx: &mut Context, list: &JsValue, node: usize, path: &str) -> JsResult<()> {
    let Some(o) = list.as_object() else { return Ok(()) };
    let r = super::prop_ref_object(ctx, node, path);
    let append = method(ctx, &r, list_append);
    let insert = method(ctx, &r, list_insert);
    let remove = method(ctx, &r, list_remove);
    o.set(js_string!("append"), append, false, ctx)?;
    o.set(js_string!("insert"), insert, false, ctx)?;
    o.set(js_string!("remove"), remove, false, ctx)?;
    Ok(())
}

/// The object's own attribute `name` as this run set it with `setAttribute`, for `getAttribute`.
pub(crate) fn node_attr(h: &XHost, node: usize, name: &str) -> Option<String> {
    h.prop_writes.get(&node)?.get("")?.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}

/// `setAttribute(value, name)` on an object itself: `presence` and `access` change it as the
/// member writes do (`this.presence = …`); any other attribute is kept for `getAttribute` in
/// this run.
pub(crate) fn set_node_attribute(ctx: &mut Context, node: usize, name: &str, value: String) -> JsResult<()> {
    if matches!(name, "presence" | "access") {
        let obj = node_object(ctx, node)?;
        if let Some(o) = obj.as_object() {
            o.set(JsString::from(name), super::s(&value), false, ctx)?;
        }
        return Ok(());
    }
    // The name and value are kept against the run's text budget, as a property's are. A new
    // `name` would rename the object, and its SOM expression with it, which isn't modelled: it
    // keeps its name.
    let mut h = host(ctx)?.borrow_mut();
    if !name.is_empty() && name != "name" && h.nodes.get(node).is_some() {
        h.store_prop(node, "", Some(name), value);
    }
    Ok(())
}

#[cfg(test)]
#[path = "props_structure_tests.rs"]
mod tests;
