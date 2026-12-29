//! Authoring the document catalog's additional actions (ISO 32000-2, Table 200).
use crate::FormError;
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use std::collections::HashSet;
use std::sync::Arc;

/// The five document additional-action triggers. OpenAction is a separate catalog entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogActionEvent {
    WillClose,
    WillSave,
    DidSave,
    WillPrint,
    DidPrint,
}

impl CatalogActionEvent {
    pub const ALL: [Self; 5] = [Self::WillClose, Self::WillSave, Self::DidSave, Self::WillPrint, Self::DidPrint];

    pub fn id(self) -> &'static str {
        match self {
            Self::WillClose => "will_close",
            Self::WillSave => "will_save",
            Self::DidSave => "did_save",
            Self::WillPrint => "will_print",
            Self::DidPrint => "did_print",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.id() == id)
    }

    /// The viewer currently runs these two catalog additional actions. Other triggers can be authored for PDF readers that support them.
    pub fn runs_in_pdfcraft(self) -> bool {
        matches!(self, Self::WillSave | Self::WillPrint)
    }

    fn key(self) -> &'static [u8] {
        match self {
            Self::WillClose => b"WC",
            Self::WillSave => b"WS",
            Self::DidSave => b"DS",
            Self::WillPrint => b"WP",
            Self::DidPrint => b"DP",
        }
    }
}

/// A catalog trigger's primary action and its readable script, with the number of following actions.
/// A missing count means the continuation is malformed, cyclic or past the editing limit.
/// Shared acyclic action references are counted once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogActionScript {
    pub action_type: Option<String>,
    pub script: Option<String>,
    pub chained_actions: Option<usize>,
}

impl CatalogActionScript {
    /// Whether this request changes the primary action, independent of its continuation.
    pub fn needs_edit(&self, source: Option<&str>) -> bool {
        match source {
            Some(js) => self.script.as_deref() != Some(js),
            None => self.action_type.as_deref() == Some("JavaScript"),
        }
    }
}

fn catalog_actions(doc: &Document) -> Result<(ObjRef, Dict), FormError> {
    let root = doc.root().ok_or_else(|| FormError::Invalid("the document has no catalog".into()))?;
    let object = doc.get(root);
    let catalog = object.as_dict().ok_or_else(|| FormError::Invalid("the catalog is not a dictionary".into()))?;
    let actions = match catalog.get(b"AA") {
        Some(value) if !matches!(&*doc.resolve(value), Object::Null) => {
            doc.resolve(value).as_dict().cloned().ok_or_else(|| FormError::Invalid("the catalog's additional actions are not a dictionary".into()))?
        }
        _ => Dict::new(),
    };
    Ok((root, actions))
}

// The runtime reads at most 256 actions per trigger, including the primary action.
const MAX_CONTINUATION: usize = 255;

/// Resolve an action or an action array, retaining the identities of indirect aliases. A chain
/// that refers back to a replaced action through an alias would otherwise keep its old script.
fn resolve_action(doc: &Document, raw: Object) -> Result<(Arc<Object>, Vec<u32>), FormError> {
    let mut resolved = Arc::new(raw);
    let mut references = Vec::new();
    while let Object::Ref(r) = *resolved {
        if references.len() >= 32 || references.contains(&r.num) {
            return Err(FormError::Invalid("the action contains a long or cyclic reference chain".into()));
        }
        references.push(r.num);
        resolved = doc.get(r);
    }
    Ok((resolved, references))
}

/// Enter and leave indirect action objects explicitly, so a shared acyclic continuation is
/// distinct from a cycle back to an active ancestor.
enum ChainFrame {
    Enter { object: Object, array_allowed: bool },
    Leave(Vec<u32>),
}

/// Count and validate the continuation before editing. The array containers don't count
/// against the action budget, and oversized arrays are refused before queueing their entries.
fn continuation_count(doc: &Document, next: Option<&Object>, primary: &[u32], unique: bool) -> Result<usize, FormError> {
    let mut pending: Vec<_> = next.cloned().map(|object| ChainFrame::Enter { object, array_allowed: true }).into_iter().collect();
    // Only the first sibling is copied during promotion. Sharing any other
    // descendant leaves that action's identity and execution order intact.
    let copied = match next.filter(|_| unique).map(|n| doc.resolve(n)).as_deref().and_then(Object::as_array).and_then(|a| a.first()) {
        Some(first) => resolve_action(doc, first.clone())?.1,
        None => Vec::new(),
    };
    let mut active = HashSet::new();
    let mut completed = HashSet::new();
    let mut processed = 0;
    let mut queued = 0;
    let mut count = 0;
    while let Some(frame) = pending.pop() {
        let (object, array_allowed) = match frame {
            ChainFrame::Enter { object, array_allowed } => (object, array_allowed),
            ChainFrame::Leave(references) => {
                for r in references {
                    active.remove(&r);
                    completed.insert(r);
                }
                continue;
            }
        };
        if !array_allowed {
            queued -= 1;
        }
        let (resolved, references) = resolve_action(doc, object)?;
        match &*resolved {
            Object::Dict(_) => {
                processed += 1;
                if processed + queued > MAX_CONTINUATION {
                    return Err(FormError::Invalid("the action chain exceeds the editing limit".into()));
                }
            }
            Object::Array(_) if array_allowed => {}
            Object::Null if array_allowed => continue,
            _ => return Err(FormError::Invalid("the action chain contains an invalid entry".into())),
        }
        if references.iter().any(|r| primary.contains(r) || active.contains(r)) {
            return Err(FormError::Invalid("the action chain contains a cycle".into()));
        }
        if references.iter().any(|r| completed.contains(r)) {
            if references.iter().any(|r| copied.contains(r)) {
                return Err(FormError::Invalid("the action chain repeats an action; its first action cannot be copied safely".into()));
            }
            completed.extend(references);
            continue;
        }
        if !references.is_empty() {
            active.extend(references.iter().copied());
            pending.push(ChainFrame::Leave(references));
        }
        if let Some(items) = resolved.as_array() {
            if processed.saturating_add(queued).saturating_add(items.len()) > MAX_CONTINUATION {
                return Err(FormError::Invalid("the action chain exceeds the editing limit".into()));
            }
            queued += items.len();
            pending.extend(items.iter().rev().cloned().map(|object| ChainFrame::Enter { object, array_allowed: false }));
        } else if let Some(action) = resolved.as_dict() {
            count += 1;
            if let Some(object) = action.get(b"Next") {
                pending.push(ChainFrame::Enter { object: object.clone(), array_allowed: true });
            }
        }
    }
    Ok(count)
}

fn action_type(doc: &Document, action: &Dict) -> Option<String> {
    action.get(b"S").and_then(|o| doc.resolve(o).as_name().map(|s| String::from_utf8_lossy(s).into_owned()))
}

pub fn catalog_action_script(doc: &Document, event: CatalogActionEvent) -> Result<CatalogActionScript, FormError> {
    let (_, aa) = catalog_actions(doc)?;
    let Some(action) = aa.get(event.key()).filter(|a| !matches!(&*doc.resolve(a), Object::Null)) else {
        return Ok(CatalogActionScript { chained_actions: Some(0), ..Default::default() });
    };
    let (resolved, references) = resolve_action(doc, action.clone())?;
    let d = resolved.as_dict().ok_or_else(|| FormError::Invalid("the catalog action is not a dictionary".into()))?;
    let kind = action_type(doc, d).unwrap_or_else(|| "Unknown".into());
    let script = (kind == "JavaScript").then(|| crate::script(doc, action, &mut crate::script_budget())).flatten();
    Ok(CatalogActionScript { action_type: Some(kind), script, chained_actions: continuation_count(doc, d.get(b"Next"), &references, false).ok() })
}

/// Remove only the first action, promoting its continuation. When the remaining actions are
/// siblings, retain their depth-first order without changing a shared first action dictionary.
fn promote_continuation(doc: &Document, next: Option<&Object>) -> Result<Option<Object>, FormError> {
    let Some(next) = next else { return Ok(None) };
    let resolved = doc.resolve(next);
    if matches!(&*resolved, Object::Null) {
        return Ok(None);
    }
    let Some(items) = resolved.as_array() else { return Ok(Some(next.clone())) };
    let Some((first, rest)) = items.split_first() else { return Ok(None) };
    if rest.is_empty() {
        return Ok(Some(first.clone()));
    }
    let first = doc.resolve(first);
    let mut first = first.as_dict().cloned().ok_or_else(|| FormError::Invalid("the first chained action is not a dictionary".into()))?;
    let mut continuation = match first.get(b"Next") {
        Some(next) if !matches!(&*doc.resolve(next), Object::Null) => doc.resolve(next).as_array().cloned().unwrap_or_else(|| vec![next.clone()]),
        _ => Vec::new(),
    };
    continuation.extend(rest.iter().cloned());
    first.set(b"Next".to_vec(), Object::Array(continuation));
    Ok(Some(Object::Dict(first)))
}

/// Set or remove the primary JavaScript on one catalog AA trigger. A non-script primary action
/// becomes the continuation of an added script. Existing chains and other catalog entries are
/// kept, and a removed script's continuation becomes the primary action.
pub fn set_catalog_action_script(doc: &mut Document, event: CatalogActionEvent, source: Option<&str>) -> Result<(), FormError> {
    if source.is_some_and(|s| s.len() > 256 * 1024) {
        return Err(FormError::Invalid("an edited JavaScript can be at most 256 KiB long".into()));
    }
    let (root, mut aa) = catalog_actions(doc)?;
    let previous = aa.get(event.key()).filter(|a| !matches!(&*doc.resolve(a), Object::Null)).cloned();
    let (mut action, references) = match &previous {
        Some(old) => {
            let (resolved, references) = resolve_action(doc, old.clone())?;
            (resolved.as_dict().cloned().ok_or_else(|| FormError::Invalid("the catalog action is not a dictionary".into()))?, references)
        }
        None => (Dict::new(), Vec::new()),
    };
    let was_script = action_type(doc, &action).as_deref() == Some("JavaScript");
    if source.is_none() && !was_script {
        return Ok(());
    }
    if was_script
        && let Some(source) = source
        && previous.as_ref().and_then(|action| crate::script(doc, action, &mut crate::script_budget())).as_deref() == Some(source)
    {
        return Ok(());
    }
    let next = action.get(b"Next");
    let unique = source.is_none() && next.is_some_and(|n| doc.resolve(n).as_array().is_some_and(|items| items.len() > 1));
    let count = continuation_count(doc, next, &references, unique)?;
    if source.is_some() && !was_script && previous.is_some() && count >= MAX_CONTINUATION {
        return Err(FormError::Invalid("the action chain exceeds the editing limit".into()));
    }
    let replacement = match source {
        Some(js) => {
            if !was_script {
                action = Dict::new();
                if let Some(old) = previous {
                    action.set(b"Next".to_vec(), old);
                }
            }
            action.set(b"S".to_vec(), Object::name("JavaScript"));
            action.set(b"JS".to_vec(), PdfString::text(js));
            Some(Object::Dict(action))
        }
        None => promote_continuation(doc, next)?,
    };
    match replacement {
        Some(action) => aa.set(event.key().to_vec(), action),
        None => {
            aa.remove(event.key());
        }
    }
    doc.update_dict(root, |catalog| {
        if aa.is_empty() {
            catalog.remove(b"AA");
        } else {
            catalog.set(b"AA".to_vec(), Object::Dict(aa));
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn javascript(source: &str, next: Option<Object>) -> Dict {
        let mut action = Dict::new();
        action.set(b"S".to_vec(), Object::name("JavaScript"));
        action.set(b"JS".to_vec(), PdfString::text(source));
        if let Some(next) = next {
            action.set(b"Next".to_vec(), next);
        }
        action
    }

    fn attach(doc: &mut Document, actions: Dict) {
        let root = doc.root().unwrap();
        let actions = doc.add(Object::Dict(actions));
        doc.update_dict(root, |d| d.set(b"AA".to_vec(), Object::Ref(actions))).unwrap();
    }

    #[test]
    fn edits_and_removal_keep_sibling_and_nested_actions_in_order_without_changing_shared_objects() {
        let mut doc = Document::new_empty();
        let inner = doc.add(Object::Dict(javascript("inner", None)));
        let first = doc.add(Object::Dict(javascript("first", Some(Object::Ref(inner)))));
        let second = doc.add(Object::Dict(javascript("second", None)));
        let mut old = javascript("old", Some(Object::Array(vec![Object::Ref(first), Object::Ref(second)])));
        old.set(b"Vendor".to_vec(), Object::Int(7));
        let primary = doc.add(Object::Dict(old));
        let mut actions = Dict::new();
        actions.set(b"WS".to_vec(), Object::Ref(primary));
        actions.set(b"WP".to_vec(), Object::Ref(primary));
        actions.set(b"Vendor".to_vec(), Object::Bool(true));
        attach(&mut doc, actions);
        let root = doc.root().unwrap();
        let open = Object::Dict(javascript("open", None));
        doc.update_dict(root, |d| d.set(b"OpenAction".to_vec(), open.clone())).unwrap();
        let read = |doc: &Document| catalog_action_script(doc, CatalogActionEvent::WillSave).unwrap();
        let runs = |doc: &Document| crate::document_action_scripts(doc, crate::DocumentTrigger::WillSave);
        assert_eq!(read(&doc).script.as_deref(), Some("old"));
        assert_eq!(read(&doc).chained_actions, Some(3));
        set_catalog_action_script(&mut doc, CatalogActionEvent::WillSave, Some("new")).unwrap();
        assert_eq!(runs(&doc), ["new", "first", "inner", "second"]);
        assert_eq!(crate::document_action_scripts(&doc, crate::DocumentTrigger::WillPrint), ["old", "first", "inner", "second"]);
        let (_, aa) = catalog_actions(&doc).unwrap();
        assert_eq!(doc.resolve(aa.get(b"WS").unwrap()).as_dict().unwrap().int(b"Vendor"), Some(7));
        set_catalog_action_script(&mut doc, CatalogActionEvent::WillSave, None).unwrap();
        assert_eq!(runs(&doc), ["first", "inner", "second"]);
        assert_eq!(read(&doc).chained_actions, Some(2));
        assert_eq!(doc.get(first).as_dict().unwrap().get(b"Next"), Some(&Object::Ref(inner)), "a shared action stays untouched");
        let (_, aa) = catalog_actions(&doc).unwrap();
        assert_eq!(aa.get(b"WP"), Some(&Object::Ref(primary)));
        assert_eq!(aa.get(b"Vendor"), Some(&Object::Bool(true)));
        assert_eq!(doc.get(root).as_dict().unwrap().get(b"OpenAction"), Some(&open));
    }

    #[test]
    fn adding_and_removing_a_script_restores_a_non_script_primary_action() {
        let mut doc = Document::new_empty();
        let mut action = Dict::new();
        action.set(b"S".to_vec(), Object::name("Named"));
        action.set(b"N".to_vec(), Object::name("NextPage"));
        let primary = doc.add(Object::Dict(action));
        let mut actions = Dict::new();
        actions.set(b"DP".to_vec(), Object::Ref(primary));
        attach(&mut doc, actions);
        let event = CatalogActionEvent::DidPrint;
        let original = catalog_action_script(&doc, event).unwrap();
        assert_eq!(original.action_type.as_deref(), Some("Named"));
        set_catalog_action_script(&mut doc, event, Some("new")).unwrap();
        let added = catalog_action_script(&doc, event).unwrap();
        assert_eq!(added.script.as_deref(), Some("new"));
        assert_eq!(added.chained_actions, Some(1));
        set_catalog_action_script(&mut doc, event, None).unwrap();
        assert_eq!(catalog_action_script(&doc, event).unwrap(), original);
        assert_eq!(catalog_actions(&doc).unwrap().1.get(b"DP"), Some(&Object::Ref(primary)));
    }

    #[test]
    fn null_catalog_entries_are_absent_and_array_containers_do_not_truncate_scripts() {
        let mut doc = Document::new_empty();
        let event = CatalogActionEvent::WillSave;
        let root = doc.root().unwrap();
        doc.update_dict(root, |d| d.set(b"AA".to_vec(), Object::Null)).unwrap();
        assert!(catalog_action_script(&doc, event).unwrap().action_type.is_none());
        let mut aa = Dict::new();
        aa.set(b"WS".to_vec(), Object::Null);
        aa.set(b"WC".to_vec(), Object::Dict(javascript("old", Some(Object::Null))));
        attach(&mut doc, aa);
        set_catalog_action_script(&mut doc, event, Some("ok")).unwrap();
        set_catalog_action_script(&mut doc, CatalogActionEvent::WillClose, None).unwrap();
        assert!(catalog_actions(&doc).unwrap().1.get(b"WC").is_none());
        let tail = Object::Array((0..MAX_CONTINUATION).map(|_| Object::Dict(javascript("tail", None))).collect());
        let first = Object::Dict(javascript("first", Some(tail)));
        assert_eq!(crate::scripting::chained_scripts(&doc, Some(first)).len(), MAX_CONTINUATION + 1);
    }

    #[test]
    fn malformed_or_primary_alias_cycles_are_refused_before_any_document_change() {
        let mut doc = Document::new_empty();
        let primary = doc.add(Object::Null);
        let alias = doc.add(Object::Ref(primary));
        doc.set(primary, Object::Dict(javascript("old", Some(Object::Ref(alias)))));
        let cyclic_child = doc.add(Object::Null);
        doc.set(cyclic_child, Object::Dict(javascript("cycle", Some(Object::Ref(cyclic_child)))));
        let nested = Object::Array(vec![Object::Array(vec![Object::Dict(javascript("bad", None))])]);
        let shared_array = doc.add(Object::Array(vec![Object::Dict(javascript("shared", None))]));
        // The array first appears as a valid /Next, then as an invalid array member. Encountering
        // the same indirect reference again must not bypass the structural check.
        let repeated_nested = Object::Array(vec![Object::Dict(javascript("first", Some(Object::Ref(shared_array)))), Object::Ref(shared_array)]);
        let mut actions = Dict::new();
        actions.set(b"WS".to_vec(), Object::Ref(primary));
        actions.set(b"WP".to_vec(), Object::Dict(javascript("other", Some(nested))));
        actions.set(b"WC".to_vec(), Object::Dict(javascript("close", Some(repeated_nested))));
        actions.set(b"DS".to_vec(), Object::Dict(javascript("save", Some(Object::Ref(cyclic_child)))));
        attach(&mut doc, actions);
        let root = doc.root().unwrap();
        let before = doc.get(root);
        for event in [CatalogActionEvent::WillSave, CatalogActionEvent::WillPrint, CatalogActionEvent::WillClose, CatalogActionEvent::DidSave] {
            assert_eq!(catalog_action_script(&doc, event).unwrap().chained_actions, None);
            for source in [Some("new"), None] {
                assert!(set_catalog_action_script(&mut doc, event, source).is_err());
                assert_eq!(doc.get(root), before);
            }
        }
    }
}

#[cfg(test)]
mod chain_budget_tests {
    use super::*;

    fn action(next: Option<Object>) -> Object {
        let mut d = Dict::new();
        d.set(b"S".to_vec(), Object::name("Named"));
        d.set(b"N".to_vec(), Object::name("NextPage"));
        if let Some(next) = next {
            d.set(b"Next".to_vec(), next);
        }
        Object::Dict(d)
    }

    #[test]
    fn arrays_and_linked_chains_share_the_action_budget() {
        let mut doc = Document::new_empty();
        let flat = Object::Array((0..MAX_CONTINUATION).map(|_| action(None)).collect());
        assert_eq!(continuation_count(&doc, Some(&flat), &[], false).unwrap(), MAX_CONTINUATION);
        let mut linked = None;
        for _ in 0..MAX_CONTINUATION {
            linked = Some(Object::Ref(doc.add(action(linked))));
        }
        assert_eq!(continuation_count(&doc, linked.as_ref(), &[], false).unwrap(), MAX_CONTINUATION);
        let too_many = Object::Array((0..=MAX_CONTINUATION).map(|_| action(None)).collect());
        assert!(continuation_count(&doc, Some(&too_many), &[], false).is_err());
        let too_long = Object::Ref(doc.add(action(linked)));
        assert!(continuation_count(&doc, Some(&too_long), &[], false).is_err());
    }

    #[test]
    fn a_completed_shared_action_is_not_a_cycle() {
        let mut doc = Document::new_empty();
        let shared = Object::Ref(doc.add(action(None)));
        let chain = Object::Array(vec![action(Some(shared.clone())), action(Some(shared))]);
        assert_eq!(continuation_count(&doc, Some(&chain), &[], false).unwrap(), 3);
        assert_eq!(continuation_count(&doc, Some(&chain), &[], true).unwrap(), 3);
        let copied = Object::Ref(doc.add(action(None)));
        let unsafe_chain = Object::Array(vec![copied.clone(), action(Some(copied))]);
        assert!(continuation_count(&doc, Some(&unsafe_chain), &[], true).is_err());
    }
}
