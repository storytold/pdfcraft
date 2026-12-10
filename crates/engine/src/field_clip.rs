//! Prepare a form ▸ Copy and Paste of fields into another open document (#2543).
//!
//! A copy ([`FieldClip`]) names the fields and holds a snapshot of the document they came from,
//! so it can be pasted into any open document, also after the original changes or closes. A
//! paste ([`pdfcraft_forms::paste_field_from`]) carries what the fields refer to across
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
}

impl PartialEq for FieldClip {
    fn eq(&self, other: &Self) -> bool {
        self.fields == other.fields && self.doc == other.doc && self.source.source_identity() == other.source.source_identity()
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
    /// chains cut and whether a layer is dropped.
    pub fn left_out(&self) -> crate::PasteLeftOut {
        let mut all = crate::PasteLeftOut::default();
        for (name, widgets) in &self.fields {
            if let Ok(l) = pdfcraft_forms::left_out(&self.source, name, widgets) {
                all.actions = all.actions.saturating_add(l.actions);
                all.layer |= l.layer;
            }
        }
        all
    }
}

impl Document {
    /// Copy of fields `fields` (each by name, with the widgets taken; all when empty) for Paste
    /// into another document. Refused when the document doesn't allow copying or a field doesn't
    /// exist. Changes nothing.
    pub fn copy_fields(&self, fields: Vec<(String, Vec<usize>)>) -> Result<FieldClip, EditError> {
        self.check_copying()?;
        let editor = self.editor.as_ref().ok_or_else(|| EditError::ReadOnly("the document can't be read".into()))?;
        if let Some((missing, _)) = fields.iter().find(|(name, _)| !self.form.iter().any(|f| &f.name == name)) {
            return Err(EditError::Form(pdfcraft_forms::FormError::NoSuchField(missing.clone())));
        }
        if fields.is_empty() {
            return Err(EditError::Form(pdfcraft_forms::FormError::Invalid("no field to copy".into())));
        }
        Ok(FieldClip { fields, source: editor.cos.clone(), doc: self.id })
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

    /// The edit that pastes the copied fields onto `page` of `doc`: where they were the first
    /// time, one step down and to the right as displayed for each earlier paste onto that page.
    pub fn paste(&mut self, doc: &Document, page: usize) -> Result<Edit, String> {
        let at = self.pastes.iter().position(|(d, p, _)| *d == doc.id && *p == page);
        let earlier = at.and_then(|i| self.pastes.get(i)).map_or(0, |(_, _, n)| *n);
        let step = STEP * f64::from(earlier);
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
    for (name, widgets) in &clip.fields {
        pdfcraft_forms::paste_field_from(doc, src, name, widgets, page, offset, &mut carry)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "field_clip_tests.rs"]
mod tests;
