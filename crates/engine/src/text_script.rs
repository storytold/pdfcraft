//! Superscript and subscript (Edit a PDF ▸ Format text).
//!
//! The usual way is a raised or lowered run: the same characters in the same font, drawn smaller
//! on a baseline moved by text rise (`Ts`, ISO 32000-2 §9.3.7). Find, copy and extraction still
//! read the plain characters. [`Runs::rise_ranges`] gives the range styles that set or clear it, and
//! [`Runs::script`] reads it back from a paragraph's runs.
//!
//! The character conversion ([`toggle`], [`is_in`]) is kept for callers that want the characters
//! themselves: `2` ↔ `²` and `2` ↔ `₂`. The text keeps its font, size and baseline; the font must
//! have those glyphs, extracted text contains them, and characters Unicode has no form for are
//! left as they are. A selection mixing plain and target-script characters is normalized: `H₂2`
//! becomes `H₂₂`, then `H22` on the next subscript toggle. Restoring an exact prior mixture needs
//! the caller's edit history (Undo).

use std::ops::Range;

use crate::{RangeStyle, TextBlock, TextLine};

/// Raised or lowered text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Super,
    Sub,
}

/// Each character Unicode raises, and its superscript form.
const SUPERSCRIPT: &[(char, char)] = &[
    ('0', '⁰'),
    ('1', '¹'),
    ('2', '²'),
    ('3', '³'),
    ('4', '⁴'),
    ('5', '⁵'),
    ('6', '⁶'),
    ('7', '⁷'),
    ('8', '⁸'),
    ('9', '⁹'),
    ('+', '⁺'),
    ('−', '⁻'),
    ('=', '⁼'),
    ('(', '⁽'),
    (')', '⁾'),
    ('a', 'ᵃ'),
    ('b', 'ᵇ'),
    ('c', 'ᶜ'),
    ('d', 'ᵈ'),
    ('e', 'ᵉ'),
    ('f', 'ᶠ'),
    ('g', 'ᵍ'),
    ('h', 'ʰ'),
    ('i', 'ⁱ'),
    ('j', 'ʲ'),
    ('k', 'ᵏ'),
    ('l', 'ˡ'),
    ('m', 'ᵐ'),
    ('n', 'ⁿ'),
    ('o', 'ᵒ'),
    ('p', 'ᵖ'),
    ('r', 'ʳ'),
    ('s', 'ˢ'),
    ('t', 'ᵗ'),
    ('u', 'ᵘ'),
    ('v', 'ᵛ'),
    ('w', 'ʷ'),
    ('x', 'ˣ'),
    ('y', 'ʸ'),
    ('z', 'ᶻ'),
    ('A', 'ᴬ'),
    ('B', 'ᴮ'),
    ('D', 'ᴰ'),
    ('E', 'ᴱ'),
    ('G', 'ᴳ'),
    ('H', 'ᴴ'),
    ('I', 'ᴵ'),
    ('J', 'ᴶ'),
    ('K', 'ᴷ'),
    ('L', 'ᴸ'),
    ('M', 'ᴹ'),
    ('N', 'ᴺ'),
    ('O', 'ᴼ'),
    ('P', 'ᴾ'),
    ('R', 'ᴿ'),
    ('T', 'ᵀ'),
    ('U', 'ᵁ'),
    ('V', 'ⱽ'),
    ('W', 'ᵂ'),
];

/// Each character Unicode lowers, and its subscript form.
const SUBSCRIPT: &[(char, char)] = &[
    ('0', '₀'),
    ('1', '₁'),
    ('2', '₂'),
    ('3', '₃'),
    ('4', '₄'),
    ('5', '₅'),
    ('6', '₆'),
    ('7', '₇'),
    ('8', '₈'),
    ('9', '₉'),
    ('+', '₊'),
    ('−', '₋'),
    ('=', '₌'),
    ('(', '₍'),
    (')', '₎'),
    ('a', 'ₐ'),
    ('e', 'ₑ'),
    ('h', 'ₕ'),
    ('i', 'ᵢ'),
    ('j', 'ⱼ'),
    ('k', 'ₖ'),
    ('l', 'ₗ'),
    ('m', 'ₘ'),
    ('n', 'ₙ'),
    ('o', 'ₒ'),
    ('p', 'ₚ'),
    ('r', 'ᵣ'),
    ('s', 'ₛ'),
    ('t', 'ₜ'),
    ('u', 'ᵤ'),
    ('v', 'ᵥ'),
    ('x', 'ₓ'),
];

impl Script {
    fn pairs(self) -> &'static [(char, char)] {
        match self {
            Script::Super => SUPERSCRIPT,
            Script::Sub => SUBSCRIPT,
        }
    }

    /// `c` raised or lowered, or `None` when Unicode has no distinct reversible form for it.
    /// Mathematical minus U+2212 has a form; ASCII hyphen-minus stays unchanged to avoid a lossy collision.
    pub fn form(self, c: char) -> Option<char> {
        self.pairs().iter().find(|(plain, _)| *plain == c).map(|&(_, form)| form)
    }

    /// The character `c` is the raised or lowered form of, or `None` when it is no such form.
    pub fn plain(self, c: char) -> Option<char> {
        self.pairs().iter().find(|(_, form)| *form == c).map(|&(plain, _)| plain)
    }
}

/// `range` (UTF-8 bytes of `text`) clamped to it and widened to whole characters, or all of `text`
/// when there is none.
fn span(text: &str, range: Option<&Range<usize>>) -> Range<usize> {
    let Some(range) = range else { return 0..text.len() };
    let mut start = range.start.min(text.len());
    while !text.is_char_boundary(start) {
        start = start.saturating_sub(1);
    }
    let mut end = range.end.min(text.len());
    while !text.is_char_boundary(end) {
        end = end.saturating_add(1);
    }
    start..end
}

/// Whether the characters of `text` in `range` (UTF-8 bytes; all of it when `None`) are already in
/// `script`: at least one of them is, and none of the others could be. Characters Unicode has no
/// form for (a space, a `q`) don't count toward that state.
pub fn is_in(text: &str, range: Option<&Range<usize>>, script: Script) -> bool {
    let target = text.get(span(text, range)).unwrap_or_default();
    target.chars().any(|c| script.plain(c).is_some()) && target.chars().all(|c| script.plain(c).is_some() || script.form(c).is_none())
}

/// Superscript or Subscript on the characters of `text` in `range` (UTF-8 bytes; all of it when
/// `None`): back to plain characters when they are already in `script` ([`is_in`]), and otherwise
/// each character that has a form takes it. Returns the new text and the range the converted
/// characters now take, or `None` when nothing changes.
///
/// Mixed plain/scripted input normalizes to the target script and then to plain text; for
/// example, `H₂2` → `H₂₂` → `H22`. This stateless conversion does not remember the original
/// mixture. Use edit history to restore it, rather than treating a second toggle as Undo.
pub fn toggle(text: &str, range: Option<&Range<usize>>, script: Script) -> Option<(String, Range<usize>)> {
    let span = span(text, range);
    let target = text.get(span.clone()).filter(|t| !t.is_empty())?;
    let converted: String = if is_in(text, Some(&span), script) {
        target.chars().map(|c| script.plain(c).unwrap_or(c)).collect()
    } else {
        target.chars().map(|c| script.form(c).unwrap_or(c)).collect()
    };
    if converted == target {
        return None;
    }
    let mut out = String::with_capacity(text.len().saturating_add(converted.len()));
    out.push_str(text.get(..span.start).unwrap_or_default());
    out.push_str(&converted);
    out.push_str(text.get(span.end..).unwrap_or_default());
    let end = span.start.saturating_add(converted.len());
    Some((out, span.start..end))
}

/// The least distance a raised or lowered run moves, as a share of the size around it. This is a
/// policy floor, not what [`Script::of_rise`] can read: that reads any rise above a millionth of a
/// point as off the baseline. A run moved less than this share is drawn smaller but looks as if
/// it sat on the baseline, which is no superscript or subscript, so it is refused instead of
/// applied.
pub const MIN_SCRIPT_SHIFT: f64 = 0.01;

/// The most range styles one text edit takes (the edit layer and automation refuse more).
pub const MAX_SCRIPT_RANGES: usize = 1024;

/// How big a raised or lowered run is and how far it moves, as shares of the size of the text
/// around it. ISO 32000-2 §9.3.7 defines text rise but gives no size or distance for a
/// superscript or subscript, so these are settings. The default is 0.6 of the size, raised 0.34
/// of it or lowered 0.18 of it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ScriptRatios {
    /// The run's size, as a share of the size around it: in (0, 1].
    pub size: f64,
    /// How far a superscript is raised: in [0, 1].
    pub superscript_rise: f64,
    /// How far a subscript is lowered (a positive share, drawn down): in [0, 1].
    pub subscript_drop: f64,
}

impl Default for ScriptRatios {
    fn default() -> Self {
        ScriptRatios { size: 0.6, superscript_rise: 0.34, subscript_drop: 0.18 }
    }
}

impl ScriptRatios {
    /// The ratios, or `None` when one is not finite or is out of its range.
    pub fn new(size: f64, superscript_rise: f64, subscript_drop: f64) -> Option<Self> {
        let share = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
        (share(size) && size > 0.0 && share(superscript_rise) && share(subscript_drop)).then_some(ScriptRatios {
            size,
            superscript_rise,
            subscript_drop,
        })
    }

    /// How far a run in `script` sits from the baseline, as a share of the size around it:
    /// positive is up.
    pub fn rise(&self, script: Script) -> f64 {
        match script {
            Script::Super => self.superscript_rise,
            Script::Sub => -self.subscript_drop,
        }
    }
}

impl Script {
    /// The script a run drawn with text rise `rise` (points) reads as.
    pub fn of_rise(rise: f64) -> Option<Script> {
        if rise > 1e-6 {
            Some(Script::Super)
        } else if rise < -1e-6 {
            Some(Script::Sub)
        } else {
            None
        }
    }
}

/// A paragraph's text and the runs drawing it: `spans` maps byte ranges of `text` to `lines` (the
/// page's text lines), as [`TextBlock::spans`] does for its editor text and
/// [`TextBlock::edited_spans`] for a draft of it.
#[derive(Clone, Copy)]
pub struct Runs<'a> {
    pub text: &'a str,
    pub spans: &'a [(Range<usize>, usize)],
    pub lines: &'a [TextLine],
    /// The size and distance of a raised or lowered run.
    pub ratios: ScriptRatios,
    /// The size the text around the runs is to be drawn at, when one is picked: the runs' own
    /// sizes are then not what they are raised or lowered from.
    pub base_size: Option<f64>,
}

/// The maximal stretches of `text` (which starts at byte `offset` of the paragraph) without whitespace.
fn non_space_parts(text: &str, offset: usize) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                parts.push(offset + s..offset + i);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        parts.push(offset + s..offset + text.len());
    }
    parts
}

impl<'a> Runs<'a> {
    /// A paragraph's editor text as the page draws it.
    pub fn of(block: &'a TextBlock, lines: &'a [TextLine]) -> Self {
        Runs { text: &block.editor_text, spans: &block.spans, lines, ratios: ScriptRatios::default(), base_size: None }
    }

    /// These runs, raised and lowered by `ratios`.
    pub fn with_ratios(self, ratios: ScriptRatios) -> Self {
        Runs { ratios, ..self }
    }

    /// These runs, raised and lowered from `size` points when one is given, instead of from the
    /// size they are drawn at (a non-positive or non-finite `size` counts as none).
    pub fn with_base_size(self, size: Option<f64>) -> Self {
        Runs { base_size: size.filter(|s| s.is_finite() && *s > 0.0), ..self }
    }

    /// The parts of the text in `range` (UTF-8 bytes; all of it when `None`) other than spaces, and
    /// the run each is drawn in.
    fn within(self, range: Option<&Range<usize>>) -> impl Iterator<Item = (Range<usize>, &'a TextLine)> {
        let range = span(self.text, range);
        self.spans
            .iter()
            .filter_map(move |(bytes, line)| {
                let part = bytes.start.max(range.start)..bytes.end.min(range.end);
                let line = self.lines.get(*line)?;
                let text = self.text.get(part.clone())?;
                Some(non_space_parts(text, part.start).into_iter().map(move |piece| (piece, line)))
            })
            .flatten()
    }

    /// The size of the text around the run `line` drawing the text at byte `at`: its own size when
    /// it sits on the baseline, else that of the nearest run before it on the baseline (after it,
    /// when none is before), else its size undone by the size ratio.
    fn around(self, at: usize, line: &TextLine, plain: &[(usize, f64)]) -> f64 {
        if Script::of_rise(line.rise()).is_none() {
            return line.size;
        }
        let before = plain.iter().rev().find(|(start, _)| *start < at);
        let after = plain.iter().find(|(start, _)| *start >= at);
        before.or(after).map_or(line.size / self.ratios.size, |(_, size)| *size)
    }

    /// Where each run of text on the baseline with a usable size starts, and that size, in order:
    /// what [`Runs::around`] picks the size around a raised run from.
    fn plain_runs(self) -> Vec<(usize, f64)> {
        let plain = |(bytes, l): &(Range<usize>, usize)| {
            let l = self.lines.get(*l)?;
            let usable = Script::of_rise(l.rise()).is_none() && l.size.is_finite() && l.size > 0.0;
            (usable && self.text.get(bytes.clone()).is_some_and(|t| !t.trim().is_empty())).then_some((bytes.start, l.size))
        };
        self.spans.iter().filter_map(plain).collect()
    }

    /// Whether the text in `range` (UTF-8 bytes; all of it when `None`) has anything but spaces.
    pub fn has_text(self, range: Option<&Range<usize>>) -> bool {
        self.within(range).next().is_some()
    }

    /// The script every run of the text in `range` (UTF-8 bytes; all of it when `None`) is drawn
    /// in by text rise, or `None` when any of it sits on the baseline or the runs differ. Spaces
    /// don't count.
    pub fn script(self, range: Option<&Range<usize>>) -> Option<Script> {
        let mut scripts = self.within(range).map(|(_, line)| Script::of_rise(line.rise()));
        let first = scripts.next()??;
        scripts.all(|s| s == Some(first)).then_some(first)
    }

    /// Range styles (for [`crate::BlockStyle::ranges`]) that draw the text in `range` (UTF-8
    /// bytes; all of it when `None`) in `script` — smaller, on a raised or lowered baseline, its
    /// characters and font unchanged — or, when it is all in `script` already
    /// ([`Runs::script`]), back on the baseline at the size around it. Empty when the range has
    /// no text, and when putting it in `script` would move it less than [`MIN_SCRIPT_SHIFT`] or
    /// so little that [`Script::of_rise`] reads it as on the baseline (a second call would then
    /// shrink it again instead of clearing it). Neighbouring
    /// parts of one size and rise that touch are one range; spaces are in none, unless that would
    /// take more than [`MAX_SCRIPT_RANGES`] ranges: parts apart by white space only (spaces, line
    /// breaks, tabs) are then one range.
    pub fn rise_ranges(self, range: Option<&Range<usize>>, script: Script) -> Vec<RangeStyle> {
        let off = self.script(range) == Some(script);
        let shift = self.ratios.rise(script).abs();
        if !off && (shift.is_nan() || shift < MIN_SCRIPT_SHIFT) {
            return Vec::new();
        }
        let parts = self.styled_parts(range, script, off);
        if !off && parts.iter().any(|p| !Self::reads_as(p, script)) {
            return Vec::new();
        }
        let apart = self.merged(parts.clone(), false);
        if apart.len() > MAX_SCRIPT_RANGES { self.merged(parts, true) } else { apart }
    }

    /// `parts` with each one that continues the one before ([`Runs::joins`]) merged into it.
    fn merged(self, parts: Vec<RangeStyle>, across_spaces: bool) -> Vec<RangeStyle> {
        let mut merged: Vec<RangeStyle> = Vec::new();
        for next in parts {
            if let Some(last) = merged.last_mut().filter(|last| self.joins(last, &next, across_spaces)) {
                last.range.end = next.range.end;
            } else {
                merged.push(next);
            }
        }
        merged
    }

    /// Whether putting the text in `range` in `script` would give some run a rise that
    /// [`Script::of_rise`] reads as the baseline, the text being that small: [`Runs::rise_ranges`]
    /// then returns no ranges. False when the text is in `script` already, as clearing it is
    /// never too small.
    pub fn too_small(self, range: Option<&Range<usize>>, script: Script) -> bool {
        self.script(range) != Some(script) && self.styled_parts(range, script, false).iter().any(|p| !Self::reads_as(p, script))
    }

    fn reads_as(part: &RangeStyle, script: Script) -> bool {
        Script::of_rise(part.rise.unwrap_or(0.0)) == Some(script)
    }

    /// Whether `next` continues `last`: the same size and rise, with nothing between them (or
    /// only white space (spaces, tabs, line breaks, no-break spaces), when `across_spaces`).
    fn joins(self, last: &RangeStyle, next: &RangeStyle, across_spaces: bool) -> bool {
        let gap = self.text.get(last.range.end..next.range.start);
        let close = if across_spaces { gap.is_some_and(|g| g.chars().all(char::is_whitespace)) } else { gap == Some("") };
        last.size == next.size && last.rise == next.rise && close
    }

    /// One range style per part of the text in `range` ([`Runs::within`]).
    fn styled_parts(self, range: Option<&Range<usize>>, script: Script, off: bool) -> Vec<RangeStyle> {
        // The runs on the baseline do not depend on the part: worked out once, and only when a part needs them.
        let plain = std::cell::OnceCell::new();
        self.within(range)
            .filter(|(_, line)| line.size.is_finite() && line.size > 0.0)
            .map(|(part, line)| {
                let base = self.base_size.unwrap_or_else(|| self.around(part.start, line, plain.get_or_init(|| self.plain_runs())));
                let (size, rise) = if off { (base, 0.0) } else { (base * self.ratios.size, base * self.ratios.rise(script)) };
                RangeStyle {
                    range: part,
                    family: None,
                    bold: None,
                    italic: None,
                    resource: None,
                    size: Some(size),
                    color: None,
                    underline: None,
                    char_spacing: None,
                    scale: None,
                    rise: Some(rise),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_form_toggles_back_to_its_character() {
        for script in [Script::Super, Script::Sub] {
            for &(plain, form) in script.pairs() {
                let s = plain.to_string();
                let (raised, range) = toggle(&s, None, script).unwrap();
                assert_eq!(raised, form.to_string());
                assert_eq!(range, 0..raised.len());
                assert_eq!(toggle(&raised, None, script).unwrap().0, s, "{script:?} {plain}");
            }
        }
        assert_eq!(toggle("-", None, Script::Super), None);
        assert_eq!(toggle("-", None, Script::Sub), None);
    }

    #[test]
    fn review_script_round_trips_preserve_both_minus_characters() {
        for script in [Script::Super, Script::Sub] {
            let text = "−2 -3";
            let once = toggle(text, None, script).unwrap().0;
            assert_eq!(toggle(&once, None, script).unwrap().0, text);
        }
    }

    #[test]
    fn text_with_characters_unicode_cannot_raise_toggles_back() {
        // q has no superscript form and Q no subscript one; the space neither.
        for (script, text, toggled) in [(Script::Super, "x2 q", "ˣ² q"), (Script::Sub, "CO2 Q", "CO₂ Q")] {
            let (once, _) = toggle(text, None, script).unwrap();
            assert_eq!(once, toggled);
            assert!(is_in(&once, None, script));
            assert_eq!(toggle(&once, None, script).unwrap().0, text, "{script:?}");
        }
        // Nothing to raise: nothing changes.
        assert_eq!(toggle("q Q", None, Script::Super), None);
        assert!(!is_in("q Q", None, Script::Super));
    }

    #[test]
    fn a_range_converts_only_its_characters_and_follows_them() {
        let (text, range) = toggle("E = mc2", Some(&(6..7)), Script::Super).unwrap();
        assert_eq!((text.as_str(), range.clone()), ("E = mc²", 6..8));
        assert_eq!(toggle(&text, Some(&range), Script::Super).unwrap(), ("E = mc2".to_string(), 6..7));
        // A mixed range takes the form throughout.
        assert_eq!(toggle("H₂2", None, Script::Sub).unwrap().0, "H₂₂");
        assert!(!is_in("H₂2", None, Script::Sub));
    }

    #[test]
    fn mixed_plain_and_scripted_text_normalizes_instead_of_round_tripping() {
        for (script, mixed, uniform, plain) in [(Script::Super, "Q²2", "Q²²", "Q22"), (Script::Sub, "H₂2", "H₂₂", "H22")] {
            assert!(!is_in(mixed, None, script));
            let (once, range) = toggle(mixed, None, script).unwrap();
            assert_eq!(once, uniform);
            assert_eq!(range, 0..uniform.len());
            assert!(is_in(&once, None, script));
            let (twice, range) = toggle(&once, None, script).unwrap();
            assert_eq!(twice, plain);
            assert_eq!(range, 0..plain.len());
            assert_ne!(twice, mixed, "a second toggle normalizes the original mixture");
            assert_eq!(toggle(&twice, None, script).unwrap().0, uniform);
        }
    }

    #[test]
    fn hostile_ranges_are_clamped_to_whole_characters() {
        // Byte 1 is inside ²: widened to the whole character on each side.
        assert_eq!(toggle("²x", Some(&(1..1)), Script::Super).unwrap(), ("2x".to_string(), 0..1));
        assert_eq!(toggle("²x", Some(&(2..2)), Script::Super), None);
        assert_eq!(toggle("x2", Some(&(1..usize::MAX)), Script::Super).unwrap(), ("x²".to_string(), 1..3));
        assert_eq!(toggle("x2", Some(&(5..9)), Script::Super), None);
        #[allow(clippy::reversed_empty_ranges)]
        let backwards = 2..1;
        assert_eq!(toggle("x2", Some(&backwards), Script::Super), None);
        assert_eq!(toggle("", None, Script::Sub), None);
        assert!(!is_in("", None, Script::Sub));
    }

    /// One page of Helvetica drawing `content`: its first paragraph and the page's text lines.
    fn paragraph(content: &str) -> (TextBlock, Vec<TextLine>) {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        let doc = pdfcraft_cos::Document::open(std::sync::Arc::new(out)).unwrap();
        let mut blocks = pdfcraft_edit::text::text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 1, "one paragraph: {blocks:?}");
        (blocks.remove(0), pdfcraft_edit::text::text_lines(&doc, 0).unwrap())
    }

    fn bytes_of(text: &str, part: &str) -> Range<usize> {
        let at = text.find(part).unwrap_or_else(|| panic!("{part:?} is not in {text:?}"));
        at..at + part.len()
    }

    /// `H₂O x²` drawn with text rise: each run reads as its own script, a range mixing them or a
    /// run on the baseline reads as none, and spaces do not count.
    #[test]
    fn runs_read_the_script_of_every_run_and_skip_spaces() {
        let (block, lines) = paragraph("BT /F1 12 Tf 72 700 Td (H) Tj /F1 7 Tf -2 Ts (2) Tj /F1 12 Tf 0 Ts (O x) Tj /F1 7 Tf 4 Ts (2) Tj ET");
        let runs = Runs::of(&block, &lines);
        let text = block.editor_text.as_str();
        let first = text.find('2').unwrap();
        let last = text.rfind('2').unwrap();
        assert_eq!(runs.script(Some(&(first..first + 1))), Some(Script::Sub), "{text:?}");
        assert_eq!(runs.script(Some(&(last..last + 1))), Some(Script::Super), "{text:?}");
        assert_eq!(runs.script(Some(&(first..first + 2))), None, "the 2 and the O on the baseline");
        assert_eq!(runs.script(Some(&(first..last + 1))), None, "a subscript and a superscript");
        assert_eq!(runs.script(None), None);
        let space = bytes_of(text, " ");
        assert_eq!(runs.script(Some(&space)), None, "a space alone has no script");
        assert!(runs.rise_ranges(Some(&space), Script::Super).is_empty(), "nothing to raise");
    }

    /// Spaces are in no range: not inside one run, and not between two runs of one size and rise.
    #[test]
    fn rise_ranges_leave_spaces_out_of_every_range() {
        let (block, lines) = paragraph("BT /F1 10 Tf 72 700 Td (ab cd) Tj ET");
        let ranges = Runs::of(&block, &lines).rise_ranges(None, Script::Super);
        let covered: Vec<&str> = ranges.iter().map(|r| &block.editor_text[r.range.clone()]).collect();
        assert_eq!(covered, ["ab", "cd"], "{ranges:?}");
        let (block, lines) = paragraph("BT /F1 10 Tf 72 700 Td (ab) Tj ( ) Tj (cd) Tj ET");
        let ranges = Runs::of(&block, &lines).rise_ranges(None, Script::Super);
        let covered: Vec<&str> = ranges.iter().map(|r| &block.editor_text[r.range.clone()]).collect();
        assert_eq!(covered, ["ab", "cd"], "{ranges:?}");
    }

    /// A run of more words than one edit takes ranges for is raised as one range, spaces included,
    /// so the edit still goes through whole.
    #[test]
    fn rise_ranges_of_a_long_run_stay_within_one_edit() {
        let words = vec!["a"; MAX_SCRIPT_RANGES + 1].join(" ");
        let (block, lines) = paragraph(&format!("BT /F1 10 Tf 72 700 Td ({words}) Tj ET"));
        let ranges = Runs::of(&block, &lines).rise_ranges(None, Script::Super);
        assert_eq!(ranges.len(), 1, "one range, not one per word");
        assert_eq!(ranges.first().map(|r| r.range.clone()), Some(0..block.editor_text.trim_end().len()));
    }

    /// Plain text is drawn smaller, at its size times the size ratio, and moved by the script's
    /// share of its size: up for a superscript, down for a subscript.
    #[test]
    fn rise_ranges_raise_and_lower_plain_text_at_the_ratios() {
        let (block, lines) = paragraph("BT /F1 10 Tf 72 700 Td (x2) Tj ET");
        let runs = Runs::of(&block, &lines);
        let two = bytes_of(&block.editor_text, "2");
        let ratios = ScriptRatios::default();
        for script in [Script::Super, Script::Sub] {
            let ranges = runs.rise_ranges(Some(&two), script);
            assert_eq!(ranges.len(), 1, "{ranges:?}");
            assert_eq!(ranges[0].range, two);
            let (size, rise) = (ranges[0].size.unwrap(), ranges[0].rise.unwrap());
            assert!(size < 10.0, "smaller than the text around it: {ranges:?}");
            assert_eq!(Script::of_rise(rise), Some(script), "off the baseline the way the script goes: {ranges:?}");
            assert!((size - 10.0 * ratios.size).abs() < 1e-9 && (rise - 10.0 * ratios.rise(script)).abs() < 1e-9, "{script:?}: {ranges:?}");
        }
        let (up, down) = (runs.rise_ranges(Some(&two), Script::Super), runs.rise_ranges(Some(&two), Script::Sub));
        assert!(up[0].rise.unwrap() > 0.0 && down[0].rise.unwrap() < 0.0, "{up:?} {down:?}");
    }

    /// Text drawn at size 0 has text but nothing to raise from, and a range of spaces has no text.
    #[test]
    fn text_without_a_size_has_text_but_no_ranges() {
        let (block, lines) = paragraph("BT /F1 0 Tf 72 700 Td (x2 y) Tj ET");
        let runs = Runs::of(&block, &lines);
        assert!(runs.has_text(None));
        assert!(runs.rise_ranges(None, Script::Super).is_empty());
        let space = bytes_of(&block.editor_text, " ");
        assert!(!runs.has_text(Some(&space)));
    }

    /// Parts that are rows (a line break between them) or are apart by tabs or no-break spaces
    /// join into one range too, once there are more than one edit takes.
    #[test]
    fn rise_ranges_of_many_rows_stay_within_one_edit() {
        let rows = MAX_SCRIPT_RANGES + 1;
        let content = format!("BT /F1 10 Tf 72 700 Td 14 TL {} ET", (0..rows).map(|_| "(a) Tj T*").collect::<Vec<_>>().join(" "));
        let (block, lines) = paragraph(&content);
        assert!(block.editor_text.contains('\n'), "the rows are separate lines: {:?}", block.editor_text);
        let ranges = Runs::of(&block, &lines).rise_ranges(None, Script::Super);
        assert_eq!(ranges.len(), 1, "one range, not one per row");
        let spaced = Runs { text: "a\u{a0}b\tc", spans: &[(0..6, 0)], lines: &lines, ratios: ScriptRatios::default(), base_size: None };
        let parts = spaced.styled_parts(None, Script::Super, false);
        assert_eq!(parts.len(), 3);
        assert_eq!(spaced.merged(parts.clone(), false).len(), 3);
        assert_eq!(spaced.merged(parts, true).len(), 1);
    }

    #[test]
    fn other_ratios_set_the_size_and_distance() {
        let (block, lines) = paragraph("BT /F1 10 Tf 72 700 Td (x2) Tj ET");
        let two = bytes_of(&block.editor_text, "2");
        let ratios = ScriptRatios::new(0.5, 0.4, 0.25).unwrap();
        let runs = Runs::of(&block, &lines).with_ratios(ratios);
        for (script, rise) in [(Script::Super, 4.0), (Script::Sub, -2.5)] {
            let ranges = runs.rise_ranges(Some(&two), script);
            assert_eq!(ranges.len(), 1, "{ranges:?}");
            assert!((ranges[0].size.unwrap() - 5.0).abs() < 1e-9 && (ranges[0].rise.unwrap() - rise).abs() < 1e-9, "{script:?}: {ranges:?}");
        }
        let alone = |content: &str| {
            let (block, lines) = paragraph(content);
            let range = bytes_of(&block.editor_text, "2");
            Runs::of(&block, &lines).with_ratios(ratios).rise_ranges(Some(&range), Script::Super)[0].size.unwrap()
        };
        assert!((alone("BT /F1 6 Tf 4 Ts 72 700 Td (2) Tj ET") - 12.0).abs() < 1e-9, "its own size undone by 0.5");
        // A distance too small to read back as raised or lowered changes nothing; the other script still works.
        for (ratios, refused, kept) in [((0.6, 0.0, 0.2), Script::Super, Script::Sub), ((0.6, 0.3, 0.001), Script::Sub, Script::Super)] {
            let runs = Runs::of(&block, &lines).with_ratios(ScriptRatios::new(ratios.0, ratios.1, ratios.2).unwrap());
            assert!(runs.rise_ranges(Some(&two), refused).is_empty(), "{ratios:?}");
            assert_eq!(runs.rise_ranges(Some(&two), kept).len(), 1, "{ratios:?}");
        }
        // At a small enough size even the least share moves too little to read back as raised.
        let (tiny, tiny_lines) = paragraph("BT /F1 0.00005 Tf 72 700 Td (x2) Tj ET");
        let tiny_two = bytes_of(&tiny.editor_text, "2");
        let least = ScriptRatios::new(0.6, MIN_SCRIPT_SHIFT, MIN_SCRIPT_SHIFT).unwrap();
        let tiny_runs = Runs::of(&tiny, &tiny_lines).with_ratios(least);
        assert!(tiny_runs.rise_ranges(Some(&tiny_two), Script::Super).is_empty(), "a rise read as the baseline is not applied");
        assert!(tiny_runs.too_small(Some(&tiny_two), Script::Super), "and the text is said to be too small");
        assert!(!Runs::of(&block, &lines).with_ratios(least).too_small(Some(&two), Script::Super));
        // A size picked for the text decides, not the size it is drawn at now.
        assert!(!tiny_runs.with_base_size(Some(12.0)).too_small(Some(&tiny_two), Script::Super));
        let picked = tiny_runs.with_base_size(Some(12.0)).rise_ranges(Some(&tiny_two), Script::Super);
        assert!(picked.len() == 1 && (picked[0].size.unwrap() - 7.2).abs() < 1e-9, "{picked:?}");
        assert!(Runs::of(&block, &lines).with_ratios(least).with_base_size(Some(0.00005)).too_small(Some(&two), Script::Super));
        let big = Runs::of(&block, &lines).with_ratios(least).rise_ranges(Some(&two), Script::Super);
        assert!(big.len() == 1 && Script::of_rise(big[0].rise.unwrap()) == Some(Script::Super), "at a usual size it is: {big:?}");
        for bad in [(0.0, 0.3, 0.2), (1.5, 0.3, 0.2), (0.6, -0.1, 0.2), (0.6, 0.3, f64::NAN), (f64::INFINITY, 0.3, 0.2)] {
            assert_eq!(ScriptRatios::new(bad.0, bad.1, bad.2), None, "{bad:?}");
        }
        let defaults = ScriptRatios::default();
        assert_eq!(ScriptRatios::new(defaults.size, defaults.superscript_rise, defaults.subscript_drop), Some(defaults), "the defaults are valid");
    }

    /// A raised run goes back at the size of the nearest run on the baseline before it, else the
    /// one after it, else its own size undone by the ratio.
    #[test]
    fn a_raised_run_goes_back_at_the_size_around_it() {
        let back = |content: &str, part: &str| {
            let (block, lines) = paragraph(content);
            let range = bytes_of(&block.editor_text, part);
            let ranges = Runs::of(&block, &lines).rise_ranges(Some(&range), Script::Super);
            assert_eq!(ranges.len(), 1, "{ranges:?}");
            assert_eq!(ranges[0].rise, Some(0.0), "back on the baseline");
            ranges[0].size.unwrap()
        };
        let before = back("BT /F1 12 Tf 72 700 Td (a) Tj /F1 10 Tf (b) Tj /F1 6 Tf 4 Ts (2) Tj /F1 14 Tf 0 Ts (c) Tj ET", "2");
        assert!((before - 10.0).abs() < 1e-9, "the nearest before: {before}");
        let after = back("BT /F1 6 Tf 4 Ts 72 700 Td (2) Tj /F1 12 Tf 0 Ts (c) Tj /F1 14 Tf (d) Tj ET", "2");
        assert!((after - 12.0).abs() < 1e-9, "the nearest after: {after}");
        let alone = back("BT /F1 6 Tf 4 Ts 72 700 Td (2) Tj ET", "2");
        assert!((alone - 6.0 / ScriptRatios::default().size).abs() < 1e-9, "its own size undone by the size ratio: {alone}");
        assert!(alone > 6.0, "bigger than the raised run: {alone}");
    }
}
