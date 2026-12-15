//! Optional interpretation evidence beside the stable public page text surface.

use std::ops::Range;

use super::{
    GlyphDrawMode, PageText, PathDrawMode, Rect,
    structure::{DeclaredCells, Tag},
};

const MAX_DRAW_RECORDS: usize = 200_000;
const MAX_RULINGS: usize = 8_192;
const MAX_MARKED_DEPTH: usize = 128;

/// Text and interpretation evidence share indices into `text.glyphs`.
pub struct NativePageText {
    pub text: PageText,
    pub sources: Vec<GlyphSource>,
    pub draws: Vec<NativeGlyph>,
    pub rulings: Vec<Ruling>,
    pub evidence_truncated: bool,
    pub(super) declared: DeclaredCells,
    pub(super) tag_zones: Vec<Option<Tag>>,
}

#[derive(Clone, Debug, Default)]
pub struct GlyphSource {
    /// Contributing draw records, empty for an outline or image with `/ActualText`.
    pub draws: Range<u32>,
    pub actual_text: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct NativeGlyph {
    /// Position among interpreter glyph callbacks, including callbacks skipped by extraction.
    pub draw_ordinal: u64,
    pub quad: [[f32; 2]; 4],
    pub baseline: [f32; 2],
    pub vertical_font: bool,
    pub type3: bool,
    pub paint: GlyphPaint,
    /// Outer bound of clipping in effect, in displayed points.
    pub clip_bounds: Option<[f32; 4]>,
    pub mcid: Option<i32>,
    pub annotation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphPaint {
    Fill,
    Stroke,
    Clip,
    Invisible,
}

impl From<&GlyphDrawMode> for GlyphPaint {
    fn from(mode: &GlyphDrawMode) -> Self {
        match mode {
            GlyphDrawMode::Fill => Self::Fill,
            GlyphDrawMode::Stroke(_) => Self::Stroke,
            GlyphDrawMode::Clip => Self::Clip,
            GlyphDrawMode::Invisible => Self::Invisible,
        }
    }
}

/// A thin axis-aligned path's clipped extents in displayed points.
#[derive(Clone, Copy, Debug)]
pub struct Ruling {
    pub bounds: [f32; 4],
    pub stroked: bool,
}

pub(super) fn bounds(rect: Rect) -> [f32; 4] {
    [rect.x0 as f32, rect.y0 as f32, rect.x1 as f32, rect.y1 as f32]
}

#[derive(Default)]
pub(super) struct Evidence {
    draws: Vec<NativeGlyph>,
    rulings: Vec<Ruling>,
    marks: Vec<(usize, i32)>,
    pub(super) ordinal: u64,
    pub(super) annotation: bool,
    truncated: bool,
}

impl Evidence {
    pub(super) fn mark(&mut self, depth: usize, mcid: Option<i32>) {
        if depth > MAX_MARKED_DEPTH {
            self.truncated = true;
        } else if let Some(id) = mcid.filter(|&id| id >= 0) {
            self.marks.push((depth, id));
        }
    }

    pub(super) fn unmark(&mut self, depth: usize) {
        if self.marks.last().is_some_and(|&(at, _)| at == depth) {
            self.marks.pop();
        }
    }

    pub(super) fn begin_annotations(&mut self) {
        self.marks.clear();
        self.annotation = true;
    }

    pub(super) fn draw(&mut self, depth: usize, mut draw: NativeGlyph) -> GlyphSource {
        if self.draws.len() == MAX_DRAW_RECORDS {
            self.truncated = true;
            return GlyphSource::default();
        }
        let start = self.draws.len() as u32;
        if depth <= MAX_MARKED_DEPTH {
            draw.mcid = self.marks.last().map(|&(_, id)| id);
        }
        self.draws.push(draw);
        GlyphSource { draws: start..start + 1, actual_text: false }
    }

    pub(super) fn rule(&mut self, rect: Rect, mode: &PathDrawMode) {
        let (w, h) = (rect.width(), rect.height());
        if w.max(h) < 8.0 || w.min(h) > 2.0 || !bounds(rect).iter().all(|v| v.is_finite()) {
            return;
        }
        if self.rulings.len() == MAX_RULINGS {
            self.truncated = true;
            return;
        }
        self.rulings.push(Ruling { bounds: bounds(rect), stroked: matches!(mode, PathDrawMode::Stroke(_)) });
    }

    pub(super) fn zone(&self, source: &GlyphSource, tagged: &super::HashMap<i32, Tag>) -> Option<Tag> {
        let draws = self.draws.get(source.draws.start as usize..source.draws.end as usize)?;
        let zone = |draw: &NativeGlyph| (!draw.annotation).then(|| tagged.get(&draw.mcid?).copied()).flatten();
        let first = zone(draws.first()?)?;
        draws.iter().all(|draw| zone(draw) == Some(first)).then_some(first)
    }

    pub(super) fn finish(self, text: PageText, sources: Vec<GlyphSource>, tag_zones: Vec<Option<Tag>>, declared: DeclaredCells) -> NativePageText {
        NativePageText { text, sources, draws: self.draws, rulings: self.rulings, evidence_truncated: self.truncated, tag_zones, declared }
    }
}
