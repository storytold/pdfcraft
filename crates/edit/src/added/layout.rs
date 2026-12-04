use super::types::{AddedImage, AddedText};
use super::{
    Content, Document, EditError, GlyphError, Level, ObjRef, Object, ParagraphBidiInfo, ShapedScript, shape_arabic, shape_hebrew, shape_thai,
};
use pdfcraft_fonts::{ShapedCluster, latin_has, shape_latin_run, win_ansi_encodable};

pub(super) fn nums(doc: &Document, o: Option<&Object>) -> Vec<f64> {
    o.map(|o| doc.resolve(o)).and_then(|a| a.as_array().map(|a| a.iter().filter_map(Object::as_f64).collect())).unwrap_or_default()
}

pub(super) fn norm(r: [f64; 4]) -> [f64; 4] {
    [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]
}

/// The advance of `s` in the item's standard font: its glyphs' widths and the character spacing
/// after each of them, as `Tc` moves the pen (ISO 32000-2 §9.3.2).
pub(super) fn latin_width(t: &AddedText, s: &str) -> f64 {
    t.family.width(s, t.size, t.bold, t.italic) + t.char_spacing * s.chars().count() as f64
}

/// The lines of a text item after wrapping to its box width.
pub fn lines(t: &AddedText) -> Vec<String> {
    wrapped(t).into_iter().map(|line| line.text).collect()
}

/// The painted line and its original text, including any unpainted wrap separators.
pub(super) struct WrappedLine {
    pub(super) text: String,
    pub(super) logical: String,
    pub(super) rtl: bool,
    pub(super) paragraph: usize,
}

#[cfg(test)]
thread_local! {
    /// How often [`wrapped`] laid a text out on this thread, for the test that keeps it out of per-line loops.
    pub(crate) static WRAP_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`lines`], each with whether its paragraph runs right to left (its first strong character
/// does) and which paragraph it is in.
pub(super) fn wrapped(t: &AddedText) -> Vec<WrappedLine> {
    #[cfg(test)]
    WRAP_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    let width = (t.rect[2] - t.rect[0]).max(t.size);
    let mut out = Vec::new();
    for (index, para) in t.text.split('\n').enumerate() {
        // Arabic or Hebrew: laid out with the bidirectional algorithm and shaped.
        let rtl_script = para.chars().any(|c| is_arabic(c) || is_hebrew(c));
        let thai = para.chars().any(is_thai);
        if thai
            && !rtl_script
            && let Ok(lines) = thai_lines(t, para, width, index)
        {
            out.extend(lines);
            continue;
        }
        let rtl = rtl_script && unicode_bidi::get_base_direction(para) == unicode_bidi::Direction::Rtl;
        // Arabic words are shaped one by one (joining stops at spaces), so a line's width is the
        // sum of its words' and shaping stays linear in the paragraph's length. The space is the
        // paragraph's; a space between Latin words is drawn in the item's font, a few hundredths
        // of an em apart.
        let shaped = rtl_script || thai || para.chars().any(is_cyrillic);
        let measure = |s: &str| if shaped { shaped_width(t, s, rtl) } else { latin_width(t, s) };
        wrap_paragraph(&mut out, para, width, rtl, index, measure);
    }
    out
}

/// Measure each word once and append it in place, even if the current line grows without bound.
fn wrap_paragraph(out: &mut Vec<WrappedLine>, para: &str, width: f64, rtl: bool, paragraph: usize, measure: impl Fn(&str) -> f64) {
    let space = measure(" ");
    let (mut line, mut line_w) = (String::new(), 0.0);
    let (mut start, mut word_start) = (0usize, 0usize);
    for word in para.split(' ') {
        let word_w = measure(word);
        let candidate_w = if line.is_empty() { word_w } else { line_w + space + word_w };
        if !line.is_empty() && candidate_w > width {
            out.push(WrappedLine {
                text: std::mem::take(&mut line),
                logical: para.get(start..word_start).unwrap_or_default().to_owned(),
                rtl,
                paragraph,
            });
            start = word_start;
            line_w = word_w;
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line_w = candidate_w;
        }
        line.push_str(word);
        // split(' ') gives character-boundary offsets; its final extra byte is unused.
        word_start = word_start.saturating_add(word.len()).saturating_add(1);
    }
    out.push(WrappedLine { text: line, logical: para.get(start..).unwrap_or_default().to_owned(), rtl, paragraph });
}

/// Thai wrapping: a row ends before a word that would overflow it, the words found by the
/// dictionary ([`crate::linebreak`]) inside runs without spaces and at the spaces between them. The
/// spaces where a row ends are dropped, as in the Latin wrapper. Only a word wider than the row is
/// broken inside, at shaped cluster boundaries, which never detach a tone or vowel mark from its
/// base.
fn thai_lines(t: &AddedText, para: &str, width: f64, paragraph: usize) -> Result<Vec<WrappedLine>, EditError> {
    let (pieces, _) = shaped_layout(t, para, false)?;
    let mut atoms = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Shaped(clusters) => atoms.extend(clusters.into_iter().map(|c| (c.text, c.advance * t.size + t.char_spacing))),
            Piece::Latin(s) => atoms.extend(s.chars().map(|c| {
                let text = c.to_string();
                let w = latin_width(t, &text);
                (text, w)
            })),
        }
    }
    Ok(wrap_words(thai_words(atoms), width, paragraph, para))
}

/// `words` (each a list of text and advance, with the spaces that follow it) laid into rows no
/// wider than `width`: a word that doesn't fit what is left of a row starts the next one, and only
/// a word wider than a whole row is split, between its clusters.
fn wrap_words(words: Vec<Vec<(String, f64)>>, width: f64, paragraph: usize, source: &str) -> Vec<WrappedLine> {
    let mut rows = ThaiRows { width, paragraph, lines: Vec::new(), line: String::new(), used: 0.0 };
    for word in words {
        rows.push_word(word);
    }
    rows.lines.push(WrappedLine { logical: rows.line.clone(), text: rows.line, rtl: false, paragraph });
    // Atoms omit bidi controls. Count their characters, including the spaces dropped at a wrap,
    // and recover each row's logical text up to the start of the next painted character.
    let mut next = source.char_indices().filter(|&(_, c)| !is_bidi_control(c)).skip(1);
    let mut start = 0;
    for row in &mut rows.lines {
        let end = next.nth(row.logical.chars().count().saturating_sub(1)).map_or(source.len(), |(offset, _)| offset);
        row.logical = source.get(start..end).unwrap_or_default().to_owned();
        start = end;
    }
    rows.lines
}

/// Rows of Thai text with the original whitespace attached to each painted fragment.
struct ThaiRows {
    width: f64,
    paragraph: usize,
    lines: Vec<WrappedLine>,
    line: String,
    used: f64,
}

impl ThaiRows {
    fn end_row(&mut self) {
        let logical = std::mem::take(&mut self.line);
        self.lines.push(WrappedLine { text: logical.trim_end().to_owned(), logical, rtl: false, paragraph: self.paragraph });
        self.used = 0.0;
    }

    fn push_word(&mut self, word: Vec<(String, f64)>) {
        // The word's own width: the spaces after it may hang past the row's end.
        let ink: f64 = word.iter().filter(|(s, _)| !s.trim().is_empty()).map(|(_, w)| w).sum();
        // A row holding only the spaces that open the paragraph has nothing to end yet.
        if !self.line.trim().is_empty() && self.used + ink > self.width {
            self.end_row();
        }
        // Too wide for what is left of the row, counting the spaces that open the paragraph.
        let too_wide = self.line.trim().is_empty() && self.used + ink > self.width;
        for (text, advance) in word {
            self.push_cluster(&text, advance, too_wide);
        }
    }

    fn push_cluster(&mut self, text: &str, advance: f64, split_word: bool) {
        let blank = text.trim().is_empty();
        if split_word && !self.line.trim().is_empty() && !blank && self.used + advance > self.width {
            self.end_row();
        }
        // A row after a wrap does not begin with the spaces where the last one ended.
        if self.line.is_empty()
            && blank
            && let Some(previous) = self.lines.last_mut()
        {
            previous.logical.push_str(text);
            return;
        }
        self.line.push_str(text);
        self.used += advance;
    }
}

/// The shaped clusters `atoms` (text and advance) grouped into words: a word starts after spaces,
/// or where [`crate::linebreak::breaks`] lets a row end inside a run without spaces, and keeps the
/// spaces that follow it. A break that falls inside a cluster is not one.
fn thai_words(atoms: Vec<(String, f64)>) -> Vec<Vec<(String, f64)>> {
    let text: String = atoms.iter().map(|(s, _)| s.as_str()).collect();
    let mut cuts = Vec::new();
    let mut run_start: Option<usize> = None;
    for (at, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        match (c.is_whitespace(), run_start) {
            (false, None) => {
                cuts.push(at);
                run_start = Some(at);
            }
            (true, Some(start)) => {
                let run = text.get(start..at).unwrap_or_default();
                cuts.extend(crate::linebreak::breaks(run).into_iter().map(|b| start.saturating_add(b)));
                run_start = None;
            }
            _ => {}
        }
    }
    // `cuts` is in order: each run's start, then the breaks inside it, then the next run's start.
    let mut words: Vec<Vec<(String, f64)>> = Vec::new();
    let mut cuts = cuts.into_iter().peekable();
    let mut offset = 0usize;
    for atom in atoms {
        while cuts.peek().is_some_and(|&c| c < offset) {
            cuts.next();
        }
        let starts_word = cuts.peek() == Some(&offset);
        offset = offset.saturating_add(atom.0.len());
        match words.last_mut() {
            Some(word) if !starts_word => word.push(atom),
            _ => words.push(vec![atom]),
        }
    }
    words
}

pub(super) use pdfcraft_fonts::shaped_text::{Piece, is_thai};

/// Cyrillic blocks and the numero sign commonly used alongside Cyrillic text.
pub(super) fn is_cyrillic(c: char) -> bool {
    matches!(u32::from(c), 0x0400..=0x052F | 0x1C80..=0x1C8F | 0x2116 | 0x2DE0..=0x2DFF | 0xA640..=0xA69F | 0x1E030..=0x1E08F)
}

/// Arabic letters, marks, digits and punctuation: an item with any of them is shaped with the
/// craft-fonts Arabic face.
pub(super) fn is_arabic(c: char) -> bool {
    matches!(u32::from(c), 0x0600..=0x06FF | 0x0750..=0x077F | 0x0870..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFC)
}

/// Hebrew letters, points, cantillation marks and punctuation (and the presentation forms): an
/// item with any of them is drawn with the craft-fonts Hebrew face.
pub(super) fn is_hebrew(c: char) -> bool {
    matches!(u32::from(c), 0x0591..=0x05F4 | 0xFB1D..=0xFB4F)
}

/// The first character the Add Text draft cannot draw with its standard or fallback face.
pub fn first_undrawable(t: &AddedText) -> Option<char> {
    first_undrawable_impl(t, false)
}

/// The writer separately handles the missing Arabic face for new and existing items (#403).
pub(super) fn first_undrawable_for_write(t: &AddedText) -> Option<char> {
    first_undrawable_impl(t, pdfcraft_fonts::document_arabic_font().is_none())
}

fn first_undrawable_impl(t: &AddedText, allow_arabic_fallback: bool) -> Option<char> {
    if t.font_resource.is_some() {
        return None;
    }
    if let Some(c) = t.text.chars().find(|&c| missing_script_glyph(c, allow_arabic_fallback)) {
        return Some(c);
    }
    if !uses_shaped_writer(t) {
        return t.text.split('\n').find_map(|s| first_unencoded(s, allow_arabic_fallback));
    }
    wrapped(t).into_iter().find_map(|line| first_unshapable(t, &line, allow_arabic_fallback))
}

fn first_unencoded(text: &str, allow_arabic_fallback: bool) -> Option<char> {
    text.chars().find(|&c| !(win_ansi_encodable(c) || allow_arabic_fallback && shaped_arabic(c)))
}

fn first_unshapable(t: &AddedText, line: &WrappedLine, allow_arabic_fallback: bool) -> Option<char> {
    match shaped_layout(t, &line.text, line.rtl) {
        Ok((pieces, _)) => pieces.iter().find_map(|p| match p {
            Piece::Latin(s) => first_unencoded(s, allow_arabic_fallback),
            Piece::Shaped(_) => None,
        }),
        Err(failure) => failure.undrawable_char(),
    }
}

/// Script-specific coverage checks that also identify an absent optional face before shaping.
fn missing_script_glyph(c: char, allow_arabic_fallback: bool) -> bool {
    if shaped_arabic(c) {
        !allow_arabic_fallback && !pdfcraft_fonts::arabic_has(c)
    } else if is_hebrew(c) {
        !pdfcraft_fonts::hebrew_has(c)
    } else if is_thai(c) {
        !pdfcraft_fonts::thai_has(c)
    } else {
        is_cyrillic(c) && !latin_has(c)
    }
}

/// Whether the draft has text that uses the shaped writer.
pub(super) fn uses_shaped_writer(t: &AddedText) -> bool {
    t.text.chars().any(|c| is_cyrillic(c) || is_thai(c))
        || (pdfcraft_fonts::document_arabic_font().is_some() && t.text.chars().any(is_arabic))
        || (pdfcraft_fonts::document_hebrew_font(false).is_some() && t.text.chars().any(is_hebrew))
}

/// An Arabic character the face shapes and draws (U+061C, a direction mark, is dropped).
pub(super) fn shaped_arabic(c: char) -> bool {
    is_arabic(c) && !is_bidi_control(c)
}

/// Direction marks, embeddings, overrides and isolates: they steer the order and are not drawn.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn mirrored(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        other => other,
    }
}

/// A line of a shaped-text item in drawing order (the Unicode bidirectional algorithm, UAX #9), and
/// its width at the item's size. `rtl` is its paragraph's direction.
pub(super) fn shaped_layout(t: &AddedText, line: &str, rtl: bool) -> Result<(Vec<Piece>, f64), ShapeFailure> {
    // unicode-bidi indexes the first level of a line, so an empty one would panic.
    if line.is_empty() {
        return Ok((Vec::new(), 0.0));
    }
    let base = if rtl { Level::rtl() } else { Level::ltr() };
    let info = ParagraphBidiInfo::new(line, Some(base));
    let (levels, runs) = info.visual_runs(0..line.len());
    let mut pieces = Vec::new();
    let arabic_available = pdfcraft_fonts::document_arabic_font().is_some();
    for run in runs {
        let run_rtl = levels.get(run.start).is_some_and(Level::is_rtl);
        // Runs lie on character boundaries; a missing slice is skipped, never a panic.
        let Some(text) = line.get(run) else { continue };
        for (script, s) in script_segments(text, run_rtl, arabic_available) {
            pieces.push(shape_segment(script, s, run_rtl)?);
        }
    }
    let width = pdfcraft_fonts::shaped_text::pieces_width(&pieces, t.size, t.char_spacing, |s, _| latin_width(t, s));
    Ok((pieces, width))
}

/// Consecutive characters using the same face, ordered as the bidi run is painted.
fn script_segments(text: &str, rtl: bool, arabic_available: bool) -> Vec<(Option<ShapedScript>, String)> {
    let mut segments: Vec<(Option<ShapedScript>, String)> = Vec::new();
    for c in text.chars().filter(|c| !is_bidi_control(*c)) {
        let previous = segments.last().and_then(|(face, _)| *face);
        let script = script_for(c, previous, rtl, arabic_available);
        match segments.last_mut() {
            Some((kind, s)) if *kind == script => s.push(c),
            _ => segments.push((script, c.to_string())),
        }
    }
    if rtl {
        segments.reverse();
    }
    segments
}

/// Combining marks stay with Cyrillic letters. Punctuation in RTL runs may use their script face.
fn script_for(c: char, previous: Option<ShapedScript>, rtl: bool, arabic_available: bool) -> Option<ShapedScript> {
    if is_thai(c) {
        Some(ShapedScript::Thai)
    } else if is_cyrillic(c) || (previous == Some(ShapedScript::Latin) && matches!(c, '\u{0300}'..='\u{036F}')) {
        Some(ShapedScript::Latin)
    } else if is_hebrew(c) {
        Some(ShapedScript::Hebrew)
    } else if arabic_available && is_arabic(c) {
        Some(ShapedScript::Arabic)
    } else {
        rtl_punctuation(c, previous, rtl)
    }
}

fn rtl_punctuation(c: char, previous: Option<ShapedScript>, rtl: bool) -> Option<ShapedScript> {
    if !rtl || c.is_alphanumeric() {
        return None;
    }
    if previous == Some(ShapedScript::Hebrew) && pdfcraft_fonts::hebrew_has(c) {
        Some(ShapedScript::Hebrew)
    } else if pdfcraft_fonts::arabic_has(c) {
        Some(ShapedScript::Arabic)
    } else {
        None
    }
}

/// Keep the failed run so draft validation can name the character that its face lacks.
pub(super) struct ShapeFailure {
    script: ShapedScript,
    error: GlyphError,
    text: String,
}

impl ShapeFailure {
    fn undrawable_char(&self) -> Option<char> {
        let has: fn(char) -> bool = match self.script {
            ShapedScript::Arabic => pdfcraft_fonts::arabic_has,
            ShapedScript::Hebrew => pdfcraft_fonts::hebrew_has,
            ShapedScript::Thai => pdfcraft_fonts::thai_has,
            ShapedScript::Latin => latin_has,
        };
        self.text.chars().find(|&c| !has(c)).or_else(|| self.text.chars().next())
    }
}

impl From<ShapeFailure> for EditError {
    fn from(failure: ShapeFailure) -> Self {
        script_error(failure.script, failure.error, &failure.text)
    }
}

/// Map failures from both shaping and outline loading to the same user-facing messages.
pub(super) fn script_error(script: ShapedScript, error: GlyphError, text: &str) -> EditError {
    match script {
        ShapedScript::Arabic => rtl_font_error(error, text, "Arabic", "an Arab"),
        ShapedScript::Hebrew => rtl_font_error(error, text, "Hebrew", "a Hebr"),
        ShapedScript::Thai => EditError::Invalid(pdfcraft_fonts::shaped_text::thai_message(error, text)),
        ShapedScript::Latin => EditError::Invalid(pdfcraft_fonts::shaped_text::latin_message(error, text)),
    }
}

fn shape_segment(script: Option<ShapedScript>, text: String, rtl: bool) -> Result<Piece, ShapeFailure> {
    let Some(script) = script else {
        return Ok(Piece::Latin(if rtl { text.chars().rev().map(mirrored).collect() } else { text }));
    };
    let shaped: Result<Vec<ShapedCluster>, GlyphError> = match script {
        ShapedScript::Arabic => shape_arabic(&text, rtl),
        ShapedScript::Hebrew => shape_hebrew(&text, rtl),
        ShapedScript::Thai => shape_thai(&text),
        ShapedScript::Latin => shape_latin_run(&text, rtl),
    };
    shaped.map(Piece::Shaped).map_err(|error| ShapeFailure { script, error, text })
}

/// The width of `s` in a shaped-text item; the item's font's estimate if it can't be shaped (drawing
/// then reports why).
pub(crate) fn shaped_width(t: &AddedText, s: &str, rtl: bool) -> f64 {
    shaped_layout(t, s, rtl).map(|(_, w)| w).unwrap_or_else(|_| latin_width(t, s))
}

/// Report an optional right-to-left face's error with its own name and build instructions.
fn rtl_font_error(e: GlyphError, text: &str, name: &str, face: &str) -> EditError {
    EditError::Invalid(match e {
        GlyphError::NoFont => format!(
            "{name} text needs PdfCraft's {name} font, which this build doesn't include \
             (to build it in, set CRAFT_FONTS_DIR to a craft-fonts checkout that has {face} face)"
        ),
        GlyphError::Missing => format!("the {name} font can't show \"{text}\""),
        GlyphError::TooComplex => format!("the {name} font's glyphs for \"{text}\" are too complex"),
    })
}

/// The box a text item occupies (height from its lines).
pub fn text_rect(t: &AddedText) -> [f64; 4] {
    let r = norm(t.rect);
    let h = lines(t).len().max(1) as f64 * t.size * 1.2;
    [r[0], r[3] - h, r[2], r[3]]
}

/// How far each paste onto a page already holding the copy is offset, down and to the right, so a
/// copy doesn't hide what it was copied from (points).
pub const PASTE_STEP: f64 = 18.0;

/// Where a pasted item of box `rect` goes on a page of `size` (display space): with its top-left
/// corner at `at`, else where it was, `steps` paste steps ([`PASTE_STEP`]) down and to the right.
/// It is kept on the page; one larger than the page keeps its left and top edges on it. A page
/// or point that isn't a number leaves the box where it was.
pub fn paste_rect(rect: [f64; 4], size: [f64; 2], steps: u32, at: Option<[f64; 2]>) -> [f64; 4] {
    let [x0, y0, x1, y1] = norm(rect);
    let (w, h) = (x1 - x0, y1 - y0);
    let (left, top) = match at {
        Some([x, y]) => (x, y),
        None => {
            let d = PASTE_STEP * f64::from(steps);
            (x0 + d, y1 - d)
        }
    };
    if !size.iter().chain(&[left, top, w, h]).all(|v| v.is_finite()) {
        return rect;
    }
    let left = left.min(size[0] - w).max(0.0);
    let top = top.max(h).min(size[1]);
    [left, top - h, left + w, top]
}

/// Most paste steps [`paste_place`] tries before giving up on finding a free place.
const MAX_PASTE_STEPS: u32 = 64;

/// Where Edit ▸ Paste puts `content` on a page of `size` already holding `items` (display space):
/// where it was, or as many paste steps down and to the right as it takes not to land exactly on
/// a copy of it (the original it was copied from, or an earlier paste).
pub fn paste_place<'a>(items: impl IntoIterator<Item = &'a Content>, content: &Content, size: [f64; 2]) -> [f64; 4] {
    let same = copy_key(content);
    let copies: Vec<[f64; 4]> = items.into_iter().filter(|i| copy_key(i) == same).map(Content::rect).collect();
    let taken = |rect: [f64; 4]| copies.iter().any(|c| c.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5));
    let mut rect = paste_rect(content.rect(), size, 0, None);
    for steps in 1..=MAX_PASTE_STEPS {
        if !taken(rect) {
            break;
        }
        rect = paste_rect(content.rect(), size, steps, None);
    }
    rect
}

/// What makes two items copies of each other for [`paste_place`]: all but the box, and for an
/// image all but the object holding its picture, which a paste into another document stores anew.
fn copy_key(c: &Content) -> Content {
    match c.with_rect([0.0; 4]) {
        Content::Image(img) => Content::Image(AddedImage { image: ObjRef::new(0, 0), ..img }),
        text => text,
    }
}

/// The widest explicit line before wrapping, measured with the PDF writing fonts.
pub fn text_width(t: &AddedText) -> f64 {
    t.text.split('\n').map(|line| shaped_width(t, line, unicode_bidi::get_base_direction(line) == unicode_bidi::Direction::Rtl)).fold(0.0, f64::max)
}

#[cfg(test)]
mod wrap_tests {
    use super::{AddedText, Piece, shaped_layout, thai_words, wrap_words};

    /// One atom per character, each `advance` wide: what shaping hands over, without a Thai face.
    fn atoms(text: &str, advance: f64) -> Vec<(String, f64)> {
        text.chars().map(|c| (c.to_string(), advance)).collect()
    }

    fn texts(words: &[Vec<(String, f64)>]) -> Vec<String> {
        words.iter().map(|w| w.iter().map(|(s, _)| s.as_str()).collect()).collect()
    }

    #[test]
    fn thai_atoms_group_into_dictionary_words_with_their_spaces() {
        assert_eq!(texts(&thai_words(atoms("น้ำประปาสะอาด", 1.0))), ["น้ำ", "ประปา", "สะอาด"]);
        assert_eq!(texts(&thai_words(atoms("สวัสดี ครับ", 1.0))), ["สวัสดี ", "ครับ"]);
        // A break the dictionary finds inside one shaped cluster is not a place to end a row.
        assert_eq!(texts(&thai_words(vec![("น้ำประปา".into(), 8.0)])), ["น้ำประปา"]);
        assert!(thai_words(Vec::new()).is_empty());
    }

    #[test]
    fn words_wrap_whole_and_only_an_overlong_word_is_split() {
        let visual = |words, width, source| wrap_words(words, width, 0, source).into_iter().map(|line| line.text).collect::<Vec<_>>();
        let words = || vec![vec![("ab".into(), 2.0), (" ".into(), 1.0)], vec![("cd".into(), 2.0)]];
        assert_eq!(visual(words(), 10.0, "ab cd"), ["ab cd"]);
        // The space that ends a row hangs past it, and the next row doesn't begin with it.
        assert_eq!(visual(words(), 3.0, "ab cd"), ["ab", "cd"]);
        let rows = wrap_words(words(), 3.0, 0, "ab cd");
        assert_eq!(rows.iter().map(|line| line.logical.as_str()).collect::<String>(), "ab cd");
        let long = vec![vec![("a".into(), 2.0), ("b".into(), 2.0), ("c".into(), 2.0)]];
        assert_eq!(visual(long, 3.0, "abc"), ["a", "b", "c"]);
        // Spaces that open a paragraph stay, and a word too wide for the rest of their row is split.
        let opening = vec![vec![(" ".into(), 1.0)], vec![("a".into(), 2.0), ("b".into(), 2.0)]];
        assert_eq!(visual(opening, 3.0, " ab"), [" a", "b"]);
        assert_eq!(visual(Vec::new(), 3.0, ""), [""]);
    }

    #[test]
    fn review_thai_rows_preserve_bidi_controls_in_their_source_spans() {
        let source = "\u{200E}ก\u{061C}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E} \u{2066}Б\u{2067}\u{2068}\u{2069}";
        let first = "\u{200E}ก\u{061C}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E} \u{2066}";
        let second = "Б\u{2067}\u{2068}\u{2069}";
        let words = || vec![atoms("ก ", 1.0), atoms("Б", 1.0)];
        let wide = wrap_words(words(), 10.0, 0, source);
        assert_eq!((&*wide[0].text, &*wide[0].logical), ("ก Б", source));
        let narrow = wrap_words(words(), 2.0, 0, source);
        let rows: Vec<_> = narrow.iter().map(|row| (row.text.as_str(), row.logical.as_str())).collect();
        assert_eq!(rows, [("ก", first), ("Б", second)]);
    }

    #[test]
    fn review_inter_clusters_follow_the_resolved_cyrillic_run_direction() {
        let t = AddedText::default();
        for (text, expected) in [("АБВ", "АБВ"), ("А\u{202E}БВ\u{202C}", "АВБ"), ("А\u{202E}Ви\u{0306}\u{202C}", "Аи\u{0306}В")] {
            let (pieces, _) = shaped_layout(&t, text, false).map_err(super::EditError::from).unwrap();
            let painted: String = pieces
                .iter()
                .flat_map(|piece| match piece {
                    Piece::Shaped(clusters) => clusters.iter().map(|cluster| cluster.text.as_str()),
                    Piece::Latin(_) => panic!("the Cyrillic glyphs must be shaped in Inter"),
                })
                .collect();
            assert_eq!(painted, expected, "visual glyph order for {text:?}");
        }
    }
}
