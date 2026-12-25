#[cfg(not(target_arch = "wasm32"))]
use super::CLOCK_EVERY;
use super::ast::{Expr, Idx};
use super::value::{Val, num_text, parse_num};
use super::{
    HNode, HashSet, Interp, LIST_TOO_LONG, MAX_LIST, MAX_PARSE_DEPTH, MAX_STEPS, R, RAN_TOO_LONG, child_named, descendant_instances, instance_place,
    instances, managed_named, props, resolve_som, scope_of, scoped,
};

impl Interp<'_> {
    pub(super) fn step(&mut self) -> R<()> {
        self.charge(1)
    }

    /// `n` units of work done (a step per statement or expression, more for work on long
    /// strings and lists).
    pub(super) fn charge(&mut self, n: u64) -> R<()> {
        let before = self.steps;
        self.steps = self.steps.saturating_add(n);
        if self.steps > MAX_STEPS {
            return Err(RAN_TOO_LONG.into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.steps / CLOCK_EVERY != before / CLOCK_EVERY
            && let Some(d) = self.deadline
            && std::time::Instant::now() > d
        {
            self.out_of_time = true;
            return Err(RAN_TOO_LONG.into());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = before;
        Ok(())
    }

    /// `more` nodes into `out`, each once, never past [`MAX_LIST`]. Every node visited costs a
    /// step, kept or not, and the call itself one more: a search that matches nothing still
    /// costs work when it is repeated over a long list.
    pub(super) fn gather(&mut self, out: &mut Vec<usize>, seen: &mut HashSet<usize>, more: impl IntoIterator<Item = usize>) -> R<()> {
        for i in more {
            self.step()?;
            if seen.insert(i) {
                out.push(i);
                if out.len() > MAX_LIST {
                    return Err(LIST_TOO_LONG.into());
                }
            }
        }
        self.step()
    }

    /// The nodes of `v`, each once.
    pub(super) fn nodes_list(&self, v: &Val) -> Vec<usize> {
        let mut seen = HashSet::new();
        self.nodes_of(v).into_iter().filter(|i| seen.insert(*i)).collect()
    }

    pub(super) fn node(&self, i: usize) -> Option<&HNode> {
        self.h.nodes.get(i).filter(|n| !n.gone)
    }

    // ── coercions

    /// A node's value as a FormCalc value.
    fn node_value(&self, i: usize) -> Val {
        let Some(n) = self.node(i) else { return Val::Null };
        if n.value.is_empty() {
            return Val::Null;
        }
        if n.numeric
            && let Some(v) = parse_num(&n.value)
        {
            return Val::Num(v);
        }
        Val::Str(n.value.clone())
    }

    /// What copying `v` (or the values it stands for) costs, in steps: one per 256 bytes, so
    /// copying long strings over and over runs out of steps even where there is no clock
    /// (wasm). A form object counts its value, a property object the text it reads as; a list
    /// its items too.
    pub(super) fn cost(&self, v: &Val) -> u64 {
        let mut bytes = 0usize;
        let mut todo = vec![v];
        while let Some(v) = todo.pop() {
            match v {
                Val::Str(s) => bytes = bytes.saturating_add(s.len()),
                Val::Node(i) => bytes = bytes.saturating_add(self.node(*i).map_or(0, |n| n.value.len())),
                Val::Prop(i, p) => bytes = bytes.saturating_add(props::value_of(self.h, *i, p).len()),
                Val::List(items) => {
                    bytes = bytes.saturating_add(items.len().saturating_mul(16));
                    todo.extend(items.iter());
                }
                _ => {}
            }
        }
        (bytes / 256) as u64
    }

    /// [`Self::deref`], charged for the copy.
    pub(super) fn take(&mut self, v: Val) -> R<Val> {
        self.charge(self.cost(&v))?;
        Ok(self.deref(v))
    }

    /// Objects become their values; lists of objects become lists of values.
    pub(super) fn deref(&self, v: Val) -> Val {
        match v {
            Val::Node(i) => self.node_value(i),
            Val::Prop(i, p) => Val::Str(props::value_of(self.h, i, &p)),
            Val::List(items) => Val::List(items.into_iter().map(|x| self.deref(x)).collect()),
            other => other,
        }
    }

    pub(super) fn to_num(&self, v: &Val) -> f64 {
        match v {
            Val::Null => 0.0,
            Val::Num(n) => *n,
            Val::Str(s) => parse_num(s).unwrap_or(0.0),
            Val::Node(i) => self.to_num(&self.node_value(*i)),
            Val::List(items) => items.first().map_or(0.0, |x| self.to_num(x)),
            // A property object reads as its value, as `deref` gives it (`for i = 1 upto $.font.size`).
            Val::Prop(..) => self.to_num(&self.deref(v.clone())),
            _ => 0.0,
        }
    }

    pub(super) fn to_str(&self, v: &Val) -> String {
        match v {
            Val::Null => String::new(),
            Val::Num(n) => num_text(*n),
            Val::Str(s) => s.clone(),
            Val::Node(i) => self.to_str(&self.node_value(*i)),
            Val::List(items) => items.first().map_or(String::new(), |x| self.to_str(x)),
            Val::Host => "host".into(),
            Val::Layout => "layout".into(),
            Val::Event => "event".into(),
            Val::Xfa => "xfa".into(),
            Val::Im(..) => "instanceManager".into(),
            Val::Prop(i, p) => props::value_of(self.h, *i, p),
            Val::Sink => String::new(),
        }
    }

    pub(super) fn truthy(&self, v: &Val) -> bool {
        match v {
            Val::Null => false,
            Val::Num(n) => *n != 0.0 && !n.is_nan(),
            Val::Str(s) => parse_num(s).is_some_and(|n| n != 0.0),
            Val::Node(i) => {
                let d = self.node_value(*i);
                self.truthy(&d)
            }
            Val::List(items) => !items.is_empty(),
            Val::Prop(..) => self.truthy(&self.deref(v.clone())),
            _ => true,
        }
    }

    pub(super) fn is_null(&self, v: &Val) -> bool {
        match v {
            Val::Null => true,
            Val::Node(i) => self.node(*i).is_none_or(|n| n.value.is_empty()),
            Val::List(items) => items.is_empty(),
            _ => false,
        }
    }

    // ── scopes

    fn lookup(&self, name: &str) -> Option<Val> {
        self.scopes.iter().rev().find_map(|s| s.get(name).cloned())
    }

    pub(super) fn set_var(&mut self, name: &str, v: Val) -> bool {
        for s in self.scopes.iter_mut().rev() {
            if let Some(slot) = s.get_mut(name) {
                *slot = v;
                return true;
            }
        }
        false
    }

    pub(super) fn declare(&mut self, name: &str, v: Val) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), v);
        }
    }

    // ── accessors

    /// The objects an identifier names from the current node: `$`, the special objects, an
    /// instance manager (`_name`), a variable, or a form object by name (children first, then
    /// the containing subforms).
    pub(super) fn ident(&self, name: &str) -> R<Val> {
        if let Some(v) = self.lookup(name) {
            return Ok(v);
        }
        let lower = name.to_ascii_lowercase();
        Ok(match lower.as_str() {
            "$" | "this" => Val::Node(self.h.current),
            "$host" => Val::Host,
            "$layout" => Val::Layout,
            "$event" => Val::Event,
            "$form" | "$data" | "$dataset" | "$datasets" => Val::Node(0),
            "$record" => Val::Node(if self.node(1).is_some() { 1 } else { 0 }),
            "$template" | "$xfa" => Val::Xfa,
            "xfa" => Val::Xfa,
            _ => {
                if let Some(child) = name.strip_prefix('_') {
                    // The instance manager of `child`, looked for like a name: of the repeating
                    // subform of the name in the scope the name is found in (`managed_named`).
                    let unknown = || format!("unknown instance manager _{child}");
                    let found = resolve_som(self.h, self.h.current, child);
                    let first = *found.first().ok_or_else(unknown)?;
                    let parent = self.node(first).and_then(|n| n.parent).ok_or_else(unknown)?;
                    let managed = managed_named(self.h, scope_of(self.h, parent), child).and_then(|c| self.node(c)).and_then(|n| n.parent);
                    return Ok(Val::Im(managed.unwrap_or(parent), child.to_string()));
                }
                let found = resolve_som(self.h, self.h.current, name);
                match found.as_slice() {
                    [] => return Err(format!("unknown name {name}")),
                    [one] => Val::Node(*one),
                    many => Val::List(many.iter().map(|i| Val::Node(*i)).collect()),
                }
            }
        })
    }

    /// Every object a value stands for.
    pub(super) fn nodes_of(&self, v: &Val) -> Vec<usize> {
        match v {
            Val::Node(i) => vec![*i],
            Val::List(items) => items.iter().flat_map(|x| self.nodes_of(x)).collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn member(&mut self, base: Val, name: &str) -> R<Val> {
        match base {
            Val::Node(i) => self.node_member(i, name),
            Val::List(items) => {
                let mut out = Vec::new();
                let mut seen = HashSet::new();
                for it in items {
                    match self.member(it, name)? {
                        Val::List(more) => {
                            for m in more {
                                self.list_push(&mut out, &mut seen, m)?;
                            }
                        }
                        Val::Null => {}
                        v => self.list_push(&mut out, &mut seen, v)?,
                    }
                }
                Ok(match out.len() {
                    0 => Val::Null,
                    1 => out.remove(0),
                    _ => Val::List(out),
                })
            }
            Val::Host => Ok(match name.to_ascii_lowercase().as_str() {
                "numpages" => Val::Num(self.h.doc.page_count as f64),
                "currentpage" => Val::Num(self.h.doc.page as f64),
                "name" => Val::Str("Acrobat".into()),
                "apptype" => Val::Str("Exchange-Pro".into()),
                "version" => Val::Str("11".into()),
                "variation" => Val::Str("Full".into()),
                "language" => Val::Str("en".into()),
                "platform" => Val::Str(crate::platform().into()),
                "title" => Val::Str(self.h.doc.file_name.clone()),
                "calculationsenabled" | "validationsenabled" => Val::Num(1.0),
                _ => Val::Sink,
            }),
            Val::Layout => Ok(Val::Sink),
            Val::Event => Ok(match name.to_ascii_lowercase().as_str() {
                "name" => Val::Str(self.event.script_name().to_owned()),
                "newtext" | "fulltext" => Val::Str(self.event.new_text.clone()),
                "prevtext" => Val::Str(self.event.prev_text.clone()),
                "change" => Val::Str(String::new()),
                "target" => Val::Node(self.h.current),
                "selstart" | "selend" | "cancelaction" | "reenter" | "shift" | "modifier" | "keydown" | "commitkey" => Val::Num(0.0),
                _ => Val::Sink,
            }),
            Val::Xfa => Ok(match name.to_ascii_lowercase().as_str() {
                "form" | "datasets" | "data" => Val::Node(0),
                "record" => Val::Node(if self.node(1).is_some() { 1 } else { 0 }),
                "host" => Val::Host,
                "layout" => Val::Layout,
                "event" => Val::Event,
                _ => Val::Sink,
            }),
            Val::Im(parent, child) => Ok(match name.to_ascii_lowercase().as_str() {
                "count" => Val::Num(instances(self.h, parent, &child).len() as f64),
                "min" => Val::Num(instances(self.h, parent, &child).first().and_then(|i| self.node(*i)).map_or(0.0, |n| n.occur_min as f64)),
                "max" => Val::Num(
                    instances(self.h, parent, &child).first().and_then(|i| self.node(*i)).and_then(|n| n.occur_max).map_or(-1.0, |m| m as f64),
                ),
                "classname" => Val::Str("instanceManager".into()),
                _ => Val::Sink,
            }),
            Val::Prop(i, path) => match name {
                "className" => Ok(Val::Str(props::tag_of(&path).to_string())),
                _ => match props::read_member(self.h, i, &path, name) {
                    props::Read::Text(t) => Ok(Val::Str(t)),
                    props::Read::Prop(p) => Ok(Val::Prop(i, p)),
                    props::Read::Null => Ok(Val::Null),
                    props::Read::Empty => Ok(Val::Sink),
                    props::Read::Missing => Err(format!("the validation's message has no text named {name}")),
                    props::Read::Failed => Err(format!("{name}: operation failed")),
                },
            },
            Val::Sink => Ok(Val::Sink),
            Val::Null => Err(format!("no object to take {name} from")),
            Val::Num(_) | Val::Str(_) => Err(format!("{} has no property {name}", self.to_str(&base))),
        }
    }

    /// `v` onto `out`: a node only once, never past [`MAX_LIST`]. A duplicate costs its step
    /// too: `all` on a list of same-named siblings makes one for every pair.
    fn list_push(&mut self, out: &mut Vec<Val>, seen: &mut HashSet<usize>, v: Val) -> R<()> {
        self.step()?;
        if let Val::Node(i) = v
            && !seen.insert(i)
        {
            return Ok(());
        }
        out.push(v);
        if out.len() > MAX_LIST {
            return Err(LIST_TOO_LONG.into());
        }
        Ok(())
    }

    /// Property `name` of form object `i` as FormCalc reads it: its value, attributes,
    /// relatives and children by name.
    fn node_member(&mut self, i: usize, name: &str) -> R<Val> {
        let Some(n) = self.node(i) else { return Ok(Val::Null) };
        Ok(match name {
            "formattedValue" => match &n.formatted {
                Some(f) => Val::Str(f.to_string()),
                None => self.node_value(i),
            },
            "rawValue" | "value" => self.node_value(i),
            "name" => Val::Str(n.name.to_string()),
            "somExpression" => Val::Str(n.som.to_string()),
            "className" => Val::Str(n.kind.class_name().into()),
            "index" => Val::Num(n.index as f64),
            "instanceIndex" => Val::Num(instance_place(self.h, i) as f64),
            "presence" => Val::Str(n.presence.to_string()),
            "access" => Val::Str(n.access.to_string()),
            "isNull" => Val::Num(if n.value.is_empty() { 1.0 } else { 0.0 }),
            "mandatory" if child_named(self.h, i, name).is_none() => Val::Str(props::node_mandatory(self.h, i)),
            "fillColor" | "fontColor" | "borderColor" if child_named(self.h, i, name).is_none() => {
                Val::Str(props::node_color(self.h, i, props::shorthand_color(name).unwrap_or_default()))
            }
            "validationMessage" | "formatMessage" | "mandatoryMessage" if child_named(self.h, i, name).is_none() => {
                Val::Str(props::node_message(self.h, i, props::message_test(name).unwrap_or_default()))
            }
            // Property objects (XFA 3.3 p. 78), caption and items included, unless a child has the
            // name (p. 99).
            p if props::NODE_PROPS.contains(&p) && child_named(self.h, i, p).is_none() => Val::Prop(i, props::node_prop_path(p)),
            "parent" => n.parent.map_or(Val::Null, Val::Node),
            "nodes" => Val::List(n.children.iter().copied().filter(|c| self.node(*c).is_some()).map(Val::Node).collect()),
            "all" => match n.parent {
                Some(p) => Val::List(scoped(self.h, scope_of(self.h, p), &n.name).into_iter().map(Val::Node).collect()),
                None => Val::Node(i),
            },
            "instanceManager" => match n.parent {
                Some(p) => Val::Im(p, n.name.to_string()),
                None => Val::Null,
            },
            "h" | "w" | "x" | "y" | "minH" | "maxH" | "minW" | "maxW" | "layout" | "model" | "oneOfChild" | "locale" | "relevant" | "colSpan"
            | "dataNode" | "defaultValue" | "editValue" | "selectedIndex" | "event" | "traversal" => Val::Sink,
            other => {
                if let Some(child) = other.strip_prefix('_') {
                    // The manager of the container the subform is a child of: an unnamed subform
                    // of this one when the name was found through it.
                    return Ok(match managed_named(self.h, i, child) {
                        Some(c) => Val::Im(self.node(c).and_then(|n| n.parent).unwrap_or(i), child.to_string()),
                        None => Val::Null,
                    });
                }
                let found = scoped(self.h, i, other);
                match found.as_slice() {
                    [] => Val::Null,
                    [one] => Val::Node(*one),
                    many => Val::List(many.iter().map(|k| Val::Node(*k)).collect()),
                }
            }
        })
    }

    /// `base[n]` / `base[*]`: all the instances the last step named, then one or all.
    pub(super) fn index(&mut self, base: &Expr, idx: &Idx) -> R<Val> {
        let (all, named, props) = self.all_named(base)?;
        // A list a value gives that holds property objects (`resolveNodes("qty.font")`) is
        // indexed by place with its items as they are: as nodes, the property objects are lost.
        if let Some(items) = props {
            return Ok(match idx {
                Idx::All => Val::List(items),
                Idx::Abs(e) => {
                    let v = self.eval(e)?;
                    let n = self.to_num(&v);
                    // `n` finite and not negative: the cast saturates at the largest index.
                    if n.is_finite() && n >= 0.0 { items.get(n as usize).cloned().unwrap_or(Val::Null) } else { Val::Null }
                }
                Idx::Rel(k) => {
                    let here = items.iter().position(|x| matches!(x, Val::Node(i) if self.encloses(*i, self.h.current))).unwrap_or(0);
                    let at = (here as i64).saturating_add(*k);
                    usize::try_from(at).ok().and_then(|at| items.get(at)).cloned().unwrap_or(Val::Null)
                }
            });
        }
        match idx {
            Idx::All => Ok(Val::List(all.into_iter().map(Val::Node).collect())),
            Idx::Abs(e) => {
                let v = self.eval(e)?;
                let n = self.to_num(&v);
                if !n.is_finite() || n < 0.0 {
                    return Ok(Val::Null);
                }
                // `n` finite and not negative: the cast saturates at the largest index.
                let n = n as usize;
                // A SOM name's number is its object's SOM number in the scope (XFA 3.3 pp.
                // 94-95), which an unnamed object of the class shares with a named one, so it
                // isn't the place among the objects once an unnamed subform's content is among
                // them. A list from a variable, from descendants (`..`) or from a collection
                // such as `nodes` counts places.
                let pick = if named { all.iter().copied().find(|&i| self.h.nodes.get(i).is_some_and(|x| x.index == n)) } else { all.get(n).copied() };
                Ok(pick.map_or(Val::Null, Val::Node))
            }
            Idx::Rel(k) => {
                // From the instance the script runs in (`row[-1]` in a row is the row above),
                // else from the first.
                let here = all.iter().position(|&i| self.encloses(i, self.h.current)).unwrap_or(0);
                let at = (here as i64).saturating_add(*k);
                Ok(usize::try_from(at).ok().and_then(|at| all.get(at)).map_or(Val::Null, |i| Val::Node(*i)))
            }
        }
    }

    /// Whether `node` is `inner` or one of its containers.
    fn encloses(&self, node: usize, inner: usize) -> bool {
        let mut at = Some(inner);
        let mut guard = 0;
        while let Some(i) = at
            && guard < MAX_PARSE_DEPTH
        {
            if i == node {
                return true;
            }
            at = self.h.nodes.get(i).and_then(|n| n.parent);
            guard += 1;
        }
        false
    }

    /// Every instance an accessor names (`Row` → all rows, not just the first), each once.
    pub(super) fn all_of(&mut self, e: &Expr) -> R<Vec<usize>> {
        self.all_named(e).map(|(all, _, _)| all)
    }

    /// [`Interp::all_of`], and whether the objects are those a SOM name found in its scope, so
    /// a number after it is their SOM number; not for a variable's list, descendants (`..`) or
    /// a collection a member gives (`nodes`), where it is the place. A value that holds property
    /// objects comes back as it is too ([`with_props`]).
    fn all_named(&mut self, e: &Expr) -> R<(Vec<usize>, bool, Option<Vec<Val>>)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut named = false;
        let mut props = None;
        match e {
            Expr::Ident(name) => {
                if self.lookup(name).is_some() || name.starts_with('$') || name.eq_ignore_ascii_case("xfa") {
                    let v = self.eval(e)?;
                    return Ok((self.nodes_list(&v), false, with_props(&v)));
                }
                named = true;
                // The name resolves to its first instance; `row[*]` means every object of the
                // name in its SOM scope.
                for first in resolve_som(self.h, self.h.current, name) {
                    match self.node(first).and_then(|n| n.parent.map(|p| (p, n.name.clone()))) {
                        Some((p, n)) => self.gather(&mut out, &mut seen, scoped(self.h, scope_of(self.h, p), &n))?,
                        None => self.gather(&mut out, &mut seen, [first])?,
                    }
                }
            }
            Expr::Member(base, name) => {
                let b = self.eval(base)?;
                for i in self.nodes_list(&b) {
                    self.gather(&mut out, &mut seen, scoped(self.h, i, name))?;
                }
                named = !out.is_empty();
                if out.is_empty() {
                    let v = self.member(b, name)?;
                    out = self.nodes_list(&v);
                    props = with_props(&v);
                }
            }
            Expr::Descend(base, name) => {
                let b = self.eval(base)?;
                for i in self.nodes_list(&b) {
                    self.gather(&mut out, &mut seen, descendant_instances(self.h, i, name, 0))?;
                }
            }
            other => {
                let v = self.eval(other)?;
                out = self.nodes_list(&v);
                props = with_props(&v);
            }
        }
        Ok((out, named, props))
    }
}

/// The items of `v` when it is a property object or a list holding one, which
/// [`Interp::nodes_list`] would leave out; `None` otherwise.
fn with_props(v: &Val) -> Option<Vec<Val>> {
    match v {
        Val::Prop(..) => Some(vec![v.clone()]),
        Val::List(items) if items.iter().any(|x| matches!(x, Val::Prop(..))) => Some(items.clone()),
        _ => None,
    }
}
