//! The `/AS` usage applications that make a layer's print or export state apply (§8.11.4.4).
//!
//! The engine combines every recommendation a Print-event application makes for a group, one per
//! category it names, and the group is on only if all are. So an application that is for the layer's
//! output state alone, naming only that state's category, is the one place the state is applied;
//! the layer is kept out of applications that also recommend something else (such as a view state).

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;
use crate::auto::{self, OUTPUT};
use crate::slot::{Shared, Slot};

/// Category names that give a recommendation when printing.
const RECOMMENDING: [&[u8]; 3] = [b"Print", b"View", b"Export"];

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
    let mut list = Slot::open(doc, Some(entry), shared);
    let Object::Array(entries) = &mut list.value else {
        if listed {
            list.value = Object::Array(vec![usage_application(event, layer)]);
            let list = list.close(doc)?;
            config.set("AS", list);
        }
        return Ok(());
    };
    let mut applied = false;
    let mut kept = Vec::with_capacity(entries.len().saturating_add(1));
    for entry in std::mem::take(entries) {
        let mut app = Slot::open(doc, Some(&entry), shared);
        let mut keep = true;
        if let Object::Dict(d) = &mut app.value
            && auto::event_of(doc, d).as_deref() == Some(event.as_bytes())
        {
            let edited = edit_application(doc, d, event, layer, listed, shared)?;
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
fn edit_application(doc: &mut Document, app: &mut Dict, event: &str, layer: ObjRef, listed: bool, shared: &Shared) -> Result<Edited, LayerError> {
    let mut left = usize::MAX;
    let recommending: Vec<Vec<u8>> =
        auto::categories(doc, app, &OUTPUT, &mut left).into_iter().filter(|c| RECOMMENDING.contains(&c.as_slice())).collect();
    let own = !recommending.is_empty() && recommending.iter().all(|c| c == event.as_bytes());
    let mixed = !recommending.is_empty() && !own;
    let mut groups = Slot::open(doc, app.get(b"OCGs"), shared);
    let mut edited = Edited { applies: false, emptied: false };
    match &mut groups.value {
        Object::Array(a) => {
            let before = a.len();
            if !listed || mixed {
                a.retain(|o| o.as_ref() != Some(layer));
            } else if own && !a.iter().any(|o| o.as_ref() == Some(layer)) {
                a.push(Object::Ref(layer));
            }
            edited.emptied = a.is_empty() && a.len() != before;
            edited.applies = listed && own;
        }
        other if listed && own => {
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
