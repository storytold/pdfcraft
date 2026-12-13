//! Semantic fusion: layout-model regions as evidence over the native lines, never as their replacement.
//!
//! Each native line is put in the model region that covers its glyphs' own quads (by clipped area, not by centre
//! points), when one does so clearly; the graph is then rebuilt with those regions as boundaries and kinds
//! ([`PageLayout::build`]). No glyph moves, joins another line or is dropped: lines, their order and their text are the
//! native ones, and a line no region claims keeps its native region.

use super::graph::Zone;
use super::{LayoutLine, PageLayout, PageText, RegionKind, TextGlyph};
use crate::vision::{LayoutClass, VisionRegion};

/// Predictions looked at, at most (the model's own output limit).
const MAX_PREDICTIONS: usize = 300;
/// Line × prediction pairs compared, at most; a page with more keeps its native graph.
const MAX_COMPARISONS: usize = 100_000;
/// Glyphs of a line whose coverage is measured, at most, spread along it.
const SAMPLES: usize = 24;
/// The share of a line's sampled glyph area a region must cover to hold the line.
const COVERED: f64 = 0.8;
/// Confidence a structural region (a table, a caption, a heading...) needs to part native regions; body text, which
/// parts nothing, is taken from the model's own threshold.
const STRUCTURAL_CONFIDENCE: f32 = 0.8;
/// How much better, in coverage × confidence, the best region must score than the best one of another kind.
const MARGIN: f64 = 0.12;
type Point = [f64; 2];

impl PageText {
    /// The page's layout graph with a layout model's regions, in displayed page points, as evidence: a table the model
    /// sees reads by rows, a caption, a footnote, a heading or a header is a region of its own, and body text keeps
    /// its native regions. Overlapping, unsure, malformed or too many predictions leave lines to the native graph,
    /// which is also what an empty `evidence` gives.
    pub fn layout_graph_with_vision(&self, evidence: &[VisionRegion]) -> PageLayout {
        let native = self.layout_graph();
        if evidence.is_empty() || evidence.len() > MAX_PREDICTIONS || native.lines().len().saturating_mul(evidence.len()) > MAX_COMPARISONS {
            return native;
        }
        let candidates: Vec<Candidate> = evidence.iter().enumerate().filter_map(|(id, region)| Candidate::new(id, region)).collect();
        let zones: Vec<Option<Zone>> = native.lines().iter().map(|line| self.zone_of(line, &candidates)).collect();
        if zones.iter().all(|zone| zone.is_none_or(|z| z.body)) {
            return native;
        }
        PageLayout::build(self, &zones)
    }

    /// The region that clearly holds `line`: covering [`COVERED`] of its sampled glyphs' area, and scoring [`MARGIN`]
    /// above any region of another kind that does too. Ties go to the earlier prediction.
    fn zone_of(&self, line: &LayoutLine, candidates: &[Candidate]) -> Option<Zone> {
        let glyphs = self.glyphs.get(line.glyphs.clone())?;
        // Up to SAMPLES of the line's inked glyphs, spread along it (blanks are dropped first, so a line of spaces
        // between its letters is still sampled at its letters), each weighed by its area.
        let inked: Vec<&TextGlyph> = glyphs.iter().filter(|g| !g.text.trim().is_empty()).collect();
        let step = inked.len().div_ceil(SAMPLES).max(1);
        let samples: Vec<([Point; 4], f64)> = inked
            .iter()
            .step_by(step)
            .map(|g| g.quad.map(|p| p.map(f64::from)))
            .map(|q| (q, signed_area(&q).abs()))
            .filter(|(_, area)| area.is_finite())
            .collect();
        let total: f64 = samples.iter().map(|(_, area)| area).sum();
        if samples.is_empty() || total <= 0.0 || !total.is_finite() {
            return None;
        }
        let mut best: Option<(&Candidate, f64)> = None;
        let mut rival = 0.0_f64;
        for candidate in candidates.iter().filter(|c| intersection(line.bounds, c.bounds) > 0.0) {
            let cover = samples.iter().map(|(q, area)| coverage(q, &candidate.quad) * area).sum::<f64>() / total;
            if cover < COVERED {
                continue;
            }
            let score = cover * f64::from(candidate.confidence);
            match best {
                Some((held, top)) if score > top => {
                    if held.zone.kind != candidate.zone.kind || held.zone.body != candidate.zone.body {
                        rival = rival.max(top);
                    }
                    best = Some((candidate, score));
                }
                Some((held, _)) if held.zone.kind != candidate.zone.kind || held.zone.body != candidate.zone.body => rival = rival.max(score),
                Some(_) => {}
                None => best = Some((candidate, score)),
            }
        }
        best.filter(|&(_, top)| top - rival > MARGIN).map(|(candidate, _)| candidate.zone)
    }
}

struct Candidate {
    quad: [Point; 4],
    bounds: [f32; 4],
    zone: Zone,
    confidence: f32,
}

impl Candidate {
    fn new(id: usize, region: &VisionRegion) -> Option<Self> {
        if !(0.0..=1.0).contains(&region.confidence) || !region.quad.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let (kind, body) = match region.class {
            LayoutClass::Text | LayoutClass::Abstract | LayoutClass::Reference | LayoutClass::ReferenceContent => (RegionKind::Text, true),
            LayoutClass::AsideText => (RegionKind::Text, false),
            LayoutClass::DocumentTitle => (RegionKind::Title, false),
            LayoutClass::ParagraphTitle => (RegionKind::Heading, false),
            LayoutClass::FigureTitle => (RegionKind::Caption, false),
            LayoutClass::Footer => (RegionKind::Footer, false),
            LayoutClass::Header => (RegionKind::Header, false),
            LayoutClass::Footnote | LayoutClass::VisionFootnote => (RegionKind::Footnote, false),
            LayoutClass::DisplayFormula => (RegionKind::Formula, false),
            LayoutClass::Table => (RegionKind::Table, false),
            LayoutClass::Content => (RegionKind::Contents, false),
            _ => return None,
        };
        if !body && region.confidence < STRUCTURAL_CONFIDENCE {
            return None;
        }
        let mut quad = region.quad.map(|p| p.map(f64::from));
        if signed_area(&quad) < 0.0 {
            quad.reverse();
        }
        // Convex and wound one way; a self-crossing or degenerate prediction holds nothing.
        if (0..4).any(|i| side(quad[i], quad[(i + 1) % 4], quad[(i + 2) % 4]) <= 0.0) {
            return None;
        }
        let bounds = region.quad.iter().fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |r, p| {
            [r[0].min(p[0]), r[1].min(p[1]), r[2].max(p[0]), r[3].max(p[1])]
        });
        Some(Self { quad, bounds, zone: Zone { id, kind, body }, confidence: region.confidence })
    }
}

fn box_area(b: [f32; 4]) -> f64 {
    (f64::from(b[2]) - f64::from(b[0])).max(0.0) * (f64::from(b[3]) - f64::from(b[1])).max(0.0)
}

fn intersection(a: [f32; 4], b: [f32; 4]) -> f64 {
    box_area([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])])
}

fn side(a: Point, b: Point, p: Point) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

fn signed_area(points: &[Point]) -> f64 {
    let Some(&origin) = points.first() else { return 0.0 };
    points[1..].windows(2).map(|p| side(origin, p[0], p[1])).sum::<f64>() * 0.5
}

/// The share of the glyph quad's area inside the convex `polygon` (wound counter-clockwise in y-down space).
fn coverage(glyph: &[Point; 4], polygon: &[Point; 4]) -> f64 {
    let area = signed_area(glyph).abs();
    if area == 0.0 || !area.is_finite() {
        return 0.0;
    }
    // Clip a convex glyph quad against a convex prediction. Each pass adds at most one point.
    let mut clipped = [[0.0; 2]; 8];
    clipped[..4].copy_from_slice(glyph);
    let mut len = 4;
    for i in 0..4 {
        let (a, b) = (polygon[i], polygon[(i + 1) % 4]);
        let mut next = [[0.0; 2]; 8];
        let mut count = 0;
        let mut previous = clipped[len - 1];
        let mut before = side(a, b, previous);
        for &point in &clipped[..len] {
            let after = side(a, b, point);
            if (before >= 0.0) != (after >= 0.0) {
                let t = before / (before - after);
                if count == next.len() {
                    return 0.0;
                }
                next[count] = [previous[0] + t * (point[0] - previous[0]), previous[1] + t * (point[1] - previous[1])];
                count += 1;
            }
            if after >= 0.0 {
                if count == next.len() {
                    return 0.0;
                }
                next[count] = point;
                count += 1;
            }
            (previous, before) = (point, after);
        }
        if count < 3 {
            return 0.0;
        }
        (clipped, len) = (next, count);
    }
    (signed_area(&clipped[..len]).abs() / area).min(1.0)
}
