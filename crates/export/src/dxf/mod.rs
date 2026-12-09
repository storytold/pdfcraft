//! Export a page's vector drawing as an ASCII DXF file for CAD.
//!
//! The page's painted paths ([`walk`]) are written in display space (the page as shown, origin
//! at its bottom-left, after `/Rotate` and `/UserUnit`) at the chosen units and scale. Curves
//! are kept as curves ([`fit`]): a PDF circle, four cubics, is one CIRCLE, a circular cubic an
//! ARC, another cubic an exact SPLINE. Text and images are not written; [`DxfOutcome`] counts
//! what was left out, so a caller can say so. Stroke widths, colours, dashes and clipping are
//! not carried either: every entity is on layer `0`, ByLayer.

mod fit;
mod walk;

use craft_dxf::model::write::Drawing;
use craft_dxf::model::{Color, Common, Entity, EntityKind, Lineweight, Transparency};
use pdfcraft_content::Matrix;
use pdfcraft_cos::{DecodeBudget, Dict, Document};

pub use craft_dxf::model::write::Format as DxfVersion;

/// Most segments one export reads. Each is held as at most about 100 bytes while the page is
/// read (a cubic and, for a one-segment subpath, the subpath around it), about 100 MB at the cap.
pub const MAX_DXF_SEGMENTS: usize = 1_000_000;

/// Most points one export writes: polyline vertices (chords included), centres and control
/// points, with one more for each entity. Each becomes a few hundred bytes of model, tags and
/// text while the file is built; with the tag strings and the final text alive together the
/// peak at the cap is about 1 GB.
pub const MAX_DXF_POINTS: usize = 1_000_000;

/// What one export may read and write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DxfLimits {
    /// Segments read from the page.
    pub segments: usize,
    /// Points written (see [`MAX_DXF_POINTS`]).
    pub points: usize,
}

impl Default for DxfLimits {
    fn default() -> Self {
        Self { segments: MAX_DXF_SEGMENTS, points: MAX_DXF_POINTS }
    }
}

/// The drawing unit, declared in the file (`$INSUNITS`, R2000 and later).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DxfUnits {
    #[default]
    Millimetres,
    Inches,
}

impl DxfUnits {
    /// Drawing units per PDF point (1/72 inch).
    fn per_point(self) -> f64 {
        match self {
            DxfUnits::Millimetres => 25.4 / 72.0,
            DxfUnits::Inches => 1.0 / 72.0,
        }
    }

    fn insunits(self) -> i64 {
        match self {
            DxfUnits::Millimetres => 4,
            DxfUnits::Inches => 1,
        }
    }
}

/// How a page is exported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DxfOptions {
    pub units: DxfUnits,
    /// Multiplies every coordinate: 2.0 writes a drawing printed at 1:2 at full size.
    pub scale: f64,
    /// Recognise circular cubics as CIRCLE and ARC entities.
    pub fit_arcs: bool,
    /// How far (PDF points, before scaling) a curve may stray from the arc or chords written
    /// for it. Must be above zero.
    pub tolerance: f64,
    /// R12 has no SPLINE: a cubic that is not an arc is written as chords.
    pub version: DxfVersion,
}

impl Default for DxfOptions {
    fn default() -> Self {
        Self { units: DxfUnits::Millimetres, scale: 1.0, fit_arcs: true, tolerance: 0.05, version: DxfVersion::R2000 }
    }
}

/// What an export wrote and what it left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DxfOutcome {
    pub polylines: usize,
    pub circles: usize,
    pub arcs: usize,
    pub splines: usize,
    /// Cubics written as chords, for a version without SPLINE.
    pub splines_flattened: usize,
    /// Text objects on the page, not written.
    pub skipped_text: usize,
    /// Images on the page, not written.
    pub skipped_images: usize,
    /// Content streams that could not be decoded.
    pub unreadable_streams: usize,
    /// A limit stopped reading the page: the file holds what came before it.
    pub truncated: bool,
}

/// Why a page could not be exported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DxfError {
    /// The document has no page at that index.
    NoPage,
    /// The scale or the tolerance is not a finite number above zero, or the page
    /// or the drawing on it is too large at that scale for finite coordinates.
    BadOptions,
}

impl std::fmt::Display for DxfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DxfError::NoPage => "the page does not exist",
            DxfError::BadOptions => {
                "the DXF scale must be a finite number above zero that keeps the page and its drawing finite, and the tolerance a finite number above zero"
            }
        })
    }
}

impl std::error::Error for DxfError {}

/// Page `index` (0-based) of `doc` as a DXF file.
pub fn dxf(doc: &Document, index: usize, opts: &DxfOptions) -> Result<(Vec<u8>, DxfOutcome), DxfError> {
    dxf_within(doc, index, opts, DxfLimits::default())
}

/// [`dxf`], within `limits`. A limit that is reached ends the export there and sets
/// [`DxfOutcome::truncated`].
pub fn dxf_within(doc: &Document, index: usize, opts: &DxfOptions, limits: DxfLimits) -> Result<(Vec<u8>, DxfOutcome), DxfError> {
    if !(opts.scale.is_finite() && opts.scale > 0.0 && opts.tolerance.is_finite() && opts.tolerance > 0.0) {
        return Err(DxfError::BadOptions);
    }
    let page = pdfcraft_model::page_at(doc, index).ok_or(DxfError::NoPage)?;
    let (w, h) = page.display_size(doc);
    let s = opts.units.per_point() * opts.scale;
    if !(s.is_finite() && (w * s).is_finite() && (h * s).is_finite()) {
        return Err(DxfError::BadOptions);
    }
    // User space to display space; a page's view matrix is invertible (a turn and a scale of at
    // least 1/MAX_USER_UNIT), and identity is the fallback for a page that somehow isn't.
    let view = Matrix(page.view_matrix(doc)).invert().unwrap_or_default();
    let resources = page.dict.get(b"Resources").map(|o| doc.resolve(o));
    let empty = Dict::new();
    let resources = resources.as_ref().and_then(|o| o.as_dict()).unwrap_or(&empty);
    let walked = match page.dict.get(b"Contents") {
        Some(c) => walk::walk(doc, c, resources, view, limits.segments, DecodeBudget::page()),
        None => walk::Walked::default(),
    };
    write(&walked, [w, h], opts, limits.points)
}

/// The walked paths as a DXF file, the page `size` in PDF points, writing at most
/// `max_points` points. A drawing whose scaled points are not all finite is refused.
fn write(walked: &walk::Walked, size: [f64; 2], opts: &DxfOptions, max_points: usize) -> Result<(Vec<u8>, DxfOutcome), DxfError> {
    let outcome = DxfOutcome {
        skipped_text: walked.text_objects,
        skipped_images: walked.images,
        unreadable_streams: walked.unreadable,
        truncated: walked.truncated,
        ..DxfOutcome::default()
    };
    let s = opts.units.per_point() * opts.scale;
    let drawn = extents(&walked.subpaths, s);
    if drawn.is_none() && !walked.subpaths.is_empty() {
        return Err(DxfError::BadOptions);
    }
    let fit = fit::Fit { scale: s, fit_arcs: opts.fit_arcs, tolerance: opts.tolerance, splines: opts.version > DxfVersion::R12 };
    let mut out = fit::Out::new(outcome, max_points);
    for sp in &walked.subpaths {
        if out.full {
            break;
        }
        fit::subpath(sp, &fit, &mut out);
    }
    let limits = [0.0, 0.0, size[0] * s, size[1] * s];
    let drawing = Drawing {
        format: opts.version,
        insunits: opts.units.insunits(),
        metric: opts.units == DxfUnits::Millimetres,
        extents: drawn.unwrap_or(limits),
        limits,
        entities: out.kinds.into_iter().map(entity).collect(),
        ..Drawing::default()
    };
    let (tags, _) = drawing.tags();
    Ok((craft_dxf::write_ascii(&tags).into_bytes(), out.outcome))
}

fn entity(kind: EntityKind) -> Entity {
    let common = Common {
        handle: None,
        owner: None,
        layer: "0".into(),
        linetype: None,
        color: Color::ByLayer,
        lineweight: Lineweight::ByLayer,
        ltscale: 1.0,
        visible: true,
        paper_space: false,
        transparency: Transparency::ByLayer,
        thickness: 0.0,
        extrusion: [0.0, 0.0, 1.0],
        plot_style: None,
    };
    Entity { common, kind }
}

/// The box of every point of the subpaths, control points included, scaled; `None` when
/// there are none or the scaled box is not finite.
fn extents(subpaths: &[fit::Subpath], s: f64) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    let mut grow = |p: fit::Pt| {
        let e = b.get_or_insert([p.x, p.y, p.x, p.y]);
        *e = [e[0].min(p.x), e[1].min(p.y), e[2].max(p.x), e[3].max(p.y)];
    };
    for sp in subpaths {
        grow(sp.start);
        for seg in &sp.segs {
            match *seg {
                fit::Seg::Line(p) => grow(p),
                fit::Seg::Cubic(a, c, p) => [a, c, p].into_iter().for_each(&mut grow),
            }
        }
    }
    b.map(|e| e.map(|v| v * s)).filter(|e| e.iter().all(|v| v.is_finite()))
}

#[cfg(test)]
mod tests;
