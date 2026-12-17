//! Export PDF vector drawings and text annotations to ASCII DXF and structured vector data.
//!
//! Reads the page's `/Contents` and nested Form XObjects within [`DecodeBudget`], maps coordinates
//! through the inverse page view matrix (display space, origin at bottom-left, y-up), fits
//! circular cubics into DXF `CIRCLE`/`ARC` entities (or `SPLINE` on R13+, Wang chords on R12),
//! preserves Optional Content Group (`/OC`) layers as DXF layers, and optionally emits `TEXT`.

mod fit;
mod walk;

use std::collections::BTreeMap;

use craft_dxf::model::write::Drawing;
use craft_dxf::model::{Color, EntityKind, Layer as DxfLayer, Lineweight, Transparency, aci};
use pdfcraft_content::Matrix;
use pdfcraft_cos::{DecodeBudget, Dict, Document};
use serde::Serialize;

pub use craft_dxf::model::write::Format as DxfVersion;

/// Default cap on input path segments read per page.
pub const MAX_DXF_SEGMENTS: usize = 1_000_000;
/// Default cap on points/vertices written to DXF per page.
pub const MAX_DXF_POINTS: usize = 1_000_000;

/// Target DXF drawing units (`$INSUNITS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DxfUnits {
    #[default]
    Millimetres,
    Inches,
}

impl DxfUnits {
    fn pt_factor(self) -> f64 {
        match self {
            Self::Millimetres => 25.4 / 72.0,
            Self::Inches => 1.0 / 72.0,
        }
    }

    fn insunits(self) -> i64 {
        match self {
            Self::Millimetres => 4,
            Self::Inches => 1,
        }
    }

    fn is_metric(self) -> bool {
        matches!(self, Self::Millimetres)
    }
}

/// Resource caps for DXF export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DxfLimits {
    pub segments: usize,
    pub points: usize,
}

impl Default for DxfLimits {
    fn default() -> Self {
        Self { segments: MAX_DXF_SEGMENTS, points: MAX_DXF_POINTS }
    }
}

/// Options controlling PDF-to-DXF export.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DxfOptions {
    pub units: DxfUnits,
    /// Drawing scale multiplier applied after converting PDF points into `units`.
    pub scale: f64,
    pub version: DxfVersion,
    pub arc_fitting: bool,
    /// Curve fitting and R12 chord tolerance in PDF points (`> 0.0`).
    pub tolerance: f64,
    /// Preserve PDF Optional Content Group (`/OC`) names as DXF `LAYER` entries.
    pub preserve_layers: bool,
    /// Export decoded PDF text runs as DXF `TEXT` entities.
    pub include_text: bool,
}

impl Default for DxfOptions {
    fn default() -> Self {
        Self {
            units: DxfUnits::Millimetres,
            scale: 1.0,
            version: DxfVersion::R2000,
            arc_fitting: true,
            tolerance: 0.25,
            preserve_layers: true,
            include_text: false,
        }
    }
}

/// Summary of entities, layers, skipped items, and truncation for an exported DXF page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DxfOutcome {
    pub entities: usize,
    pub layers: Vec<String>,
    pub polylines: usize,
    pub circles: usize,
    pub arcs: usize,
    pub splines: usize,
    pub text_entities: usize,
    pub skipped_text: usize,
    pub skipped_images: usize,
    pub unreadable_streams: usize,
    pub flattened_cubics: usize,
    pub truncated: bool,
}

/// Serialized DXF bytes alongside metadata and [`DxfOutcome`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DxfExport {
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub width: f64,
    pub height: f64,
    pub outcome: DxfOutcome,
}

/// Errors returned when validating options or locating a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DxfError {
    NoSuchPage(usize),
    BadOptions(String),
}

impl std::fmt::Display for DxfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchPage(index) => write!(f, "page {} does not exist", index + 1),
            Self::BadOptions(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DxfError {}

/// Options for structured vector inspection (`extract_vectors`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VectorExtractOptions {
    pub max_segments: usize,
    pub max_primitives: usize,
    pub include_text: bool,
    pub summary_only: bool,
    pub arc_fitting: bool,
    pub tolerance: f64,
}

impl Default for VectorExtractOptions {
    fn default() -> Self {
        Self { max_segments: MAX_DXF_SEGMENTS, max_primitives: 500, include_text: true, summary_only: false, arc_fitting: true, tolerance: 0.25 }
    }
}

/// Per-layer entity count summary from vector extraction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayerSummary {
    pub name: String,
    pub entities: usize,
}

/// One extracted geometric or text primitive in PDF points (display space, bottom-left origin).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VectorPrimitive {
    Polyline { layer: String, closed: bool, points: Vec<[f64; 2]> },
    Circle { layer: String, center: [f64; 2], radius: f64 },
    Arc { layer: String, center: [f64; 2], radius: f64, start_angle: f64, end_angle: f64 },
    Spline { layer: String, control_points: Vec<[f64; 2]> },
    Text { layer: String, position: [f64; 2], height: f64, rotation: f64, text: String },
}

/// Structured vector inspection result for one PDF page.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PageVectors {
    pub page_index: usize,
    pub width_pt: f64,
    pub height_pt: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub bounds_pt: Option<[f64; 4]>,
    pub layers: Vec<LayerSummary>,
    pub total_subpaths: usize,
    pub total_segments: usize,
    pub polylines: usize,
    pub circles: usize,
    pub arcs: usize,
    pub splines: usize,
    pub text_runs: usize,
    pub skipped_images: usize,
    pub unreadable_streams: usize,
    pub truncated: bool,
    pub primitives_truncated: bool,
    pub primitives: Vec<VectorPrimitive>,
}

/// Export one PDF page (`0`-based `index`) to ASCII DXF using default [`DxfLimits`].
pub fn dxf(doc: &Document, index: usize, opts: &DxfOptions) -> Result<DxfExport, DxfError> {
    dxf_within(doc, index, opts, DxfLimits::default())
}

/// Export one PDF page (`0`-based `index`) to ASCII DXF within caller-specified `limits`.
pub fn dxf_within(doc: &Document, index: usize, opts: &DxfOptions, limits: DxfLimits) -> Result<DxfExport, DxfError> {
    let total_scale = validate_options(opts)?;
    let (walked, w_pt, h_pt) = walk_page(doc, index, limits.segments, opts.include_text)?;
    let w_out = w_pt * total_scale;
    let h_out = h_pt * total_scale;
    if !w_out.is_finite() || !h_out.is_finite() {
        return Err(DxfError::BadOptions("drawing scale overflows page dimensions".into()));
    }

    let cfg = fit::FitConfig {
        total_scale,
        version: opts.version,
        arc_fitting: opts.arc_fitting,
        tol_pt: opts.tolerance,
        preserve_layers: opts.preserve_layers,
        point_cap: limits.points,
    };
    let fitted = fit::fit_page(&walked.subpaths, if opts.include_text { &walked.text_runs } else { &[] }, cfg)?;

    let layers = build_layer_table(opts.preserve_layers, &walked.layers, &fitted.entities);
    let layer_names: Vec<String> = if opts.preserve_layers {
        std::iter::once("0".to_string()).chain(layers.iter().map(|l| l.name.clone())).collect()
    } else {
        vec!["0".to_string()]
    };
    let extents = if fitted.entities.is_empty() { [0.0, 0.0, w_out, h_out] } else { fitted.extents };

    let mut drawing = Drawing {
        format: opts.version,
        insunits: opts.units.insunits(),
        metric: opts.units.is_metric(),
        extents,
        limits: [0.0, 0.0, w_out, h_out],
        layers,
        entities: fitted.entities,
        ..Drawing::default()
    };
    let outcome = fit::into_outcome(
        fit::FittedPage {
            entities: Vec::new(),
            extents,
            truncated: fitted.truncated,
            polylines: fitted.polylines,
            circles: fitted.circles,
            arcs: fitted.arcs,
            splines: fitted.splines,
            flattened_cubics: fitted.flattened_cubics,
            text_entities: fitted.text_entities,
        },
        layer_names,
        walked.skipped_text,
        walked.skipped_images,
        walked.unreadable_streams,
        walked.truncated,
    );
    drawing.entities.reserve(0);
    let (tags, _) = drawing.tags();
    let bytes = craft_dxf::write_ascii_as(&tags, opts.version.utf8()).into_bytes();

    Ok(DxfExport { bytes, width: w_out, height: h_out, outcome })
}

/// Extract structured vector geometry, OCG layer breakdown, and optional text runs for one PDF page.
pub fn extract_vectors(doc: &Document, index: usize, opts: &VectorExtractOptions) -> Result<PageVectors, DxfError> {
    if !opts.tolerance.is_finite() || opts.tolerance <= 0.0 {
        return Err(DxfError::BadOptions("tolerance must be finite and greater than 0".into()));
    }
    let (walked, w_pt, h_pt) = walk_page(doc, index, opts.max_segments, opts.include_text)?;
    let cfg = fit::FitConfig {
        total_scale: 1.0,
        version: DxfVersion::R2018,
        arc_fitting: opts.arc_fitting,
        tol_pt: opts.tolerance,
        preserve_layers: true,
        point_cap: MAX_DXF_POINTS,
    };
    let fitted = fit::fit_page(&walked.subpaths, if opts.include_text { &walked.text_runs } else { &[] }, cfg)?;

    let mut layer_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entity in &fitted.entities {
        *layer_counts.entry(entity.common.layer.clone()).or_insert(0) += 1;
    }
    let layers: Vec<LayerSummary> = layer_counts.into_iter().map(|(name, entities)| LayerSummary { name, entities }).collect();

    let total_segments = walked.subpaths.iter().map(|s| s.segments.len() + usize::from(s.closed)).sum();
    let bounds_pt = (!fitted.entities.is_empty()).then_some(fitted.extents);

    let (primitives, primitives_truncated) = if opts.summary_only {
        (Vec::new(), !fitted.entities.is_empty())
    } else {
        let mut list = Vec::with_capacity(fitted.entities.len().min(opts.max_primitives));
        for e in fitted.entities.iter().take(opts.max_primitives) {
            if let Some(p) = to_primitive(e) {
                list.push(p);
            }
        }
        (list, fitted.entities.len() > opts.max_primitives)
    };

    Ok(PageVectors {
        page_index: index,
        width_pt: w_pt,
        height_pt: h_pt,
        width_mm: w_pt * (25.4 / 72.0),
        height_mm: h_pt * (25.4 / 72.0),
        bounds_pt,
        layers,
        total_subpaths: walked.subpaths.len(),
        total_segments,
        polylines: fitted.polylines,
        circles: fitted.circles,
        arcs: fitted.arcs,
        splines: fitted.splines,
        text_runs: walked.text_runs.len(),
        skipped_images: walked.skipped_images,
        unreadable_streams: walked.unreadable_streams,
        truncated: walked.truncated || fitted.truncated,
        primitives_truncated,
        primitives,
    })
}

fn validate_options(opts: &DxfOptions) -> Result<f64, DxfError> {
    if !opts.scale.is_finite() || opts.scale <= 0.0 {
        return Err(DxfError::BadOptions("scale must be finite and greater than 0".into()));
    }
    if !opts.tolerance.is_finite() || opts.tolerance <= 0.0 {
        return Err(DxfError::BadOptions("tolerance must be finite and greater than 0".into()));
    }
    let total = opts.scale * opts.units.pt_factor();
    if !total.is_finite() || total <= 0.0 {
        return Err(DxfError::BadOptions("scale overflows unit factor".into()));
    }
    Ok(total)
}

fn walk_page(doc: &Document, index: usize, max_segments: usize, capture_text: bool) -> Result<(walk::Walked, f64, f64), DxfError> {
    let page = pdfcraft_model::page_at(doc, index).ok_or(DxfError::NoSuchPage(index))?;
    let (w_pt, h_pt) = page.display_size(doc);
    let view = Matrix(page.view_matrix(doc)).invert().unwrap_or_default();
    let resources_owned = page.dict.get(b"Resources").map(|o| doc.resolve(o));
    let empty = Dict::new();
    let resources = resources_owned.as_deref().and_then(pdfcraft_cos::Object::as_dict).unwrap_or(&empty);
    let walked = match page.dict.get(b"Contents") {
        Some(c) => walk::walk(doc, c, resources, view, max_segments, DecodeBudget::page(), capture_text),
        None => walk::Walked::default(),
    };
    Ok((walked, w_pt, h_pt))
}

fn build_layer_table(preserve_layers: bool, discovered: &[String], entities: &[craft_dxf::model::Entity]) -> Vec<DxfLayer> {
    if !preserve_layers {
        return Vec::new();
    }
    let mut layer_colors: BTreeMap<String, Color> = BTreeMap::new();
    for name in discovered {
        if name != "0" {
            layer_colors.entry(name.clone()).or_insert(Color::Index(7));
        }
    }
    for e in entities {
        if e.common.layer != "0" {
            layer_colors.entry(e.common.layer.clone()).or_insert_with(|| match e.common.color {
                Color::Rgb(rgb) => Color::Index(aci::nearest(rgb, 1..=255)),
                Color::Index(i) => Color::Index(i),
                _ => Color::Index(7),
            });
        }
    }
    layer_colors
        .into_iter()
        .map(|(name, color)| DxfLayer {
            handle: None,
            name,
            color,
            on: true,
            frozen: false,
            vp_freeze_new: false,
            locked: false,
            plot: true,
            linetype: "Continuous".to_string(),
            lineweight: Lineweight::Default,
            plot_style: None,
            transparency: Transparency::ByLayer,
            description: None,
        })
        .collect()
}

fn to_primitive(e: &craft_dxf::model::Entity) -> Option<VectorPrimitive> {
    let layer = e.common.layer.clone();
    match &e.kind {
        EntityKind::LwPolyline(p) => {
            Some(VectorPrimitive::Polyline { layer, closed: p.closed, points: p.vertices.iter().map(|v| [v.x, v.y]).collect() })
        }
        EntityKind::Circle { center, radius } => Some(VectorPrimitive::Circle { layer, center: [center[0], center[1]], radius: *radius }),
        EntityKind::Arc { center, radius, start_angle, end_angle } => {
            Some(VectorPrimitive::Arc { layer, center: [center[0], center[1]], radius: *radius, start_angle: *start_angle, end_angle: *end_angle })
        }
        EntityKind::Spline(s) => Some(VectorPrimitive::Spline { layer, control_points: s.control.iter().map(|p| [p[0], p[1]]).collect() }),
        EntityKind::Text(t) => {
            Some(VectorPrimitive::Text { layer, position: [t.insert[0], t.insert[1]], height: t.height, rotation: t.rotation, text: t.value.clone() })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
