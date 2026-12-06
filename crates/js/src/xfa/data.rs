//! The data document for scripts, and `assignNode`.
//!
//! The Data DOM (XFA 3.3 ch. 4, "Exchanging Data Between an External Application and a Basic
//! XFA Form": data values p. 137, data groups p. 142) is a tree of data groups and data values
//! under the `xfa:data` element. Scripts reach it as `xfa.datasets.data`, which here is the form's own tree first
//! (a field's value is its data value) and the data document past it: a name the form has no
//! object for, and a `resolveNode("xfa.datasets.data…")` the form can't answer, are looked up
//! in the data. The data is flattened from the snapshot the caller hands in
//! ([`super::XfaNode::data`]) the first time a script reaches it.
//!
//! `assignNode(expression [, value [, mode]])` (Adobe Designer Scripting Reference,
//! "assignNode", XFA 2.1) resolves `expression` from the node it is called on and sets the
//! value of the node found, making the node when it is missing. The mode says what happens
//! when the node is there already: 0 (the default) sets its value, 1 is an error, 2 leaves it,
//! and 3 makes a new node anyway. It returns the node. Every node made and every value set is
//! an [`XfaEffect::AssignData`], which the engine writes to the datasets packet, so it is
//! saved with the document.

use std::sync::Arc;

use super::host::{XHost, host};
use super::model::{MAX_DEPTH, MAX_NODES, XfaData, XfaEffect, clip_value, payload};
use super::props::general_error;
use super::{
    Attribute, Context, JsArray, JsObject, JsProxy, JsResult, JsString, JsValue, NativeFunction, ObjectInitializer, arg, error, function, js_string,
    s, text,
};

/// Most data nodes `assignNode` may make in one run, empty siblings before an index included.
pub(super) const MAX_MADE: usize = 10_000;

/// Largest index an `assignNode` expression may name (`item[n]`): the nodes before it are made
/// too, so it is bounded by what a run may make.
const MAX_INDEX: usize = MAX_MADE;

/// Most levels an `assignNode` or data `resolveNode` expression may name.
const MAX_LEVELS: usize = MAX_DEPTH;

/// Longest data node name an expression may give, in bytes.
const MAX_NAME: usize = 4_096;

/// Most bytes of names one `assignNode` may make: each node made, an empty sibling before an
/// index too, holds its name in the datasets the engine writes, which take no more than this
/// for one write.
const MAX_MADE_NAME_BYTES: usize = 4 << 20;

const DIDX: &str = "__xfaData";

/// One node of the flattened data document.
#[derive(Clone, Debug, Default)]
pub(crate) struct DNode {
    pub(crate) name: Arc<str>,
    pub(crate) value: String,
    /// A data group even with no children.
    pub(crate) group: bool,
    pub(crate) parent: Option<usize>,
    pub(crate) children: Vec<usize>,
}

/// `path` as one string, `a[0].b[2]`: the key effects on the same data node merge by.
pub(crate) fn path_text(path: &[(String, usize)]) -> String {
    let mut out = String::new();
    for (i, (name, at)) in path.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        out.push_str(name);
        out.push('[');
        out.push_str(&at.to_string());
        out.push(']');
    }
    out
}

/// Flatten the data snapshot into `h.data` the first time it is reached: the `xfa:data`
/// element at index 0 (an empty one when the form has no data), at most [`MAX_NODES`] nodes
/// and [`MAX_DEPTH`] levels; nodes past either are left out.
pub(crate) fn ensure(h: &mut XHost) {
    if !h.data.is_empty() {
        return;
    }
    let src = h.data_src.take();
    let root = DNode { name: "data".into(), group: true, ..Default::default() };
    h.data.push(root);
    let Some(src) = src else { return };
    if let Some(r) = h.data.get_mut(0) {
        r.value = src.value.clone();
    }
    // Depth-first, without recursion: (snapshot node, its flattened parent, depth).
    let mut stack: Vec<(&XfaData, usize, usize)> = src.children.iter().rev().map(|c| (c, 0usize, 1usize)).collect();
    while let Some((n, parent, depth)) = stack.pop() {
        if h.data.len() >= MAX_NODES {
            break;
        }
        let at = h.data.len();
        h.data.push(DNode { name: n.name.as_str().into(), value: n.value.clone(), group: n.group, parent: Some(parent), children: Vec::new() });
        if let Some(p) = h.data.get_mut(parent) {
            p.children.push(at);
        }
        if depth < MAX_DEPTH {
            stack.extend(n.children.iter().rev().map(|c| (c, at, depth + 1)));
        }
    }
}

/// The children of data node `parent` named `name`, in order.
fn named(h: &XHost, parent: usize, name: &str) -> Vec<usize> {
    h.data.get(parent).map(|p| p.children.iter().copied().filter(|&c| h.data.get(c).is_some_and(|n| &*n.name == name)).collect()).unwrap_or_default()
}

/// The path of data node `d` below the `xfa:data` element.
fn path_of(h: &XHost, d: usize) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut at = d;
    // A parent chain is at most as long as there are nodes.
    for _ in 0..h.data.len() {
        let Some(n) = h.data.get(at) else { break };
        let Some(p) = n.parent else { break };
        let index = named(h, p, &n.name).iter().position(|&c| c == at).unwrap_or(0);
        out.push((n.name.to_string(), index));
        at = p;
    }
    out.reverse();
    out
}

/// One level of an expression: a name and its index (`None`: `[*]`, every instance).
type Level = (String, Option<usize>);

/// The levels of a relative data expression (`vars.flag`, `item[3].label`), or why it can't be
/// one: an empty name, a name with characters SOM gives a meaning this doesn't model (`#`,
/// `$`, `!`, `\`, `..`, blanks), an index that isn't a number (or `*` where `star` is false),
/// too large an index, or too many levels.
fn parse(expr: &str, star: bool) -> Result<Vec<Level>, String> {
    let mut out = Vec::new();
    if expr.is_empty() {
        return Ok(out);
    }
    for part in expr.split('.') {
        if out.len() >= MAX_LEVELS {
            return Err(format!("the expression names more than {MAX_LEVELS} levels"));
        }
        // `.*`: every child, whatever its name (XFA 3.3 p. 100).
        if part == "*" && star {
            out.push(("*".to_string(), None));
            continue;
        }
        let (name, index) = match part.split_once('[') {
            Some((name, rest)) => {
                let inner = rest.strip_suffix(']').ok_or_else(|| format!("\"{}\" is not a SOM name", super::clip(part.to_string())))?;
                let inner = inner.trim();
                let index = if inner == "*" && star {
                    None
                } else {
                    let i = inner.parse::<usize>().map_err(|_| format!("\"{}\" is not an index", super::clip(inner.to_string())))?;
                    if i > MAX_INDEX {
                        return Err(format!("index {i} is past {MAX_INDEX}"));
                    }
                    Some(i)
                };
                (name, index)
            }
            None => (part, Some(0)),
        };
        if name.len() > MAX_NAME {
            return Err(format!("a data node name is longer than {MAX_NAME} bytes"));
        }
        if name.is_empty() || name.chars().any(|c| c.is_whitespace() || matches!(c, '#' | '$' | '!' | '\\' | '[' | ']' | '*' | '"' | '\'')) {
            return Err(format!("\"{}\" is not a data node name", super::clip(part.to_string())));
        }
        out.push((name.to_string(), index));
    }
    Ok(out)
}

/// `expr` past a prefix naming the `xfa:data` element (`xfa.datasets.data`, `$data`), or
/// `None` when it has none.
fn from_data_root(expr: &str) -> Option<&str> {
    for prefix in ["xfa.datasets.data", "xfa[0].datasets[0].data[0]", "$data"] {
        if let Some(rest) = expr.strip_prefix(prefix) {
            if rest.is_empty() {
                return Some(rest);
            }
            if let Some(rest) = rest.strip_prefix('.') {
                return Some(rest);
            }
        }
    }
    None
}

/// What `assignNode` does when the node is there already (its third argument).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// 0: set its value.
    Set,
    /// 1: an error.
    Fail,
    /// 2: nothing.
    Keep,
    /// 3: make another one anyway.
    Add,
}

/// Run `assignNode` from data node `base` along `levels`: the node it names, made with any
/// missing nodes above it (and empty same-named siblings before a named index) unless `mode`
/// says otherwise, holding `value`. Nothing changes unless every node it needs can be made
/// within [`MAX_MADE`] and [`MAX_LEVELS`] and its effect is kept.
///
/// This changes the data only: a field bound to the node takes the value when the engine
/// applies the effect, after the script, so the field's own `rawValue` reads the new value from
/// the next script on (data reads, `….vars.flag.value`, see it at once).
fn assign(h: &mut XHost, base: usize, levels: &[Level], value: String, mode: Mode) -> Result<usize, String> {
    if levels.is_empty() {
        return match mode {
            Mode::Add => Err("assignNode needs a name to make a new node".into()),
            Mode::Fail => Err("the node already exists".into()),
            Mode::Keep => Ok(base),
            Mode::Set => set_value(h, base, value).map(|()| base),
        };
    }
    // Plan first: the path of the node, how many nodes are missing, and where the existing
    // part ends.
    let mut at = Some(base);
    let mut path = path_of(h, base);
    let mut need = 0usize;
    let mut name_bytes = 0usize;
    for (i, (name, index)) in levels.iter().enumerate() {
        let index = index.unwrap_or(0);
        let is_last = i + 1 == levels.len();
        let have = at.map(|p| named(h, p, name)).unwrap_or_default();
        let index = if is_last && mode == Mode::Add { have.len() } else { index };
        let found = have.get(index).copied();
        if found.is_none() {
            // The engine writes a node made here as an element of the datasets packet.
            if !is_xml_name(name) {
                return Err(format!("\"{}\" is not an XML element name, so no data node of that name can be made", super::clip(name.clone())));
            }
            let missing = (index + 1).saturating_sub(have.len());
            need = need.saturating_add(missing);
            name_bytes = name_bytes.saturating_add(missing.saturating_mul(name.len()));
        }
        at = found;
        path.push((name.clone(), index));
    }
    // The snapshot the next script gets holds no deeper nodes than this.
    if path.len() > MAX_LEVELS {
        return Err(format!("the node would be more than {MAX_LEVELS} levels deep"));
    }
    if let Some(found) = at {
        return match mode {
            Mode::Fail => Err("the node already exists".into()),
            Mode::Keep => Ok(found),
            // `Add` always plans a new node, so it is never found.
            Mode::Set | Mode::Add => set_value(h, found, value).map(|()| found),
        };
    }
    if h.data_made.saturating_add(need) > MAX_MADE || h.data.len().saturating_add(need) > MAX_NODES {
        return Err(format!("a script may make at most {MAX_MADE} data nodes"));
    }
    if name_bytes > MAX_MADE_NAME_BYTES {
        return Err(format!("the nodes would hold more than {MAX_MADE_NAME_BYTES} bytes of names"));
    }
    let (value, _) = clip_value(value);
    let e = XfaEffect::AssignData { path: path.clone(), value: value.clone() };
    if !h.reserve(&e, payload(&e)) {
        return Err("the script changed too much; the rest of its changes are left out".into());
    }
    // Make the missing nodes, as the engine's data write will.
    let mut cur = base;
    for (name, index) in path.get(path.len().saturating_sub(levels.len())..).unwrap_or_default() {
        let have = named(h, cur, name);
        if let Some(&c) = have.get(*index) {
            cur = c;
            continue;
        }
        // One copy of the name for every node made at this level.
        let shared: Arc<str> = name.as_str().into();
        for _ in have.len()..=*index {
            let made = h.data.len();
            h.data.push(DNode { name: Arc::clone(&shared), parent: Some(cur), ..Default::default() });
            if let Some(p) = h.data.get_mut(cur) {
                p.children.push(made);
            }
            h.data_made = h.data_made.saturating_add(1);
        }
        cur = named(h, cur, name).get(*index).copied().unwrap_or(cur);
    }
    if let Some(n) = h.data.get_mut(cur) {
        n.value = value;
    }
    h.record(e);
    Ok(cur)
}

/// Whether `name` can name an element of the datasets packet: an XML name without a colon
/// (XML 1.0 fifth edition §2.3 `NameStartChar` then `NameChar`s; Namespaces in XML `NCName`),
/// so `1st`, `a<b`, `Q&A` and `a:b` are not.
fn is_xml_name(name: &str) -> bool {
    let start = |c: char| {
        matches!(c,
            'A'..='Z' | '_' | 'a'..='z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}'
            | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
            | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
    };
    let rest = |c: char| start(c) || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}');
    let mut chars = name.chars();
    chars.next().is_some_and(start) && chars.all(rest)
}

/// Give data node `d` the value `value`, recorded for the engine; unchanged when it holds it.
fn set_value(h: &mut XHost, d: usize, value: String) -> Result<(), String> {
    let (value, _) = clip_value(value);
    let Some(n) = h.data.get(d) else { return Ok(()) };
    if n.value == value {
        return Ok(());
    }
    // A data group holds other nodes, not a value (XFA 3.3 p. 142): writing text to it would
    // put its children at risk when the data is written.
    if n.group || !n.children.is_empty() || d == 0 {
        return if value.is_empty() { Ok(()) } else { Err(format!("{} is a data group, which holds no value", n.name)) };
    }
    let e = XfaEffect::AssignData { path: path_of(h, d), value: value.clone() };
    if !h.reserve(&e, payload(&e)) {
        return Err("the script changed too much; the rest of its changes are left out".into());
    }
    if let Some(n) = h.data.get_mut(d) {
        n.value = value;
    }
    h.record(e);
    Ok(())
}

/// The data nodes `levels` name from `from` (each level's index, or every instance for `[*]`;
/// `parent` goes up).
fn resolve(h: &XHost, from: usize, levels: &[Level]) -> Vec<usize> {
    let mut cur = vec![from];
    for (name, index) in levels {
        let mut next = Vec::new();
        for &c in &cur {
            if name == "parent" {
                next.extend(h.data.get(c).and_then(|n| n.parent));
                continue;
            }
            let have = if name == "*" { h.data.get(c).map(|n| n.children.clone()).unwrap_or_default() } else { named(h, c, name) };
            match index {
                Some(i) => next.extend(have.get(*i).copied()),
                None => next.extend(have),
            }
        }
        // Each node once: `*.parent.*` would otherwise multiply the list at every level.
        let mut seen = std::collections::HashSet::with_capacity(next.len());
        next.retain(|d| seen.insert(*d));
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur
}

/// The data node standing for form node `node`: the one reached from the `xfa:data` element by
/// the names and indexes of its SOM (`form1[0].vars[0]`), the data node of the same name being
/// what an object binds to by default ("direct matches", XFA 3.3 p. 181). The form's
/// own root (`xfa.form`, which `xfa.datasets.data` names here) stands for the `xfa:data`
/// element. `None` when that data node is missing.
pub(crate) fn data_of_form_node(h: &mut XHost, node: usize) -> Option<usize> {
    ensure(h);
    let levels = form_levels(h, node)?;
    resolve(h, 0, &levels).first().copied()
}

/// The levels of the data node form node `node` binds to: its SOM's, without the areas on the
/// way. An area is part of SOM expressions but not a data scope ("Nodes representing area
/// elements are also transparent to data binding", XFA 3.3 p. 194): what it holds binds under
/// the area's parent, as the engine's data paths have it.
fn form_levels(h: &XHost, node: usize) -> Option<Vec<Level>> {
    let som = h.nodes.get(node)?.som.to_string();
    // The SOMs of the areas above (and at) the node, to tell their segments.
    let mut areas = std::collections::HashSet::new();
    let mut at = Some(node);
    for _ in 0..h.nodes.len() {
        let Some(n) = at.and_then(|i| h.nodes.get(i)) else { break };
        if n.kind == super::XfaKind::Area {
            areas.insert(n.som.to_string());
        }
        at = n.parent;
    }
    let levels = parse(&som, false).ok()?;
    let mut out = Vec::with_capacity(levels.len());
    let mut prefix = String::new();
    for (part, level) in som.split('.').zip(levels) {
        if !prefix.is_empty() {
            prefix.push('.');
        }
        prefix.push_str(part);
        if !areas.contains(&prefix) {
            out.push(level);
        }
    }
    Some(out)
}

/// A data node's object: `name`, `value`, `isNull`, `className`, `somExpression`, `parent`,
/// `nodes`, `assignNode`, `resolveNode(s)` and children by name.
pub(crate) fn data_object(ctx: &mut Context, d: usize) -> JsResult<JsValue> {
    let target = ObjectInitializer::new(ctx).property(JsString::from(DIDX), JsValue::from(d as f64), Attribute::READONLY).build();
    let proxy = JsProxy::builder(target).get(data_get).set(data_set).has(data_has).build(ctx)?;
    Ok(proxy.into())
}

fn data_index(target: &JsValue, ctx: &mut Context) -> JsResult<usize> {
    let o = target.as_object().ok_or_else(|| error("not an XFA data node"))?;
    let n = o.get(JsString::from(DIDX), ctx)?.to_number(ctx)?;
    if !n.is_finite() || n < 0.0 {
        return Err(error("not an XFA data node"));
    }
    Ok(n as usize)
}

/// `name in node`: true for the names a read answers (see [`data_get`]), the node's own
/// properties and methods and the names of its children, so `"vars" in node` tests for an
/// optional child.
fn data_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let d = data_index(&arg(args, 0), ctx)?;
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(JsValue::from(false));
    }
    let key = text(&key, ctx)?;
    if matches!(
        key.as_str(),
        DIDX | "name"
            | "value"
            | "isNull"
            | "className"
            | "somExpression"
            | "parent"
            | "nodes"
            | "assignNode"
            | "resolveNode"
            | "resolveNodes"
            | "toString"
            | "valueOf"
    ) {
        return Ok(JsValue::from(true));
    }
    let h = host(ctx)?.borrow();
    let child = h.data.get(d).is_some_and(|n| n.children.iter().any(|&c| h.data.get(c).is_some_and(|k| *k.name == *key)));
    Ok(JsValue::from(child))
}

/// A method of data node `d`.
fn data_method(ctx: &mut Context, d: usize, f: fn(&JsValue, &[JsValue], &JsObject, &mut Context) -> JsResult<JsValue>) -> JsValue {
    let key = ObjectInitializer::new(ctx).property(JsString::from(DIDX), JsValue::from(d as f64), Attribute::READONLY).build();
    function(ctx, NativeFunction::from_copy_closure_with_captures(f, key)).into()
}

fn data_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let d = data_index(&arg(args, 0), ctx)?;
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(JsValue::undefined());
    }
    let key = text(&key, ctx)?;
    let (name, value, parent, group, children, child) = {
        let h = host(ctx)?.borrow();
        let Some(n) = h.data.get(d) else { return Ok(JsValue::undefined()) };
        // A child of the name comes first, as for form objects (XFA 3.3 p. 99).
        let child = n.children.iter().copied().find(|&c| h.data.get(c).is_some_and(|k| *k.name == *key));
        (n.name.to_string(), n.value.clone(), n.parent, n.group, n.children.clone(), child)
    };
    if let Some(c) = child
        && !matches!(key.as_str(), DIDX | "assignNode" | "resolveNode" | "resolveNodes" | "toString" | "valueOf")
    {
        return data_object(ctx, c);
    }
    Ok(match key.as_str() {
        DIDX => JsValue::from(d as f64),
        "name" => s(&name),
        "value" => s(&value),
        "isNull" => JsValue::from(value.is_empty() && children.is_empty()),
        "className" => s(if group || !children.is_empty() || d == 0 { "dataGroup" } else { "dataValue" }),
        "somExpression" => {
            let path = path_text(&path_of(&host(ctx)?.borrow(), d));
            s(&if path.is_empty() { "xfa[0].datasets[0].data[0]".to_string() } else { format!("xfa[0].datasets[0].data[0].{path}") })
        }
        "parent" => match parent {
            Some(p) => data_object(ctx, p)?,
            None => JsValue::null(),
        },
        "nodes" => data_list(ctx, &children)?,
        "assignNode" => data_method(ctx, d, data_assign),
        "resolveNode" => data_method(ctx, d, data_resolve_one),
        "resolveNodes" => data_method(ctx, d, data_resolve_many),
        "toString" | "valueOf" => {
            fn value_of(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
                let d = data_index(this, ctx)?;
                Ok(s(&host(ctx)?.borrow().data.get(d).map(|n| n.value.clone()).unwrap_or_default()))
            }
            function(ctx, NativeFunction::from_fn_ptr(value_of)).into()
        }
        _ => JsValue::undefined(),
    })
}

/// `node.value = v` on a data node: as `assignNode` would set it.
fn data_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let d = data_index(&arg(args, 0), ctx)?;
    let key = arg(args, 1);
    if key.as_symbol().is_some() || text(&key, ctx)? != "value" {
        return Ok(JsValue::from(true));
    }
    let v = arg(args, 2);
    let v = if v.is_null() || v.is_undefined() { String::new() } else { text(&v, ctx)? };
    let r = set_value(&mut host(ctx)?.borrow_mut(), d, v);
    r.map_err(|m| general_error(ctx, &m))?;
    Ok(JsValue::from(true))
}

/// The list `nodes` gives: `length`, `item(i)` and `namedItem(name)`.
fn data_list(ctx: &mut Context, items: &[usize]) -> JsResult<JsValue> {
    let arr: JsObject = JsArray::from_iter(items.iter().map(|i| JsValue::from(*i as f64)), ctx).into();
    fn item(_: &JsValue, args: &[JsValue], arr: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let i = arg(args, 0).to_number(ctx)?;
        if !i.is_finite() || i < 0.0 {
            return Ok(JsValue::null());
        }
        let v = JsArray::from_object(arr.clone())?.get(i as u64, ctx)?;
        if v.is_undefined() {
            return Ok(JsValue::null());
        }
        let d = v.to_number(ctx)? as usize;
        data_object(ctx, d)
    }
    fn named_item(_: &JsValue, args: &[JsValue], arr: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let name = text(&arg(args, 0), ctx)?;
        let list = JsArray::from_object(arr.clone())?;
        let len = list.length(ctx)?;
        for i in 0..len {
            let d = list.get(i, ctx)?.to_number(ctx)? as usize;
            if host(ctx)?.borrow().data.get(d).is_some_and(|n| *n.name == *name) {
                return data_object(ctx, d);
            }
        }
        Ok(JsValue::null())
    }
    let item_fn = function(ctx, NativeFunction::from_copy_closure_with_captures(item, arr.clone()));
    let named_fn = function(ctx, NativeFunction::from_copy_closure_with_captures(named_item, arr));
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("length"), JsValue::from(items.len() as f64), Attribute::READONLY)
        .property(js_string!("item"), item_fn, Attribute::all())
        .property(js_string!("namedItem"), named_fn, Attribute::all())
        .build()
        .into())
}

/// The arguments of `assignNode(expression [, value [, mode]])`: the expression's text, the
/// value (empty when left out or null) and the mode (0 when left out).
fn assign_args(args: &[JsValue], ctx: &mut Context) -> JsResult<(String, String, Mode)> {
    if args.is_empty() || arg(args, 0).is_undefined() {
        return Err(general_error(ctx, "assignNode needs an expression"));
    }
    let expr = text(&arg(args, 0), ctx)?;
    let v = arg(args, 1);
    let value = if v.is_null() || v.is_undefined() { String::new() } else { text(&v, ctx)? };
    let m = arg(args, 2);
    let mode = if m.is_undefined() { 0.0 } else { m.to_number(ctx)? };
    let mode = match mode {
        0.0 => Mode::Set,
        1.0 => Mode::Fail,
        2.0 => Mode::Keep,
        3.0 => Mode::Add,
        _ => return Err(general_error(ctx, "assignNode's third argument is 0, 1, 2 or 3")),
    };
    Ok((expr.trim().to_string(), value, mode))
}

/// `assignNode` from data node `base`: an expression naming the `xfa:data` element
/// (`xfa.datasets.data…`, `$data…`) starts there instead.
fn assign_from(ctx: &mut Context, base: usize, expr: &str, value: String, mode: Mode) -> JsResult<JsValue> {
    let (base, rel) = match from_data_root(expr) {
        Some(rest) => (0, rest),
        None => (base, expr),
    };
    let r = match parse(rel, false) {
        Ok(levels) => assign(&mut host(ctx)?.borrow_mut(), base, &levels, value, mode),
        Err(m) => Err(m),
    };
    match r {
        Ok(d) => data_object(ctx, d),
        Err(m) => Err(general_error(ctx, &m)),
    }
}

fn data_assign(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let d = data_index(&key.clone().into(), ctx)?;
    let (expr, value, mode) = assign_args(args, ctx)?;
    assign_from(ctx, d, &expr, value, mode)
}

/// `assignNode` on form node `node` (reached as `xfa.datasets.data.form1…`, which is the form
/// here): from the data node standing for it ([`data_of_form_node`]), made where missing.
pub(crate) fn form_assign(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let (node, _) = super::props::prop_ref(key, ctx)?;
    let (expr, value, mode) = assign_args(args, ctx)?;
    if from_data_root(&expr).is_some() {
        ensure(&mut host(ctx)?.borrow_mut());
        return assign_from(ctx, 0, &expr, value, mode);
    }
    let levels = {
        let mut h = host(ctx)?.borrow_mut();
        ensure(&mut h);
        form_levels(&h, node)
    };
    let Some(mut levels) = levels else { return Err(general_error(ctx, "the object has no data node")) };
    match parse(&expr, false) {
        Ok(more) if more.is_empty() && mode == Mode::Add => return Err(general_error(ctx, "assignNode needs a name to make a new node")),
        Ok(more) if levels.len().saturating_add(more.len()) <= MAX_LEVELS => levels.extend(more),
        Ok(_) => return Err(general_error(ctx, &format!("the expression names more than {MAX_LEVELS} levels"))),
        Err(m) => return Err(general_error(ctx, &m)),
    }
    let r = assign(&mut host(ctx)?.borrow_mut(), 0, &levels, value, mode);
    match r {
        Ok(d) => data_object(ctx, d),
        Err(m) => Err(general_error(ctx, &m)),
    }
}

/// `xfa.datasets.assignNode(expression, …)`: the expression names a node under the
/// `xfa:data` element (`data.form1.flag`, or `xfa.datasets.data.form1.flag`). The other
/// packets `xfa.datasets` may hold are not modelled: an expression into one is an error.
pub(crate) fn datasets_assign(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (expr, value, mode) = assign_args(args, ctx)?;
    let rest = from_data_root(&expr).or_else(|| if expr == "data" { Some("") } else { expr.strip_prefix("data.") });
    let Some(rest) = rest else {
        return Err(general_error(ctx, "only the data under xfa.datasets.data is modelled"));
    };
    let rest = rest.to_string();
    ensure(&mut host(ctx)?.borrow_mut());
    assign_from(ctx, 0, &rest, value, mode)
}

fn data_resolve(args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<Vec<usize>> {
    let d = data_index(&key.clone().into(), ctx)?;
    let expr = text(&arg(args, 0), ctx)?;
    let expr = expr.trim();
    let (from, rel) = match from_data_root(expr) {
        Some(rest) => (0, rest),
        None => (d, expr),
    };
    let levels = parse(rel, true).map_err(|m| general_error(ctx, &m))?;
    Ok(resolve(&host(ctx)?.borrow(), from, &levels))
}

fn data_resolve_one(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    match data_resolve(args, key, ctx)?.first() {
        Some(&d) => data_object(ctx, d),
        None => Ok(JsValue::null()),
    }
}

fn data_resolve_many(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let found = data_resolve(args, key, ctx)?;
    data_list(ctx, &found)
}

/// The data nodes a form-side `resolveNode(s)` expression names when the form has no object
/// for it: an expression naming the `xfa:data` element (`xfa.datasets.data.form1.vars.flag`).
/// Empty for any other expression, or a malformed one.
pub(crate) fn resolve_data(ctx: &mut Context, expr: &str) -> JsResult<Vec<usize>> {
    let Some(rest) = from_data_root(expr.trim()) else { return Ok(Vec::new()) };
    let Ok(levels) = parse(rest, true) else { return Ok(Vec::new()) };
    let mut h = host(ctx)?.borrow_mut();
    ensure(&mut h);
    Ok(resolve(&h, 0, &levels))
}

/// The data child named `name` of the data node standing for form node `node`, for a member
/// read the form has no object for (`xfa.datasets.data.form1.vars`).
pub(crate) fn data_child(ctx: &mut Context, node: usize, name: &str) -> JsResult<Option<usize>> {
    let mut h = host(ctx)?.borrow_mut();
    if h.data_src.is_none() && h.data.is_empty() {
        // No data and nothing made: nothing to find, and nothing to flatten.
        return Ok(None);
    }
    let Some(d) = data_of_form_node(&mut h, node) else { return Ok(None) };
    Ok(named(&h, d, name).first().copied())
}

/// A data list object (`resolveNodes`).
pub(crate) fn list(ctx: &mut Context, items: &[usize]) -> JsResult<JsValue> {
    data_list(ctx, items)
}

#[cfg(test)]
#[path = "data_tests.rs"]
mod tests;
