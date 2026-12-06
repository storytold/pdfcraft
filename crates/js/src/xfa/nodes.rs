use super::globals::{recalculate, relayout};
use super::host::{HNode, XHost, host};
use super::instances::{instance_manager, list_object};
use super::model::{MAX_DEPTH, XfaEffect};
use super::props;
use super::{
    Attribute, Context, JsObject, JsProxy, JsResult, JsString, JsValue, NativeFunction, ObjectInitializer, arg, as_number, clip, error, function,
    js_string, s, text,
};

// ── node objects ────────────────────────────────────────────────────────────────────────────

const IDX: &str = "__xfaNode";

pub(super) fn node_index(target: &JsValue, ctx: &mut Context) -> JsResult<usize> {
    let o = target.as_object().ok_or_else(|| error("not an XFA node"))?;
    let v = o.get(JsString::from(IDX), ctx)?;
    let n = v.to_number(ctx)?;
    if !n.is_finite() || n < 0.0 {
        return Err(error("not an XFA node"));
    }
    Ok(n as usize)
}

/// A Proxy standing for node `idx`.
pub(super) fn node_object(ctx: &mut Context, idx: usize) -> JsResult<JsValue> {
    let target = ObjectInitializer::new(ctx).property(JsString::from(IDX), JsValue::from(idx as f64), Attribute::READONLY).build();
    let proxy = JsProxy::builder(target).get(node_get).set(node_set).has(node_has).build(ctx)?;
    Ok(proxy.into())
}

/// An object that takes any property read or write without complaint (`this.border.fill…`,
/// `this.fillColor = …`): what a script sets there changes nothing here.
pub(super) fn sink(ctx: &mut Context) -> JsResult<JsValue> {
    let target = ObjectInitializer::new(ctx).build();
    let proxy = JsProxy::builder(target).get(sink_get).set(sink_set).build(ctx)?;
    Ok(proxy.into())
}

fn sink_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(JsValue::undefined());
    }
    match text(&key, ctx)?.as_str() {
        "value" | "toString" | "valueOf" => Ok(s("")),
        _ => sink(ctx),
    }
}

fn sink_set(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(true))
}

fn node_has(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(true))
}

fn value_js(h: &HNode) -> JsValue {
    if h.value.is_empty() {
        return JsValue::null();
    }
    if h.numeric
        && let Some(n) = as_number(&h.value)
    {
        return JsValue::from(n);
    }
    s(&h.value)
}

/// `(idx, name)` of the child of `parent` named `name`, first instance.
pub(crate) fn child_named(h: &XHost, parent: usize, name: &str) -> Option<usize> {
    let p = h.nodes.get(parent)?;
    p.children.iter().copied().find(|&c| h.nodes.get(c).is_some_and(|n| !n.gone && &*n.name == name))
}

/// Every live instance named `name` under `parent`, in order.
pub(crate) fn instances(h: &XHost, parent: usize, name: &str) -> Vec<usize> {
    h.nodes
        .get(parent)
        .map(|p| p.children.iter().copied().filter(|&c| h.nodes.get(c).is_some_and(|n| !n.gone && &*n.name == name)).collect())
        .unwrap_or_default()
}

/// Split a SOM string at periods that separate steps. Keep `\.` in a segment's spelling
/// until it is matched against a node's name, so joining segments preserves the expression.
/// The node-name reader also stops at the start of an index.
pub(super) fn som_segments(expr: &str, split_indexes: bool) -> impl Iterator<Item = &str> {
    let mut backslash = false;
    expr.split(move |c| {
        let separator = (split_indexes && c == '[') || (c == '.' && !backslash);
        backslash = c == '\\';
        separator
    })
}

/// Resolve a SOM expression from node `from`: `$`, `$form`, `$record`, `$host`, `xfa.form…`,
/// `parent`, `..name` (descendant search), `name[n]`, `name[*]`, `_name`.
pub(crate) fn resolve_som(h: &XHost, from: usize, expr: &str) -> Vec<usize> {
    let expr = expr.trim();
    if expr.is_empty() {
        return vec![from];
    }
    let root = 0usize;
    let mut cur: Vec<usize> = vec![from];
    let mut rest = expr;
    let starts =
        [("$form", root), ("xfa.form", root), ("$record", root), ("xfa.datasets.data", root), ("xfa.record", root), ("$", from), ("this", from)];
    for (prefix, at) in starts {
        if let Some(r) = rest.strip_prefix(prefix)
            && (r.is_empty() || r.starts_with('.') || r.starts_with('['))
        {
            cur = vec![at];
            rest = r;
            break;
        }
    }
    let mut depth = 0;
    while !rest.is_empty() && depth < MAX_DEPTH {
        depth += 1;
        let descend = rest.starts_with("..");
        rest = rest.trim_start_matches('.');
        let end = som_segments(rest, true).next().map_or(rest.len(), str::len);
        let (name, after) = rest.split_at(end);
        let name = name.trim();
        let unescaped;
        let name = if name.contains(r"\.") {
            unescaped = name.replace(r"\.", ".");
            unescaped.as_str()
        } else {
            name
        };
        let (index, after) = match after.strip_prefix('[') {
            Some(a) => {
                let close = a.find(']').unwrap_or(a.len());
                let idx = a.get(..close).map(str::trim).unwrap_or("");
                (Some(idx.to_string()), a.get(close + 1..).unwrap_or(""))
            }
            None => (None, after),
        };
        rest = after;
        let mut next = Vec::new();
        for &c in &cur {
            match name {
                "" => {}
                "parent" => {
                    if let Some(p) = h.nodes.get(c).and_then(|n| n.parent) {
                        next.push(p);
                    }
                }
                _ => {
                    let mut found: Vec<usize> = if descend { descendant_instances(h, c, name, 0) } else { instances(h, c, name) };
                    // A relative name a node has no child for is looked for among its siblings
                    // and in each enclosing container, nearest first (so a field's script can
                    // say `resolveNode("otherField")`).
                    if found.is_empty() && depth == 1 && !descend {
                        let mut at = h.nodes.get(c).and_then(|n| n.parent);
                        let mut guard = 0;
                        while let Some(p) = at
                            && guard < MAX_DEPTH
                        {
                            found = instances(h, p, name);
                            if !found.is_empty() {
                                break;
                            }
                            at = h.nodes.get(p).and_then(|n| n.parent);
                            guard += 1;
                        }
                    }
                    match index.as_deref() {
                        Some("*") => next.extend(found),
                        Some(i) => {
                            if let Some(k) = i.parse::<usize>().ok().and_then(|i| found.get(i)) {
                                next.push(*k);
                            }
                        }
                        None => next.extend(found.first()),
                    }
                }
            }
        }
        // Each node once: `row[*].parent.row[*]` would otherwise multiply the list by the
        // number of rows at every step.
        let mut seen = std::collections::HashSet::with_capacity(next.len());
        next.retain(|i| seen.insert(*i));
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur
}

/// The sibling instances of the first matching live descendant, in document order.
fn descendant_instances(h: &XHost, from: usize, name: &str, depth: usize) -> Vec<usize> {
    if depth > MAX_DEPTH {
        return Vec::new();
    }
    let Some(parent) = h.nodes.get(from) else { return Vec::new() };
    for &child in parent.children.iter() {
        if let Some(node) = h.nodes.get(child)
            && !node.gone
        {
            if &*node.name == name {
                return instances(h, from, name);
            }
            let found = descendant_instances(h, child, name, depth + 1);
            if !found.is_empty() {
                return found;
            }
        }
    }
    Vec::new()
}

/// The live descendants of node `from` named `name` (`from..name` in a SOM path), in document
/// order, to [`MAX_DEPTH`].
pub(crate) fn descendants_named(h: &XHost, from: usize, name: &str, depth: usize) -> Vec<usize> {
    let mut out = Vec::new();
    if depth > MAX_DEPTH {
        return out;
    }
    let Some(n) = h.nodes.get(from) else { return out };
    for &c in n.children.iter() {
        if let Some(k) = h.nodes.get(c)
            && !k.gone
        {
            if &*k.name == name {
                out.push(c);
            } else {
                out.extend(descendants_named(h, c, name, depth + 1));
            }
        }
    }
    out
}

/// A property read on a form node's Proxy: its value (and `formattedValue` as its picture shows
/// it), attributes, relatives, methods, instance managers and children by name.
fn node_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let idx = node_index(&arg(args, 0), ctx)?;
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(JsValue::undefined());
    }
    let key = text(&key, ctx)?;
    let snapshot = {
        let h = host(ctx)?.borrow();
        let Some(n) = h.nodes.get(idx) else { return Ok(JsValue::undefined()) };
        (n.name.clone(), n.som.clone(), n.kind, n.value.clone(), n.presence.clone(), n.access.clone(), n.index, n.parent, n.children.clone())
    };
    let (name, som, kind, value, presence, access, index, parent, children) = snapshot;
    // A child named like one of the members read from the properties comes first, as for the
    // properties themselves (XFA 3.3 p. 99).
    let shadowing = if props::NODE_MEMBERS.contains(&key.as_str()) { child_named(&host(ctx)?.borrow(), idx, &key) } else { None };
    if let Some(c) = shadowing {
        return node_object(ctx, c);
    }
    // A script object the subform declares comes first too, as a named child does (`form1.value` when it declares `value`).
    if key != IDX && !host(ctx)?.borrow().objects.is_empty() {
        let declared = super::objects::child_object(ctx, idx, &key)?;
        if !declared.is_undefined() {
            return Ok(declared);
        }
    }
    // `subform.variables.calcs`, unless a child of that name comes first
    if key == "variables" && kind == super::model::XfaKind::Subform && child_named(&host(ctx)?.borrow(), idx, &key).is_none() {
        return variables_object(ctx, idx);
    }
    Ok(match key.as_str() {
        IDX => JsValue::from(idx as f64),
        "rawValue" | "value" => host(ctx)?.borrow().nodes.get(idx).map_or(JsValue::null(), value_js),
        "formattedValue" => s(&host(ctx)?.borrow().nodes.get(idx).and_then(|n| n.formatted.as_deref().map(str::to_string)).unwrap_or(value)),
        "name" => s(&name),
        "somExpression" => s(&som),
        "className" => s(kind.class_name()),
        "index" | "instanceIndex" => JsValue::from(index as f64),
        "presence" => s(&presence),
        "access" => s(&access),
        "isNull" => JsValue::from(value.is_empty()),
        "mandatory" => s(&props::node_mandatory(&host(ctx)?.borrow(), idx)),
        "fillColor" | "fontColor" | "borderColor" => {
            let path = props::shorthand_color(&key).unwrap_or_default();
            s(&props::node_color(&host(ctx)?.borrow(), idx, path))
        }
        "validationMessage" | "formatMessage" | "mandatoryMessage" => {
            let test = props::message_test(&key).unwrap_or_default();
            s(&props::node_message(&host(ctx)?.borrow(), idx, test))
        }
        "parent" => match parent {
            Some(p) => node_object(ctx, p)?,
            None => JsValue::null(),
        },
        "nodes" => {
            let live: Vec<usize> = {
                let h = host(ctx)?.borrow();
                children.iter().copied().filter(|&c| h.nodes.get(c).is_some_and(|n| !n.gone)).collect()
            };
            list_object(ctx, &live)?
        }
        "all" => {
            let live = match parent {
                Some(p) => instances(&host(ctx)?.borrow(), p, &name),
                None => vec![idx],
            };
            list_object(ctx, &live)?
        }
        "instanceManager" => match parent {
            Some(p) => instance_manager(ctx, p, &name)?,
            None => JsValue::undefined(),
        },
        "resolveNode" => resolver(ctx, idx, false)?,
        "resolveNodes" => resolver(ctx, idx, true)?,
        "recalculate" => function(ctx, NativeFunction::from_fn_ptr(recalculate)).into(),
        "remerge" => function(ctx, NativeFunction::from_fn_ptr(relayout)).into(),
        "getAttribute" => node_method(ctx, idx, props::get_attribute),
        "getElement" => node_method(ctx, idx, props::get_element),
        "isPropertySpecified" => node_method(ctx, idx, props::is_property_specified),
        "setAttribute" | "execEvent" | "execInitialize" | "execCalculate" | "execValidate" | "setElement" | "loadXML" | "saveXML" | "clone" => {
            function(ctx, NativeFunction::from_fn_ptr(noop)).into()
        }
        "toString" | "valueOf" | "toJSON" => function(ctx, NativeFunction::from_fn_ptr(node_to_string)).into(),
        "length" => JsValue::undefined(),
        other => {
            if let Some(child) = other.strip_prefix('_') {
                let exists = child_named(&host(ctx)?.borrow(), idx, child).is_some();
                return if exists { instance_manager(ctx, idx, child) } else { Ok(JsValue::undefined()) };
            }
            // `#border`: the property, whatever the children are called.
            if let Some(prop) = other.strip_prefix('#').filter(|p| props::NODE_PROPS.contains(p)) {
                return props::prop_object(ctx, idx, &props::node_prop_path(prop));
            }
            let found = child_named(&host(ctx)?.borrow(), idx, other);
            match found {
                Some(c) => node_object(ctx, c)?,
                // A child of the name comes first, for every name below: "XFA SOM resolves the
                // name clash in favor of the explicit naming" (XFA 3.3 p. 99).
                // Property objects (p. 78): read with the spec's defaults, written for this run
                // only.
                None if props::NODE_PROPS.contains(&other) => props::prop_object(ctx, idx, &props::node_prop_path(other))?,
                // Members not modelled yet take any read or write without complaint.
                // a script object the subform declares (`form1.calcs.sumFields()`, XFA 3.3 chapter 3), before a member the host
                // only stands in for (an object called `layout`)
                None => match super::objects::child_object(ctx, idx, other)? {
                    v if !v.is_undefined() => v,
                    _ if SINK_MEMBERS.contains(&other) => sink(ctx)?,
                    _ => JsValue::undefined(),
                },
            }
        }
    })
}

fn node_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let idx = node_index(&arg(args, 0), ctx)?;
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(JsValue::from(true));
    }
    let key = text(&key, ctx)?;
    let value = arg(args, 2);
    let value = if value.is_null() || value.is_undefined() { String::new() } else { text(&value, ctx)? };
    let mut h = host(ctx)?.borrow_mut();
    let Some(n) = h.nodes.get(idx) else { return Ok(JsValue::from(true)) };
    let som = n.som.to_string();
    match key.as_str() {
        "rawValue" | "value" | "formattedValue" => {
            // Not a field: the property doesn't exist, as in Acrobat, and nothing is recorded.
            h.set_value(idx, value);
        }
        "presence" => {
            let p = match value.as_str() {
                "hidden" | "invisible" | "inactive" | "visible" => value.clone(),
                _ => return Ok(JsValue::from(true)),
            };
            h.set_state(idx, XfaEffect::SetPresence { som, presence: p });
        }
        "access" => {
            let a = match value.as_str() {
                "open" | "readOnly" | "protected" | "nonInteractive" => value.clone(),
                _ => return Ok(JsValue::from(true)),
            };
            h.set_state(idx, XfaEffect::SetAccess { som, access: a });
        }
        // A child of the same name is what a read of the member gives (see `node_get`), so a
        // write names that child too, and doesn't reach the property; writes to a child by name
        // are not modelled, as for every other child name.
        k if props::NODE_MEMBERS.contains(&k) && child_named(&h, idx, k).is_some() => {}
        "mandatory" | "validationMessage" | "formatMessage" | "mandatoryMessage" => h.set_validation(idx, &key, clip(value)),
        "fillColor" | "fontColor" | "borderColor" => h.set_color(idx, &key, clip(value)),
        _ => {}
    }
    Ok(JsValue::from(true))
}

fn node_to_string(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let idx = node_index(this, ctx)?;
    Ok(s(&host(ctx)?.borrow().nodes.get(idx).map(|n| n.value.clone()).unwrap_or_default()))
}

/// Node members not modelled yet: a read gives an object that takes any read or write
/// ([`sink`]) unless a child has the name.
const SINK_MEMBERS: &[&str] = &[
    "h",
    "w",
    "x",
    "y",
    "minH",
    "maxH",
    "minW",
    "maxW",
    "layout",
    "model",
    "oneOfChild",
    "locale",
    "relevant",
    "colSpan",
    "dataNode",
    "defaultValue",
    "editValue",
    "selectedIndex",
    "event",
    "traversal",
];

/// The node method `f` bound to node `idx`.
fn node_method(ctx: &mut Context, idx: usize, f: fn(&JsValue, &[JsValue], &JsObject, &mut Context) -> JsResult<JsValue>) -> JsValue {
    let r = props::node_ref(ctx, idx);
    function(ctx, NativeFunction::from_copy_closure_with_captures(f, r)).into()
}

pub(super) fn noop(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

/// `resolveNode(som)` / `resolveNodes(som)` bound to node `from`.
pub(super) fn resolver(ctx: &mut Context, from: usize, many: bool) -> JsResult<JsValue> {
    let key = ObjectInitializer::new(ctx)
        .property(js_string!("from"), JsValue::from(from as f64), Attribute::READONLY)
        .property(js_string!("many"), JsValue::from(many), Attribute::READONLY)
        .build();
    fn resolve(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
        let from = key.get(js_string!("from"), ctx)?.to_number(ctx)? as usize;
        let many = key.get(js_string!("many"), ctx)?.to_boolean();
        let expr = text(&arg(args, 0), ctx)?;
        let found = resolve_som(&host(ctx)?.borrow(), from, &expr);
        // An expression that runs into an object's properties (`ui.#textEdit`, `border.edge[1]`),
        // for some of the objects it names at least: a child named as the property comes first
        // for each object on its own, in place ((child, "")).
        // a path through a subform's variables names a script object, unless a real child is named `variables`
        let real_variables = through_variables(&expr) && names_a_variables_child(&host(ctx)?.borrow(), from, &expr);
        if !many && found.is_empty() && through_variables(&expr) && !real_variables {
            return object_by_som(ctx, from, &expr);
        }
        let props = props::resolve_into_props(&host(ctx)?.borrow(), from, &expr);
        if let Some((node, path)) = props.first().cloned() {
            {
                // Edges and corners reached past those a border lists come into being.
                let mut h = host(ctx)?.borrow_mut();
                let reached = if many { props.as_slice() } else { props.get(..1).unwrap_or_default() };
                reached.iter().filter(|(_, p)| !p.is_empty()).for_each(|(n, p)| h.instantiate(*n, p));
            }
            return match (many, path.is_empty()) {
                (true, _) => props::list_object(ctx, props),
                (false, true) => node_object(ctx, node),
                (false, false) => props::prop_object(ctx, node, &path),
            };
        }
        if many {
            return list_object(ctx, &found);
        }
        match found.first() {
            Some(i) => node_object(ctx, *i),
            // through a real `variables` child the path stays among nodes
            None if real_variables => Ok(JsValue::null()),
            None => object_by_som(ctx, from, &expr),
        }
    }
    Ok(function(ctx, NativeFunction::from_copy_closure_with_captures(resolve, key)).into())
}

/// `resolveNode("form1.calcs")` or `resolveNode("calcs")` naming a script object rather than a node: the object, or `null`.
fn object_by_som(ctx: &mut Context, from: usize, expr: &str) -> JsResult<JsValue> {
    let (parent, name) = match expr.rsplit_once('.') {
        Some((p, n)) => (Some(p), n),
        None => (None, expr),
    };
    // `form1.#variables[0].calcs`, `form1.variables.calcs`: the step names where a subform keeps its objects, not a node
    let (parent, through) = match parent {
        Some(p) if is_variables_step(p) => (None, true),
        Some(p) => match p.rsplit_once('.') {
            Some((before, last)) if is_variables_step(last) => (Some(before), true),
            _ => (Some(p), false),
        },
        None => (None, false),
    };
    let node = |ctx: &mut Context| -> JsResult<Option<usize>> {
        Ok(match parent {
            Some(p) => resolve_som(&host(ctx)?.borrow(), from, p).first().copied(),
            None => Some(from),
        })
    };
    // `form1.#variables[0]` itself
    if is_variables_step(name) {
        return match node(ctx)? {
            Some(i) => variables_object(ctx, i),
            None => Ok(JsValue::null()),
        };
    }
    let name = name.split('[').next().unwrap_or(name);
    let found = match (parent, through) {
        (None, false) => super::objects::scoped_object(ctx, from, name)?,
        _ => match node(ctx)? {
            Some(i) => super::objects::child_object(ctx, i, name)?,
            None => JsValue::undefined(),
        },
    };
    Ok(if found.is_undefined() { JsValue::null() } else { found })
}

/// A SOM step naming where a subform keeps its script objects: `#variables[0]` or `variables`.
fn is_variables_step(step: &str) -> bool {
    step == "variables" || step.split('[').next() == Some("#variables")
}

/// Whether the `variables` step of `expr` is a real child of that name (`form1.page1.variables.border`), not the subform's
/// script variables.
fn names_a_variables_child(h: &XHost, from: usize, expr: &str) -> bool {
    let steps: Vec<&str> = expr.split('.').collect();
    steps.iter().position(|s| is_variables_step(s)).is_some_and(|i| !resolve_som(h, from, &steps[..=i].join(".")).is_empty())
}

/// Whether a SOM expression goes through a subform's variables (`form1.#variables[0].calcs`).
fn through_variables(expr: &str) -> bool {
    expr.split('.').any(is_variables_step)
}

/// `subform.variables` (or `resolveNode("subform.#variables[0]")`): an object whose members are the script objects the subform at
/// `idx` declares, with `resolveNode(name)` for one of them.
fn variables_object(ctx: &mut Context, idx: usize) -> JsResult<JsValue> {
    let target = ObjectInitializer::new(ctx).property(JsString::from(IDX), JsValue::from(idx as f64), Attribute::READONLY).build();
    Ok(JsProxy::builder(target).get(variables_get).build(ctx)?.into())
}

fn variables_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(JsValue::undefined());
    }
    let idx = match arg(args, 0).as_object() {
        Some(t) => t.get(JsString::from(IDX), ctx)?.as_number().map(|n| n as usize),
        None => None,
    };
    let Some(idx) = idx else { return Ok(JsValue::undefined()) };
    let name = text(&key, ctx)?;
    if name == "resolveNode" {
        let key = ObjectInitializer::new(ctx).property(js_string!("idx"), JsValue::from(idx as f64), Attribute::READONLY).build();
        fn named(_: &JsValue, args: &[JsValue], key: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
            let idx = key.get(js_string!("idx"), ctx)?.to_number(ctx)? as usize;
            let expr = text(&arg(args, 0), ctx)?;
            let name = expr.rsplit('.').next().unwrap_or(&expr).split('[').next().unwrap_or("").to_string();
            let found = super::objects::child_object(ctx, idx, &name)?;
            Ok(if found.is_undefined() { JsValue::null() } else { found })
        }
        return Ok(function(ctx, NativeFunction::from_copy_closure_with_captures(named, key)).into());
    }
    super::objects::child_object(ctx, idx, &name)
}
