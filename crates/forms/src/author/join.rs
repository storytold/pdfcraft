//! Checkboxes and radio buttons named alike share one field and its value (ISO 32000-2
//! §12.7.5.2). Each widget's on-state controls its appearance. A checkbox may additionally
//! have an export string in the field's /Opt array.

use std::collections::{HashMap, HashSet};

use super::lifecycle::{drop_from_calculation_order, split_merged, split_triggers};
use super::tree::{ancestor_sets, detach, list_of};
use super::{Dict, Document, Field, FieldKind, FormError, ObjRef, Object, invalid};

/// The keys a field that is also its own widget sheds when it becomes only a widget. Its `/AA`
/// keeps only the widget's own triggers.
const FIELD_ONLY_KEYS: [&[u8]; 15] = [b"T", b"FT", b"Kids", b"Ff", b"V", b"DV", b"Opt", b"TU", b"TM", b"MaxLen", b"Q", b"DS", b"RV", b"TI", b"I"];

/// Whether `field` holds or inherits `/Opt`, which its buttons' export values index (ISO 32000-2 §12.7.5.2).
fn has_opt(doc: &Document, field: ObjRef) -> bool {
    doc.get(field).as_dict().and_then(|d| d.get(b"Opt")).is_some_and(|v| !matches!(*doc.resolve(v), Object::Null))
        || ancestor_sets(doc, field, b"Opt")
}

/// Refuse what [`join_button_group`] can't do, before anything is written.
pub(super) fn check_join(doc: &Document, f: &Field, target: &Field) -> Result<(), FormError> {
    for x in [f, target] {
        if has_opt(doc, x.obj) {
            if x.kind == FieldKind::Radio {
                return invalid(format!("{} lists its export values in /Opt, so its buttons can't move between groups", x.name));
            }
            if x.options.len() != x.widgets.len() {
                return invalid(format!("{} has a different number of export values and widgets", x.name));
            }
        }
        if x.widgets.is_empty() {
            return invalid(format!("{} has no button", x.name));
        }
    }
    if target.locked() {
        return invalid(format!("{} is locked: unlock it first", target.name));
    }
    Ok(())
}

struct JoinedChoices {
    /// Appearance state for each incoming widget, in its existing order.
    states: Vec<Option<String>>,
    /// Combined export values in the final /Kids order, when either checkbox field has /Opt.
    options: Option<Vec<Object>>,
}

fn joined_choices(f: &Field, target: &Field) -> Result<JoinedChoices, FormError> {
    let mut occupied: HashSet<_> = target.widgets.iter().filter_map(|w| w.on_state.clone()).collect();
    let mut reserved = occupied.clone();
    reserved.extend(f.widgets.iter().filter_map(|w| w.on_state.clone()));
    let mut options = (f.kind == FieldKind::CheckBox && (!f.options.is_empty() || !target.options.is_empty())).then(Vec::new);
    let mut target_exports = HashMap::new();
    if let Some(options) = &mut options {
        for (i, w) in target.widgets.iter().enumerate() {
            let (Some(export), Some(state)) = (target.export_of(i), w.on_state.as_ref()) else {
                return invalid(format!("{} has a checkbox without an on state", target.name));
            };
            options.push(Object::String(super::PdfString::text(export)));
            target_exports.insert(export, state);
            reserved.insert(export.to_owned());
        }
        reserved.extend(f.options.iter().map(|(export, _)| export.clone()));
    }
    let mut candidates = (1..=reserved.len().saturating_add(f.widgets.len()).saturating_add(1)).map(|i| format!("Choice{i}"));
    let mut states = Vec::with_capacity(f.widgets.len());
    let mut incoming = HashMap::<&str, String>::new();
    for (i, w) in f.widgets.iter().enumerate() {
        let Some(old) = &w.on_state else {
            if options.is_some() {
                return invalid(format!("{} has a checkbox without an on state", f.name));
            }
            states.push(None);
            continue;
        };
        let export = f.export_of(i).unwrap_or(old);
        let explicit = !f.options.is_empty();
        let state = if let Some(state) = incoming.get(export) {
            state.clone()
        } else if let Some(state) = target_exports.get(export).filter(|_| explicit) {
            // An explicitly repeated export represents the same checked choice.
            (*state).clone()
        } else if f.kind == FieldKind::CheckBox && options.is_none() && target.widgets.iter().any(|w| w.on_state.as_ref() == Some(old)) {
            // Without /Opt a checkbox exports its on state: the same one is the same choice, so
            // the two are checked and cleared together, as in the reference application (#9915).
            old.clone()
        } else if occupied.contains(old) || target_exports.contains_key(old.as_str()) {
            candidates.find(|name| !reserved.contains(name)).ok_or_else(|| FormError::Invalid(format!("no free button state for {old}")))?
        } else {
            old.clone()
        };
        if let Some(options) = &mut options {
            let value = if !explicit && target_exports.contains_key(export) { state.as_str() } else { export };
            options.push(Object::String(super::PdfString::text(value)));
        }
        incoming.insert(export, state.clone());
        occupied.insert(state.clone());
        states.push(Some(state));
    }
    Ok(JoinedChoices { states, options })
}

/// Move the widgets of `f` to `target`. The destination keeps its value, defaults and
/// field properties. Prepare the new appearances before detaching anything from the tree.
pub(super) fn join_button_group(doc: &mut Document, f: &Field, target: &Field) -> Result<(), FormError> {
    let choices = joined_choices(f, target)?;
    let selected = target.value.first().filter(|v| target.widgets.iter().any(|w| w.on_state.as_ref() == Some(*v)));
    let mut moved = Vec::with_capacity(f.widgets.len());
    for (w, mut state) in f.widgets.iter().zip(choices.states) {
        let mut d = doc.get(w.obj).as_dict().cloned().unwrap_or_default();
        if w.obj == f.obj {
            for k in FIELD_ONLY_KEYS {
                d.remove(k);
            }
            let aa = d.get(b"AA").and_then(|a| doc.resolve(a).as_dict().cloned());
            match aa.as_ref().map(split_triggers) {
                Some((Some(widget_aa), _)) => d.set(b"AA".to_vec(), Object::Dict(widget_aa)),
                Some((None, _)) => {
                    d.remove(b"AA");
                }
                None => {}
            }
        }
        if let (Some(old), Some(new)) = (&w.on_state, &state)
            && old != new
            && !rename_state(doc, &mut d, old, new)
        {
            if f.kind == FieldKind::CheckBox {
                return invalid(format!("the checkbox appearance for {old} could not be renamed"));
            }
            state = Some(old.clone());
        }
        let on = state.is_some() && state.as_ref() == selected;
        let shown = match (&state, on) {
            (Some(s), true) => Object::Name(crate::name_bytes(s)),
            _ => Object::name("Off"),
        };
        d.set(b"AS".to_vec(), shown);
        d.set(b"Parent".to_vec(), Object::Ref(target.obj));
        moved.push((w.obj, d));
    }
    if let [only] = target.widgets.as_slice()
        && only.obj == target.obj
    {
        split_merged(doc, target, only)?;
    }
    detach(doc, f.obj)?;
    drop_from_calculation_order(doc, |r| r == f.obj)?;
    // /Kids may be indirect. Keep the existing widgets in order for /Opt.
    let mut list = list_of(doc, target.obj, b"Kids");
    for (obj, widget) in moved {
        doc.set(obj, Object::Dict(widget));
        list.push(Object::Ref(obj));
    }
    doc.update_dict(target.obj, |d| {
        d.set(b"Kids".to_vec(), Object::Array(list));
        if let Some(options) = choices.options {
            d.set(b"Opt".to_vec(), Object::Array(options));
        }
    })?;
    Ok(())
}

/// Rename the appearance state `old` to `new` in the widget dictionary `d` (`/AP` `/N`, `/D`,
/// `/R`). A shared `/AP` or state dictionary is copied into `d` rather than renamed for its other
/// users. Whether `/N` had the state: when it didn't, nothing is changed.
pub(super) fn rename_state(doc: &Document, d: &mut Dict, old: &str, new: &str) -> bool {
    let (old, new) = (crate::name_bytes(old), crate::name_bytes(new));
    let Some(mut ap) = d.get(b"AP").and_then(|a| doc.resolve(a).as_dict().cloned()) else { return false };
    let states = |ap: &Dict, key: &[u8]| ap.get(key).and_then(|s| doc.resolve(s).as_dict().cloned());
    if !states(&ap, b"N").is_some_and(|n| n.contains(&old)) {
        return false;
    }
    for key in [&b"N"[..], b"D", b"R"] {
        let Some(mut sub) = states(&ap, key) else { continue };
        if let Some(v) = sub.remove(&old) {
            sub.set(new.clone(), v);
            ap.set(key.to_vec(), Object::Dict(sub));
        }
    }
    d.set(b"AP".to_vec(), Object::Dict(ap));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_opt_ignores_null_and_detects_inherited_opt() {
        let mut doc = Document::new_empty();
        let mut parent = Dict::new();
        parent.set(b"Opt".to_vec(), Object::Array(vec![]));
        let parent_ref = doc.add(Object::Dict(parent));

        let mut f_null = Dict::new();
        f_null.set(b"Opt".to_vec(), Object::Null);
        let f_null_ref = doc.add(Object::Dict(f_null));
        assert!(!has_opt(&doc, f_null_ref));

        let mut f_inherited = Dict::new();
        f_inherited.set(b"Parent".to_vec(), Object::Ref(parent_ref));
        let f_inherited_ref = doc.add(Object::Dict(f_inherited));
        assert!(has_opt(&doc, f_inherited_ref));
    }
}
