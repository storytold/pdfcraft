//! Ordinary AcroForm widgets belong to the document, not to an XFA layout pass.
use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::{MAX_FIELD_DEPTH, MAX_FIELDS_SEARCHED, MAX_KIDS_READ, MAX_PAGES_SEARCHED, NODE_KEY, SOM_KEY};
use crate::XfaError;

// Bound cyclic/shared page trees and repeated long annotation arrays independently of field count.
const MAX_PAGE_NODES: usize = 20_000;
const MAX_ANNOTS_READ: usize = 1 << 20;

pub(super) struct Kept {
    widgets: Vec<(usize, ObjRef)>,
    truncated: bool,
}

/// Classify through /Fields and /Kids, not just the widget dictionary: generated radio and
/// signature widgets may carry their ownership marker only on an ancestor field.
fn ordinary_widgets(doc: &Document, catalog: &Dict) -> (HashSet<u32>, bool) {
    let mut ordinary = HashSet::new();
    let mut generated = HashSet::new();
    let mut stack = Vec::new();
    let mut seen = HashSet::new();
    let mut read = 0usize;
    let mut truncated = false;
    let acro = catalog.get(b"AcroForm").map(|a| doc.resolve(a));
    let fields = acro.as_deref().and_then(Object::as_dict).and_then(|a| a.get(b"Fields")).map(|f| doc.resolve(f));
    if let Some(fields) = fields.as_deref().and_then(Object::as_array) {
        for field in fields.iter().take(MAX_FIELDS_SEARCHED) {
            if let Some(r) = field.as_ref() {
                stack.push((r, false, 0));
            }
        }
        read = fields.len().min(MAX_FIELDS_SEARCHED);
        truncated |= fields.len() > MAX_FIELDS_SEARCHED;
    }
    let mut visits = 0;
    while let Some((field, inherited, depth)) = stack.pop() {
        // A shared child can be reached through both kinds of field: generated ownership wins.
        if !seen.insert((field.num, inherited)) {
            continue;
        }
        if visits >= MAX_FIELDS_SEARCHED {
            truncated = true;
            break;
        }
        visits += 1;
        let number = field.num;
        let object = doc.get(field);
        let Some(d) = object.as_dict() else { continue };
        let owns = inherited || d.contains(SOM_KEY) || d.contains(NODE_KEY);
        if d.name(b"Subtype") == Some(b"Widget".as_slice()) {
            if owns {
                generated.insert(number);
            } else {
                ordinary.insert(number);
            }
        }
        let kids = d.get(b"Kids").map(|k| doc.resolve(k));
        let Some(kids) = kids.as_deref().and_then(Object::as_array) else { continue };
        if depth >= MAX_FIELD_DEPTH {
            truncated |= !kids.is_empty();
            continue;
        }
        let room = MAX_KIDS_READ.saturating_sub(read).min(MAX_FIELDS_SEARCHED.saturating_sub(stack.len()));
        truncated |= kids.len() > room;
        for kid in kids.iter().take(room) {
            if let Some(r) = kid.as_ref() {
                stack.push((r, owns, depth + 1));
            }
        }
        read += kids.len().min(room);
    }
    ordinary.retain(|r| !generated.contains(r));
    (ordinary, truncated)
}

pub(super) fn capture(doc: &Document, catalog: &Dict, pages: ObjRef) -> Kept {
    let (ordinary, mut truncated) = ordinary_widgets(doc, catalog);
    if ordinary.is_empty() {
        return Kept { widgets: Vec::new(), truncated };
    }
    let mut widgets = Vec::new();
    let mut stack = vec![(pages, 0)];
    let mut seen_pages = HashSet::new();
    let mut seen_widgets = HashSet::new();
    let mut page_index = 0;
    let mut nodes = 0;
    let mut read = 0usize;
    while let Some((page, depth)) = stack.pop() {
        if !seen_pages.insert(page.num) {
            continue;
        }
        nodes += 1;
        if nodes > MAX_PAGE_NODES || page_index >= MAX_PAGES_SEARCHED {
            truncated = true;
            break;
        }
        let object = doc.get(page);
        let Some(d) = object.as_dict() else { continue };
        if d.name(b"Type") == Some(b"Page".as_slice()) {
            let annots = d.get(b"Annots").map(|a| doc.resolve(a));
            if let Some(annots) = annots.as_deref().and_then(Object::as_array) {
                let room = MAX_ANNOTS_READ.saturating_sub(read);
                truncated |= annots.len() > room;
                for annot in annots.iter().take(room).filter_map(Object::as_ref) {
                    if ordinary.contains(&annot.num) && seen_widgets.insert(annot.num) {
                        widgets.push((page_index, annot));
                    }
                }
                read += annots.len().min(room);
            }
            page_index += 1;
        } else if let Some(kids) = d.get(b"Kids").map(|k| doc.resolve(k)) {
            let Some(kids) = kids.as_array() else { continue };
            // An unvisited subtree has an unknown leaf count. Continuing with later siblings
            // would attach their widgets to guessed page indices; keep only the known prefix.
            if depth >= MAX_FIELD_DEPTH && !kids.is_empty() {
                truncated = true;
                break;
            }
            let room = MAX_PAGE_NODES.saturating_sub(nodes + stack.len());
            if kids.len() > room {
                truncated = true;
                break;
            }
            stack.extend(kids.iter().take(room).rev().filter_map(Object::as_ref).map(|r| (r, depth + 1)));
        }
    }
    Kept { widgets, truncated }
}

impl Kept {
    pub(super) fn restore(self, doc: &mut Document, pages: &[Object], warnings: &mut Vec<String>) -> Result<(), XfaError> {
        if self.truncated {
            warnings.push("The ordinary form widget scan reached its safety limit; some widgets may not have been carried to the new pages.".into());
        }
        if pages.is_empty() {
            if !self.widgets.is_empty() {
                return Err(XfaError::Malformed("cannot carry form widgets to an empty layout".into()));
            }
            return Ok(());
        }
        let mut by_page: HashMap<usize, Vec<ObjRef>> = HashMap::new();
        let mut moved = 0;
        for (index, widget) in self.widgets {
            let destination = index.min(pages.len() - 1);
            moved += usize::from(destination != index);
            by_page.entry(destination).or_default().push(widget);
        }
        for (index, widgets) in by_page {
            let Some(page) = pages.get(index).and_then(Object::as_ref) else { continue };
            let object = doc.get(page);
            let mut annots =
                object.as_dict().and_then(|d| d.get(b"Annots")).map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
            for widget in widgets {
                doc.update_dict(widget, |d| {
                    d.set(b"P".to_vec(), Object::Ref(page));
                    // This widget's old parent belonged to the replaced page tree.
                    d.remove(b"StructParent");
                })?;
                annots.push(Object::Ref(widget));
            }
            doc.update_dict(page, |d| d.set(b"Annots".to_vec(), Object::Array(annots)))?;
        }
        if moved > 0 {
            warnings.push(format!("Moved {moved} ordinary form widget(s) from removed pages to the last page."));
        }
        Ok(())
    }
}
