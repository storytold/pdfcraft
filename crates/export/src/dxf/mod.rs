// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Export a page's vector drawing as an ASCII DXF file for CAD.
//!
//! The page's painted paths ([`walk`]) are written in display space (the page as shown, origin
//! at its bottom-left, after `/Rotate` and `/UserUnit`) at the chosen units, scale and origin.
//! Curves are kept as curves ([`fit`]): a PDF circle, four cubics, is one CIRCLE, a circular cubic an
//! ARC, another cubic an exact SPLINE. Text, images, patterns, shadings and annotations are not written; [`DxfOutcome`] counts
//! what was left out, as far as each count says, so a caller can say so. Stroke widths, colours, dashes and clipping are
//! not carried either: every entity is on layer `0`, ByLayer. Content in optional-content layers
//! that the default configuration switches off is left out and counted. A file with no
//! `/OCProperties` has its optional content ignored, so everything shows (ISO 32000-2 8.11.4.2).
//!
//! Known limit: the `/AS` usage events of the default configuration (the View state a viewer
//! applies) are not read, so a group they would switch off is drawn.

mod annots;
mod fit;
mod layers;
mod walk;

use craft_dxf::model::write::Drawing;
use craft_dxf::model::{Color, Common, Entity, EntityKind, Lineweight, Transparency};
use pdfcraft_content::Matrix;
use pdfcraft_cos::{DecodeBudget, Dict, Document};

use fit::{Placement, Pt};

pub use craft_dxf::model::write::Format as DxfVersion;

/// Most segments one export reads. A segment is 56 bytes and a subpath 48, kept at its exact
/// length, so the worst case, a subpath of one segment, is under 200 bytes with the allocator's
/// share and the room the list of subpaths grows into: under 200 MB at the cap, held until the
/// entities are built. The decoded content (at most 256 MB) is separate.
pub const MAX_DXF_SEGMENTS: usize = 1_000_000;

/// Most points one export writes: polyline vertices (chords included), centres and control
/// points, with one more for each entity. The cost is mostly per entity, so the peak depends on
/// the drawing and the format. Measured at the cap, as peak working set of the whole process in
/// an unoptimized test build on Windows, with the path above included: 500,000 arcs 1,318 MiB
/// (R13, R2000, R2018), 333,300 two-point lines 930 MiB (R2000, R14, R2018), 1,206 MiB (R12) and
/// 1,988 MiB (R13, the largest of the formats measured; R2004 to R2013 were not). So the peak at
/// the cap is not under 1 GiB: a cap that held R13 under it would be about 450,000 points, which
/// refuses a page of about 150,000 separate lines, and a dense CAD page can have that many, so
/// the cap stays and a caller that has less memory lowers it in [`DxfLimits`].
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
    Metres,
    Inches,
}

impl DxfUnits {
    /// Drawing units per PDF point (1/72 inch).
    fn per_point(self) -> f64 {
        match self {
            DxfUnits::Millimetres => 25.4 / 72.0,
            DxfUnits::Metres => 0.0254 / 72.0,
            DxfUnits::Inches => 1.0 / 72.0,
        }
    }

    fn insunits(self) -> i64 {
        match self {
            DxfUnits::Millimetres => 4,
            DxfUnits::Metres => 6,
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
    /// Where the page's bottom-left corner lands, in drawing units: added to every coordinate
    /// after `scale`. Both numbers must be finite.
    pub origin: [f64; 2],
    /// Recognise circular cubics as CIRCLE and ARC entities.
    pub fit_arcs: bool,
    /// How far (PDF points, before scaling) a curve may stray from the arc or chords written
    /// for it, and how far from its start an open subpath may end and still be written closed.
    /// Must be above zero.
    pub tolerance: f64,
    /// R12 has no SPLINE: a cubic that is not an arc is written as chords.
    pub version: DxfVersion,
}

impl DxfOptions {
    fn placement(&self) -> Placement {
        Placement { scale: self.units.per_point() * self.scale, origin: self.origin }
    }
}

impl Default for DxfOptions {
    fn default() -> Self {
        Self { units: DxfUnits::Millimetres, scale: 1.0, origin: [0.0, 0.0], fit_arcs: true, tolerance: 0.05, version: DxfVersion::R2000 }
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
    /// `sh` operators (shading fills) outside switched-off layers, not written.
    pub skipped_shadings: usize,
    /// Path-painting operators (`S`, `s`, `f`, `F`, `f*`, `B`, `B*`, `b`, `b*`) whose fill or
    /// stroke colour is a pattern, outside switched-off layers. The path is written as an
    /// outline; the pattern is not. A pattern is seen when `scn` or `SCN` ends in a name, tracked
    /// through `q` and `Q` and into the forms drawn from that state; patterns used by text
    /// or only named by a colour space without `scn` are not counted.
    pub skipped_patterns: usize,
    /// Annotations that would show over the page, not written: those whose normal appearance
    /// (`/AP` `/N`) is a stream, or a set of states with a stream for the annotation's `/AS`,
    /// and that are not pop-ups, replies (`/IRT` without `/RT /Group`), flagged Hidden or NoView,
    /// flagged Invisible when of a type the standard does not define, or in a switched-off
    /// layer. An annotation without such an appearance, which a viewer may still draw itself,
    /// is not counted. An annotation in a switched-off layer is counted nowhere, not even in
    /// `skipped_hidden`.
    pub skipped_annotations: usize,
    /// Optional-content entries (`/OC`) that were malformed or past a cap or the work budget of
    /// the export, visibility expressions (`/VE`) that were, and `BDC` `/OC` property lists that
    /// are not a name found in `/Properties` (a missing name, or an inline dictionary). An entry
    /// is taken as shown; a malformed expression is replaced by its `/OCGs` and `/P`. Each use
    /// counts once.
    pub unreadable_visibility: usize,
    /// Content streams that could not be decoded, and those damaged partway (read as far as
    /// they decode).
    pub unreadable_streams: usize,
    /// Paths, shadings, forms, images and text objects in layers that are switched off, not
    /// written. Annotations are not counted here.
    pub skipped_hidden: usize,
    /// A limit stopped reading the page: the file holds what came before it. The caps on the
    /// annotations and on the optional-content lists (100,000 entries each) are limits too.
    pub truncated: bool,
}

/// Why a page could not be exported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DxfError {
    /// The document has no page at that index.
    NoPage,
    /// The scale or the tolerance is not a finite number above zero, the origin is not finite,
    /// or the page or the drawing on it is too large at that scale for finite coordinates.
    BadOptions,
}

impl std::fmt::Display for DxfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DxfError::NoPage => "the page does not exist",
            DxfError::BadOptions => {
                "the DXF scale must be a finite number above zero that keeps the page and its drawing finite, and the tolerance a finite number above zero, and the origin finite"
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
    let placed = opts.placement();
    if !(placed.scale.is_finite() && [Pt { x: 0.0, y: 0.0 }, Pt { x: w, y: h }].into_iter().all(|p| placed.finite(p))) {
        return Err(DxfError::BadOptions);
    }
    // User space to display space; a page's view matrix is invertible (a turn and a scale of at
    // least 1/MAX_USER_UNIT), and identity is the fallback for a page that somehow isn't.
    let view = Matrix(page.view_matrix(doc)).invert().unwrap_or_default();
    let resources = page.dict.get(b"Resources").map(|o| doc.resolve(o));
    let empty = Dict::new();
    let resources = resources.as_ref().and_then(|o| o.as_dict()).unwrap_or(&empty);
    let mut layers = layers::Layers::read(doc);
    let mut walked = match page.dict.get(b"Contents") {
        Some(c) => walk::walk(doc, c, resources, view, limits.segments, DecodeBudget::page(), &mut layers),
        None => walk::Walked::default(),
    };
    let annots = annots::count(doc, &page.dict, &mut layers);
    walked.annotations = annots.shown;
    walked.unreadable_visibility = walked.unreadable_visibility.saturating_add(annots.unreadable_visibility);
    walked.truncated |= annots.truncated || layers.cut();
    write(&walked, [w, h], opts, limits.points)
}

/// The walked paths as a DXF file, the page `size` in PDF points, writing at most
/// `max_points` points. A drawing whose scaled points are not all finite is refused.
fn write(walked: &walk::Walked, size: [f64; 2], opts: &DxfOptions, max_points: usize) -> Result<(Vec<u8>, DxfOutcome), DxfError> {
    let outcome = DxfOutcome {
        skipped_text: walked.text_objects,
        skipped_images: walked.images,
        unreadable_streams: walked.unreadable,
        skipped_hidden: walked.hidden,
        skipped_shadings: walked.shadings,
        skipped_patterns: walked.patterns,
        skipped_annotations: walked.annotations,
        unreadable_visibility: walked.unreadable_visibility,
        truncated: walked.truncated,
        ..DxfOutcome::default()
    };
    let placed = opts.placement();
    let drawn = extents(&walked.subpaths, &placed);
    if drawn.is_none() && !walked.subpaths.is_empty() {
        return Err(DxfError::BadOptions);
    }
    let fit = fit::Fit { placed, fit_arcs: opts.fit_arcs, tolerance: opts.tolerance, splines: opts.version > DxfVersion::R12 };
    let mut out = fit::Out::new(outcome, max_points);
    for sp in &walked.subpaths {
        if out.full {
            break;
        }
        fit::subpath(sp, &fit, &mut out);
    }
    let [x0, y0] = placed.at(Pt { x: 0.0, y: 0.0 });
    let [x1, y1] = placed.at(Pt { x: size[0], y: size[1] });
    let limits = [x0, y0, x1, y1];
    let drawing = Drawing {
        format: opts.version,
        insunits: opts.units.insunits(),
        metric: opts.units != DxfUnits::Inches,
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

/// The box of every point of the subpaths, control points included, in drawing units;
/// `None` when there are none or the placed box is not finite.
fn extents(subpaths: &[fit::Subpath], placed: &Placement) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    let mut grow = |p: Pt| {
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
    b.map(|[x0, y0, x1, y1]| {
        let ([x0, y0], [x1, y1]) = (placed.at(Pt { x: x0, y: y0 }), placed.at(Pt { x: x1, y: y1 }));
        [x0, y0, x1, y1]
    })
    .filter(|e| e.iter().all(|v| v.is_finite()))
}

#[cfg(test)]
mod tests;
