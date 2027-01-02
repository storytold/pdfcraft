// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! The `/AS` usage applications that make a layer's print or export state apply (§8.11.4.4).
//!
//! The engine combines every recommendation a Print-event application makes for a group, one per
//! category it names, and the group is on only if all are. So an application that is for the layer's
//! output state alone, naming only that state's category, is the one place the state is applied;
//! the layer is kept out of applications that also recommend something else (such as a view state).

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;
use crate::auto::{self, OUTPUT, RECOMMENDING};
use crate::slot::{Shared, Slot};

/// What editing one application for the event did.
struct Edited {
    /// It names only the event's category and lists the layer.
    applies: bool,
    /// It listed the layer and now lists nothing.
    emptied: bool,
}

/// List `layer` in the usage application for `event` that applies its own state (creating one if
/// there is none), or take it out of every application for `event`, dropping a direct one left with
/// no groups and an `/AS` left empty. Applications for other events, and other groups, are kept.
pub(crate) fn set_applied(
    doc: &mut Document,
    config: &mut Dict,
    event: &str,
    layer: ObjRef,
    listed: bool,
    shared: &Shared,
) -> Result<(), LayerError> {
    let Some(entry) = config.get(b"AS") else {
        if listed {
            config.set("AS", Object::Array(vec![usage_application(event, layer)]));
        }
        return Ok(());
    };
    let mut list = Slot::open(doc, Some(entry), shared)?;
    let Object::Array(entries) = &mut list.value else {
        if listed {
            list.value = Object::Array(vec![usage_application(event, layer)]);
            let list = list.close(doc)?;
            config.set("AS", list);
        }
        return Ok(());
    };
    // One application of its own lists the layer, so the others are not given it as well.
    let mut applied = listed && lists_in_own(doc, entries, event, layer);
    let mut kept = Vec::with_capacity(entries.len().saturating_add(1));
    for entry in std::mem::take(entries) {
        let mut app = Slot::open(doc, Some(&entry), shared)?;
        let mut keep = true;
        let dict = match &mut app.value {
            Object::Dict(d) => Some((d, false)),
            Object::Stream(s) => Some((&mut s.dict, true)),
            _ => None,
        };
        if let Some((d, stream)) = dict
            && auto::event_of(doc, d).as_deref() == Some(event.as_bytes())
        {
            let before = stream.then(|| d.clone());
            let edited = edit_application(doc, d, event, layer, (listed, !applied), shared)?;
            // The renderer reads a stream's dictionary, but an edit can't write a stream as one.
            if before.is_some_and(|b| b != *d) {
                return Err(LayerError::Damaged("a usage application that is a stream would have to change".into()));
            }
            applied |= edited.applies;
            keep = !edited.emptied;
        }
        if matches!(app.value, Object::Null) {
            kept.push(entry);
            continue;
        }
        let indirect = app.is_indirect();
        let app = app.close(doc)?;
        if keep || indirect {
            kept.push(app);
        }
    }
    if listed && !applied {
        kept.push(usage_application(event, layer));
    }
    *entries = kept;
    let drop_list = matches!(&list.value, Object::Array(a) if a.is_empty()) && !list.is_indirect();
    let list = list.close(doc)?;
    if drop_list {
        config.remove(b"AS");
    } else {
        config.set("AS", list);
    }
    Ok(())
}

/// Apply the edit to one application whose event is `event`.
/// `listed` is whether the layer is to be listed, and `may_add` whether this application may be
/// the one that gains it.
fn edit_application(
    doc: &mut Document,
    app: &mut Dict,
    event: &str,
    layer: ObjRef,
    (listed, may_add): (bool, bool),
    shared: &Shared,
) -> Result<Edited, LayerError> {
    let mut left = usize::MAX;
    let recommending: Vec<Vec<u8>> =
        auto::categories(doc, app, &OUTPUT, &mut left).into_iter().filter(|c| RECOMMENDING.contains(&c.as_slice())).collect();
    let own = !recommending.is_empty() && recommending.iter().all(|c| c == event.as_bytes());
    let mixed = !recommending.is_empty() && !own;
    let mut groups = Slot::open(doc, app.get(b"OCGs"), shared)?;
    let mut edited = Edited { applies: false, emptied: false };
    match &mut groups.value {
        Object::Array(a) => {
            let before = a.len();
            if !listed || mixed {
                a.retain(|o| o.as_ref() != Some(layer));
            } else if own && may_add && !a.iter().any(|o| o.as_ref() == Some(layer)) {
                a.push(Object::Ref(layer));
            }
            edited.emptied = a.is_empty() && a.len() != before;
            edited.applies = listed && own;
        }
        other if listed && own && may_add => {
            *other = Object::Array(vec![Object::Ref(layer)]);
            edited.applies = true;
        }
        _ => return Ok(edited),
    }
    let groups = groups.close(doc)?;
    app.set("OCGs", groups);
    Ok(edited)
}

/// A usage application (§8.11.4.4) applying `event`'s usage entry to `layer`.
fn usage_application(event: &str, layer: ObjRef) -> Object {
    let mut d = Dict::new();
    d.set("Event", Object::name(event));
    d.set("OCGs", Object::Array(vec![Object::Ref(layer)]));
    d.set("Category", Object::Array(vec![Object::name(event)]));
    Object::Dict(d)
}

/// Whether an application for `event` that is for its category alone lists `layer` where readers
/// read it; one past their budget does not count.
fn lists_in_own(doc: &Document, entries: &[Object], event: &str, layer: ObjRef) -> bool {
    let mut found = false;
    // Each application is classified once, however many of its groups name the layer.
    let mut classified: Option<(usize, bool)> = None;
    auto::walk_applied(doc, entries, event.as_bytes(), event.as_bytes(), &auto::OUTPUT, &mut |app, index, group| {
        if group != layer {
            return true;
        }
        let own = match classified {
            Some((at, own)) if at == index => own,
            _ => is_own(doc, app, event),
        };
        classified = Some((index, own));
        found = own;
        !found
    });
    found
}

/// Whether every category `app` recommends from is `event`'s own, and it has one.
fn is_own(doc: &Document, app: &Dict, event: &str) -> bool {
    let mut left = usize::MAX;
    let named = auto::categories(doc, app, &OUTPUT, &mut left);
    let mut recommending = named.iter().filter(|c| RECOMMENDING.contains(&c.as_slice())).peekable();
    recommending.peek().is_some() && recommending.all(|c| c.as_slice() == event.as_bytes())
}
