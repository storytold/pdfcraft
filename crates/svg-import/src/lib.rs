// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's svg_import/mod.rs.
//! pdfcraft-svg-import: an SVG drawing as vector PDF content (L4). See the README.
//!
//! [`import`] parses SVG/SVGZ through craft-svg's bounded parser and converts the simplified tree
//! into a Form XObject whose `/BBox` is the SVG's viewport, in SVG pixels (1 px = 0.75 pt at
//! natural size). The result is a value; [`ImportedSvg::add_to`] writes it into a document.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod emit;
mod notes;
mod objects;
mod paint;
mod parse;
mod place;

pub use notes::{SvgFeature, SvgImportNotes};
pub use place::place_svg;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most PDF content (content streams, functions) one import may produce, in bytes.
pub const MAX_CONTENT_BYTES: usize = 64 * 1024 * 1024;

/// An SVG converted to PDF objects, ready for [`ImportedSvg::add_to`].
#[derive(Debug, Clone)]
pub struct ImportedSvg {
    width: f64,
    height: f64,
    objects: Vec<Object>,
    root: ObjRef,
    notes: SvgImportNotes,
}

impl ImportedSvg {
    /// The viewport size in SVG pixels; the Form XObject's `/BBox` is `[0 0 w h]`.
    pub const fn size_px(&self) -> (f64, f64) {
        (self.width, self.height)
    }

    /// The size at 96 px per inch, in points (the CSS reference pixel).
    pub fn natural_size_pt(&self) -> (f64, f64) {
        (self.width * 0.75, self.height * 0.75)
    }

    /// What the import skipped or approximated.
    pub const fn notes(&self) -> &SvgImportNotes {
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

/// How deep [`renumber`] follows nested arrays and dictionaries; the importer's own output is
/// far shallower, so reaching it cannot happen for a value built here.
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

/// Why an SVG could not be imported.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SvgImportError {
    /// The file is not a parseable SVG, or is past a size, nesting or entity limit.
    #[error("not a usable SVG document: {0}")]
    Svg(String),
    /// The drawing needs more than [`MAX_CONTENT_BYTES`] of PDF content, or too many objects.
    #[error("the drawing needs more than {limit} bytes of PDF content")]
    TooComplex {
        /// [`MAX_CONTENT_BYTES`].
        limit: usize,
    },
    /// The viewport has no size, or one too large to draw.
    #[error("the SVG's size is {0} by {1} pixels, which can't be drawn")]
    BadSize(f64, f64),
}

/// Convert an SVG or SVGZ file into PDF vector content.
///
/// Unsupported features are not errors: they are counted in [`ImportedSvg::notes`].
///
/// # Errors
///
/// [`SvgImportError`] when the input is over a size, depth or output limit, or is not an SVG.
pub fn import(bytes: &[u8]) -> Result<ImportedSvg, SvgImportError> {
    let (tree, notes) = parse::parse(bytes)?;
    emit::emit_document(&tree, notes)
}

#[cfg(test)]
mod tests;
