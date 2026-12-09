//! Optional interpretation evidence beside the stable public page text surface.

use std::ops::Range;

use super::{GlyphDrawMode, PageText, PathDrawMode, Rect};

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
}

#[derive(Clone, Debug, Default)]
pub struct GlyphSource {
    /// Contributing draw records, as runs of consecutive records: one run, unless a record drawn between two of them
    /// is no part of the glyph (an `/ActualText` replacement whose draws another, suppressed, draw interrupts). None
    /// for an outline or image with `/ActualText`.
    pub draws: Vec<Range<u32>>,
    pub actual_text: bool,
}

impl GlyphSource {
    /// The source of a glyph drawn by the one record `record`.
    pub(super) fn drawn_by(record: u32) -> Self {
        Self { draws: std::iter::once(record..record + 1).collect(), actual_text: false }
    }

    /// The contributing draw records, in order.
    pub fn records(&self) -> impl Iterator<Item = u32> + '_ {
        self.draws.iter().flat_map(Clone::clone)
    }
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
    /// The depth of the outermost open marked-content ID too deeply nested to be kept: the glyphs inside it are
    /// attributed to no ID, not to the one outside it.
    dropped: Option<usize>,
    pub(super) ordinal: u64,
    pub(super) annotation: bool,
    truncated: bool,
}

impl Evidence {
    pub(super) fn mark(&mut self, depth: usize, mcid: Option<i32>) {
        let Some(id) = mcid.filter(|&id| id >= 0) else { return };
        if depth <= MAX_MARKED_DEPTH {
            self.marks.push((depth, id));
        } else {
            self.truncated = true;
            self.dropped.get_or_insert(depth);
        }
    }

    pub(super) fn unmark(&mut self, depth: usize) {
        if self.dropped == Some(depth) {
            self.dropped = None;
        }
        if self.marks.last().is_some_and(|&(at, _)| at == depth) {
            self.marks.pop();
        }
    }

    pub(super) fn begin_annotations(&mut self) {
        self.marks.clear();
        self.dropped = None;
        self.annotation = true;
    }

    pub(super) fn draw(&mut self, mut draw: NativeGlyph) -> GlyphSource {
        if self.draws.len() == MAX_DRAW_RECORDS {
            self.truncated = true;
            return GlyphSource::default();
        }
        let start = self.draws.len() as u32;
        draw.mcid = if self.dropped.is_some() { None } else { self.marks.last().map(|&(_, id)| id) };
        self.draws.push(draw);
        GlyphSource::drawn_by(start)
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

    pub(super) fn finish(self, text: PageText, sources: Vec<GlyphSource>) -> NativePageText {
        NativePageText { text, sources, draws: self.draws, rulings: self.rulings, evidence_truncated: self.truncated }
    }
}
