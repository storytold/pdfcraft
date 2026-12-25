// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
// Source: pdfcer svg_import/mod.rs
//! What an import left out or drew approximately.

use std::collections::BTreeMap;
use std::fmt;

/// Something in an SVG that the import skipped or approximated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SvgFeature {
    /// `<text>`: not carried.
    Text,
    /// A `filter` (blur, drop shadow, ...): the content is drawn unfiltered.
    Filter,
    /// `<foreignObject>` (embedded HTML).
    ForeignObject,
    /// A raster `<image>`, or a linked one.
    RasterImage,
    /// Animation, script, audio, video or another element a still drawing has no use for.
    OtherElement,
    /// A luminance `mask`: PDF's luminosity weights differ slightly from SVG's.
    LuminanceMask,
    /// A gradient `spreadMethod` of `repeat`/`reflect` repeated more than 64 times across the
    /// shape, or under a singular transform.
    GradientSpread,
    /// `stroke-linejoin: miter-clip`, drawn as `miter`.
    MiterClipJoin,
    /// A pattern nested inside more than four patterns.
    NestedPattern,
}

impl SvgFeature {
    /// A short lowercase name for reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Filter => "filter",
            Self::ForeignObject => "foreignObject",
            Self::RasterImage => "raster image",
            Self::OtherElement => "animation, script or media element",
            Self::LuminanceMask => "luminance mask",
            Self::GradientSpread => "gradient spread method",
            Self::MiterClipJoin => "miter-clip line join",
            Self::NestedPattern => "nested pattern",
        }
    }
}

impl fmt::Display for SvgFeature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What an import did not carry exactly, by feature and occurrence count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SvgImportNotes {
    /// Features left out of the PDF.
    pub skipped: BTreeMap<SvgFeature, usize>,
    /// Features drawn, but not exactly as an SVG renderer draws them.
    pub approximated: BTreeMap<SvgFeature, usize>,
}

impl SvgImportNotes {
    /// `true` when everything was carried exactly.
    pub fn is_empty(&self) -> bool {
        self.skipped.is_empty() && self.approximated.is_empty()
    }

    /// One line for an operator, e.g. `"not carried: filter x1, text x2; approximated: luminance
    /// mask x1"`. Empty when [`Self::is_empty`].
    pub fn summary(&self) -> String {
        fn list(m: &BTreeMap<SvgFeature, usize>) -> String {
            m.iter().map(|(f, n)| format!("{f} \u{d7}{n}")).collect::<Vec<_>>().join(", ")
        }
        let mut parts = Vec::new();
        if !self.skipped.is_empty() {
            parts.push(format!("not carried: {}", list(&self.skipped)));
        }
        if !self.approximated.is_empty() {
            parts.push(format!("approximated: {}", list(&self.approximated)));
        }
        parts.join("; ")
    }

    /// Count `n` elements of `f` as not carried; zero records nothing.
    pub(crate) fn skip(&mut self, f: SvgFeature, n: usize) {
        if n > 0 {
            let count = self.skipped.entry(f).or_insert(0);
            *count = count.saturating_add(n);
        }
    }

    /// Count one use of `f` drawn approximately.
    pub(crate) fn approximate(&mut self, f: SvgFeature) {
        let count = self.approximated.entry(f).or_insert(0);
        *count = count.saturating_add(1);
    }
}
