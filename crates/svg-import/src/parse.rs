// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
// Source: replaces pdfcer svg_import/prescan.rs; the parser is craft-svg's
//! Parsing through craft-svg's bounded entry point.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_svg::tree::{self, Limits, usvg};

use super::SvgImportError;
use super::expand;
use super::notes::{SvgFeature, SvgImportNotes};

/// Nesting with references followed, when the stack is the importer's own 16 MiB worker: craft-svg
/// puts the tree walk at about 15 kB a level, so 128 levels is 2 MB.
pub(super) const DEEP: usize = 128;
/// The same when the stack is the caller's, possibly 1 MB (about 34 levels).
pub(super) const SHALLOW: usize = 24;

/// The limits an import parses within: the input (unpacked, if SVGZ), element nesting, nesting
/// with references followed (`tree_depth`), and the XML node count.
fn limits(tree_depth: usize) -> Limits {
    Limits { bytes: super::MAX_INPUT_BYTES, depth: 128, tree_depth, xml_nodes: 500_000, ..Limits::default() }
}

/// Parse `bytes` and note what the tree already leaves out. Images are never read: a `data:`
/// or linked `<image>` is counted and dropped.
pub(super) fn parse(bytes: &[u8], tree_depth: usize) -> Result<(usvg::Tree, SvgImportNotes), SvgImportError> {
    let limits = limits(tree_depth);
    let text = tree::text(bytes, &limits).map_err(|e| SvgImportError::Svg(e.to_string()))?;
    let checked = tree::preflight(&text, &limits).map_err(|e| SvgImportError::Svg(e.to_string()))?;
    expand::check(&text, limits.xml_nodes)?;
    let mut notes = SvgImportNotes::default();
    for (name, count) in checked.unsupported_elements() {
        let feature = match name {
            "text" => SvgFeature::Text,
            "foreignObject" => SvgFeature::ForeignObject,
            _ => SvgFeature::OtherElement,
        };
        notes.skip(feature, count);
    }
    let images = Arc::new(AtomicUsize::new(0));
    let (data, linked) = (Arc::clone(&images), Arc::clone(&images));
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(move |_, _, _| {
                data.fetch_add(1, Ordering::Relaxed);
                None
            }),
            resolve_string: Box::new(move |_, _| {
                linked.fetch_add(1, Ordering::Relaxed);
                None
            }),
        },
        ..usvg::Options::default()
    };
    let tree = checked.parse(&options).map_err(|e| SvgImportError::Svg(e.to_string()))?;
    notes.skip(SvgFeature::RasterImage, images.load(Ordering::Relaxed));
    Ok((tree, notes))
}
