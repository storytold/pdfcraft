// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Usage applications (`/AS`) of the default configuration (ISO 32000-2 §8.11.4.4), read within
//! the limits of the code that applies them.

use std::collections::HashSet;
use std::ops::ControlFlow;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// How much of `/AS` a reader looks at: applications, categories in each, and items (groups,
/// and categories too when `spend_categories`) over all applications together.
pub(crate) struct Caps {
    applications: usize,
    categories: usize,
    items: usize,
    spend_categories: bool,
    single_name: bool,
    /// Category names count only when written directly, not through a reference.
    direct_names: bool,
}

/// The View event as the renderer's layer inspector reads it.
pub(crate) const VIEW: Caps =
    Caps { applications: 256, categories: 16, items: 4096, spend_categories: false, single_name: false, direct_names: true };

/// The Print and Export events as the engine reads them when printing: groups and category names
/// share one budget, and a lone category name stands for an array of one.
pub(crate) const OUTPUT: Caps =
    Caps { applications: 1024, categories: usize::MAX, items: 65_536, spend_categories: true, single_name: true, direct_names: false };

/// The category names of `application`, within `caps` and the `left` items of its budget.
pub(crate) fn categories(doc: &Document, application: &Dict, caps: &Caps, left: &mut usize) -> Vec<Vec<u8>> {
    let value = doc.resolve(application.get(b"Category").unwrap_or(&Object::Null));
    match &*value {
        Object::Array(names) => {
            let mut count = names.len().min(caps.categories);
            if caps.spend_categories {
                count = count.min(*left);
                *left -= count;
            }
            names
                .iter()
                .take(count)
                .filter_map(|n| match n {
                    Object::Name(n) => Some(n.to_vec()),
                    other if !caps.direct_names => doc.resolve(other).as_name().map(<[u8]>::to_vec),
                    _ => None,
                })
                .collect()
        }
        Object::Name(n) if caps.single_name => vec![n.to_vec()],
        _ => Vec::new(),
    }
}

/// Category names that give a recommendation when printing.
pub(crate) const RECOMMENDING: [&[u8]; 3] = [b"Print", b"View", b"Export"];

/// The name in `application`'s `/Event`.
pub(crate) fn event_of(doc: &Document, application: &Dict) -> Option<Vec<u8>> {
    doc.resolve(application.get(b"Event").unwrap_or(&Object::Null)).as_name().map(<[u8]>::to_vec)
}

/// Whether an application in `config`'s `/AS` for `event` with `category` among its categories
/// lists `layer`, so the group's usage for that category applies to it.
pub(crate) fn applies(doc: &Document, config: &Dict, event: &[u8], category: &[u8], layer: ObjRef, caps: &Caps) -> bool {
    applied_groups(doc, config, event, category, caps).contains(&layer)
}

/// The groups [`applies`] is true for.
pub(crate) fn applied_groups(doc: &Document, config: &Dict, event: &[u8], category: &[u8], caps: &Caps) -> HashSet<ObjRef> {
    let mut found = HashSet::new();
    let Some(list) = config.get(b"AS").map(|a| doc.resolve(a)) else { return found };
    walk_applied(doc, list.as_array().map_or(&[][..], Vec::as_slice), event, category, caps, &mut |_, _, group| {
        found.insert(group);
        ControlFlow::Continue(())
    });
    found
}

/// Calls `visit` with each application and group of `list` that [`applies`] is true for, as many
/// as a reader reads within `caps`; `visit` returning `Break` ends the walk.
pub(crate) fn walk_applied(
    doc: &Document,
    list: &[Object],
    event: &[u8],
    category: &[u8],
    caps: &Caps,
    visit: &mut dyn FnMut(&Dict, usize, ObjRef) -> ControlFlow<()>,
) {
    let mut left = caps.items;
    for (index, application) in list.iter().enumerate().take(caps.applications) {
        let application = doc.resolve(application);
        let Some(application) = application.as_dict() else { continue };
        if event_of(doc, application).as_deref() != Some(event) {
            continue;
        }
        let names = categories(doc, application, caps, &mut left);
        let requested = names.iter().any(|c| c == category);
        // Printing reads the groups of a Print application for any category it recommends from, so
        // those groups use up the budget even when `category` is not among them.
        let spent = caps.spend_categories && event == b"Print" && names.iter().any(|c| RECOMMENDING.contains(&c.as_slice()));
        if !requested && !spent {
            continue;
        }
        let groups = doc.resolve(application.get(b"OCGs").unwrap_or(&Object::Null));
        for group in groups.as_array().into_iter().flatten() {
            let Some(rest) = left.checked_sub(1) else { return };
            left = rest;
            if let (true, Some(group)) = (requested, group.as_ref())
                && visit(application, index, group).is_break()
            {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn application(groups: &[ObjRef]) -> Object {
        let mut d = Dict::new();
        d.set("Event", Object::name("Print"));
        d.set("Category", Object::Array(vec![Object::name("Print")]));
        d.set("OCGs", Object::Array(groups.iter().map(|g| Object::Ref(*g)).collect()));
        Object::Dict(d)
    }

    /// The View reader takes only the names written in `/Category`; the output readers follow references.
    #[test]
    fn the_view_reader_ignores_a_category_held_by_reference() {
        let mut doc = Document::new_empty();
        let name = doc.add(Object::name("View"));
        let mut d = Dict::new();
        d.set("Category", Object::Array(vec![Object::Ref(name), Object::name("Zoom")]));
        let found = |caps: &Caps| categories(&doc, &d, caps, &mut 100);
        assert_eq!(found(&VIEW), vec![b"Zoom".to_vec()]);
        assert_eq!(found(&OUTPUT), vec![b"View".to_vec(), b"Zoom".to_vec()]);
    }

    #[test]
    fn the_walk_ends_when_the_visitor_says_so_and_otherwise_reads_every_group() {
        let mut doc = Document::new_empty();
        let group = doc.add(Object::Dict(Dict::new()));
        let list = vec![application(&[group, group]), application(&[group, group])];
        let (mut all, mut first) = (0, 0);
        walk_applied(&doc, &list, b"Print", b"Print", &OUTPUT, &mut |_, _, _| {
            all += 1;
            ControlFlow::Continue(())
        });
        walk_applied(&doc, &list, b"Print", b"Print", &OUTPUT, &mut |_, _, _| {
            first += 1;
            ControlFlow::Break(())
        });
        assert_eq!((all, first), (4, 1));
    }
}
