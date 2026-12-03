use super::interp::{Carry, interpret};
use super::lines::{content_streams, joined, page_dict, reading_lines, rewritten_contents, show_side_effects, splice, text_lines};
use super::rewrite::{LineEdit, coincident_ops, rewrite_block};
use super::structure::StructureCache;
use super::{Document, EditError, HashMap, Natural, Object, Op, TextLine, group_blocks, regions};

/// An editable text region: adjacent runs on visual rows, followed by aligned rows.
/// A region may contain several source fonts, sizes, colours and weights.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBlock {
    /// The lines' text joined with spaces (lines that ended in a hyphen are joined directly).
    pub text: String,
    pub rect: [f64; 4],
    pub base_font: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    /// The text fill colour as RGB, used by the visual editor and preserved when no colour
    /// override is requested.
    pub color: [f64; 3],
    /// Counterclockwise baseline angle in page user space, in degrees.
    pub rotation: f64,
    /// Indexes into [`text_lines`].
    pub lines: Vec<usize>,
    /// Visual rows; each contains indexes into [`text_lines`], including mixed-style runs.
    pub rows: Vec<Vec<usize>>,
    /// Text for the inline editor, with a newline only between visual rows.
    pub editor_text: String,
    /// What a width change reflows. A wrap rejoins with a space; a break that was typed, or a
    /// short line that still had room for the next word, stays a newline.
    pub reflow_text: String,
    /// For each row after the first, what tells a wrap from a typed line break before it: one
    /// fewer than `rows`, or empty when the rows can't be told apart. `reflow_text` decides with
    /// the block alone; a reader that knows the column or cell the text was set in decides better.
    pub row_breaks: Vec<RowBreak>,
    /// Byte ranges in `editor_text` and their source line indexes.
    pub spans: Vec<(std::ops::Range<usize>, usize)>,
    /// Every line is invisible text (rendering mode 3): an OCR layer over a scanned image, whose
    /// pixels show the words. A rewrite draws the new text visibly, on top of the page when
    /// the scan is drawn after it (see [`BlockStyle::cover`]).
    pub invisible: bool,
}

/// The break between two rows of a [`TextBlock`], as the page drew it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RowBreak {
    /// The row before the break, in user space.
    pub before: [f64; 4],
    /// The first word of the row after it, in user space: a wrap is a break where this word had
    /// no room left on the row before.
    pub next_word: [f64; 4],
    /// What a rewrite marked: `Some(true)` a typed break (`/PCHard`), `Some(false)` a wrap
    /// (`/PCSoft`), `None` unmarked, to be told from the layout.
    pub marked: Option<bool>,
    /// The separator characters a wrap consumed (0 for a Chinese/Japanese word split).
    pub gap: usize,
}

impl RowBreak {
    /// `Some(gap)` when the break is a wrap that rejoins with `gap` separators, `None` when it is a
    /// typed break. A marked break says which it is; an unmarked one is a wrap when it looks like an
    /// ordinary wrapped body line in a paragraph whose right edge is `right` ([`wraps`]).
    pub fn wrap_gap(&self, right: f64) -> Option<usize> {
        match self.marked {
            Some(true) => None,
            Some(false) => Some(self.gap),
            None => wraps(self.before, self.next_word, right).then_some(1),
        }
    }
}

/// Whether a row whose box is `before` wrapped onto the next row, whose first word's box is
/// `next_word`, in a paragraph whose right edge is `right`: the word had no room left on the row
/// up to that edge. A short row defines that edge by its own letters, so it never wrapped.
pub(crate) fn wraps(before: [f64; 4], next_word: [f64; 4], right: f64) -> bool {
    // The size on the page: a row's box is about 1.15 times its size tall.
    let size = ((before[3] - before[1]).abs() / 1.15).max(1.0);
    let slack = right - before[2];
    let width = before[2] - before[0];
    width >= size * 8.0 && (next_word[2] - next_word[0]) + size * 0.25 > slack
}

/// How a draft's text flows through a row break [`TextBlock::flowing_breaks`] found to be a wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowJoin {
    /// The rows rejoin with this many spaces (none after a row ending in a space).
    Spaces(usize),
    /// The row before ends in a hyphen the wrap put there: the word rejoins without it.
    Hyphen,
}

impl TextBlock {
    /// The one size a rewrite and the editor set an OCR phrase in, in place of each word's own
    /// (#3313): the block's size, which for invisible text is its words' median. `None` for
    /// visible text, whose runs keep their sizes.
    pub fn phrase_size(&self) -> Option<f64> {
        (self.invisible && self.size.is_finite() && self.size > 0.0).then_some(self.size)
    }

    /// The row breaks of `draft` the text flows through: each one's byte offset (its `\n`) and how
    /// the rows rejoin. The editor's text ends every row with a newline, so without this a word
    /// typed into a full row wraps onto a short row of its own and the paragraph grows a row, over
    /// whatever is below it. When the first row the draft changes got longer, the text flows on
    /// from it through every following break that was a wrap ([`RowBreak::wrap_gap`]), as in a
    /// word processor, up to the first typed break. The rows before it, the rows from that typed
    /// break on, and every row of a draft whose edit made no row longer keep their breaks, so a
    /// row the edit doesn't reach keeps its own operators. A draft with a line break typed or
    /// removed keeps its rows as they are, and so does one that changes more than one row: its
    /// newlines may not be the paragraph's own (one removed and another typed), and a typed one
    /// must not be taken for a wrap.
    pub fn flowing_breaks(&self, draft: &str) -> Vec<(usize, FlowJoin)> {
        let old: Vec<&str> = self.editor_text.split('\n').collect();
        if draft == self.editor_text || old.len() != self.row_breaks.len() + 1 {
            return Vec::new();
        }
        let mut new: Vec<(usize, &str)> = Vec::new();
        let mut start = 0;
        for row in draft.split('\n') {
            new.push((start, row));
            start += row.len() + 1;
        }
        let prefix = old.iter().zip(&new).take_while(|(a, b)| **a == b.1).count();
        let suffix = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| **a == b.1).count();
        let grew = matches!((old.get(prefix), new.get(prefix)), (Some(was), Some((_, is))) if is.chars().count() > was.chars().count());
        if new.len() != old.len() || !grew || prefix + suffix + 1 < old.len() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (j, pair) in new.windows(2).enumerate().skip(prefix) {
            let (Some(gap), [(_, row), (next, _)]) = (self.row_breaks.get(j).and_then(|b| b.wrap_gap(self.rect[2])), pair) else {
                break;
            };
            // Only a hyphen the row already ended in is the wrap's: one typed there stays.
            let join = if row.ends_with('-') && old.get(j).is_some_and(|was| was.ends_with('-')) {
                FlowJoin::Hyphen
            } else if row.ends_with(char::is_whitespace) {
                FlowJoin::Spaces(0)
            } else {
                FlowJoin::Spaces(gap)
            };
            out.push((next - 1, join));
        }
        out
    }

    /// What the editor shows in place of characters of `draft` so its rows flow as the rewrite
    /// will set them ([`Self::flowed`]), keeping one character for each, so its caret and
    /// selection still count the draft's characters: each byte offset with the character to show.
    /// A break that rejoins with a space shows one; a hyphenated word's hyphen and break, and a
    /// break that rejoins with nothing, show a zero-width space, which still lets a row end there.
    pub fn flowing_shown(&self, draft: &str) -> Vec<(usize, char)> {
        let mut out = Vec::new();
        for (at, join) in self.flowing_breaks(draft) {
            match join {
                FlowJoin::Hyphen => out.extend([(at.saturating_sub(1), '\u{200B}'), (at, '\u{200B}')]),
                FlowJoin::Spaces(0) => out.push((at, '\u{200B}')),
                FlowJoin::Spaces(_) => out.push((at, ' ')),
            }
        }
        out
    }

    /// `draft` with the row breaks [`Self::flowing_breaks`] finds rejoined, as a rewrite sets it.
    pub fn flowed(&self, draft: &str) -> String {
        let breaks = self.flowing_breaks(draft);
        if breaks.is_empty() {
            return draft.to_owned();
        }
        let mut out = String::with_capacity(draft.len());
        let mut from = 0;
        for (at, join) in breaks {
            let row = draft.get(from..at).unwrap_or_default();
            match join {
                FlowJoin::Hyphen => out.push_str(row.strip_suffix('-').unwrap_or(row)),
                FlowJoin::Spaces(n) => {
                    out.push_str(row);
                    out.push_str(&" ".repeat(n));
                }
            }
            from = at + 1;
        }
        out.push_str(draft.get(from..).unwrap_or_default());
        out
    }

    /// `style` with its byte ranges ([`BlockStyle::ranges`], [`BlockStyle::sources`]), given in
    /// `draft`, moved to where they fall in [`Self::flowed`]'s text: a wrap rejoined with no
    /// space, with more than one, or past a hyphen it drops, takes bytes out or puts them in before
    /// the ranges after it. A range only over what the flow drops goes.
    pub(crate) fn flowed_style(&self, draft: &str, style: &BlockStyle) -> BlockStyle {
        let breaks = self.flowing_breaks(draft);
        if breaks.is_empty() || (style.ranges.is_empty() && style.sources.is_empty()) {
            return style.clone();
        }
        let at = |p: usize| flowed_offset(&breaks, p);
        BlockStyle {
            ranges: style
                .ranges
                .iter()
                .map(|r| RangeStyle { range: at(r.range.start)..at(r.range.end), ..r.clone() })
                .filter(|r| !r.range.is_empty())
                .collect(),
            sources: style.sources.iter().map(|(r, source)| (at(r.start)..at(r.end), *source)).filter(|(r, _)| !r.is_empty()).collect(),
            ..style.clone()
        }
    }

    /// Whether `draft` says what the paragraph says, give or take space around it. Spacing inside
    /// it has to match: a typed second space is a change.
    pub fn same_words(&self, draft: &str) -> bool {
        draft.trim() == self.editor_text.trim()
    }

    /// Preserve styles outside the changed ranges; inserted characters inherit the surrounding
    /// source run. The texts are aligned word by word, so words left untouched between two edits
    /// keep their own runs (#2198); past [`MAX_CHANGED_WORDS`] the draft counts as one change.
    /// Byte ranges are always UTF-8 boundaries. Linear time, including large edits.
    pub fn edited_spans(&self, draft: &str) -> Vec<(std::ops::Range<usize>, usize)> {
        if self.editor_text.len() > 4_000_000 || draft.len() > 4_000_000 {
            return vec![(0..draft.len(), self.lines.first().copied().unwrap_or(0))];
        }
        let old: Vec<_> = self.editor_text.chars().collect();
        let new: Vec<_> = draft.char_indices().collect();
        let chars: Vec<_> = new.iter().map(|(_, c)| *c).collect();
        let original = self.char_sources();
        let mut sources = Vec::with_capacity(new.len());
        let slices = |text: &[char]| words(text).into_iter().map(|w| text.get(w).unwrap_or_default().to_vec()).collect::<Vec<_>>();
        let (old_words, new_words) = (slices(&old), slices(&chars));
        match edit_script(&old_words, &new_words, MAX_CHANGED_WORDS) {
            Some(script) => {
                // `(o, n)`: where the current change starts in the old and new text; `(x, y)`: where it ends.
                let ((mut o, mut n), (mut x, mut y)) = ((0, 0), (0, 0));
                let (mut a, mut b) = (old_words.iter(), new_words.iter());
                for step in script {
                    match step {
                        Step::Keep => {
                            replaced(&original, o, old.get(o..x).unwrap_or_default(), chars.get(n..y).unwrap_or_default(), &mut sources);
                            let len = a.next().map_or(0, Vec::len);
                            b.next();
                            sources.extend(original.get(x..x.saturating_add(len)).unwrap_or_default());
                            (x, y) = (x.saturating_add(len), y.saturating_add(len));
                            (o, n) = (x, y);
                        }
                        Step::Delete => x = x.saturating_add(a.next().map_or(0, Vec::len)),
                        Step::Insert => y = y.saturating_add(b.next().map_or(0, Vec::len)),
                    }
                }
                replaced(&original, o, old.get(o..x).unwrap_or_default(), chars.get(n..y).unwrap_or_default(), &mut sources);
            }
            None => replaced(&original, 0, &old, &chars, &mut sources),
        }
        let fallback = original.first().copied().unwrap_or(0);
        let mut result: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
        for (i, (byte, ch)) in new.iter().enumerate() {
            let source = sources.get(i).copied().unwrap_or(fallback);
            let end = byte.saturating_add(ch.len_utf8());
            if let Some((range, _)) = result.last_mut().filter(|(_, prev)| *prev == source) {
                range.end = end;
            } else {
                result.push((*byte..end, source));
            }
        }
        result
    }
}

/// Where byte offset `at` of a draft lands in its [`TextBlock::flowed`] text, given the draft's
/// [`TextBlock::flowing_breaks`] (in order): each break replaces its newline (and a hyphen before
/// it) with its spaces. An offset inside what a break drops lands where the break's spaces start.
fn flowed_offset(breaks: &[(usize, FlowJoin)], at: usize) -> usize {
    let (mut removed, mut added) = (0usize, 0usize);
    for &(b, join) in breaks {
        let (start, end, spaces) = match join {
            FlowJoin::Hyphen => (b.saturating_sub(1), b.saturating_add(1), 0),
            FlowJoin::Spaces(n) => (b, b.saturating_add(1), n),
        };
        if at <= start {
            break;
        }
        if at < end {
            return start.saturating_sub(removed).saturating_add(added);
        }
        removed = removed.saturating_add(end - start);
        added = added.saturating_add(spaces);
    }
    at.saturating_sub(removed).saturating_add(added)
}

/// Changed words [`TextBlock::edited_spans`] aligns before it treats the draft as one change.
/// Myers' diff costs O((N + M) · D), so bounding D keeps it linear.
const MAX_CHANGED_WORDS: usize = 64;

/// `text` split into words, each with the whitespace after it, as char ranges.
fn words(text: &[char]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, pair) in text.windows(2).enumerate() {
        if let [a, b] = pair
            && a.is_whitespace()
            && !b.is_whitespace()
        {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    if start < text.len() {
        out.push(start..text.len());
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Keep,
    Delete,
    Insert,
}

/// Myers' shortest edit script from `a` to `b`, or `None` when it takes more than `max` steps.
fn edit_script<T: PartialEq>(a: &[T], b: &[T], max: usize) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = max.min(a.len().saturating_add(b.len())) as isize;
    // Furthest x reached on each diagonal k = x - y, stored at k + max + 1.
    let at = |v: &[isize], k: isize| usize::try_from(k + max + 1).ok().and_then(|i| v.get(i).copied()).unwrap_or(0);
    let mut v = vec![0isize; (2 * max + 3) as usize];
    let mut trace = Vec::new();
    for d in 0..=max {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && at(&v, k - 1) < at(&v, k + 1));
            let mut x = if down { at(&v, k + 1) } else { at(&v, k - 1) + 1 };
            let mut y = x - k;
            while x < n && y < m && a.get(x as usize) == b.get(y as usize) {
                x += 1;
                y += 1;
            }
            if let Some(slot) = usize::try_from(k + max + 1).ok().and_then(|i| v.get_mut(i)) {
                *slot = x;
            }
            if x >= n && y >= m {
                return Some(backtrack(&trace, n, m, max));
            }
        }
    }
    None
}

/// For each of `old`'s words, the index in `new` of the word it stays as in the shortest edit from
/// one to the other (`None` when it goes), or `None` overall past [`MAX_CHANGED_WORDS`] changes.
pub(crate) fn kept_words<T: PartialEq>(old: &[T], new: &[T]) -> Option<Vec<Option<usize>>> {
    let mut kept = vec![None; old.len()];
    let (mut o, mut n) = (0usize, 0usize);
    for step in edit_script(old, new, MAX_CHANGED_WORDS)? {
        if step == Step::Keep
            && let Some(slot) = kept.get_mut(o)
        {
            *slot = Some(n);
        }
        o = o.saturating_add(usize::from(step != Step::Insert));
        n = n.saturating_add(usize::from(step != Step::Delete));
    }
    Some(kept)
}

/// Walk Myers' saved frontiers back from the end to the edit script.
fn backtrack(trace: &[Vec<isize>], n: isize, m: isize, max: isize) -> Vec<Step> {
    let at = |v: &[isize], k: isize| usize::try_from(k + max + 1).ok().and_then(|i| v.get(i).copied()).unwrap_or(0);
    let mut steps = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, v) in trace.iter().enumerate().rev() {
        let (d, k) = (d as isize, x - y);
        let prev_k = if k == -d || (k != d && at(v, k - 1) < at(v, k + 1)) { k + 1 } else { k - 1 };
        let prev_x = at(v, prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            steps.push(Step::Keep);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            steps.push(if x == prev_x { Step::Insert } else { Step::Delete });
        }
        (x, y) = (prev_x, prev_y);
    }
    steps.reverse();
    steps
}

/// `old`, at char `at` of the source, became `new`: characters kept at either end keep their
/// runs, and the rest inherit the run just before the change (or the first one it replaces).
fn replaced(original: &[usize], at: usize, old: &[char], new: &[char], out: &mut Vec<usize>) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old.iter().rev().zip(new.iter().rev()).take(old.len().min(new.len()).saturating_sub(prefix)).take_while(|(a, b)| a == b).count();
    let start = at.saturating_add(prefix);
    let inherited = start.checked_sub(1).and_then(|i| original.get(i)).or_else(|| original.get(start)).copied().unwrap_or(0);
    for i in 0..new.len() {
        let source = if i < prefix {
            original.get(at.saturating_add(i)).copied()
        } else if i >= new.len().saturating_sub(suffix) {
            original.get(at.saturating_add(old.len()).saturating_sub(new.len() - i)).copied()
        } else {
            Some(inherited)
        };
        out.push(source.unwrap_or(inherited));
    }
}

/// Byte ranges of a paragraph's text and the source run (an index into [`text_lines`]) each one
/// keeps the style of, in order ([`TextBlock::spans`], [`BlockStyle::sources`]).
pub type RunSources = Vec<(std::ops::Range<usize>, usize)>;

impl TextBlock {
    /// The source run (an index into [`text_lines`]) of each character of `editor_text`. A
    /// character no span covers (the line break between two rows, a space put between two runs)
    /// belongs to the run that follows it.
    fn char_sources(&self) -> Vec<usize> {
        let mut original = Vec::with_capacity(self.editor_text.len());
        let mut span = 0;
        for (byte, _) in self.editor_text.char_indices() {
            while self.spans.get(span).is_some_and(|(r, _)| byte >= r.end) {
                span += 1;
            }
            original.push(self.spans.get(span).or_else(|| self.spans.last()).map_or(0, |(_, i)| *i));
        }
        original
    }

    /// `editor_text` with each of `ranges` (byte ranges in it, in order and not overlapping) put
    /// in `with`, and the source run each byte range of the result keeps the style of
    /// ([`BlockStyle::sources`]): every character outside the ranges its own, a replacement the
    /// run of the first character it replaces. Spaces a replacement puts side by side become
    /// one (deleting a word leaves one space between its neighbours), while a run of spaces the
    /// paragraph already had stays, since the rewrite keeps every space typed. `None` when a
    /// range is out of order, overlaps another or does not fall on character boundaries.
    pub fn replaced(&self, ranges: &[std::ops::Range<usize>], with: &str) -> Option<(String, RunSources)> {
        let mut end = 0;
        for r in ranges {
            if r.start < end || r.start >= r.end || self.editor_text.get(r.clone()).is_none() {
                return None;
            }
            end = r.end;
        }
        // One run per stretch of the result: a piece from the same run right after it joins it.
        fn extend(spans: &mut Vec<(std::ops::Range<usize>, usize)>, start: usize, len: usize, source: usize) {
            match spans.last_mut() {
                _ if len == 0 => {}
                Some((range, last)) if *last == source && range.end == start => range.end = start.saturating_add(len),
                _ => spans.push((start..start.saturating_add(len), source)),
            }
        }
        let mut draft = String::with_capacity(self.editor_text.len());
        let mut spans = Vec::new();
        let mut next = ranges.iter().peekable();
        // Right after a replacement: a space here would join one the draft ends with.
        let mut joined = false;
        let spacing = |c: char| c != '\n' && c != '\r' && paragraph_separator(c);
        for ((byte, ch), source) in self.editor_text.char_indices().zip(self.char_sources()) {
            if let Some(r) = next.peek()
                && byte >= r.start
            {
                if byte == r.start {
                    extend(&mut spans, draft.len(), with.len(), source);
                    draft.push_str(with);
                }
                if byte.saturating_add(ch.len_utf8()) >= r.end {
                    next.next();
                    joined = true;
                }
                continue;
            }
            if std::mem::take(&mut joined) && spacing(ch) && draft.chars().next_back().is_some_and(spacing) {
                continue;
            }
            extend(&mut spans, draft.len(), ch.len_utf8(), source);
            draft.push(ch);
        }
        Some((draft, spans))
    }
}

/// How a listing of [`text_blocks`] records a paragraph so that it can be found again.
///
/// The index of a paragraph is its position in a list regrouped from geometry on every read, so
/// an edit that merges or splits paragraphs makes the same index name another one (#2516). A key
/// names the paragraph by what it says and where it is; a paragraph that no longer exists as
/// such has no match, instead of a neighbour taking its place.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockKey {
    text: String,
    rect: [f64; 4],
}

impl BlockKey {
    /// Two boxes are the same box within this many points.
    const TOLERANCE: f64 = 0.01;

    pub fn of(block: &TextBlock) -> Self {
        Self { text: block.text.clone(), rect: block.rect }
    }

    /// The paragraph's box when it was recorded (user space).
    pub fn rect(&self) -> [f64; 4] {
        self.rect
    }

    /// The paragraph in `blocks` with this text and box. `hint` is tried first, so two
    /// paragraphs drawn on top of one another are told apart by their order.
    pub fn find(&self, blocks: &[TextBlock], hint: usize) -> Option<usize> {
        let matches = |b: &TextBlock| b.text == self.text && b.rect.iter().zip(&self.rect).all(|(a, b)| (a - b).abs() <= Self::TOLERANCE);
        match blocks.get(hint) {
            Some(b) if matches(b) => Some(hint),
            _ => blocks.iter().position(matches),
        }
    }
}

/// The paragraph in `blocks` whose box overlaps `rect` the most, if any overlaps it at all. An
/// edit rewrites a paragraph in place, so this is the paragraph it became.
pub fn block_overlapping(blocks: &[TextBlock], rect: [f64; 4]) -> Option<usize> {
    // `f64::min` and `max` skip a NaN, which would make a box that isn't a number overlap anything.
    let area = |b: &TextBlock| {
        if !rect.iter().chain(&b.rect).all(|v| v.is_finite()) {
            return 0.0;
        }
        let w = b.rect[2].min(rect[2]) - b.rect[0].max(rect[0]);
        let h = b.rect[3].min(rect[3]) - b.rect[1].max(rect[1]);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    };
    blocks.iter().enumerate().map(|(i, b)| (i, area(b))).filter(|(_, a)| *a > 0.0).max_by(|(_, a), (_, b)| a.total_cmp(b)).map(|(i, _)| i)
}

/// The paragraphs on a page (0-based).
pub fn text_blocks(doc: &Document, page: usize) -> Result<Vec<TextBlock>, EditError> {
    let lines = text_lines(doc, page)?;
    Ok(group_blocks(&lines))
}

/// Remove a paragraph's glyphs for a temporary editor background. Numeric TJ adjustments
/// preserve the text matrix, so unselected text positioned relative to it stays in place.
/// Call this on a clone: it is a preview operation, not a document edit.
pub fn clear_block(doc: &mut Document, page: usize, block: usize) -> Result<(), EditError> {
    let lines = text_lines(doc, page)?;
    let blocks = group_blocks(&lines);
    let target = blocks.get(block).ok_or_else(|| EditError::Invalid("the paragraph no longer exists".into()))?;
    let targets: Vec<&TextLine> = target.lines.iter().filter_map(|i| lines.get(*i)).collect();
    targets.iter().try_for_each(|line| line.ensure_editable())?;
    let mut drops = coincident_ops(&lines, &targets);
    drops.extend(target.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.ops.iter().copied()));
    let p = page_dict(doc, page)?;
    let res = p.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = pieces.parse().ops;
    let shown = interpret(doc, &ops, &res, &mut HashMap::new(), &mut Carry::new(), None, None)?;
    let mut patches = HashMap::new();
    for s in shown.into_iter().filter(|s| drops.contains(&s.op)) {
        if s.state.render_mode >= 4 {
            return Err(EditError::Invalid("text used as a clipping path cannot be previewed for editing".into()));
        }
        let denominator = s.state.size * s.state.scale;
        let adjustment = if denominator != 0.0 { -1000.0 * s.advance / denominator } else { 0.0 };
        if !adjustment.is_finite() || (denominator == 0.0 && s.advance != 0.0) {
            return Err(EditError::Invalid("the paragraph's text advance cannot be previewed".into()));
        }
        let mut replacement = Vec::new();
        if let Some(op) = ops.get(s.op) {
            replacement.extend(show_side_effects(op));
        }
        replacement.push(Op::new("TJ", vec![Object::Array(vec![pdfcraft_content::num(adjustment)])]));
        patches.insert(s.op, replacement);
    }
    let data = splice(&pieces, &ops, |i| patches.remove(&i).map_or((Vec::new(), true), |v| (v, false)));
    let contents = rewritten_contents(doc, &streams, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The paragraphs on a page as a reader sees them, including text drawn by form XObjects
/// (Export to Word, HTML and RTF). Read-only: indexes into this list are not
/// [`text_blocks`] indexes, so they can't be passed to [`replace_block`] or [`rewrite_block`].
/// [`reading_blocks_checked`] also says whether text was left out.
pub fn reading_blocks(doc: &Document, page: usize) -> Result<Vec<TextBlock>, EditError> {
    reading_blocks_checked(doc, page).map(|r| r.blocks)
}

/// A page's paragraphs as a reader sees them ([`reading_blocks_checked`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadingBlocks {
    /// The paragraphs, as [`reading_blocks`] returns them.
    pub blocks: Vec<TextBlock>,
    /// The page draws forms nested deeper than [`MAX_FORM_DEPTH`], more of them than
    /// [`MAX_FORM_VISITS`], or forms that run past what the page's content left of its decode
    /// budget. Reading leaves those forms out to stay bounded on hostile files, so their text
    /// is missing from `blocks`; [`crate::reading_images`] walks the same forms and misses
    /// their images too.
    pub truncated: bool,
    /// For each of `blocks`, the table cell a Tagged PDF puts it in (by its first line), so
    /// exports rebuild the author's tables instead of guessing them from the layout.
    pub cells: Vec<Option<super::structure::TableCell>>,
    /// For each of `blocks`, the block-level structure element (a Tagged PDF's paragraph) its
    /// first line belongs to, by object number. Reading splits a paragraph where its style
    /// changes; blocks of one element are runs of one paragraph.
    pub elements: Vec<Option<u32>>,
    /// For each of `blocks`, the heading level its structure element's type gives it (1 to 6
    /// for `H1` to `H6`, 0 for a paragraph or any other type); `None` untagged.
    pub levels: Vec<Option<u8>>,
    /// For each of `blocks`, the box of each of its rows (the lines on it together), top down, in
    /// user space.
    pub row_rects: Vec<Vec<[f64; 4]>>,
    /// For each of `blocks`, the boxes of the words on each of its rows (the lines' `ink`), in
    /// user space, row by row as in `row_rects`: the spaces between them are the row's word
    /// spaces, which a justified line stretches.
    pub row_words: Vec<Vec<Vec<[f64; 4]>>>,
    /// For each of `blocks`, what each of its rows measures in its own fonts ([`Natural`]), row
    /// by row as in `row_rects`; `None` for a row whose widths are not all known.
    pub row_natural: Vec<Vec<Option<Natural>>>,
}

/// [`reading_blocks`], saying whether the limits that bound reading left text out. A page
/// whose `/Contents` alone runs past its decode budget is an [`EditError::Invalid`], not a
/// truncated result.
pub fn reading_blocks_checked(doc: &Document, page: usize) -> Result<ReadingBlocks, EditError> {
    reading_blocks_within(&mut StructureCache::new(doc), &page_dict(doc, page)?)
}

/// [`reading_blocks_checked`] of page `p` of a run of pages of a document, which share what
/// `structure` reads of its structure tree: reading every page of a long Tagged PDF reads each
/// part of its tree once rather than once for every page. The run hands each page in from one
/// walk of the page tree ([`pdfcraft_model::pages`]), as looking pages up by index one after
/// another takes time in the square of their count.
pub fn reading_blocks_within(structure: &mut StructureCache, p: &pdfcraft_model::Page) -> Result<ReadingBlocks, EditError> {
    let (lines, truncated) = reading_lines(structure, p)?;
    let blocks = regions::group_reading_blocks(&lines);
    let tagged = lines.iter().any(|l| l.element.is_some());
    let (in_table, levels_of) = if tagged { structure.page_cells_and_levels(&p.dict) } else { Default::default() };
    let elements: Vec<Option<u32>> = blocks.iter().map(|b| b.lines.first().and_then(|&i| lines.get(i)).and_then(|l| l.element)).collect();
    let cells = elements.iter().map(|e| e.and_then(|e| in_table.get(&e).copied())).collect();
    let levels = elements.iter().map(|e| e.and_then(|e| levels_of.get(&e).copied())).collect();
    // Each row's box: the boxes of the lines on it, together.
    let row_rects = blocks
        .iter()
        .map(|b| {
            b.rows
                .iter()
                .filter_map(|row| {
                    row.iter()
                        .filter_map(|&i| lines.get(i))
                        .map(|l| l.rect)
                        .reduce(|a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])])
                })
                .collect()
        })
        .collect();
    let row_words = blocks
        .iter()
        .map(|b| b.rows.iter().map(|row| row.iter().filter_map(|&i| lines.get(i)).flat_map(|l| l.ink.iter().copied()).collect()).collect())
        .collect();
    let row_natural = blocks
        .iter()
        .map(|b| {
            b.rows
                .iter()
                .map(|row| row.iter().filter_map(|&i| lines.get(i)).try_fold(Natural::default(), |n, l| Natural::join(Some(n), l.natural)))
                .collect()
        })
        .collect();
    Ok(ReadingBlocks { blocks, truncated, cells, elements, levels, row_rects, row_words, row_natural })
}

// An ideographic space carries intentional Japanese spacing, including paragraph indentation.
// Keep other whitespace normalization unchanged.
pub(crate) fn paragraph_separator(c: char) -> bool {
    c.is_whitespace() && c != '\u{3000}'
}

/// Characters that end a row rather than draw a glyph: the Unicode mandatory breaks (UAX #14
/// class BK: vertical tab, form feed, U+2028 LINE SEPARATOR, U+2029 PARAGRAPH SEPARATOR), the
/// next line (U+0085), the information separators (bidi class B) and CR/LF. Text pasted from a
/// browser or Word carries these, so a rewrite moves to the next row instead of asking a font
/// for an outline no face has (#6272).
pub(crate) fn row_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{001C}'..='\u{001E}' | '\u{2028}' | '\u{2029}')
}

/// Greedy word wrapping to `width` with `advance` giving a string's width. Each `\n` starts a
/// new line. A row may also end inside a word of Chinese or Japanese text ([`crate::linebreak`]);
/// those pieces join without a space. Every white-space character is written as one space, so
/// a run of spaces typed between, before or after words stays (#4199); only the spaces where a
/// row wraps are dropped (recorded as the third value, so a later rejoin can restore the exact
/// count instead of guessing one, #2529). The bool is true when the line continues the previous
/// one because the next word did not fit, rather than because of a newline; the number is how
/// many separator characters stood where that wrap fell (0 for a Chinese/Japanese word split,
/// which has no space of its own; meaningless when the bool is false).
pub(super) fn wrap(text: &str, width: f64, advance: impl Fn(&str) -> f64) -> Vec<(String, bool, usize)> {
    let mut out = Vec::new();
    for row in text.split('\n') {
        let mut line = String::new();
        let mut soft = false;
        // The gap consumed right before `line` started: 0 until a wrap sets it.
        let mut wrap_gap = 0usize;
        let start = out.len();
        // The separators read since the last word: each one boundary between `split` pieces.
        let mut gap = 0usize;
        for (k, word) in row.split(paragraph_separator).enumerate() {
            if k > 0 {
                gap = gap.saturating_add(1);
            }
            if word.is_empty() {
                continue;
            }
            let gap_here = std::mem::take(&mut gap);
            let spaces = " ".repeat(gap_here);
            for (i, piece) in crate::linebreak::pieces(word).into_iter().enumerate() {
                let candidate = if i == 0 { format!("{line}{spaces}{piece}") } else { format!("{line}{piece}") };
                // A row holding only the spaces that indent it doesn't wrap before its first word.
                if line.chars().any(|c| c != ' ') && advance(&candidate) > width {
                    out.push((std::mem::take(&mut line), soft, wrap_gap));
                    soft = true;
                    // A mid-word piece (i > 0) had no separator of its own; the first piece of a
                    // word had exactly the separators just taken.
                    wrap_gap = if i == 0 { gap_here } else { 0 };
                    line = piece.to_string();
                } else {
                    line = candidate;
                }
            }
        }
        line.push_str(&" ".repeat(gap));
        if !line.is_empty() || out.len() == start {
            out.push((line, soft, wrap_gap));
        }
    }
    out
}

/// Replace paragraph `block` (an index into [`text_blocks`]) with `text`, rewrapped to the
/// paragraph's width with its line spacing. The paragraph keeps its first line's position, font
/// (or Helvetica when the font can't show the text), size and colour.
pub fn replace_block(doc: &mut Document, page: usize, block: usize, text: &str) -> Result<LineEdit, EditError> {
    rewrite_block(doc, page, block, Some(text), &BlockStyle::default())
}

/// Formatting for a rewritten paragraph (`None` keeps the paragraph's own).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockStyle {
    /// Disjoint UTF-8 ranges in the replacement, each preserving unspecified source style.
    pub ranges: Vec<RangeStyle>,
    /// Explicit page font resource or bundled document-font choice from the page font inventory.
    pub resource: Option<String>,
    /// A standard font family, bold, italic.
    pub family: Option<(crate::added::Family, bool, bool)>,
    /// Override weight without choosing a different family (`None` keeps the source weight).
    pub bold: Option<bool>,
    /// Font size in points (user space).
    pub size: Option<f64>,
    /// Fill colour (RGB 0–1).
    pub color: Option<[f64; 3]>,
    pub align: Option<crate::added::Align>,
    /// Rows (the text's lines between `\n`s) aligned other than the paragraph, by index; `None`
    /// and rows past the end follow `align` ([`crate::paragraph_align`]).
    pub aligns: Vec<Option<crate::added::Align>>,
    /// Draw a line under each line of text.
    pub underline: Option<bool>,
    /// Line spacing as a multiple of the font size (1.2 is ordinary).
    pub line_spacing: Option<f64>,
    /// Space between paragraphs, in points, beyond the line spacing; `Some(0.0)` is none. Unset, a
    /// paragraph the page did not have (a line break the edit inserted) gets half the size and a
    /// row the page had keeps the space it had above it, on both paths. Where the text keeps the
    /// page's rows in place (styled), a line break starts a paragraph only on a new row or on a
    /// row the page had already set apart, and a set spacing replaces the space it had. Where the
    /// text is laid out afresh (a chosen family or weight), a set spacing goes before every line
    /// break, replacing what was there.
    pub paragraph_spacing: Option<f64>,
    /// Character spacing (points) and horizontal scaling (percent).
    pub char_spacing: Option<f64>,
    pub scale: Option<f64>,
    /// Move the paragraph by `[dx, dy]` in user space (dragging its box).
    pub offset: Option<[f64; 2]>,
    /// Rewrap to this width in user space (dragging the box's edge).
    pub width: Option<f64>,
    /// For an invisible paragraph ([`TextBlock::invisible`]): fill its old area with this colour
    /// (RGB 0–1) before the new text, hiding the scanned word beneath it.
    pub cover: Option<[f64; 3]>,
    /// The source run each byte range of the new text keeps the style of (indexes into
    /// [`text_lines`], as in [`TextBlock::spans`]), covering the text in order. Empty:
    /// [`TextBlock::edited_spans`] works it out by aligning the old and new text, where a changed
    /// word takes the run before it. Find and replace sets it ([`TextBlock::replaced`]): there a
    /// replacement takes the run of the text it replaces, however many matches the paragraph has.
    pub sources: RunSources,
    /// For an invisible paragraph whose formatting nobody asked to change: cover and redraw only
    /// the words the draft changes, and leave the rest as the scan shows them (#3313). The session
    /// sets this; a caller that sets it should also give `cover`.
    pub changed_words_only: bool,
    /// How far across [`BlockStyle::cover`] may reach, whatever its padding: the edges of the words
    /// on either side that stay (user space).
    pub cover_between: Option<[f64; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RangeStyle {
    pub range: std::ops::Range<usize>,
    pub family: Option<(crate::added::Family, bool, bool)>,
    pub resource: Option<String>,
    pub size: Option<f64>,
    pub color: Option<[f64; 3]>,
    pub underline: Option<bool>,
    pub char_spacing: Option<f64>,
    pub scale: Option<f64>,
}
