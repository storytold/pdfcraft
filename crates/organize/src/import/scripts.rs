//! Document-level scripts (`/Names /JavaScript`) that come along with copied pages: they define
//! the functions the pages' fields call, so a form without them stops calculating and
//! formatting (#8731).
//!
//! They are code that runs when the document opens, so what came along is always reported
//! ([`DocumentScripts`]), and some of a file's pages bring them only when one of those pages
//! holds a script that could call them.

use super::carry::{number_duplicates, write_name_tree};
use super::copy::Copier;
use super::{Document, HashMap, HashSet, Imported, ObjRef, Object, OrganizeError};

/// What became of the document-level scripts of a file whose pages were copied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentScripts {
    /// How many came along: they run as the document's own from now on.
    pub carried: usize,
    /// Those among them whose name was taken (old → new). The names only order the scripts.
    pub renamed: Vec<(String, String)>,
    /// How many stayed behind: no copied page has a script that could call them, the file runs
    /// them only in viewers that can't show its XFA form, or the document's own script list is
    /// too damaged to add to.
    pub left_behind: usize,
}

impl DocumentScripts {
    /// Whether the file had no document-level scripts.
    pub fn is_empty(&self) -> bool {
        self.carried == 0 && self.left_behind == 0
    }
}

/// The document-level scripts gathered from the files copied into a document, to be added to its
/// own once all of them are in.
#[derive(Default)]
pub(super) struct ScriptMerge {
    /// The scripts to add: each name as its file wrote it, and the copied action.
    entries: Vec<(Vec<u8>, Object)>,
    /// Every file, by title, in the order added.
    files: Vec<(String, DocumentScripts)>,
}

impl ScriptMerge {
    /// Copy the document-level scripts of `src`, whose pages `src_pages` were `imported` into
    /// `dst`, when they should come along.
    pub(super) fn add(
        &mut self,
        dst: &mut Document,
        title: &str,
        src: &Document,
        src_pages: &[usize],
        imported: &Imported,
    ) -> Result<(), OrganizeError> {
        let mut file = DocumentScripts::default();
        // A tree longer than the walk reads gives the scripts the app runs in the file itself.
        let (mut scripts, _) = pdfcraft_forms::document_script_entries(src);
        scripts.retain(|(_, action)| is_script(src, action));
        let comes = !scripts.is_empty()
            && !runs_only_without_xfa(src)
            && (src_pages.iter().collect::<HashSet<_>>().len() == crate::page_count(src)? || brought_scripts(dst, imported));
        if comes {
            let mut copier = Copier::new(src, HashMap::new(), HashMap::new());
            // Entries may share one action: it is copied once.
            let mut copied: HashMap<ObjRef, Object> = HashMap::new();
            for (name, action) in scripts {
                let known = action.as_ref().and_then(|r| copied.get(&r).cloned());
                let copy = match known {
                    Some(copy) => copy,
                    None => {
                        let copy = copy_script(&mut copier, dst, &action)?;
                        if let Some(r) = action.as_ref() {
                            copied.insert(r, copy.clone());
                        }
                        copy
                    }
                };
                self.entries.push((name, copy));
                file.carried += 1;
            }
        } else {
            file.left_behind = scripts.len();
        }
        self.files.push((title.to_string(), file));
        Ok(())
    }

    /// Add the gathered scripts to `dst`'s own, numbering a name that is taken as attachments are,
    /// and say what became of each file's.
    pub(super) fn write(mut self, dst: &mut Document) -> Result<Vec<(String, DocumentScripts)>, OrganizeError> {
        if self.entries.is_empty() {
            return Ok(self.files);
        }
        let (mut all, whole) = pdfcraft_forms::document_script_entries(dst);
        if !whole {
            // Written again from what was read, the document would lose the rest of its scripts.
            for (_, file) in &mut self.files {
                file.left_behind += std::mem::take(&mut file.carried);
            }
            return Ok(self.files);
        }
        let mut end = all.len();
        all.append(&mut self.entries);
        let mut renamed = number_duplicates(&mut all, end).into_iter().peekable();
        for (_, file) in &mut self.files {
            end += file.carried;
            while let Some((_, old, new)) = renamed.next_if(|(at, _, _)| *at < end) {
                file.renamed.push((old, new));
            }
        }
        write_name_tree(dst, b"JavaScript", &mut all)?;
        Ok(self.files)
    }
}

/// Whether `action` is a JavaScript action with a script. Read in place: a direct script may be
/// long, and many entries can name one action.
fn is_script(src: &Document, action: &Object) -> bool {
    let action = src.resolve(action);
    let Some(d) = action.as_dict() else { return false };
    // Another type of action would become a script by being copied as one.
    let typed = d.get(b"S").is_none_or(|s| src.resolve(s).as_name() == Some(b"JavaScript"));
    let held;
    let js = match d.get(b"JS") {
        Some(Object::Ref(r)) => {
            held = src.get(*r);
            Some(&*held)
        }
        direct => direct,
    };
    typed && matches!(js, Some(Object::String(_) | Object::Stream(_)))
}

/// A copy of the script of `action`, and nothing else: actions chained after it (`/Next`) can be
/// of any kind, launching a file included, and the app runs none of them.
fn copy_script(copier: &mut Copier<'_>, dst: &mut Document, action: &Object) -> Result<Object, OrganizeError> {
    let action = copier.src.resolve(action);
    let mut out = pdfcraft_cos::Dict::new();
    out.set(b"S".to_vec(), Object::name("JavaScript"));
    if let Some(js) = action.as_dict().and_then(|d| d.get(b"JS")) {
        out.set(b"JS".to_vec(), copier.copy_value(dst, js, None)?);
    }
    Ok(Object::Ref(dst.add(out)))
}

/// Whether PdfCraft laid `src` out from its XFA form. The document-level scripts of such a file
/// belong to the PDF container ("this form needs another viewer"), and the app doesn't run them;
/// among copied pages, which are no XFA form any more, it would.
fn runs_only_without_xfa(src: &Document) -> bool {
    let catalog = src.root().map(|r| src.get(r));
    let form = catalog.as_ref().and_then(|c| c.as_dict()?.get(b"AcroForm")).map(|f| src.resolve(f));
    // `pdfcraft_xfa::LAYOUT_KEY`, which marks the layout.
    form.as_ref().and_then(|f| f.as_dict()).is_some_and(|f| f.contains(b"XFA") && f.contains(b"PCXfaLayout"))
}

/// Whether what was `imported` into `dst` holds a script: on a page, on an annotation or a
/// field, or chained after another action.
fn brought_scripts(dst: &Document, imported: &Imported) -> bool {
    let annots = imported.pages.iter().flat_map(|page| {
        let annots = dst.get(*page).as_dict().and_then(|d| d.get(b"Annots")).map(|a| dst.resolve(a));
        annots.as_ref().and_then(|a| a.as_array()).into_iter().flatten().filter_map(Object::as_ref).collect::<Vec<_>>()
    });
    imported.pages.iter().copied().chain(annots).chain(imported.objects.values().copied()).any(|r| holds_script(&dst.get(r)))
}

/// Whether `object` holds an action's script (`/JS`), at any depth of what is written inside it.
fn holds_script(object: &Object) -> bool {
    let mut todo = vec![object];
    while let Some(o) = todo.pop() {
        let dict = match o {
            Object::Array(items) => {
                todo.extend(items);
                continue;
            }
            Object::Dict(d) => d,
            Object::Stream(s) => &s.dict,
            _ => continue,
        };
        if dict.contains(b"JS") {
            return true;
        }
        todo.extend(dict.iter().map(|(_, v)| v));
    }
    false
}
