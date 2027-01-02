// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! What a `subformSet`'s `relation` makes of its members once the data is known (XFA 3.3
//! pp. 349-353). A `choice` set keeps one member: the one whose data comes first, none when the
//! data matches none, the first on a merge with no data. An `unordered` set puts the members the
//! data matches first, in the data's order, then the rest in template order.

use std::sync::Arc;

use crate::data::{DataNode, data_path};
use crate::model::{Choice, Node, SetRelation, SomIndices, Template};

/// Most data names kept for one member; it is matched by any of them.
const MAX_BIND_NAMES: usize = 256;
/// Deepest nesting followed.
const MAX_DEPTH: usize = 64;

/// The data names `node` binds by in its container's data scope: a named subform, subform set,
/// field or exclusion group by its name; an unnamed subform or set, or an area (never a data
/// scope), by what it holds. A draw binds nothing.
pub(crate) fn bind_names(node: &Node) -> Vec<String> {
    let mut out = Vec::new();
    collect(node, &mut out, 0);
    out
}

fn collect(node: &Node, out: &mut Vec<String>, depth: usize) {
    if depth > MAX_DEPTH || out.len() >= MAX_BIND_NAMES {
        return;
    }
    let children: &[Node] = match node {
        Node::Draw(_) => return,
        Node::Subform(s) if s.common.name.is_none() => &s.children,
        Node::Area(a) => &a.children,
        _ => {
            if let Some(name) = &node.common().name
                && !out.contains(name)
            {
                out.push(name.clone());
            }
            return;
        }
    };
    for k in children {
        collect(k, out, depth + 1);
    }
}

/// Mark each member of a `choice` set (its subforms and subform sets among `children`) with its
/// place among them and what each of them binds by.
pub(crate) fn mark_choice(children: &mut [Node]) {
    let binds: Vec<Vec<String>> = children.iter().filter(|k| matches!(k, Node::Subform(_))).map(bind_names).collect();
    let binds = Arc::new(binds);
    let mut index = 0;
    for k in children {
        if let Node::Subform(s) = k {
            s.choice = Some(Choice { index, binds: Arc::clone(&binds) });
            index += 1;
        }
    }
}

/// Whether `data` holds anything to merge: a merge with no data keeps a `choice` set's first
/// member and leaves an `unordered` set in template order.
pub(crate) fn merged(data: Option<&DataNode>) -> Option<&DataNode> {
    data.filter(|d| !d.children.is_empty())
}

/// Whether member `c` is the one its `choice` set keeps, the set's SOM path being `set_som`.
pub(crate) fn chosen(tpl: &Template, data: Option<&DataNode>, c: &Choice, set_som: &str) -> bool {
    let Some(d) = merged(data) else { return c.index == 0 };
    let Some(scope) = d.get(&data_path(tpl, set_som)) else { return false };
    // Walking the data in order, the first node a member binds picks that member.
    scope.children.iter().find_map(|n| c.binds.iter().position(|b| b.contains(&n.name))) == Some(c.index)
}

/// `tpl` with each `unordered` set's members in the order the data gives, or `None` when no set
/// is reordered. A set in a repeating subform, or repeating itself, keeps its template order:
/// one order can't follow the data of each of its instances.
pub(crate) fn order_unordered(tpl: &Template, data: Option<&DataNode>) -> Option<Template> {
    let d = merged(data)?;
    if !has_unordered(&tpl.root.children, 0) {
        return None;
    }
    let mut out = tpl.clone();
    let som = tpl.root.common.name.as_deref().map(|n| format!("{n}[0]")).unwrap_or_default();
    order_in(tpl, d, &mut out.root.children, &som, 0);
    Some(out)
}

fn has_unordered(children: &[Node], depth: usize) -> bool {
    depth <= MAX_DEPTH
        && children.iter().any(|k| match k {
            Node::Subform(s) => (s.set && s.relation == SetRelation::Unordered) || has_unordered(&s.children, depth + 1),
            Node::Area(a) => has_unordered(&a.children, depth + 1),
            _ => false,
        })
}

fn child_som(parent: &str, name: Option<&str>, index: usize) -> String {
    match name {
        Some(n) if parent.is_empty() => format!("{n}[{index}]"),
        Some(n) => format!("{parent}.{n}[{index}]"),
        None => parent.to_string(),
    }
}

/// Reorder the `unordered` sets among `children` (the children of the container at `som`) and
/// below them.
fn order_in(tpl: &Template, data: &DataNode, children: &mut [Node], som: &str, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let sibs = SomIndices::of(children);
    for (i, k) in children.iter_mut().enumerate() {
        match k {
            Node::Subform(s) if s.occur.max == Some(1) => {
                let som = child_som(som, s.common.name.as_deref(), sibs.at(i));
                if s.set && s.relation == SetRelation::Unordered {
                    reorder(tpl, data, &mut s.children, &som);
                }
                order_in(tpl, data, &mut s.children, &som, depth + 1);
            }
            Node::Area(a) => {
                let som = child_som(som, a.common.name.as_deref(), sibs.at(i));
                order_in(tpl, data, &mut a.children, &som, depth + 1);
            }
            _ => {}
        }
    }
}

/// Put the members of the `unordered` set at `som` (its subforms and sets among `children`) in
/// the order of the first data node each binds; the members the data doesn't match keep their
/// order after them, and what else the set holds keeps its place.
fn reorder(tpl: &Template, data: &DataNode, children: &mut Vec<Node>, som: &str) {
    let Some(scope) = data.get(&data_path(tpl, som)) else { return };
    let first = |k: &Node| {
        let names = bind_names(k);
        scope.children.iter().position(|n| names.contains(&n.name)).unwrap_or(usize::MAX)
    };
    let mut members = Vec::new();
    let mut others = Vec::new();
    let mut slots = Vec::new();
    for k in std::mem::take(children) {
        let member = matches!(k, Node::Subform(_));
        if member {
            members.push((first(&k), k));
        } else {
            others.push(k);
        }
        slots.push(member);
    }
    // Stable: members the data matches at the same place, and those it doesn't match, keep
    // their template order.
    members.sort_by_key(|(at, _)| *at);
    let mut members = members.into_iter().map(|(_, k)| k);
    let mut others = others.into_iter();
    *children = slots.into_iter().filter_map(|member| if member { members.next() } else { others.next() }).collect();
}
