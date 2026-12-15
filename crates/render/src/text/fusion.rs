//! Match layout boundaries and roles against native glyph quadrilaterals.
//!
//! Confident, distinct regions can part native fragments before they merge. Independent
//! geometry determines the bands, columns and reading order.

use super::graph::Zone;
use super::{LayoutLine, NativePageText, PageLayout, PageText, RegionKind};
use crate::vision::{LayoutClass, STRUCTURAL_CONFIDENCE, VisionLayout, VisionRegion};

use super::device::Drawn;

/// Predictions looked at, at most (the model's own output limit).
const MAX_PREDICTIONS: usize = 300;
/// Line × prediction pairs compared, at most; a page with more keeps its native graph.
const MAX_COMPARISONS: usize = 100_000;
/// Glyphs of a line whose coverage is measured, at most, spread along it.
const SAMPLES: usize = 24;
/// The share of a line's sampled glyph area a region must cover to hold the line.
const COVERED: f64 = 0.8;
/// How much better, in coverage × confidence, the best region must score than the best one of another kind.
const MARGIN: f64 = 0.12;
type Point = [f64; 2];

impl NativePageText {
    /// Build the graph with page-local PDF roles ahead of model classification.
    pub fn layout_graph(&self, regions: &[VisionRegion]) -> PageLayout {
        self.text.layout_graph_with_zones(regions, &self.tag_zones, &self.declared)
    }
}

impl PageText {
    /// Whether both snapshots retain exactly the same glyph text and native quadrilaterals.
    pub fn has_same_glyphs(&self, other: &Self) -> bool {
        if self.truncated != other.truncated || self.glyphs.len() != other.glyphs.len() {
            return false;
        }
        let identity = |glyph: &super::TextGlyph| glyph.quad.map(|p| p.map(f32::to_bits));
        if self.glyphs.iter().zip(&other.glyphs).all(|(a, b)| a.text == b.text && identity(a) == identity(b)) {
            return true;
        }
        let sorted = |page: &Self| {
            let mut ids: Vec<_> = (0..page.glyphs.len()).collect();
            ids.sort_unstable_by(|&a, &b| {
                let (a, b) = (&page.glyphs[a], &page.glyphs[b]);
                a.text.cmp(&b.text).then_with(|| identity(a).cmp(&identity(b)))
            });
            ids
        };
        sorted(self)
            .into_iter()
            .zip(sorted(other))
            .all(|(a, b)| self.glyphs[a].text == other.glyphs[b].text && identity(&self.glyphs[a]) == identity(&other.glyphs[b]))
    }

    /// Before adopting a model order, preserve native words and the order of
    /// consecutive numbered rows. A region boundary can cut through either.
    pub fn preserves_native_reading(&self, native: &Self) -> bool {
        if self.line_of.len() != self.glyphs.len() || native.line_of.len() != native.glyphs.len() {
            return false;
        }
        let identity = |g: &super::TextGlyph| g.quad.map(|p| p.map(f32::to_bits));
        let mut positions = std::collections::HashMap::new();
        for (i, g) in self.glyphs.iter().enumerate() {
            // Coincident copies cannot be mapped to a unique position.
            positions.entry((g.text.as_str(), identity(g))).and_modify(|p| *p = None).or_insert(Some(i));
        }
        let position = |i: usize| {
            let g = &native.glyphs[i];
            positions.get(&(g.text.as_str(), identity(g))).copied().flatten()
        };
        let word_char = |c: char| c.is_alphanumeric() || matches!(c, '\'' | '’' | '-' | '‐' | '‑');
        let mut run = 0;
        let mut previous: Option<(u32, usize)> = None;
        let mut reversed = false;
        let mut start = 0;
        for line in native.line_of.chunk_by(|a, b| a == b) {
            let end = start + line.len();
            for i in start + 1..end {
                if !native.space_before.get(i).copied().unwrap_or(true)
                    && native.glyphs[i - 1].text.ends_with(word_char)
                    && native.glyphs[i].text.starts_with(word_char)
                    && let (Some(a), Some(b)) = (position(i - 1), position(i))
                    && (b != a + 1 || self.line_of[a] != self.line_of[b] || self.space_before.get(b) == Some(&true))
                {
                    return false;
                }
            }
            let label = (start..end).find(|&i| !native.glyphs[i].text.trim().is_empty()).and_then(|i| {
                if !native.glyphs[i].text.starts_with(|c: char| c.is_ascii_digit()) {
                    return None;
                }
                let text = native.text_of(i..end);
                let mut words = text.split_whitespace();
                let n = words.next()?.trim_end_matches(['.', ')']).parse::<u32>().ok()?;
                words.next()?;
                Some((n, position(i)?))
            });
            if let Some((n, pos)) = label {
                if let Some((_, prior)) = previous.filter(|(last, _)| last.checked_add(1) == Some(n)) {
                    run += 1;
                    reversed |= pos <= prior;
                } else {
                    run = 1;
                    reversed = false;
                }
                if run >= 3 && reversed {
                    return false;
                }
            }
            previous = label;
            start = end;
        }
        true
    }

    /// The page's layout graph with a layout model's regions, in displayed page points, as evidence: a table the model
    /// sees reads by rows, a caption, a footnote, a heading or a header is a region of its own, and body text keeps
    /// its native regions. Overlapping, unsure, malformed or too many predictions leave lines to the native graph,
    /// which is also what an empty `evidence` gives.
    pub fn layout_graph_with_vision(&self, evidence: &[VisionRegion]) -> PageLayout {
        self.layout_graph_with_zones(evidence, &[], &Default::default())
    }

    fn layout_graph_with_zones(
        &self,
        evidence: &[VisionRegion],
        tags: &[Option<super::structure::Tag>],
        declared: &super::structure::DeclaredCells,
    ) -> PageLayout {
        let lines = PageLayout::native_lines(self);
        let candidates: Vec<_> = if evidence.len() <= MAX_PREDICTIONS && lines.len().saturating_mul(evidence.len()) <= MAX_COMPARISONS {
            evidence.iter().enumerate().filter_map(|(id, region)| Candidate::new(id, region)).collect()
        } else {
            Vec::new()
        };
        if candidates.is_empty() && tags.is_empty() {
            return PageLayout::build(self, lines, &[], &[], declared);
        }
        let zones: Vec<Option<Zone>> = lines
            .iter()
            .map(|line| {
                let tag = tags.get(line.glyphs.clone()).and_then(|membership| {
                    let mut relevant = membership
                        .iter()
                        .zip(&self.glyphs[line.glyphs.clone()])
                        .filter(|(_, glyph)| !glyph.text.trim().is_empty())
                        .map(|(tag, _)| tag.map(|tag| tag.zone));
                    let mut assigned = 0;
                    let mut missing = 0;
                    let first = relevant.find_map(|zone| {
                        missing += usize::from(zone.is_none());
                        zone
                    })?;
                    assigned += 1;
                    for zone in relevant {
                        match zone {
                            Some(zone) if zone == first => assigned += 1,
                            Some(_) => return None,
                            None => missing += 1,
                        }
                    }
                    (assigned >= 4 * missing).then_some(first)
                });
                tag.or_else(|| if candidates.is_empty() { None } else { self.zone_of(line, &candidates) })
            })
            .collect();
        let effective = if zones.iter().all(|zone| zone.is_none_or(|z| z.body)) { &[][..] } else { &zones };
        PageLayout::build(self, lines, effective, tags, declared)
    }

    /// The region that clearly holds `line`: covering [`COVERED`] of its sampled glyphs' area, and scoring [`MARGIN`]
    /// above any region of another kind that does too. Ties go to the earlier prediction.
    fn zone_of(&self, line: &LayoutLine, candidates: &[Candidate]) -> Option<Zone> {
        let glyphs = self.glyphs.get(line.glyphs.clone())?;
        let ink = glyphs.iter().filter(|g| !g.text.trim().is_empty());
        let step = ink.clone().count().div_ceil(SAMPLES).max(1);
        let samples: Vec<_> = ink
            .step_by(step)
            .map(|g| {
                let quad = g.quad.map(|p| p.map(f64::from));
                (quad, signed_area(&quad).abs())
            })
            .collect();
        let area: f64 = samples.iter().map(|(_, a)| a).sum();
        if !area.is_finite() || area <= f64::EPSILON {
            return None;
        }
        let mut best: Option<(&Candidate, f64)> = None;
        let mut rival = 0.0_f64;
        for candidate in candidates.iter().filter(|c| intersection(line.bounds, c.bounds) > 0.0) {
            let cover = samples.iter().map(|(q, a)| coverage(q, &candidate.quad) * a).sum::<f64>() / area;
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

/// Region membership in native draw order. Only unambiguous, confident glyph assignments
/// participate in reconstruction.
pub(super) fn glyph_zones(glyphs: &[Drawn], vision: &VisionLayout) -> Vec<Option<usize>> {
    const GLYPH_COMPARISONS: usize = 4_000_000;
    if vision.regions.len() < 2 || vision.regions.len() > MAX_PREDICTIONS || glyphs.len().saturating_mul(vision.regions.len()) > GLYPH_COMPARISONS {
        return Vec::new();
    }
    let candidates: Vec<_> = vision
        .regions
        .iter()
        .enumerate()
        .filter(|(_, region)| region.confidence >= STRUCTURAL_CONFIDENCE)
        .filter_map(|(id, region)| Candidate::new(id, region))
        .collect();
    if candidates.len() < 2 {
        return Vec::new();
    }
    let zones: Vec<_> = glyphs
        .iter()
        .map(|(_, _, glyph, _)| {
            if glyph.text.trim().is_empty() {
                return None;
            }
            let quad = glyph.quad.map(|p| p.map(f64::from));
            let mut best = None;
            let mut high = 0.0;
            let mut rival: f64 = 0.0;
            for candidate in candidates.iter().filter(|candidate| intersection(glyph.rect, candidate.bounds) > 0.0) {
                let cover = coverage(&quad, &candidate.quad);
                if cover >= COVERED {
                    let score = cover * f64::from(candidate.confidence);
                    if score > high {
                        rival = high;
                        (high, best) = (score, Some(candidate.zone.id));
                    } else {
                        rival = rival.max(score);
                    }
                }
            }
            best.filter(|_| high - rival > MARGIN)
        })
        .collect();
    let mut matched = zones.iter().flatten();
    let multiple = matched.next().is_some_and(|first| matched.any(|other| other != first));
    if multiple { zones } else { Vec::new() }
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
