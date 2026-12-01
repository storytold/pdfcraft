//! Discard Objects: every ECMAScript action and the document-level `/JavaScript` name tree
//! (ISO 32000-2 §7.7.4, Table 32). The links, bookmarks and other actions that ran them stay;
//! a removed action's `/Next` actions take its place, so the rest of a chain still runs in
//! order. A rendition action that has both `/JS` and the `/OP` fallback keeps `/OP`
//! (§12.6.4.14).

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::{OptimizeError, form_actions};

/// The JavaScript actions (`/S /JavaScript`).
pub(crate) struct JavaScript;

impl form_actions::ActionKind for JavaScript {
    fn is(doc: &Document, d: &Dict) -> bool {
        d.get(b"S").is_some_and(|s| doc.resolve(s).as_name().is_some_and(|s| s == b"JavaScript"))
    }
}

/// A rendition action that holds a `/JS`.
pub(crate) struct RenditionWithJs;

impl form_actions::ActionKind for RenditionWithJs {
    fn is(doc: &Document, d: &Dict) -> bool {
        is_rendition_with_js(doc, d)
    }
}

/// A rendition action left with no `/OP` fallback: its `/JS` is gone, so it has nothing to do.
pub(crate) struct RenditionWithoutOp;

impl form_actions::ActionKind for RenditionWithoutOp {
    fn is(doc: &Document, d: &Dict) -> bool {
        d.get(b"S").is_some_and(|s| doc.resolve(s).as_name().is_some_and(|s| s == b"Rendition")) && d.get(b"OP").is_none()
    }
}

/// What a "remove all JavaScript" took out, by location.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JavaScriptReport {
    /// Entries of the document-level `/JavaScript` name tree.
    pub document_scripts: usize,
    /// JavaScript actions removed from action entries, counted once each.
    pub actions: usize,
    /// Rendition actions whose `/JS` was removed (the `/OP` fallback, when present, stays).
    pub renditions: usize,
}

impl JavaScriptReport {
    /// The total number of scripts removed.
    pub fn total(&self) -> usize {
        self.document_scripts + self.actions + self.renditions
    }
}

/// How many scripts the document holds, by location. Read-only: it does not change the
/// document.
pub fn count(doc: &Document) -> JavaScriptReport {
    JavaScriptReport {
        document_scripts: document_scripts_count(doc),
        actions: form_actions::count_with::<JavaScript>(doc),
        renditions: form_actions::count_with::<RenditionWithJs>(doc),
    }
}

/// Remove every ECMAScript action and the document-level `/JavaScript` name tree. Returns how
/// many scripts the document held, by location. Fails with [`OptimizeError::ActionLimit`] when
/// an object holds an action more than 64 direct objects deep, chains actions more than 64
/// deep, or makes the walk look at more than the action limits.
pub fn discard(doc: &mut Document) -> Result<JavaScriptReport, OptimizeError> {
    let document_scripts = document_scripts_count(doc);
    remove_document_scripts(doc);
    let actions = form_actions::discard_with::<JavaScript>(doc)?;
    // Take the `/JS` out of every rendition action; the `/OP` fallback, when present, stays.
    let renditions = remove_rendition_js(doc);
    // A rendition left with no `/OP` has nothing to do: take the whole action out.
    form_actions::discard_with::<RenditionWithoutOp>(doc)?;
    Ok(JavaScriptReport { document_scripts, actions, renditions })
}

/// Remove every ECMAScript action and the document-level `/JavaScript` name tree when `on`;
/// 0 otherwise.
pub(crate) fn discard_if(on: bool, doc: &mut Document) -> Result<usize, OptimizeError> {
    if on {
        discard(doc).map(|r| r.total())
    } else {
        Ok(0)
    }
}

/// Whether `d` is a rendition action that holds a `/JS`.
fn is_rendition_with_js(doc: &Document, d: &Dict) -> bool {
    d.get(b"S").is_some_and(|s| doc.resolve(s).as_name().is_some_and(|s| s == b"Rendition")) && d.get(b"JS").is_some()
}

/// The entries of the document-level `/JavaScript` name tree, 0 when there is none.
fn document_scripts_count(doc: &Document) -> usize {
    let Some(root) = doc.root() else { return 0 };
    let root_obj = doc.get(root);
    let Some(cat) = root_obj.as_dict() else { return 0 };
    let Some(names_ref) = cat.get(b"Names") else { return 0 };
    let names_obj = doc.resolve(names_ref);
    let Some(names) = names_obj.as_dict() else { return 0 };
    let Some(tree_ref) = names.get(b"JavaScript") else { return 0 };
    let tree_obj = doc.resolve(tree_ref);
    let Some(tree) = tree_obj.as_dict() else { return 0 };
    name_tree_len(doc, tree)
}

/// Take the document-level `/JavaScript` name tree out of the catalog.
fn remove_document_scripts(doc: &mut Document) {
    let Some(root) = doc.root() else { return };
    let cat = doc.get(root).as_dict().cloned().unwrap_or_default();
    match cat.get(b"Names") {
        Some(Object::Ref(r)) => {
            // The `/Names` is an indirect object: modify it in place, so shared references see
            // the change.
            let _ = doc.update_dict(*r, |n| {
                let _ = n.remove(b"JavaScript");
            });
        }
        Some(Object::Dict(n)) => {
            // The `/Names` is a direct object: modify the catalog in place.
            let mut names = n.clone();
            names.remove(b"JavaScript");
            let mut cat = cat;
            if names.is_empty() {
                cat.remove(b"Names");
            } else {
                cat.set(b"Names".to_vec(), Object::Dict(names));
            }
            doc.set(root, Object::Dict(cat));
        }
        _ => {}
    }
}

/// Take the `/JS` out of every rendition action. Returns how many had one. A rendition
/// action's `/OP` fallback, when present, stays.
fn remove_rendition_js(doc: &mut Document) -> usize {
    let mut removed = 0;
    for &num in &doc.object_numbers() {
        let r = ObjRef { num, generation: doc.generation(num) };
        let held = doc.get(r);
        let mut obj = match &*held {
            o @ (Object::Dict(_) | Object::Array(_)) => o.clone(),
            _ => continue,
        };
        let changed = clean_rendition(doc, &mut obj, 0, &mut removed);
        if changed {
            doc.set(r, obj);
        }
    }
    removed
}

/// Take the `/JS` out of the rendition actions in `o` and of the direct objects inside it.
/// Returns whether `o` changed.
fn clean_rendition(doc: &Document, o: &mut Object, depth: usize, removed: &mut usize) -> bool {
    if depth > 64 {
        return false;
    }
    match o {
        Object::Dict(d) => {
            let mut changed = false;
            if is_rendition_with_js(doc, d) {
                d.remove(b"JS");
                *removed += 1;
                changed = true;
            }
            let keys: Vec<Vec<u8>> = d.iter().map(|(k, _)| k.to_vec()).collect();
            for key in keys {
                if let Some(v) = d.get_mut(&key)
                    && clean_rendition(doc, v, depth + 1, removed)
                {
                    changed = true;
                }
            }
            changed
        }
        Object::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                if clean_rendition(doc, item, depth + 1, removed) {
                    changed = true;
                }
            }
            changed
        }
        _ => false,
    }
}

/// The most name-tree nodes one count reads.
const NAME_TREE_NODE_BUDGET: usize = 100_000;

/// Entries of a name tree (`/Names` leaves, `/Kids` recursion). Each indirect node is read once,
/// however many `/Kids` arrays list it, so shared or cyclic kids cost one step per node rather
/// than one per path. Depth and a total step budget bound the rest.
fn name_tree_len(doc: &Document, node: &Dict) -> usize {
    let (mut seen, mut visited) = (std::collections::HashSet::new(), 0);
    name_tree_len_seen(doc, node, 0, &mut seen, &mut visited)
}

fn name_tree_len_seen(doc: &Document, node: &Dict, depth: usize, seen: &mut std::collections::HashSet<ObjRef>, visited: &mut usize) -> usize {
    *visited = visited.saturating_add(1);
    if depth > 32 || *visited > NAME_TREE_NODE_BUDGET {
        return 0;
    }
    let leaves = node.get(b"Names").and_then(|n| doc.resolve(n).as_array().map(|a| a.len() / 2)).unwrap_or(0);
    let mut n = leaves;
    let kids = node.get(b"Kids").map(|k| doc.resolve(k));
    for k in kids.as_deref().and_then(Object::as_array).map_or(&[][..], Vec::as_slice) {
        if *visited > NAME_TREE_NODE_BUDGET {
            break;
        }
        let held;
        let kid = match k {
            Object::Ref(r) if !seen.insert(*r) => None,
            Object::Ref(r) => {
                held = doc.get(*r);
                held.as_dict()
            }
            other => other.as_dict(),
        };
        match kid {
            Some(kid) => n = n.saturating_add(name_tree_len_seen(doc, kid, depth + 1, seen, visited)),
            None => *visited = visited.saturating_add(1),
        }
    }
    n
}
