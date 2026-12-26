// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
// Source: pdfcer svg_import/mod.rs
//! pdfcraft-svg-import: an SVG drawing as vector PDF content (L4). See the README.
//!
//! [`import`] parses SVG/SVGZ through craft-svg's bounded parser and converts the simplified tree
//! into a Form XObject whose `/BBox` is the SVG's viewport, in SVG pixels (1 px = 0.75 pt at
//! natural size). The result is a value; [`ImportedSvg::add_to`] writes it into a document.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod emit;
mod expand;
mod expand_refs;
mod notes;
mod objects;
mod paint;
mod parse;
mod place;

pub use notes::{SvgFeature, SvgImportNotes};
pub use place::place_svg;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most bytes of SVG or SVGZ file read, and of SVG text after unpacking.
pub const MAX_INPUT_BYTES: usize = 32 << 20;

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

/// Most objects one import may create.
pub const MAX_OBJECTS: usize = 200_000;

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
    #[error("the drawing is too complex: it needs more than {limit} bytes of PDF content or more than {MAX_OBJECTS} objects")]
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
    #[cfg(not(target_arch = "wasm32"))]
    {
        // The tree walk recurses about 15 kB per level of nesting, and the caller's thread may
        // have 1 MB of stack; a worker with its own stack makes the depth limit safe anywhere.
        let worker = std::thread::Builder::new().name("svg-import".into()).stack_size(WORKER_STACK);
        match std::thread::scope(|s| match worker.spawn_scoped(s, || run(bytes, parse::DEEP)) {
            Ok(handle) => Some(handle.join().unwrap_or_else(|_| Err(SvgImportError::Svg("the importer stopped unexpectedly".into())))),
            Err(_) => None,
        }) {
            Some(done) => done,
            None => run(bytes, parse::SHALLOW),
        }
    }
    #[cfg(target_arch = "wasm32")]
    run(bytes, parse::SHALLOW)
}

/// Stack of the worker thread an import runs on: room for [`parse::DEEP`] levels at about
/// 15 kB each (2 MB) with a wide margin. Images are never resolved, so craft-svg's per-embedded-
/// document multiplier is 1.
#[cfg(not(target_arch = "wasm32"))]
const WORKER_STACK: usize = 16 << 20;

fn run(bytes: &[u8], tree_depth: usize) -> Result<ImportedSvg, SvgImportError> {
    let (tree, notes) = parse::parse(bytes, tree_depth)?;
    emit::emit_document(&tree, notes)
}

#[cfg(test)]
mod expand_tests;
#[cfg(test)]
mod tests;
