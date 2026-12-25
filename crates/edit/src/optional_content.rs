//! Default optional-content visibility for text reading (PDF 1.7 §4.10).
//! Rendering has its own interpreter; this keeps the COS-based Office/edit reader independent.
use pdfcraft_content::Op;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

const MAX_VISIBILITY_WORK: usize = 1_048_576;

const MAX_GROUPS: usize = 65_536;
const MAX_EXPRESSION_DEPTH: usize = 32;
const MAX_EXPRESSION_WORK: usize = 4096;
// Match the renderer's default View usage traversal (render/inspect/resources.rs).
const MAX_AUTO_STATE_APPLICATIONS: usize = 256;
const MAX_AUTO_STATE_GROUPS: usize = 4096;
const MAX_AUTO_STATE_CATEGORIES: usize = 16;

#[derive(Clone, Copy)]
struct Limits {
    groups: usize,
    expression_depth: usize,
    expression_work: usize,
    work: usize,
    auto_applications: usize,
    auto_groups: usize,
    auto_categories: usize,
}

impl Limits {
    const DEFAULT: Self = Self {
        groups: MAX_GROUPS,
        expression_depth: MAX_EXPRESSION_DEPTH,
        expression_work: MAX_EXPRESSION_WORK,
        work: MAX_VISIBILITY_WORK,
        auto_applications: MAX_AUTO_STATE_APPLICATIONS,
        auto_groups: MAX_AUTO_STATE_GROUPS,
        auto_categories: MAX_AUTO_STATE_CATEGORIES,
    };
}

// A direct property dictionary or array may be large. Resolving it would clone it;
// only hold an owned Arc when following an indirect reference.
pub(crate) fn resolve_in_place<'a>(doc: &Document, value: &'a Object, held: &'a mut Option<Arc<Object>>) -> &'a Object {
    match value {
        Object::Ref(_) => held.insert(doc.resolve(value)),
        _ => value,
    }
}

pub(crate) fn resolved_name<'a>(doc: &Document, dict: &'a Dict, key: &[u8], held: &'a mut Option<Arc<Object>>) -> Option<&'a [u8]> {
    resolve_in_place(doc, dict.get(key)?, held).as_name()
}

fn name_is(doc: &Document, dict: &Dict, key: &[u8], name: &[u8]) -> bool {
    let mut held = None;
    resolved_name(doc, dict, key, &mut held) == Some(name)
}

/// Shared default group configuration and cache, with constant-space scope visibility.
#[derive(Clone)]
pub(crate) struct Visibility {
    // None means the configuration exceeded the budget: no complete read can be reported.
    inactive: Rc<Option<HashSet<ObjRef>>>,
    memo: Rc<RefCell<HashMap<ObjRef, bool>>>,
    work: Rc<Cell<usize>>,
    exhausted: Rc<Cell<bool>>,
    limits: Limits,
    depth: usize,
    first_hidden: Option<usize>,
}

impl Visibility {
    /// Read the default configuration once; form scopes share its immutable group state.
    pub(crate) fn new(doc: &Document) -> Self {
        Self::with_limits(doc, Limits::DEFAULT)
    }

    #[cfg(test)]
    pub(crate) fn with_test_work(doc: &Document, work: usize) -> Self {
        Self::with_limits(doc, Limits { work, ..Limits::DEFAULT })
    }

    fn with_limits(doc: &Document, limits: Limits) -> Self {
        let inactive = Self::inactive(doc, limits);
        let exhausted = inactive.is_none();
        Self {
            inactive: Rc::new(inactive),
            memo: Rc::new(RefCell::new(HashMap::new())),
            work: Rc::new(Cell::new(limits.work)),
            exhausted: Rc::new(Cell::new(exhausted)),
            limits,
            depth: 0,
            first_hidden: None,
        }
    }

    /// Apply BaseState, ON, OFF and default View auto-state in order. A cutoff
    /// leaves the configuration unknown rather than silently reporting an OFF group.
    fn inactive(doc: &Document, limits: Limits) -> Option<HashSet<ObjRef>> {
        let mut off = HashSet::new();
        let (mut held_root, mut held_oc, mut held_config) = (None, None, None);
        let Some(root) = doc.trailer().get(b"Root").and_then(|o| resolve_in_place(doc, o, &mut held_root).as_dict()) else { return Some(off) };
        let Some(oc) = root.get(b"OCProperties").and_then(|o| resolve_in_place(doc, o, &mut held_oc).as_dict()) else { return Some(off) };
        let Some(config) = oc.get(b"D").and_then(|o| resolve_in_place(doc, o, &mut held_config).as_dict()) else { return Some(off) };
        let mut work = 0usize;
        for (value, disabled) in
            [(oc.get(b"OCGs").filter(|_| name_is(doc, config, b"BaseState", b"OFF")), true), (config.get(b"ON"), false), (config.get(b"OFF"), true)]
        {
            let mut held = None;
            let Some(array) = value.and_then(|o| resolve_in_place(doc, o, &mut held).as_array()) else { continue };
            work = work.checked_add(array.len())?;
            if work > limits.groups {
                return None;
            }
            for value in array {
                if let Some(r) = value.as_ref() {
                    if disabled {
                        off.insert(r);
                    } else {
                        off.remove(&r);
                    }
                }
            }
        }
        // View usage overrides the static configuration; other usage categories do
        // not give a recommendation. All recommendations for one group must be ON.
        let mut held = None;
        let Some(applications) = config.get(b"AS").and_then(|o| resolve_in_place(doc, o, &mut held).as_array()) else { return Some(off) };
        if applications.len() > limits.auto_applications {
            return None;
        }
        let mut groups_left = limits.auto_groups;
        let mut auto = HashMap::<ObjRef, bool>::new();
        for application in applications {
            let mut held_application = None;
            let Some(application) = resolve_in_place(doc, application, &mut held_application).as_dict() else { continue };
            if !name_is(doc, application, b"Event", b"View") {
                continue;
            }
            let mut held_categories = None;
            let Some(categories) = application.get(b"Category").and_then(|o| resolve_in_place(doc, o, &mut held_categories).as_array()) else {
                continue;
            };
            if categories.len() > limits.auto_categories {
                return None;
            }
            if !categories.iter().any(|c| c.as_name() == Some(b"View")) {
                continue;
            }
            let mut held_groups = None;
            let Some(groups) = application.get(b"OCGs").and_then(|o| resolve_in_place(doc, o, &mut held_groups).as_array()) else { continue };
            groups_left = groups_left.checked_sub(groups.len())?;
            for g in groups {
                let Some(id) = g.as_ref() else { continue };
                let (mut held_group, mut held_usage, mut held_view) = (None, None, None);
                let Some(view) = resolve_in_place(doc, g, &mut held_group)
                    .as_dict()
                    .and_then(|d| d.get(b"Usage"))
                    .and_then(|o| resolve_in_place(doc, o, &mut held_usage).as_dict())
                    .and_then(|d| d.get(b"View"))
                    .and_then(|o| resolve_in_place(doc, o, &mut held_view).as_dict())
                else {
                    continue;
                };
                let state = if name_is(doc, view, b"ViewState", b"ON") {
                    true
                } else if name_is(doc, view, b"ViewState", b"OFF") {
                    false
                } else {
                    continue;
                };
                *auto.entry(id).or_insert(true) &= state;
            }
        }
        for (id, on) in auto {
            if on {
                off.remove(&id);
            } else {
                off.insert(id);
            }
        }
        Some(off)
    }

    /// Forms inherit the caller's visibility by being entered only at visible Do operators.
    /// Their own marked-content stack cannot pop the caller's scopes.
    pub(crate) fn fresh(&self) -> Self {
        Self {
            inactive: self.inactive.clone(),
            memo: self.memo.clone(),
            work: self.work.clone(),
            exhausted: self.exhausted.clone(),
            limits: self.limits,
            depth: 0,
            first_hidden: None,
        }
    }

    /// Report cumulative visibility without suppressing deeply nested ordinary content.
    pub(crate) fn visible(&self) -> bool {
        self.first_hidden.is_none()
    }

    /// Update BMC/BDC/EMC scopes, resolving named OC properties in the current resources.
    pub(crate) fn apply(&mut self, doc: &Document, resources: &Dict, op: &Op) {
        match op.op.as_slice() {
            b"BMC" | b"BDC" => {
                self.depth = self.depth.saturating_add(1);
                // A hidden parent determines all descendants; no nested resource lookup is needed.
                if self.first_hidden.is_some() {
                    return;
                }
                let own = if op.is("BDC") && op.name(0) == Some(b"OC") {
                    op.operands.get(1).is_none_or(|o| {
                        if let Object::Name(name) = o {
                            let mut held = None;
                            resources
                                .get(b"Properties")
                                .and_then(|p| resolve_in_place(doc, p, &mut held).as_dict())
                                .and_then(|d| d.get(name))
                                .is_none_or(|o| self.object_visible(doc, o))
                        } else {
                            self.object_visible(doc, o)
                        }
                    })
                } else {
                    true
                };
                if !own {
                    self.first_hidden = Some(self.depth);
                }
            }
            b"EMC" => {
                if self.first_hidden == Some(self.depth) {
                    self.first_hidden = None;
                }
                self.depth = self.depth.saturating_sub(1);
            }
            _ => {}
        }
    }

    /// Evaluate an XObject's own OC membership without entering or decoding its stream.
    pub(crate) fn xobject_visible(&self, doc: &Document, xobjects: Option<&Dict>, name: &[u8]) -> bool {
        xobjects.and_then(|d| d.get(name)).is_none_or(|o| {
            let mut held = None;
            match resolve_in_place(doc, o, &mut held) {
                Object::Stream(stream) => stream.dict.get(b"OC"),
                Object::Dict(dict) => dict.get(b"OC"),
                _ => None,
            }
            .is_none_or(|oc| self.object_visible(doc, oc))
        })
    }

    /// Charge shared work across page scopes and forms, including uncached direct dictionaries.
    fn charge(&self, amount: usize) -> bool {
        if let Some(left) = self.work.get().checked_sub(amount) {
            self.work.set(left);
            true
        } else {
            self.work.set(0);
            self.exhausted.set(true);
            false
        }
    }

    /// Refuse partial extraction when visibility could not be determined within the allowance.
    pub(crate) fn check_budget(&self) -> Result<(), crate::EditError> {
        if self.exhausted.get() { Err(crate::EditError::Invalid("optional-content visibility work limit exceeded".into())) } else { Ok(()) }
    }

    /// Evaluate an OCG or OCMD; a valid VE overrides membership policy.
    pub(crate) fn object_visible(&self, doc: &Document, value: &Object) -> bool {
        if self.exhausted.get() {
            return false;
        }
        let reference = value.as_ref();
        if let Some(reference) = reference
            && let Ok(memo) = self.memo.try_borrow()
            && let Some(visible) = memo.get(&reference)
        {
            return *visible;
        }
        let visible = self.evaluate(doc, value);
        if let Some(reference) = reference
            && let Ok(mut memo) = self.memo.try_borrow_mut()
            && memo.len() < MAX_GROUPS
        {
            memo.insert(reference, visible);
        }
        visible
    }

    /// Evaluate uncached membership with per-expression and per-group work budgets.
    fn evaluate(&self, doc: &Document, value: &Object) -> bool {
        if self.exhausted.get() || !self.charge(1) {
            return false;
        }
        let Some(inactive) = self.inactive.as_ref() else { return false };
        let mut held = None;
        let Some(dict) = resolve_in_place(doc, value, &mut held).as_dict() else { return true };
        if !name_is(doc, dict, b"Type", b"OCMD") {
            return value.as_ref().is_none_or(|r| !inactive.contains(&r));
        }
        if let Some(expression) = dict.get(b"VE") {
            let mut work = self.limits.expression_work;
            if let Some(visible) = self.expression(doc, expression, 0, &mut work) {
                return visible;
            }
            // Structurally invalid expressions use the membership fallback; a
            // cutoff is not a malformed expression and cannot safely use it.
            if self.exhausted.get() {
                return false;
            }
        }
        let Some(groups) = dict.get(b"OCGs") else { return true };
        let mut held_groups = None;
        let groups = resolve_in_place(doc, groups, &mut held_groups).as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(groups));
        if groups.len() > self.limits.groups {
            self.exhausted.set(true);
            return false;
        }
        if !self.charge(groups.len()) {
            return false;
        }
        let mut states = groups.iter().filter_map(Object::as_ref).map(|r| !inactive.contains(&r)).peekable();
        if states.peek().is_none() {
            return true;
        }
        match resolved_name(doc, dict, b"P", &mut None) {
            Some(b"AllOn") => states.all(|v| v),
            Some(b"AnyOff") => states.any(|v| !v),
            Some(b"AllOff") => states.all(|v| !v),
            _ => states.any(|v| v),
        }
    }

    /// Evaluate boolean VE nodes within depth/work limits; invalid input requests policy fallback.
    fn expression(&self, doc: &Document, value: &Object, depth: usize, work: &mut usize) -> Option<bool> {
        if depth > self.limits.expression_depth || *work == 0 {
            self.exhausted.set(true);
            return None;
        }
        if !self.charge(1) {
            return None;
        }
        *work -= 1;
        let inactive = self.inactive.as_ref().as_ref()?;
        let mut held = None;
        let object = resolve_in_place(doc, value, &mut held);
        if object.as_dict().is_some_and(|d| name_is(doc, d, b"Type", b"OCG")) {
            return Some(!inactive.contains(&value.as_ref()?));
        }
        let array = object.as_array()?;
        let (operator, operands) = array.split_first()?;
        let Object::Name(operator) = operator else { return None };
        match operator.as_slice() {
            b"Not" if operands.len() == 1 => Some(!self.expression(doc, operands.first()?, depth + 1, work)?),
            b"And" | b"Or" if !operands.is_empty() => {
                let and = operator == b"And";
                let mut result = and;
                // Validate every operand, even after the result is known, within one work budget.
                for operand in operands {
                    let v = self.expression(doc, operand, depth + 1, work)?;
                    result = if and { result && v } else { result || v };
                }
                Some(result)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small configuration exceeding an injected group limit reports an incomplete read.
    #[test]
    fn configuration_limit_is_not_an_off_result() {
        let mut doc = Document::new_empty();
        let group = doc.add(Object::Dict(Dict::new()));
        let mut config = Dict::new();
        config.set(b"ON".to_vec(), Object::Array(vec![Object::Ref(group)]));
        let mut oc = Dict::new();
        oc.set(b"D".to_vec(), Object::Dict(config));
        let mut root = Dict::new();
        root.set(b"OCProperties".to_vec(), Object::Dict(oc));
        let root = doc.add(Object::Dict(root));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(root));
        let v = Visibility::with_limits(&doc, Limits { groups: 0, ..Limits::DEFAULT });
        assert!(v.check_budget().is_err());
        assert!(!v.object_visible(&doc, &Object::Ref(group)));
        assert!(Visibility::new(&doc).check_budget().is_ok());
    }

    /// Auto-state traversal uses the same incomplete-read policy as static configuration.
    #[test]
    fn view_auto_state_cutoff_is_incomplete() {
        let mut doc = Document::new_empty();
        let group = doc.add(Object::Dict(Dict::new()));
        let mut application = Dict::new();
        application.set(b"Event".to_vec(), Object::name("View"));
        application.set(b"Category".to_vec(), Object::Array(vec![Object::name("View")]));
        application.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group)]));
        let mut config = Dict::new();
        config.set(b"AS".to_vec(), Object::Array(vec![Object::Dict(application)]));
        let mut oc = Dict::new();
        oc.set(b"D".to_vec(), Object::Dict(config));
        let mut root = Dict::new();
        root.set(b"OCProperties".to_vec(), Object::Dict(oc));
        let root = doc.add(Object::Dict(root));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(root));
        for limits in [
            Limits { auto_applications: 0, ..Limits::DEFAULT },
            Limits { auto_categories: 0, ..Limits::DEFAULT },
            Limits { auto_groups: 0, ..Limits::DEFAULT },
        ] {
            let v = Visibility::with_limits(&doc, limits);
            assert!(!v.object_visible(&doc, &Object::Ref(group)));
            assert!(v.check_budget().is_err());
        }
        assert!(Visibility::new(&doc).check_budget().is_ok());
    }

    /// The small valid expression or group list is not a malformed policy fallback
    /// merely because the caller's test allowance is exhausted.
    #[test]
    fn local_membership_and_expression_limits_are_incomplete() {
        let mut doc = Document::new_empty();
        let mut group = Dict::new();
        group.set(b"Type".to_vec(), Object::name("OCG"));
        let group = doc.add(Object::Dict(group));
        let mut member = Dict::new();
        member.set(b"Type".to_vec(), Object::name("OCMD"));
        member.set(b"P".to_vec(), Object::name("AllOn"));
        member.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group)]));
        let v = Visibility::with_limits(&doc, Limits { groups: 0, ..Limits::DEFAULT });
        assert!(!v.object_visible(&doc, &Object::Dict(member.clone())));
        assert!(v.check_budget().is_err());
        member.set(b"VE".to_vec(), Object::Array(vec![Object::name("Not"), Object::Ref(group)]));
        // A valid NOT should override the ON policy.
        assert!(!Visibility::new(&doc).object_visible(&doc, &Object::Dict(member.clone())));
        for limits in [Limits { expression_depth: 0, ..Limits::DEFAULT }, Limits { expression_work: 1, ..Limits::DEFAULT }] {
            let v = Visibility::with_limits(&doc, limits);
            assert!(!v.object_visible(&doc, &Object::Dict(member.clone())));
            assert!(v.fresh().check_budget().is_err());
        }
        // A malformed node still uses the policy, distinctly from a cutoff.
        member.set(b"VE".to_vec(), Object::Array(vec![Object::name("Not")]));
        let v = Visibility::new(&doc);
        assert!(v.object_visible(&doc, &Object::Dict(member)));
        assert!(v.check_budget().is_ok());
    }

    /// Optional-content names resolve identically whether stored directly or by reference.
    #[test]
    fn membership_type_name_references_match_direct_names() {
        let mut doc = Document::new_empty();
        let group_type = doc.add(Object::name("OCG"));
        let member_type = doc.add(Object::name("OCMD"));
        for indirect in [false, true] {
            let mut group = Dict::new();
            group.set(b"Type".to_vec(), if indirect { Object::Ref(group_type) } else { Object::name("OCG") });
            let group = doc.add(Object::Dict(group));
            let mut member = Dict::new();
            member.set(b"Type".to_vec(), if indirect { Object::Ref(member_type) } else { Object::name("OCMD") });
            member.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group)]));
            member.set(b"P".to_vec(), Object::name("AllOff"));
            let v = Visibility::new(&doc);
            // The ordinary group is ON by default. AllOff therefore rejects membership.
            assert!(name_is(&doc, &member, b"Type", b"OCMD"), "indirect={indirect}");
            assert!(!v.object_visible(&doc, &Object::Dict(member.clone())), "indirect={indirect}");
            // A valid OR expression overrides that policy.
            member.set(b"VE".to_vec(), Object::Array(vec![Object::name("Or"), Object::Ref(group)]));
            assert!(v.object_visible(&doc, &Object::Dict(member)));
            assert!(v.check_budget().is_ok());
        }
    }

    /// Named properties can be direct or indirect; repeated references reuse membership
    /// decisions across page and form scopes even with a tiny shared work allowance.
    #[test]
    fn direct_and_indirect_properties_reuse_cached_membership() {
        let mut doc = Document::new_empty();
        let mut group = Dict::new();
        group.set(b"Type".to_vec(), Object::name("OCG"));
        let group = doc.add(Object::Dict(group));
        let mut member = Dict::new();
        member.set(b"Type".to_vec(), Object::name("OCMD"));
        member.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group)]));
        let member = doc.add(Object::Dict(member));
        let mut properties = Dict::new();
        properties.set(b"M".to_vec(), Object::Ref(member));
        let reference = doc.add(Object::Dict(properties.clone()));
        let begin = Op::new("BDC", vec![Object::name("OC"), Object::name("M")]);
        for property in [Object::Dict(properties), Object::Ref(reference)] {
            let mut resources = Dict::new();
            resources.set(b"Properties".to_vec(), property);
            let mut v = Visibility::with_limits(&doc, Limits { work: 2, ..Limits::DEFAULT });
            for _ in 0..3 {
                v.apply(&doc, &resources, &begin);
                assert!(v.visible());
                v.apply(&doc, &resources, &Op::new("EMC", vec![]));
                assert!(v.fresh().object_visible(&doc, &Object::Ref(member)));
            }
            assert!(v.check_budget().is_ok());
        }
    }

    /// The visibility path must borrow a direct XObject, while indirect objects are resolved.
    #[test]
    fn direct_xobjects_are_borrowed_and_visibility_is_unchanged() {
        let mut doc = Document::new_empty();
        let direct = Object::Dict(Dict::new());
        let mut held = None;
        assert!(std::ptr::eq(resolve_in_place(&doc, &direct, &mut held), &direct));
        assert!(held.is_none());
        let reference = doc.add(direct.clone());
        let mut objects = Dict::new();
        objects.set(b"Direct".to_vec(), direct);
        objects.set(b"Indirect".to_vec(), Object::Ref(reference));
        let v = Visibility::with_limits(&doc, Limits { work: 1, ..Limits::DEFAULT });
        for name in [b"Direct".as_slice(), b"Indirect".as_slice()] {
            for _ in 0..3 {
                assert!(v.xobject_visible(&doc, Some(&objects), name));
            }
        }
        assert!(v.check_budget().is_ok());
    }

    /// Direct membership dictionaries and form scopes consume the same bounded allowance.
    #[test]
    fn repeated_direct_membership_exhausts_shared_work() {
        let mut doc = Document::new_empty();
        let mut group = Dict::new();
        group.set(b"Type".to_vec(), Object::name("OCG"));
        let group = doc.add(Object::Dict(group));
        let mut member = Dict::new();
        member.set(b"Type".to_vec(), Object::name("OCMD"));
        member.set(b"P".to_vec(), Object::name("AllOn"));
        member.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group); MAX_GROUPS]));
        let member = Object::Dict(member);
        let visibility = Visibility::new(&doc);
        assert!(visibility.object_visible(&doc, &member));
        for _ in 0..MAX_VISIBILITY_WORK / MAX_GROUPS {
            visibility.fresh().object_visible(&doc, &member);
        }
        assert!(visibility.check_budget().is_err());
        assert!(!visibility.object_visible(&doc, &member));
        let next_read = Visibility::new(&doc);
        assert!(next_read.check_budget().is_ok());
        assert!(next_read.object_visible(&doc, &member));
        // Audit extraction does not instantiate this evaluator; its retained-glyph behavior
        // is covered through the reader in optional_content_tests.
    }

    /// Checks that membership cache reuses results across marked scopes and form visits.
    #[test]
    fn membership_cache_reuses_results_across_marked_scopes_and_form_visits() {
        let mut doc = Document::new_empty();
        let group = doc.add(Object::Dict({
            let mut d = Dict::new();
            d.set(b"Type".to_vec(), Object::name("OCG"));
            d
        }));
        let mut membership = Dict::new();
        membership.set(b"Type".to_vec(), Object::name("OCMD"));
        membership.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group); MAX_GROUPS]));
        membership.set(b"P".to_vec(), Object::name("AnyOff"));
        let member = doc.add(Object::Dict(membership));
        let mut properties = Dict::new();
        properties.set(b"M".to_vec(), Object::Ref(member));
        let mut resources = Dict::new();
        resources.set(b"Properties".to_vec(), Object::Dict(properties));
        let mut visibility = Visibility::new(&doc);
        let begin = Op::new("BDC", vec![Object::name("OC"), Object::name("M")]);
        visibility.apply(&doc, &resources, &begin);
        assert!(!visibility.visible());
        visibility.apply(&doc, &resources, &Op::new("EMC", vec![]));
        // Test-only mutation probes whether evaluation is repeated. Production constructs
        // a new Visibility for each read of the immutable document, never across edits.
        doc.update_dict(member, |d| d.set(b"P".to_vec(), Object::name("AllOn"))).unwrap();
        for _ in 0..1000 {
            visibility.apply(&doc, &resources, &begin);
            assert!(!visibility.visible(), "the page must reuse the cached result");
            visibility.apply(&doc, &resources, &Op::new("EMC", vec![]));
            assert!(!visibility.fresh().object_visible(&doc, &Object::Ref(member)), "forms share the page's cached result");
        }
        assert!(Visibility::new(&doc).object_visible(&doc, &Object::Ref(member)), "a new read must not retain a stale cache");
    }
}
