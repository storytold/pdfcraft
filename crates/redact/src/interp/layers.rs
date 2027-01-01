use super::{Dict, Document, HashSet, ObjRef, Object, Op, Scope};

/// Maximum nesting depth for visibility expressions (`/VE`), matching `hayro-interpret`.
const MAX_VISIBILITY_EXPRESSION_DEPTH: usize = 32;

/// Outcome of evaluating an optional-content visibility expression (`/VE`).
enum VeEval {
    /// Well-formed expression evaluated to this visibility state.
    Visible(bool),
    /// Malformed by the renderer's rules (depth > 32, bad operator/arity, unlisted reference, or
    /// non-inline nested array): fall through to `/OCGs` and `/P`.
    Malformed,
    /// Hit a redaction-only resource limit (operand count or evaluation budget) that the renderer
    /// does not enforce: fail closed rather than trust `/OCGs` and `/P`.
    Exhausted,
}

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
        let policy_hidden = || -> Option<bool> {
            if groups.is_empty() {
                return None;
            }
            let any_on = groups.iter().any(|g| !self.hidden_layers.contains(g));
            let all_on = groups.iter().all(|g| !self.hidden_layers.contains(g));
            let policy = d.get(b"P").map(|p| doc.resolve(p)).and_then(|p| p.as_name().map(|name| name.to_vec()));
            match (d.get(b"P"), policy.as_deref()) {
                (Some(_), Some(b"AnyOn")) => Some(!any_on),
                (Some(_), Some(b"AllOn")) => Some(!all_on),
                (Some(_), Some(b"AnyOff")) => Some(all_on),
                (Some(_), Some(b"AllOff")) => Some(any_on),
                // Absent or invalid /P: indeterminate, so a malformed /VE can fail closed.
                _ => None,
            }
        };
        let mut malformed = false;
        let hidden = if let Some(expression) = d.get(b"VE") {
            let evaluated = self.visibility_expression(doc, expression, &mut 4096);
            malformed = matches!(evaluated, VeEval::Malformed);
            match evaluated {
                VeEval::Visible(visible) => !visible,
                VeEval::Exhausted => true,
                VeEval::Malformed => {
                    policy_hidden().unwrap_or_else(|| fail_closed() || self.expression_mentions_hidden(doc, expression, 0, &mut 4096))
                }
            }
        } else {
            policy_hidden().unwrap_or_else(|| {
                if groups.is_empty() {
                    false
                } else if d.get(b"P").is_none() {
                    !groups.iter().any(|g| !self.hidden_layers.contains(g))
                } else {
                    // An invalid policy must not make a candidate hidden block survive sanitization.
                    fail_closed()
                }
            })
        };
        if !hidden {
            self.retained_off_layers.extend(groups.iter().filter(|g| self.hidden_layers.contains(g)).copied());
            match d.get(b"VE") {
                // PdfCraft's renderer ignores a malformed expression, but it can still lead to off
                // layers, and another viewer may evaluate it. Once those layers left the
                // configuration it would read them as on, and the expression would keep their names
                // in the file.
                Some(expression) if malformed => {
                    let led_to = self.off_layers_led_to(doc, expression);
                    if led_to.as_ref().is_none_or(|layers| !layers.is_empty()) {
                        match reference.filter(|r| doc.get(*r).as_dict().is_some()) {
                            Some(r) => {
                                self.ignored_expressions.insert(r);
                            }
                            // Written directly in an XObject's /OC or in /Properties, so it has no
                            // object of its own to take the expression out of: keep those layers,
                            // or every off layer when they can't be told, and a later scan reports
                            // them.
                            None => self.retained_off_layers.extend(led_to.unwrap_or_else(|| self.hidden_layers.clone())),
                        }
                    }
                }
                Some(expression) => {
                    if let Some(items) = doc.resolve(expression).as_array() {
                        self.retain_named_layers(items);
                    }
                }
                None => {}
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

    /// Keep the off layers a visibility expression names. Only for one that evaluated, which bounds
    /// its depth and size.
    fn retain_named_layers(&mut self, items: &[Object]) {
        for item in items {
            match item {
                Object::Ref(r) if self.hidden_layers.contains(r) => {
                    self.retained_off_layers.insert(*r);
                }
                Object::Array(nested) => self.retain_named_layers(nested),
                _ => {}
            }
        }
    }

    /// The off layers a malformed expression leads to, through indirect arrays too. `None` when it
    /// can't be followed to the end: it is too long, or holds a dictionary that is not a layer.
    fn off_layers_led_to(&self, doc: &Document, expression: &Object) -> Option<HashSet<ObjRef>> {
        let mut found = HashSet::new();
        let mut seen = HashSet::new();
        let mut budget = 4096usize;
        let mut queue = vec![expression.clone()];
        while let Some(item) = queue.pop() {
            budget = budget.checked_sub(1)?;
            match item {
                Object::Ref(r) if self.hidden_layers.contains(&r) => {
                    found.insert(r);
                }
                Object::Ref(r) if seen.insert(r) => match &*doc.get(r) {
                    Object::Dict(d) if has_type(doc, d, b"OCG") => {}
                    other => queue.push(other.clone()),
                },
                Object::Array(items) => {
                    if items.len() > budget {
                        return None;
                    }
                    queue.extend(items);
                }
                Object::Dict(_) | Object::Stream(_) => return None,
                _ => {}
            }
        }
        Some(found)
    }

    /// Evaluate an optional-content visibility expression (`/VE`) against the default config.
    /// Renderer-malformed expressions return [`VeEval::Malformed`] so the caller can fall through
    /// to `/OCGs` and `/P`; redaction-only resource limits return [`VeEval::Exhausted`] so the
    /// caller fails closed.
    fn visibility_expression(&self, doc: &Document, expression: &Object, budget: &mut usize) -> VeEval {
        // A reference to a reference is no valid expression: the renderer rejects the alias.
        if expression.as_ref().is_some_and(|r| matches!(*doc.get(r), Object::Ref(_))) {
            return VeEval::Malformed;
        }
        let resolved = doc.resolve(expression);
        match &*resolved {
            Object::Array(items) => self.visibility_expression_array(items, 0, budget),
            _ => VeEval::Malformed,
        }
    }

    fn visibility_expression_array(&self, items: &[Object], depth: usize, budget: &mut usize) -> VeEval {
        if depth > MAX_VISIBILITY_EXPRESSION_DEPTH {
            return VeEval::Malformed;
        }
        if *budget == 0 {
            return VeEval::Exhausted;
        }
        *budget -= 1;
        let operator = match items.first() {
            Some(Object::Name(n)) => n.as_slice(),
            _ => return VeEval::Malformed,
        };
        if items.len() < 2 {
            return VeEval::Malformed;
        }
        let eval = |item: &Object, budget: &mut usize| match item {
            // Match the renderer: operands by reference must name a group listed in
            // /OCProperties /OCGs, and nested expressions must be written in place.
            Object::Ref(r) => {
                if self.listed_layers.contains(r) {
                    VeEval::Visible(!self.hidden_layers.contains(r))
                } else {
                    VeEval::Malformed
                }
            }
            Object::Array(nested) => self.visibility_expression_array(nested, depth + 1, budget),
            _ => VeEval::Malformed,
        };
        match operator {
            b"And" if items.len() > 4097 => VeEval::Exhausted,
            b"And" => {
                let mut visible = true;
                for item in items.iter().skip(1) {
                    match eval(item, budget) {
                        VeEval::Visible(v) => visible &= v,
                        other => return other,
                    }
                }
                VeEval::Visible(visible)
            }
            b"Or" if items.len() > 4097 => VeEval::Exhausted,
            b"Or" => {
                let mut visible = false;
                for item in items.iter().skip(1) {
                    match eval(item, budget) {
                        VeEval::Visible(v) => visible |= v,
                        other => return other,
                    }
                }
                VeEval::Visible(visible)
            }
            b"Not" if items.len() == 2 => match eval(&items[1], budget) {
                VeEval::Visible(v) => VeEval::Visible(!v),
                other => other,
            },
            _ => VeEval::Malformed,
        }
    }

    /// Conservatively find hidden groups in an expression that could not be evaluated. Unknown
    /// syntax, unlisted references, and exhausted budgets count as a possible hidden reference.
    fn expression_mentions_hidden(&self, doc: &Document, expression: &Object, depth: usize, budget: &mut usize) -> bool {
        if depth > MAX_VISIBILITY_EXPRESSION_DEPTH || *budget == 0 {
            return true;
        }
        *budget -= 1;
        if depth > 0 {
            return match expression {
                Object::Ref(r) => !self.listed_layers.contains(r) || self.hidden_layers.contains(r),
                Object::Array(items) => items.iter().any(|item| self.expression_mentions_hidden(doc, item, depth + 1, budget)),
                Object::Dict(_) => true,
                _ => false,
            };
        }
        if expression.as_ref().is_some_and(|r| matches!(*doc.get(r), Object::Ref(_))) {
            return true;
        }
        let resolved = doc.resolve(expression);
        match &*resolved {
            Object::Array(items) => items.iter().any(|item| self.expression_mentions_hidden(doc, item, depth + 1, budget)),
            Object::Dict(_) => true,
            _ => false,
        }
    }
}

/// Remove marked-content blocks of hidden layers (`/OC /name BDC … EMC`, nested blocks
/// included). Returns the remaining operators and how many blocks went.
pub(super) fn strip_hidden_layers(doc: &Document, scope: &mut Scope<'_>, ops: Vec<Op>, props: &Dict) -> (Vec<Op>, usize) {
    let mut out = Vec::with_capacity(ops.len());
    // For each open marked-content block: does it hide its contents?
    let mut stack: Vec<bool> = Vec::new();
    let mut removed = 0;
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
                }
            }
            _ => {
                if !hidden_now {
                    out.push(op);
                }
            }
        }
    }
    (out, removed)
}

/// Is this dictionary's `/Type` the given name? An indirect `/Type` is followed, as a viewer
/// follows it: a group or membership dictionary must not escape classification through one.
fn has_type(doc: &Document, d: &Dict, name: &[u8]) -> bool {
    d.get(b"Type").is_some_and(|t| crate::resolve_chain(doc, t).as_name() == Some(name))
}
