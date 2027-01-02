use super::{Dict, Document, HashSet, ObjRef, Object, Op, Scope, num};

impl<'a> Scope<'a> {
    /// Is this optional-content reference (an OCG or OCMD) hidden?
    fn layer_hidden(&mut self, doc: &Document, o: &Object) -> bool {
        if !self.layers_enabled {
            return false;
        }
        let reference = o.as_ref();
        if let Some(r) = reference {
            if let Some(hidden) = self.ocmd_cache.get(&r) {
                return *hidden;
            }
            if self.hidden_layers.contains(&r) {
                self.ocmd_cache.insert(r, true);
                return true;
            }
        }
        // Evaluate the policy against the same default configuration used to select hidden
        // groups. A membership dictionary's default policy is AnyOn.
        let d = doc.resolve(o);
        let Some(d) = d.as_dict() else { return false };
        if !has_type(doc, d, b"OCMD") {
            return false;
        }
        let groups: Vec<ObjRef> = match d.get(b"OCGs").map(|g| (*doc.resolve(g)).clone()) {
            Some(Object::Array(a)) => a.iter().filter_map(Object::as_ref).collect(),
            Some(_) => d.get(b"OCGs").and_then(Object::as_ref).into_iter().collect(),
            None => Vec::new(),
        };
        let fail_closed = || groups.iter().any(|g| self.hidden_layers.contains(g));
        let hidden = if let Some(expression) = d.get(b"VE") {
            let visible = self.visibility_expression(doc, expression, 0, &mut HashSet::new(), &mut 4096);
            match visible {
                Some(visible) => !visible,
                None => fail_closed() || self.expression_mentions_hidden(doc, expression, 0, &mut HashSet::new(), &mut 4096),
            }
        } else if groups.is_empty() {
            false
        } else {
            let any_on = groups.iter().any(|g| !self.hidden_layers.contains(g));
            let all_on = groups.iter().all(|g| !self.hidden_layers.contains(g));
            let policy = d.get(b"P").map(|p| doc.resolve(p)).and_then(|p| p.as_name().map(|name| name.to_vec()));
            match (d.get(b"P"), policy.as_deref()) {
                (None, _) | (Some(_), Some(b"AnyOn")) => !any_on,
                (Some(_), Some(b"AllOn")) => !all_on,
                (Some(_), Some(b"AnyOff")) => all_on,
                (Some(_), Some(b"AllOff")) => any_on,
                // An invalid policy must not make a candidate hidden block survive sanitization.
                _ => fail_closed(),
            }
        };
        if !hidden {
            self.retained_off_layers.extend(groups.iter().filter(|g| self.hidden_layers.contains(g)).copied());
            if let Some(expression) = d.get(b"VE") {
                let mut referenced = HashSet::new();
                if Self::collect_hidden_expression_groups(doc, expression, &self.hidden_layers, 0, &mut HashSet::new(), &mut 4096, &mut referenced) {
                    self.retained_off_layers.extend(referenced);
                } else {
                    // If an expression cannot be fully walked, preserve every off group so that
                    // the content we kept does not change visibility after configuration cleanup.
                    self.retained_off_layers.extend(self.hidden_layers.iter().copied());
                }
            }
        }
        if let Some(r) = reference {
            self.ocmd_cache.insert(r, hidden);
        }
        hidden
    }

    pub(super) fn xobject_layer_hidden(&mut self, doc: &Document, xobject: ObjRef, oc: &Object) -> bool {
        if oc.as_ref().is_some() {
            return self.layer_hidden(doc, oc);
        }
        if let Some(hidden) = self.xobject_oc_cache.get(&xobject) {
            return *hidden;
        }
        let hidden = self.layer_hidden(doc, oc);
        self.xobject_oc_cache.insert(xobject, hidden);
        hidden
    }

    fn collect_hidden_expression_groups(
        doc: &Document,
        expression: &Object,
        hidden_layers: &HashSet<ObjRef>,
        depth: usize,
        path: &mut HashSet<ObjRef>,
        budget: &mut usize,
        found: &mut HashSet<ObjRef>,
    ) -> bool {
        if depth > 64 || *budget == 0 {
            return false;
        }
        *budget -= 1;
        let reference = expression.as_ref();
        if let Some(r) = reference
            && !path.insert(r)
        {
            return false;
        }
        let resolved = doc.resolve(expression);
        let complete = match &*resolved {
            Object::Dict(d) if has_type(doc, d, b"OCG") => {
                if let Some(r) = reference
                    && hidden_layers.contains(&r)
                {
                    found.insert(r);
                }
                reference.is_some()
            }
            Object::Array(items) => {
                let Some(Object::Name(operator)) = items.first() else { return false };
                let operands = match operator.as_slice() {
                    b"And" | b"Or" if (2..=4097).contains(&items.len()) => items.get(1..),
                    b"Not" if items.len() == 2 => items.get(1..),
                    _ => None,
                };
                operands.is_some_and(|operands| {
                    operands.iter().all(|item| Self::collect_hidden_expression_groups(doc, item, hidden_layers, depth + 1, path, budget, found))
                })
            }
            _ => false,
        };
        if let Some(r) = reference {
            path.remove(&r);
        }
        complete
    }

    /// Evaluate an optional-content visibility expression (`/VE`) against the default config.
    /// Malformed, cyclic, or excessive expressions return `None` so the caller can fail closed.
    fn visibility_expression(
        &self,
        doc: &Document,
        expression: &Object,
        depth: usize,
        path: &mut HashSet<ObjRef>,
        budget: &mut usize,
    ) -> Option<bool> {
        if depth > 64 || *budget == 0 {
            return None;
        }
        *budget -= 1;
        let reference = expression.as_ref();
        // A reference to a reference is no listed group: the renderer rejects the alias, so it
        // is not taken as visible because the object it names isn't hidden.
        if reference.is_some_and(|r| matches!(*doc.get(r), Object::Ref(_))) {
            return None;
        }
        if let Some(r) = reference
            && !path.insert(r)
        {
            return None;
        }
        let resolved = doc.resolve(expression);
        let result = match &*resolved {
            Object::Dict(d) if has_type(doc, d, b"OCG") => reference.map(|r| !self.hidden_layers.contains(&r)),
            Object::Array(items) if (2..=4097).contains(&items.len()) => {
                let operator = match items.first() {
                    Some(Object::Name(n)) => n.as_slice(),
                    _ => return None,
                };
                match operator {
                    b"And" if items.len() >= 2 => {
                        let mut visible = true;
                        for item in items.iter().skip(1) {
                            visible &= self.visibility_expression(doc, item, depth + 1, path, budget)?;
                        }
                        Some(visible)
                    }
                    b"Or" if items.len() >= 2 => {
                        let mut visible = false;
                        for item in items.iter().skip(1) {
                            visible |= self.visibility_expression(doc, item, depth + 1, path, budget)?;
                        }
                        Some(visible)
                    }
                    b"Not" if items.len() == 2 => Some(!self.visibility_expression(doc, &items[1], depth + 1, path, budget)?),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(r) = reference {
            path.remove(&r);
        }
        result
    }

    /// Conservatively find hidden groups in an expression that could not be evaluated. Unknown
    /// syntax, cycles, and exhausted budgets count as a possible hidden reference.
    fn expression_mentions_hidden(&self, doc: &Document, expression: &Object, depth: usize, path: &mut HashSet<ObjRef>, budget: &mut usize) -> bool {
        if depth > 64 || *budget == 0 {
            return true;
        }
        *budget -= 1;
        if let Some(r) = expression.as_ref() {
            if self.hidden_layers.contains(&r) {
                return true;
            }
            if matches!(*doc.get(r), Object::Ref(_)) {
                return true;
            }
            if !path.insert(r) {
                return true;
            }
        }
        let resolved = doc.resolve(expression);
        let found = match &*resolved {
            Object::Array(items) => items.iter().any(|item| self.expression_mentions_hidden(doc, item, depth + 1, path, budget)),
            Object::Dict(d) if has_type(doc, d, b"OCG") => expression.as_ref().is_none_or(|r| self.hidden_layers.contains(&r)),
            Object::Dict(_) => true,
            _ => false,
        };
        if let Some(r) = expression.as_ref() {
            path.remove(&r);
        }
        found
    }
}

/// What a hidden block leaves behind. Its content isn't drawn, but the graphics state, the
/// clipping and the text state it sets still apply after it (ISO 32000-2 §8.11.3.2): a colour, a
/// font or a `cm` set inside the block can be what the visible content after its `EMC` draws with.
/// Nothing that shows or paints is kept, nor a saved state or a text object that ends in the block.
/// Nor is a path begun in the block and painted after it, which content may not do (§8.2).
#[derive(Default)]
struct LeftState {
    ops: Vec<Op>,
    /// Where in `ops` each `q` still open was put.
    saves: Vec<usize>,
    /// Where in `ops` the state a surplus `Q` restored begins.
    restored: usize,
    /// Where in `ops` the text object begun in the block was put.
    text: Option<usize>,
    /// The current path's operators in the block, and whether it clips.
    path: Vec<Op>,
    clips: bool,
    /// The current path began before the block.
    path_open: bool,
    /// Where the source operator that ended that path starts: its `n` outlives a `Q`.
    path_end: Option<usize>,
}

impl LeftState {
    /// Take an operator of the hidden block.
    fn take(&mut self, mut op: Op) {
        // A state operator takes numbers, names and a dash array of numbers. Anything else before
        // them is surplus the renderer ignores, and could hold text.
        let number = |o: &Object| o.as_f64().is_some();
        op.operands.retain(|o| number(o) || o.as_name().is_some() || o.as_array().is_some_and(|a| a.iter().all(number)));
        match op.op.as_slice() {
            o if builds_path(o) => self.path.push(op),
            b"W" | b"W*" => {
                self.clips = true;
                self.path.push(op);
            }
            o if ends_path(o) => {
                // A clipping path is kept without its paint; one begun before the block still ends here.
                let outer = std::mem::take(&mut self.path_open);
                if outer {
                    self.path_end = Some(op.span.start);
                }
                let ends = outer || self.clips;
                if std::mem::take(&mut self.clips) {
                    self.ops.append(&mut self.path);
                }
                self.path.clear();
                if ends {
                    self.ops.push(Op { span: op.span, ..Op::new("n", Vec::new()) });
                }
            }
            b"q" => {
                self.saves.push(self.ops.len());
                self.ops.push(op);
            }
            b"Q" => {
                // What was set since the matching `q` is undone. A `q` before the block keeps its `Q`.
                let saved = self.saves.pop();
                let from = saved.unwrap_or(self.restored);
                let undone = self.ops.split_off(from);
                self.ops.extend(outlive_restore(undone, self.path_end, saved.is_some()));
                if self.text.is_some_and(|at| at >= from) {
                    self.text = self.ops.iter().rposition(|op| op.is("BT"));
                }
                if saved.is_none() {
                    self.ops.push(op);
                    self.restored = self.ops.len();
                }
            }
            b"BT" => {
                self.text = Some(self.ops.len());
                self.ops.push(op);
            }
            b"ET" => match self.text.take().filter(|&at| at >= self.restored && self.saves.last().is_none_or(|&save| save < at)) {
                Some(at) => {
                    let object = self.ops.split_off(at);
                    self.ops.extend(object.into_iter().filter_map(outlives_text_object));
                }
                None => self.ops.push(op),
            },
            // These move to the next line before they show their string; `"` sets the spacings too.
            b"'" => self.ops.push(Op { span: op.span, ..Op::new("T*", Vec::new()) }),
            b"\"" => {
                for (name, spacing) in [("Tw", op.num_back(1)), ("Tc", op.num_back(0))] {
                    self.ops.extend(spacing.map(|v| Op { span: op.span.clone(), ..Op::new(name, vec![num(v)]) }));
                }
                self.ops.push(Op { span: op.span, ..Op::new("T*", Vec::new()) });
            }
            o if sets_state(o) => self.ops.push(op),
            _ => {}
        }
    }
}

fn builds_path(op: &[u8]) -> bool {
    matches!(op, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re")
}

fn ends_path(op: &[u8]) -> bool {
    matches!(op, b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n")
}

/// Graphics state, colour, text state and text position operators, and a Type 3 glyph's metrics.
fn sets_state(op: &[u8]) -> bool {
    matches!(op, b"cm" | b"w" | b"J" | b"j" | b"M" | b"d" | b"ri" | b"i" | b"gs" | b"d0" | b"d1")
        || matches!(op, b"CS" | b"cs" | b"SC" | b"SCN" | b"sc" | b"scn" | b"G" | b"g" | b"RG" | b"rg" | b"K" | b"k")
        || matches!(op, b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tf" | b"Tr" | b"Ts" | b"Td" | b"TD" | b"Tm" | b"T*")
}

/// What a `Q` doesn't undo of the operators since its `q`: the end of the path begun before the
/// block (`path_end`), and the `ET` of a text object begun before the `q` or the `BT` of one still
/// open. Whole text objects between them count for nothing, and neither do that `ET` and that `BT`
/// together when the `q` is in the block (`saved`): the text object goes on, at the place the `Q`
/// gives back. A surplus `Q` may have no `q` at all, and then gives nothing back.
fn outlive_restore(undone: Vec<Op>, path_end: Option<usize>, saved: bool) -> impl Iterator<Item = Op> {
    let text = |op: &Op| op.is("BT") || op.is("ET");
    let closes = undone.iter().position(text).filter(|&i| undone[i].is("ET"));
    let opens = undone.iter().rposition(text).filter(|&i| undone[i].is("BT"));
    let (closes, opens) = if saved && closes.is_some() && opens.is_some() { (None, None) } else { (closes, opens) };
    undone
        .into_iter()
        .enumerate()
        .filter(move |(i, op)| Some(*i) == closes || Some(*i) == opens || op.is("n") && Some(op.span.start) == path_end)
        .map(|(_, op)| op)
}

/// An operator of a text object that ended, as it still counts after `ET`: the position goes with
/// the object, and `TD` also sets the leading.
fn outlives_text_object(op: Op) -> Option<Op> {
    match op.op.as_slice() {
        b"BT" | b"Td" | b"Tm" | b"T*" => None,
        b"TD" => op.num_back(0).map(|y| Op { span: op.span.clone(), ..Op::new("TL", vec![num(-y)]) }),
        _ => Some(op),
    }
}

/// Remove marked-content blocks of hidden layers (`/OC /name BDC … EMC`, nested blocks
/// included), all but the state they leave ([`LeftState`]). Returns the remaining operators and
/// how many blocks went.
pub(super) fn strip_hidden_layers(doc: &Document, scope: &mut Scope<'_>, ops: Vec<Op>, props: &Dict) -> (Vec<Op>, usize) {
    let mut out = Vec::with_capacity(ops.len());
    // For each open marked-content block: does it hide its contents?
    let mut stack: Vec<bool> = Vec::new();
    let mut removed = 0;
    let mut left = LeftState::default();
    // Whether the visible content has begun a path it hasn't painted or ended yet.
    let mut path_open = false;
    for op in ops {
        let hidden_now = stack.last().copied().unwrap_or(false);
        match op.op.as_slice() {
            b"BDC" | b"BMC" => {
                let this = op.is("BDC")
                    // The tag and the property list are the last two operands, as the renderer
                    // reads them: `(x) /OC /MC0 BDC` is a layer's block too.
                    && op.name_back(1) == Some(b"OC")
                    && match op.back(0) {
                        Some(Object::Name(n)) => props.get(n).is_some_and(|o| scope.layer_hidden(doc, o)),
                        Some(o) => scope.layer_hidden(doc, o),
                        None => false,
                    };
                if this && !hidden_now {
                    removed += 1;
                    left = LeftState { path_open, ..LeftState::default() };
                }
                stack.push(hidden_now || this);
                if !(hidden_now || this) {
                    out.push(op);
                }
            }
            b"EMC" => {
                let was = stack.pop().unwrap_or(false);
                if !was {
                    out.push(op);
                } else if !stack.last().copied().unwrap_or(false) {
                    path_open = left.path_open;
                    out.append(&mut left.ops);
                }
            }
            _ if hidden_now => left.take(op),
            o => {
                path_open = builds_path(o) || path_open && !ends_path(o);
                out.push(op);
            }
        }
    }
    // What a block the content doesn't close leaves goes too: nothing is drawn after it.
    (out, removed)
}

/// Is this dictionary's `/Type` the given name? An indirect `/Type` is followed, as a viewer
/// follows it: a group or membership dictionary must not escape classification through one.
fn has_type(doc: &Document, d: &Dict, name: &[u8]) -> bool {
    d.get(b"Type").is_some_and(|t| crate::resolve_chain(doc, t).as_name() == Some(name))
}
