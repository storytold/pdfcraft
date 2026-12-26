// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/mod.rs.
//! pdfcraft-emf-import: a Windows Enhanced Metafile as vector PDF content (L4). See the README.
//!
//! [`import`] reads the file through craft-metafile's bounded reader and converts the picture into
//! a Form XObject whose `/BBox` is the drawing's frame in points. The result is a value;
//! [`ImportedEmf::add_to`] writes it into a document and [`place_emf`] puts it on a page.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod emit;
mod images;
mod notes;
mod objects;
mod paint;
mod place;
mod text;

pub use notes::EmfImportNotes;
pub use place::place_emf;

use craft_metafile::Picture;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most bytes of metafile read.
pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Most PDF content (streams and objects) one import may produce, in bytes.
pub const MAX_CONTENT_BYTES: usize = 64 * 1024 * 1024;

/// Most pixels of one bitmap or brush tile carried.
pub const MAX_BITMAP_PIXELS: u64 = 32 * 1024 * 1024;

/// A metafile converted to PDF objects, ready for [`ImportedEmf::add_to`].
#[derive(Debug, Clone)]
pub struct ImportedEmf {
    width: f64,
    height: f64,
    objects: Vec<Object>,
    root: ObjRef,
    notes: EmfImportNotes,
}

impl ImportedEmf {
    /// The drawing's natural size in points; the Form XObject's `/BBox` is `[0 0 w h]`.
    pub const fn size_pt(&self) -> (f64, f64) {
        (self.width, self.height)
    }

    /// What the import skipped or drew approximately.
    pub const fn notes(&self) -> &EmfImportNotes {
        &self.notes
    }

    /// How many PDF objects adding it creates.
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Write the drawing into `doc` and return its Form XObject.
    pub fn add_to(&self, doc: &mut Document) -> ObjRef {
        // Local object `n` (1-based) is reserved first, so references may point forward.
        let map: Vec<ObjRef> = self.objects.iter().map(|_| doc.add(Object::Null)).collect();
        for (target, object) in map.iter().zip(&self.objects) {
            doc.set(*target, renumber(object, &map, 0));
        }
        local(self.root, &map)
    }
}

/// How deep [`renumber`] follows nested arrays and dictionaries; the importer's own output is far
/// shallower.
const MAX_NESTING: usize = 64;

fn local(r: ObjRef, map: &[ObjRef]) -> ObjRef {
    usize::try_from(r.num).ok().and_then(|n| n.checked_sub(1)).and_then(|i| map.get(i)).copied().unwrap_or(r)
}

fn renumber(object: &Object, map: &[ObjRef], depth: usize) -> Object {
    if depth > MAX_NESTING {
        return Object::Null;
    }
    match object {
        Object::Ref(r) => Object::Ref(local(*r, map)),
        Object::Array(items) => Object::Array(items.iter().map(|o| renumber(o, map, depth.saturating_add(1))).collect()),
        Object::Dict(d) => Object::Dict(renumber_dict(d, map, depth)),
        Object::Stream(s) => {
            let mut stream = s.clone();
            stream.dict = renumber_dict(&s.dict, map, depth);
            Object::Stream(stream)
        }
        other => other.clone(),
    }
}

fn renumber_dict(d: &Dict, map: &[ObjRef], depth: usize) -> Dict {
    let mut out = Dict::new();
    for (k, v) in d.iter() {
        out.set(k.clone(), renumber(v, map, depth.saturating_add(1)));
    }
    out
}

/// Why a metafile could not be imported.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum EmfImportError {
    /// The file is not a readable Windows metafile.
    #[error("not a usable Windows metafile: {0}")]
    Metafile(String),
    /// The file is larger than [`MAX_INPUT_BYTES`].
    #[error("the metafile is larger than {limit} bytes")]
    TooLarge {
        /// [`MAX_INPUT_BYTES`].
        limit: usize,
    },
    /// The drawing needs more than [`MAX_CONTENT_BYTES`] of PDF content.
    #[error("the drawing needs more than {limit} bytes of PDF content")]
    TooComplex {
        /// [`MAX_CONTENT_BYTES`].
        limit: usize,
    },
    /// The drawing needs more than the object-count ceiling.
    #[error("the drawing needs more than {limit} PDF objects")]
    TooManyObjects {
        /// The object-count ceiling.
        limit: usize,
    },
    /// The frame has no size, or one too large to draw.
    #[error("the metafile's size is {0} by {1} points, which can't be drawn")]
    BadSize(f64, f64),
}

/// Convert an EMF (or WMF) file into PDF vector content.
///
/// Anything not carried exactly is counted in [`ImportedEmf::notes`], not an error.
///
/// # Errors
///
/// [`EmfImportError`] when the input is over a size or output limit, or is not a metafile.
pub fn import(bytes: &[u8]) -> Result<ImportedEmf, EmfImportError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(EmfImportError::TooLarge { limit: MAX_INPUT_BYTES });
    }
    let picture = craft_metafile::parse(bytes).map_err(|e| EmfImportError::Metafile(e.to_string()))?;
    let mut imported = from_picture(&picture)?;
    if let Some(kind) = craft_metafile::sniff(bytes) {
        imported.notes.cut_short = craft_metafile::ends_early(bytes, kind);
    }
    Ok(imported)
}

/// Convert an already parsed picture; see [`import`].
///
/// # Errors
///
/// [`EmfImportError::BadSize`] for a picture without a usable size, [`EmfImportError::TooComplex`]
/// or [`EmfImportError::TooManyObjects`] past the output limits.
pub fn from_picture(picture: &Picture) -> Result<ImportedEmf, EmfImportError> {
    emit::emit_document(picture)
}

#[cfg(test)]
mod tests;
