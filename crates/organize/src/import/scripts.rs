//! Document-level scripts (`/Names /JavaScript`) that come along with copied pages: they define
//! the functions the pages' fields call, so a form without them stops calculating and
//! formatting (#8731).
//!
//! They are code that runs when the document opens, so what came along is always reported
//! ([`DocumentScripts`]), and some of a file's pages bring them only when one of those pages
//! holds a script that could call them.

use super::carry::{number_duplicates, write_name_tree};
use super::{Document, HashMap, HashSet, Imported, ObjRef, Object, OrganizeError};
use pdfcraft_cos::{Dict, Stream};
use pdfcraft_forms::ScriptRoom;
use std::borrow::Cow;

/// What became of the document-level scripts of a file whose pages were copied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentScripts {
    /// How many came along: they run as the document's own from now on.
    pub carried: usize,
    /// Those among them whose name was taken (old → new). The names only order the scripts.
    pub renamed: Vec<(String, String)>,
    /// How many stayed behind: no copied page has a script that could call them, the file runs
    /// them only in viewers that can't show its XFA form, or the document can't take them. It may
    /// not be changed, its own script list is damaged, or with these it would hold more than the
    /// app runs. They also stay when one of them can't be read.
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
pub(super) struct ScriptMerge {
    /// Each script's name as its file wrote it, and its action: the document's `own`, then the
    /// copies to add.
    entries: Vec<(Vec<u8>, Object)>,
    own: usize,
    /// What the document has room for beyond these: `None` when nothing can be added.
    room: Option<ScriptRoom>,
    /// Every file, by title, in the order added.
    files: Vec<(String, DocumentScripts)>,
}

impl ScriptMerge {
    /// For adding to the scripts of `dst`, when it `may` take any.
    pub(super) fn new(dst: &Document, may: bool) -> Self {
        let (entries, whole) = pdfcraft_forms::document_script_entries(dst);
        // Written again from what was read, a list not read whole would lose the rest.
        let room = if may && whole { ScriptRoom::default().after(dst, &entries) } else { None };
        Self { own: entries.len(), entries, room, files: Vec::new() }
    }

    /// Copy the document-level scripts of `src`, whose pages `src_pages` were `imported` into
    /// `dst`, when they should come along and there is room for all of them.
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
            && (src_pages.iter().collect::<HashSet<_>>().len() == crate::page_count(src)? || brought_scripts(dst, &imported.pages))
            && !runs_only_without_xfa(src);
        // Read only once they are known to fit, which bounds how much text there is.
        let room = self.room.filter(|_| comes).and_then(|room| room.after(src, &scripts));
        let texts = room.and_then(|_| scripts.iter().map(|(_, action)| script_alone(src, action)).collect::<Option<Vec<_>>>());
        if let Some(texts) = texts {
            self.room = room;
            file.carried = scripts.len();
            // Entries may share one action: it is copied once.
            let mut copied: HashMap<ObjRef, Object> = HashMap::new();
            for ((name, action), js) in scripts.into_iter().zip(texts) {
                let known = action.as_ref().and_then(|r| copied.get(&r).cloned());
                let copy = match known {
                    Some(copy) => copy,
                    None => {
                        let copy = add_script(dst, js);
                        if let Some(r) = action.as_ref() {
                            copied.insert(r, copy.clone());
                        }
                        copy
                    }
                };
                self.entries.push((name, copy));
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
        if self.entries.len() == self.own {
            return Ok(self.files);
        }
        let mut end = self.own;
        let mut renamed = number_duplicates(&mut self.entries, end).into_iter().peekable();
        for (_, file) in &mut self.files {
            end += file.carried;
            while let Some((_, old, new)) = renamed.next_if(|(at, _, _)| *at < end) {
                file.renamed.push((old, new));
            }
        }
        write_name_tree(dst, b"JavaScript", &mut self.entries)?;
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
        Some(js @ Object::Ref(_)) => {
            held = src.resolve(js);
            Some(&*held)
        }
        direct => direct,
    };
    typed && matches!(js, Some(Object::String(_) | Object::Stream(_)))
}

/// The script of `action` as a string or a stream that refers to nothing: a stream is written anew,
/// as its dictionary can name any object of the file, parts of pages left out included. `None`
/// when the app can't read the script, or reads it without decoding parameters given by reference.
fn script_alone(src: &Document, action: &Object) -> Option<Object> {
    let action = src.resolve(action);
    match &*src.resolve(action.as_dict()?.get(b"JS")?) {
        js @ Object::String(_) => Some(js.clone()),
        Object::Stream(s) if !src.reads_as_stored(s) && matches!(src.decoding_view(s), Cow::Borrowed(_)) => {
            Some(Object::Stream(Stream::flate(Dict::new(), &s.decoded().ok()?)))
        }
        _ => None,
    }
}

/// An action that runs `js` in `dst`, and nothing else: actions chained after the original
/// (`/Next`) can be of any kind, launching a file included, and the app runs none of them.
fn add_script(dst: &mut Document, js: Object) -> Object {
    let js = if matches!(js, Object::Stream(_)) { Object::Ref(dst.add(js)) } else { js };
    let mut out = Dict::new();
    out.set(b"S".to_vec(), Object::name("JavaScript"));
    out.set(b"JS".to_vec(), js);
    Object::Ref(dst.add(out))
}

/// Whether `src` is an XFA form that PdfCraft lays out: one it has, or would on opening it. The
/// document-level scripts of such a file belong to the PDF container ("this form needs another
/// viewer"), and the app doesn't run them; among copied pages, which are no XFA form any more, it
/// would.
fn runs_only_without_xfa(src: &Document) -> bool {
    pdfcraft_xfa::existing_layout(src).is_some() || pdfcraft_xfa::is_dynamic(src)
}

/// Whether one of the `pages` copied into `dst` has a script: in an action of its own, of an
/// annotation on it or of a field above one, or in an action chained after one of these.
fn brought_scripts(dst: &Document, pages: &[ObjRef]) -> bool {
    // What was read already, and as what: annotations can share a field, an `/AA` or an action,
    // and one object can be two of these.
    let mut seen = HashSet::new();
    let mut actions = Vec::new();
    let mut read = |r: ObjRef| {
        if !seen.insert(("holder", r)) {
            return None;
        }
        let holder = dst.get(r);
        let d = holder.as_dict()?;
        actions.extend(d.get(b"A").cloned());
        if let Some(additional) = d.get(b"AA").filter(|a| a.as_ref().is_none_or(|r| seen.insert(("additional", r)))) {
            actions.extend(dst.resolve(additional).as_dict().into_iter().flat_map(|aa| aa.iter().map(|(_, action)| action.clone())));
        }
        Some(holder)
    };
    for page in pages {
        let Some(page) = read(*page) else { continue };
        let annots = page.as_dict().and_then(|d| d.get(b"Annots")).map(|a| dst.resolve(a));
        for annot in annots.as_ref().and_then(|a| a.as_array()).into_iter().flatten() {
            let mut at = annot.as_ref();
            while let Some(holder) = at.and_then(&mut read) {
                at = holder.as_dict().and_then(|d| d.reference(b"Parent"));
            }
        }
    }
    while let Some(action) = actions.pop() {
        if action.as_ref().is_some_and(|r| !seen.insert(("action", r))) {
            continue;
        }
        match &*dst.resolve(&action) {
            Object::Array(chained) => actions.extend(chained.iter().cloned()),
            Object::Dict(d) => {
                // Whatever `/S` says: the app runs a field's `/JS` without looking at it.
                if d.get(b"JS").is_some_and(|js| matches!(&*dst.resolve(js), Object::String(_) | Object::Stream(_))) {
                    return true;
                }
                actions.extend(d.get(b"Next").cloned());
            }
            _ => {}
        }
    }
    false
}
