//! Prepare a form ▸ Copy and Paste of fields into another open document (#2543).
//!
//! A copy ([`FieldClip`]) names the fields and holds a snapshot of the document they came from,
//! so it can be pasted into any open document, also after the original changes or closes. A
//! paste ([`pdfcraft_forms::paste_fields_from`]) carries what the fields refer to across
//! ([`pdfcraft_organize::import_value`]) within a size limit.

use std::sync::Arc;

use pdfcraft_cos::Object;

use crate::{DocId, Document, Edit, EditError};

/// The most objects one pasted field carries into another document.
const MAX_IMPORT_OBJECTS: usize = 20_000;
/// The most stream data (fonts, appearances…) one pasted field carries into another document.
const MAX_IMPORT_BYTES: usize = 256 << 20;
/// How far each further paste onto the same page steps down and to the right, in points.
const STEP: f64 = pdfcraft_edit::added::PASTE_STEP;

/// Fields copied from a document: each by name, with the widgets taken (indices in its
/// widgets; all when empty).
#[derive(Clone)]
pub struct FieldClip {
    fields: Vec<(String, Vec<usize>)>,
    /// The document as it was when copied.
    source: pdfcraft_cos::Document,
    doc: DocId,
    /// The pages (0-based) the copied widgets are on.
    pages: Vec<usize>,
}

impl PartialEq for FieldClip {
    /// The same fields of the same document as it read then: a copy made after an edit is
    /// another copy.
    fn eq(&self, other: &Self) -> bool {
        self.fields == other.fields && self.doc == other.doc && self.pages == other.pages && self.source.read_state().matches(&other.source)
    }
}

impl std::fmt::Debug for FieldClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FieldClip").field("doc", &self.doc).field("fields", &self.fields).finish()
    }
}

impl FieldClip {
    /// The copied fields' names and widgets.
    pub fn fields(&self) -> &[(String, Vec<usize>)] {
        &self.fields
    }

    /// The document the fields were copied from.
    pub fn source(&self) -> DocId {
        self.doc
    }

    /// What pasting these fields into another document leaves out, over all of them: the action
    /// chains cut and whether a layer is dropped, and how many scripts are carried unchanged.
    pub fn left_out(&self) -> Result<crate::PasteLeftOut, EditError> {
        Ok(pdfcraft_forms::left_out(&self.source, &self.fields)?)
    }
}

impl Document {
    /// Copy of fields `fields` (each by name, with the widgets taken; all when empty) for Paste
    /// into another document. Refused when the document doesn't allow copying, or a field or a
    /// widget doesn't exist. Changes nothing.
    pub fn copy_fields(&self, fields: Vec<(String, Vec<usize>)>) -> Result<FieldClip, EditError> {
        self.check_copying()?;
        let editor = self.editor.as_ref().ok_or_else(|| EditError::ReadOnly("the document can't be read".into()))?;
        if fields.is_empty() {
            return Err(EditError::Form(pdfcraft_forms::FormError::Invalid("no field to copy".into())));
        }
        let mut pages = Vec::new();
        for (name, widgets) in &fields {
            let f = self.form.iter().find(|f| &f.name == name).ok_or_else(|| pdfcraft_forms::FormError::NoSuchField(name.clone()))?;
            if let Some(i) = widgets.iter().find(|i| **i >= f.widgets.len()) {
                return Err(EditError::Form(pdfcraft_forms::FormError::Invalid(format!("{name} has no widget {i}"))));
            }
            let taken = f.widgets.iter().enumerate().filter(|(i, _)| widgets.is_empty() || widgets.contains(i));
            pages.extend(taken.filter_map(|(_, w)| w.page));
        }
        pages.sort_unstable();
        pages.dedup();
        Ok(FieldClip { fields, source: editor.cos.clone(), doc: self.id, pages })
    }
}

/// Fields copied in an application or a script, and how many times each page has had them
/// pasted, which sets how far the next paste there steps.
#[derive(Clone, Debug)]
pub struct FieldClipboard {
    clip: Arc<FieldClip>,
    pastes: Vec<(DocId, usize, u32)>,
}

impl FieldClipboard {
    pub fn new(clip: FieldClip) -> Self {
        FieldClipboard { clip: Arc::new(clip), pastes: Vec::new() }
    }

    pub fn clip(&self) -> &FieldClip {
        &self.clip
    }

    /// The edit that pastes the copied fields onto `page` of `doc`: where they were, or on a
    /// page they came from one step down and to the right as displayed (as a paste of objects
    /// there steps), and one step further for each earlier paste onto that page.
    pub fn paste(&mut self, doc: &Document, page: usize) -> Result<Edit, String> {
        let at = self.pastes.iter().position(|(d, p, _)| *d == doc.id && *p == page);
        let earlier = at.and_then(|i| self.pastes.get(i)).map_or(0, |(_, _, n)| *n);
        let own = u32::from(self.clip.doc == doc.id && self.clip.pages.contains(&page));
        let step = STEP * f64::from(earlier.saturating_add(own));
        let offset = doc.object_move_offset(page, [step, step])?;
        match at.and_then(|i| self.pastes.get_mut(i)) {
            Some(entry) => entry.2 = entry.2.saturating_add(1),
            None => self.pastes.push((doc.id, page, 1)),
        }
        Ok(Edit::PasteFields { page, clip: Arc::clone(&self.clip), offset })
    }
}

/// [`Edit::PasteFields`]: each copied field, with what it refers to, as a field of `doc`.
pub(crate) fn paste(doc: &mut pdfcraft_cos::Document, page: usize, clip: &FieldClip, offset: [f64; 2]) -> Result<(), EditError> {
    let src = &clip.source;
    let mut carry = |dst: &mut pdfcraft_cos::Document, value: &Object| -> Result<Object, pdfcraft_forms::FormError> {
        let refused = |e: pdfcraft_organize::OrganizeError| pdfcraft_forms::FormError::Invalid(format!("the copied field can't be pasted: {e}"));
        pdfcraft_organize::reachable(src, value, MAX_IMPORT_OBJECTS, MAX_IMPORT_BYTES).map_err(refused)?;
        pdfcraft_organize::import_value(dst, src, value).map_err(refused)
    };
    pdfcraft_forms::paste_fields_from(doc, src, &clip.fields, page, offset, &mut carry)?;
    Ok(())
}

#[cfg(test)]
#[path = "field_clip_tests.rs"]
mod tests;
