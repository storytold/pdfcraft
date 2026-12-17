//! A text editing session for one paragraph (#2512). Opening it reads the page once; each draft
//! is laid out from that reading, on a copy of the document as it was opened, so no draft sees
//! another one's output; the commit writes into the document it was opened on, and refuses if
//! that document has changed since.

use super::{
    BlockKey, BlockStyle, Document, EditError, LineEdit, MAX_TYPE3_GLYPHS, TextBlock, TextEditLayout, TextLine, block_overlapping, group_blocks,
    layout_draft, page_dict, rewrite_block_from, text_blocks, text_lines, translate_blocks,
};

/// One paragraph being edited: the document as it was opened, and the page's lines then.
pub struct TextSession {
    base: Document,
    base_state: pdfcraft_cos::ReadState,
    page: usize,
    block: usize,
    lines: Vec<TextLine>,
    source: TextBlock,
}

impl TextSession {
    /// Opens paragraph `block` on `page` (both 0-based) of `doc`.
    pub fn open(doc: &Document, page: usize, block: usize) -> Result<Self, EditError> {
        let lines = text_lines(doc, page)?;
        let source = group_blocks(&lines)
            .get(block)
            .cloned()
            .ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, block + 1)))?;
        Ok(Self { base: doc.clone(), base_state: doc.read_state(), page, block, lines, source })
    }

    /// The paragraph as it was when the session opened.
    pub fn source(&self) -> &TextBlock {
        &self.source
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn block(&self) -> usize {
        self.block
    }

    /// Whether `doc` is still the document the session was opened on (nothing applied since).
    pub fn is_current(&self, doc: &Document) -> bool {
        self.base_state.matches(doc)
    }

    /// Lays a draft out without writing it: the rewrite Apply runs, on a copy of the opened document.
    pub fn layout(&self, text: &str, style: &BlockStyle) -> Result<TextEditLayout, EditError> {
        layout_draft(&self.base, self.page, &self.lines, &self.source, self.block, text, style)
    }

    /// Writes the draft into `doc`, which must still be the document the session was opened on.
    pub fn commit(&self, doc: &mut Document, text: Option<&str>, style: &BlockStyle) -> Result<LineEdit, EditError> {
        self.commit_with_limit(doc, text, style, MAX_TYPE3_GLYPHS)
    }

    pub(crate) fn commit_with_limit(
        &self,
        doc: &mut Document,
        text: Option<&str>,
        style: &BlockStyle,
        max_glyphs: usize,
    ) -> Result<LineEdit, EditError> {
        if !self.is_current(doc) {
            return Err(EditError::Invalid("the paragraph changed while it was being edited".into()));
        }
        let edit = rewrite_block_from(doc, self.page, self.lines.clone(), self.block, text, style, max_glyphs)?;
        // A move the style asks for is not growth: only the rows the edit added push.
        push_reached_paragraphs(doc, self.page, &self.lines, self.block, style.offset.unwrap_or([0.0, 0.0]));
        Ok(edit)
    }
}

/// How far, in points, two boxes must cross before one reaches the other.
const REACH_TOLERANCE: f64 = 0.01;

fn upright(block: &TextBlock) -> bool {
    block.rotation.abs() < 0.01
}

/// The baseline of row `row` of `block` (an index into its rows; negative counts from the end).
fn baseline(block: &TextBlock, lines: &[TextLine], row: isize) -> Option<f64> {
    let at = if row < 0 { block.rows.len().checked_sub(row.unsigned_abs())? } else { row.unsigned_abs() };
    let line = lines.get(*block.rows.get(at)?.first()?)?;
    Some(line.origin_baseline())
}

/// The paragraph's smallest step from one row to the next, so a wider gap before one row doesn't
/// set it; for one row, the usual 1.2 times its size.
fn row_step(block: &TextBlock, lines: &[TextLine]) -> f64 {
    let baselines: Vec<f64> = (0..block.rows.len()).filter_map(|row| baseline(block, lines, isize::try_from(row).ok()?)).collect();
    baselines.windows(2).map(|w| w[0] - w[1]).filter(|step| *step > REACH_TOLERANCE).min_by(f64::total_cmp).unwrap_or(block.size * 1.2)
}

/// Moves the paragraphs under paragraph `block` down by as much as the edit grew it, when its new
/// rows reach them and they were less than a row apart (#9923). `lines` are the page's lines
/// before the edit; `offset` is how far the edit's style moved the paragraph (`[dx, dy]`, up
/// positive), which is not growth.
///
/// Paragraphs less than a row apart used to be read as one, so a rewrite reflowed both. Read
/// apart (#9692), rewriting one changes only its own text, and a row it gains would be drawn over
/// the next paragraph. Each such paragraph the grown one (or one already moved) now reaches moves
/// too, keeping the gaps they had. A paragraph the new rows don't reach, or a row or more below,
/// keeps its place.
///
/// Only upright, visible paragraphs move: the words of a scan's invisible text layer must stay
/// over the image. Moving is all or none: when a paragraph that would move can't (text drawn as a
/// clip, one the edit regrouped, or one that would go past the page's bottom), nothing under the
/// edited paragraph moves and the edit stays as written.
fn push_reached_paragraphs(doc: &mut Document, page: usize, lines: &[TextLine], block: usize, offset: [f64; 2]) {
    let before = group_blocks(lines);
    let Some(old) = before.get(block).filter(|b| !b.invisible && upright(b)) else { return };
    let Some(old_last) = baseline(old, lines, -1) else { return };
    let mut under: Vec<(usize, &TextBlock, f64)> = before
        .iter()
        .enumerate()
        .filter(|(i, b)| *i != block && !b.invisible && upright(b) && (b.rect[1] + b.rect[3]) / 2.0 < old.rect[1])
        .filter_map(|(i, b)| Some((i, b, baseline(b, lines, 0)?)))
        .collect();
    let step = row_step(old, lines);
    // Moving starts at a paragraph less than a row under the edited one; without one, the page
    // needn't be read again.
    if !under.iter().any(|(_, _, first)| old_last - first < 2.0 * step - REACH_TOLERANCE) {
        return;
    }
    let Ok(after) = text_blocks(doc, page) else { return };
    // The paragraph is found where the style moved it.
    let [dx, dy] = offset;
    let moved_box = [old.rect[0] + dx, old.rect[1] + dy, old.rect[2] + dx, old.rect[3] + dy];
    // Only paragraphs the edit wrote: one found as it was before, such as a neighbour the moved
    // box overlaps, isn't the edited one grown (as when the edit emptied it).
    let found: Vec<usize> = before.iter().enumerate().filter(|(i, _)| *i != block).filter_map(|(i, b)| BlockKey::of(b).find(&after, i)).collect();
    let written: Vec<TextBlock> = after.iter().enumerate().filter(|(i, b)| !found.contains(i) && !b.invisible).map(|(_, b)| b.clone()).collect();
    let overlaps = |b: &TextBlock| block_overlapping(std::slice::from_ref(b), moved_box).is_some();
    let touching: Vec<TextBlock> = written.iter().filter(|b| overlaps(b)).cloned().collect();
    let Some(grown) = block_overlapping(&touching, moved_box).and_then(|i| touching.get(i)) else { return };
    // The rewritten rows can read back as more than one paragraph, as kerned rows the edit kept
    // do (#9767). Each written paragraph that continues it downward, less than a row step under
    // it and across the same column, is still the edited paragraph.
    let mut grown = grown.rect;
    let mut below: Vec<&TextBlock> = written.iter().filter(|b| b.rect[3] < grown[3]).collect();
    below.sort_by(|a, b| b.rect[3].total_cmp(&a.rect[3]));
    for b in below {
        let r = b.rect;
        if r[1] < grown[1] && grown[1] - r[3] < step && r[0] < moved_box[2] && moved_box[0] < r[2] {
            grown = [grown[0].min(r[0]), r[1], grown[2].max(r[2]), grown[3]];
        }
    }
    let drop = moved_box[1] - grown[1];
    if !(drop.is_finite() && drop > REACH_TOLERANCE) {
        return;
    }
    // Top first, so a paragraph moved down can reach the one under it in turn. Each that can reach
    // one under it: its box now, its last baseline before the edit, and its row step.
    under.sort_by(|(_, a, _), (_, b, _)| b.rect[3].total_cmp(&a.rect[3]));
    let mut reaching = vec![(grown, old_last, step)];
    let mut moved = Vec::new();
    let Ok(bottom) = page_dict(doc, page).map(|p| p.crop(doc)[1]) else { return };
    for (hint, b, first) in under {
        let r = b.rect;
        let reached = reaching
            .iter()
            .any(|(o, last, step)| o[0] < r[2] && r[0] < o[2] && o[1] < r[3] - REACH_TOLERANCE && last - first < 2.0 * step - REACH_TOLERANCE);
        if !reached {
            continue;
        }
        // It must be found as it was, and still be visible text that can move, onto the page.
        let index = BlockKey::of(b).find(&after, hint).filter(|i| after.get(*i).is_some_and(|a| !a.invisible && !a.clips));
        let Some(index) = index.filter(|_| !b.clips && r[1] - drop >= bottom) else { return };
        let last = baseline(b, lines, -1).unwrap_or(first);
        reaching.push(([r[0], r[1] - drop, r[2], r[3] - drop], last, row_step(b, lines)));
        moved.push(index);
    }
    if moved.is_empty() {
        return;
    }
    let mut work = doc.clone();
    // As moving objects does: the page must still read after the move.
    if translate_blocks(&mut work, page, &moved, [0.0, -drop]).is_ok() && text_blocks(&work, page).is_ok() {
        *doc = work;
    }
}
