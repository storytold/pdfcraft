//! The structure tree's parent tree (ISO 32000-1 §14.7.4.4) read as key → value, bounded.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::alt::tree_root;

/// Most nodes, `/Nums` pairs inspected and the deepest `/Kids` level a parent-tree index reads.
const MAX_TREE_NODES: usize = 1 << 16;
const MAX_TREE_PAIRS: usize = 1 << 20;
const MAX_TREE_DEPTH: usize = 32;

/// A number-tree node's readable `/Limits`.
fn limits(doc: &Document, node: &Dict) -> Option<(i64, i64)> {
    let mut held = None;
    let limits = node.get(b"Limits").map(|l| in_place(doc, l, &mut held)).and_then(Object::as_array)?;
    let bound = |i: usize| limits.get(i).and_then(|o| doc.resolve(o).as_int());
    Some((bound(0)?, bound(1)?))
}

/// `o`, followed if it is a reference (the result held in `slot`); a direct object is read in
/// place, not copied.
pub(crate) fn in_place<'a>(doc: &Document, o: &'a Object, slot: &'a mut Option<Arc<Object>>) -> &'a Object {
    if o.as_ref().is_none() {
        return o;
    }
    slot.insert(doc.resolve(o))
}

/// A parent-tree node waiting to be read, located without copying it: from `base` (a `/Kids` array
/// when `in_array`, else a node) down direct `/Kids` arrays by `prefix` then `index`.
struct Pending {
    base: Arc<Object>,
    in_array: bool,
    prefix: Rc<[usize]>,
    index: Option<usize>,
    depth: usize,
    lo: i64,
    hi: i64,
}

impl Pending {
    /// The node as stored: a dictionary or a reference to one.
    fn locate(&self) -> Option<&Object> {
        let mut o = &*self.base;
        for (n, &i) in self.prefix.iter().chain(self.index.iter()).enumerate() {
            let kids = if n == 0 && self.in_array { o.as_array() } else { o.as_dict()?.get(b"Kids")?.as_array() };
            o = kids?.get(i)?;
        }
        Some(o)
    }

    /// The path from `base` to this node, for its kids to extend.
    fn path(&self) -> Rc<[usize]> {
        match self.index {
            Some(i) => self.prefix.iter().copied().chain([i]).collect(),
            None => self.prefix.clone(),
        }
    }
}

/// The structure tree's `/ParentTree` number tree (ISO 32000-1 §7.9.7, §14.7.4.4) as key → value,
/// read once per check. An entry counts only where its node's `/Limits`, and those of every node
/// above it, admit its key; a node without readable limits admits every key, and the first of
/// duplicate keys wins. A node met again by reference is read only where its limits first admit
/// it. Nodes wait as places in the tree, not copies. Nodes, pairs or levels past the bounds are
/// left out, so their keys find nothing.
pub(crate) fn parent_tree(doc: &Document) -> HashMap<i64, Object> {
    let mut out = HashMap::new();
    let Some(root) = tree_root(doc).and_then(|t| t.get(b"ParentTree").cloned()) else { return out };
    let root = Pending { base: Arc::new(root), in_array: false, prefix: Rc::from([]), index: None, depth: 0, lo: i64::MIN, hi: i64::MAX };
    let (mut stack, mut seen) = (vec![root], HashSet::new());
    let (mut nodes, mut pairs) = (0usize, 0usize);
    while let Some(p) = stack.pop() {
        nodes = nodes.saturating_add(1);
        if nodes > MAX_TREE_NODES {
            break;
        }
        let r = p.locate().and_then(Object::as_ref);
        let node = match r {
            Some(r) if seen.contains(&r) => continue,
            Some(r) => Pending { base: doc.resolve(&Object::Ref(r)), in_array: false, prefix: Rc::from([]), index: None, ..p },
            None => p,
        };
        let Some(d) = node.locate().and_then(Object::as_dict) else { continue };
        let (lo, hi) = match limits(doc, d) {
            Some((a, b)) => (node.lo.max(a), node.hi.min(b)),
            None => (node.lo, node.hi),
        };
        if lo > hi || r.is_some_and(|r| !seen.insert(r)) {
            continue;
        }
        let mut held = None;
        if let Some(nums) = d.get(b"Nums").map(|n| in_place(doc, n, &mut held)).and_then(Object::as_array) {
            for [k, v] in nums.as_chunks::<2>().0 {
                pairs = pairs.saturating_add(1);
                if pairs > MAX_TREE_PAIRS {
                    return out;
                }
                if let Some(k) = doc.resolve(k).as_int()
                    && lo <= k
                    && k <= hi
                {
                    out.entry(k).or_insert_with(|| v.clone());
                }
            }
        }
        if node.depth < MAX_TREE_DEPTH {
            let room = MAX_TREE_NODES.saturating_sub(nodes).saturating_sub(stack.len());
            let kids = queue_kids(doc, &node, d, &seen, room, (lo, hi));
            stack.extend(kids.into_iter().rev());
        }
    }
    out
}

/// Up to `room` of node `d`'s `/Kids` not yet read, as places to read them from, in order.
fn queue_kids(doc: &Document, node: &Pending, d: &Dict, seen: &HashSet<ObjRef>, room: usize, (lo, hi): (i64, i64)) -> Vec<Pending> {
    let Some(kids) = d.get(b"Kids") else { return Vec::new() };
    let indirect = kids.as_ref().is_some();
    let (base, in_array, prefix) = if indirect { (doc.resolve(kids), true, Rc::from([])) } else { (node.base.clone(), node.in_array, node.path()) };
    let Some(list) = (if indirect { base.as_array() } else { kids.as_array() }) else { return Vec::new() };
    let fresh = list.iter().enumerate().filter(|(_, k)| k.as_ref().is_none_or(|r| !seen.contains(&r)));
    let depth = node.depth.saturating_add(1);
    fresh.take(room).map(|(i, _)| Pending { base: base.clone(), in_array, prefix: prefix.clone(), index: Some(i), depth, lo, hi }).collect()
}
