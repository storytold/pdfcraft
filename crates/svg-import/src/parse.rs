// Copyright (c) 2026 Ken Mantle (KenM76). MIT; the parse step replaces pdfcer's svg_import prescan.
//! Parsing through craft-svg's bounded entry point.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_svg::tree::{self, Limits, usvg};

use super::SvgImportError;
use super::notes::{SvgFeature, SvgImportNotes};

/// The limits an import parses within: the input (unpacked, if SVGZ), element nesting with
/// references followed (the tree walk recurses that deep, so it is kept well inside a worker
/// thread's stack), and the XML node count.
fn limits() -> Limits {
    Limits { bytes: 32 << 20, depth: 128, tree_depth: 128, xml_nodes: 500_000, ..Limits::default() }
}

/// Parse `bytes` and note what the tree already leaves out. Images are never read: a `data:`
/// or linked `<image>` is counted and dropped.
pub(super) fn parse(bytes: &[u8]) -> Result<(usvg::Tree, SvgImportNotes), SvgImportError> {
    let limits = limits();
    let text = tree::text(bytes, &limits).map_err(|e| SvgImportError::Svg(e.to_string()))?;
    let checked = tree::preflight(&text, &limits).map_err(|e| SvgImportError::Svg(e.to_string()))?;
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
