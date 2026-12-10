use super::draw::laid_lines;
use super::types::{AddedImage, AddedText};
use super::{
    Content, Document, EditError, GlyphError, Level, ObjRef, Object, ParagraphBidiInfo, ShapedScript, shape_arabic, shape_hebrew, shape_thai,
};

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

/// The lines of a text item after wrapping to its box width, as drawn: the spaces where a line
/// wraps hang past its end (they stay in [`wrapped`], whose lines join back into the text).
pub fn lines(t: &AddedText) -> Vec<String> {
    let all = wrapped(t);
    let paragraphs: Vec<usize> = all.iter().map(|(.., p)| *p).collect();
    all.into_iter()
        .enumerate()
        .map(
            |(i, (line, _, p))| {
                if paragraphs.get(i + 1) == Some(&p) { line.trim_end_matches(pdfcraft_fonts::appearance_text::soft_space).to_owned() } else { line }
            },
        )
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How often [`wrapped`] laid a text out on this thread, for the test that keeps it out of per-line loops.
    pub(crate) static WRAP_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`lines`], each with whether its paragraph runs right to left (its first strong character
/// does) and which paragraph it is in.
pub(super) fn wrapped(t: &AddedText) -> Vec<(String, bool, usize)> {
    #[cfg(test)]
    WRAP_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    let rect = norm(t.rect);
    let width = (rect[2] - rect[0]).max(t.size);
    let mut out = Vec::new();
    let han = pdfcraft_fonts::han_script(&t.text);
    for (index, para) in t.text.split('\n').enumerate() {
        // Arabic or Hebrew: laid out with the bidirectional algorithm and shaped.
        let rtl_script = para.chars().any(|c| is_arabic(c) || is_hebrew(c));
        let thai = para.chars().any(is_thai);
        let controls = para.chars().any(pdfcraft_fonts::embedding::default_ignorable) || para.chars().any(|c| other_script(c, han).is_some());
        if thai
            && !rtl_script
            && !controls
            && let Ok(lines) = thai_lines(t, para, width)
        {
            out.extend(lines.into_iter().map(|line| (line, false, index)));
            continue;
        }
        let rtl = rtl_script && unicode_bidi::get_base_direction(para) == unicode_bidi::Direction::Rtl;
        // Keep logical characters intact while finding line breaks. Measure each candidate with
        // the same shaper used to draw it: Arabic joining forms can change at the new line end.
        // Overwide words break only at grapheme boundaries, keeping vowel marks with their base.
        let bidi = ParagraphBidiInfo::new(para, Some(if rtl { Level::rtl() } else { Level::ltr() }));
        let measure = |range: std::ops::Range<usize>| {
            let logical = para.get(range.clone()).unwrap_or_default();
            let width_of = |display: &str| {
                if rtl_script || thai || controls {
                    pdfcraft_fonts::appearance_text::line_bidi(&bidi, range.clone(), display)
                        .ok()
                        .and_then(|info| shaped_layout_bidi(t, display, &info).ok())
                        .map(|(_, width)| width)
                        .unwrap_or_else(|| latin_width(t, display))
                } else {
                    latin_width(t, display)
                }
            };
            let display = pdfcraft_fonts::appearance_text::fit_display_line(logical, range.end < para.len(), width, width_of);
            width_of(&display)
        };
        out.extend(
            pdfcraft_fonts::appearance_text::wrap_ranges(para, width, measure)
                .into_iter()
                .map(|range| (para.get(range).unwrap_or_default().to_owned(), rtl, index)),
        );
    }
    out
}

/// Thai wrapping: a row ends before a word that would overflow it, the words found by the
/// dictionary ([`crate::linebreak`]) inside runs without spaces and at the spaces between them. The
/// spaces where a row ends are dropped, as in the Latin wrapper. Only a word wider than the row is
/// broken inside, at shaped cluster boundaries, which never detach a tone or vowel mark from its
/// base.
fn thai_lines(t: &AddedText, para: &str, width: f64) -> Result<Vec<String>, EditError> {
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
    Ok(wrap_words(thai_words(atoms), width))
}

/// `words` (each a list of text and advance, with the spaces that follow it) laid into rows no
/// wider than `width`: a word that doesn't fit what is left of a row starts the next one, and only
/// a word wider than a whole row is split, between its clusters.
fn wrap_words(words: Vec<Vec<(String, f64)>>, width: f64) -> Vec<String> {
    let blank = |s: &str| s.chars().all(char::is_whitespace);
    let mut lines: Vec<String> = Vec::new();
    let (mut line, mut used) = (String::new(), 0.0);
    let end_row = |lines: &mut Vec<String>, line: &mut String| {
        let done = std::mem::take(line);
        lines.push(done.trim_end().to_string());
    };
    for word in words {
        // The word's own width: the spaces after it may hang past the row's end.
        let ink: f64 = word.iter().filter(|(s, _)| !blank(s)).map(|(_, w)| w).sum();
        // A row holding only the spaces that open the paragraph has nothing to end yet.
        if !blank(&line) && used + ink > width {
            end_row(&mut lines, &mut line);
            used = 0.0;
        }
        // Too wide for what is left of the row, counting the spaces that open the paragraph.
        let too_wide = blank(&line) && used + ink > width;
        for (text, advance) in word {
            if too_wide && !blank(&line) && !blank(&text) && used + advance > width {
                end_row(&mut lines, &mut line);
                used = 0.0;
            }
            // A row after a wrap does not begin with the spaces where the last one ended.
            if line.is_empty() && !lines.is_empty() && blank(&text) {
                continue;
            }
            line.push_str(&text);
            used += advance;
        }
    }
    lines.push(line);
    lines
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

/// A character drawn with a bundled face of another script than Arabic, Hebrew and Thai:
/// Devanagari (the craft-fonts `Deva` face), Han and kana (the Japanese face, or the Simplified Chinese
/// one for Chinese text: `han`, [`pdfcraft_fonts::han_script`] of the item's whole text, worked out
/// once per item) and Hangul (the `Kore` face). Characters WinAnsiEncoding has stay in the item's
/// own font; Greek, Cyrillic and Latin letters outside it stay a `Piece::Latin`, which the drawing
/// shows with the bundled Inter face, embedded (as for text with no other script).
pub(super) fn other_script(c: char, han: ShapedScript) -> Option<ShapedScript> {
    if pdfcraft_fonts::win_ansi_encodable(c) {
        return None;
    }
    Some(match u32::from(c) {
        0x0900..=0x097F | 0xA8E0..=0xA8FF => ShapedScript::Devanagari,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7AF => ShapedScript::Korean,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => ShapedScript::Japanese,
        0x3000..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFF65 => han,
        _ => return None,
    })
}

/// The refusal for text in `kind` that its face can't draw, or that has no face in this build.
pub(super) fn script_error(kind: ShapedScript, e: GlyphError, text: &str) -> EditError {
    let name = kind.name();
    EditError::Invalid(match e {
        GlyphError::NoFont => format!(
            "{name} text needs PdfCraft's {name} font, which this build doesn't include (to build it in, set CRAFT_FONTS_DIR to a craft-fonts checkout that has one)"
        ),
        GlyphError::Missing => format!("the {name} font can't show \"{text}\""),
        GlyphError::TooComplex => format!("the {name} font's glyphs for \"{text}\" are too complex"),
    })
}

/// Whether `c` is drawn by neither the standard font (WinAnsi) nor the bundled Inter face:
/// the character the Add-text path can't show. `\n` splits lines; other control characters
/// (a lone `\r`, `\t`'s non-tab siblings) are drawn as `?` and don't count as face coverage.
fn undrawable_char(c: char) -> bool {
    if !pdfcraft_fonts::win_ansi_encodable(c) && (0..=0x1f).contains(&u32::from(c)) && c != '\n' {
        return true;
    }
    !pdfcraft_fonts::win_ansi_encodable(c)
        && !pdfcraft_fonts::document_latin_fonts(false).into_iter().next().is_some_and(|f| pdfcraft_fonts::embedding::covers(f.bytes, &c.to_string()))
}

/// The first character of `t` that would be drawn as `?`: outside WinAnsiEncoding and not drawn
/// with the bundled Inter face (Greek, Cyrillic), or not drawn with the craft-fonts Arabic (#125)
/// or Hebrew (#128) face, or Arabic or Hebrew that the face can't draw (or that has no face to
/// draw it). Page-content tools refuse such text; the Add-text editor keeps it open.
pub fn first_undrawable(t: &AddedText) -> Option<char> {
    if t.font_resource.is_some() {
        return None;
    }
    let han = pdfcraft_fonts::han_script(&t.text);
    if t.text.chars().any(is_thai) {
        if let Some(c) = t.text.chars().find(|c| is_thai(*c) && !pdfcraft_fonts::thai_has(*c)) {
            return Some(c);
        }
        let rest = AddedText { text: t.text.chars().filter(|c| !is_thai(*c)).collect(), ..t.clone() };
        return first_undrawable(&rest);
    }
    // Arabic, Hebrew or another shaped script that nothing can draw: there's no face, or the
    // face lacks it.
    if let Some(c) = t.text.chars().find(|c| {
        (shaped_arabic(*c) && !pdfcraft_fonts::arabic_has(*c))
            || (is_hebrew(*c) && !pdfcraft_fonts::hebrew_has(*c))
            || other_script(*c, han).is_some_and(|kind| !pdfcraft_fonts::script_has(kind, *c))
    }) {
        return Some(c);
    }
    if !shaped_by_a_face(t) {
        // Drawn line by line in the item's standard font or the bundled Inter face (`\n` splits
        // lines). Without the face that is also how `draw` redraws an existing item, so it's
        // checked that way.
        return t.text.split('\n').find_map(|line| line.chars().find(|c| undrawable_char(*c)));
    }
    // What `shaped_layout` leaves to the standard font or the bundled Inter face, exactly as
    // `draw_shaped` splits it.
    wrapped(t).into_iter().find_map(|(line, rtl, _)| {
        let (pieces, _) = shaped_layout(t, &line, rtl).ok()?;
        pieces.iter().find_map(|p| match p {
            Piece::Latin(s) => s.chars().find(|c| undrawable_char(*c)),
            Piece::Shaped(_) => None,
        })
    })
}

/// Whether `t` needs the shaped writer: Arabic/Hebrew with a face, another shaped script
/// ([`other_script`]), or invisible controls whose logical text is retained while their ink is
/// omitted.
pub(super) fn shaped_by_a_face(t: &AddedText) -> bool {
    let han = pdfcraft_fonts::han_script(&t.text);
    t.text.chars().any(|c| other_script(c, han).is_some())
        || (pdfcraft_fonts::document_arabic_font().is_some() && t.text.chars().any(is_arabic))
        || (pdfcraft_fonts::document_hebrew_font(false).is_some() && t.text.chars().any(is_hebrew))
        || (t.text.chars().any(pdfcraft_fonts::embedding::default_ignorable) && pdfcraft_fonts::appearance_text::can_shape(&t.text))
}

/// An Arabic character the face shapes and draws (U+061C, a direction mark, is dropped).
pub(super) fn shaped_arabic(c: char) -> bool {
    is_arabic(c) && !is_bidi_control(c)
}

/// Direction marks, embeddings, overrides and isolates: they steer the order and are not drawn.
pub(super) fn is_bidi_control(c: char) -> bool {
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
pub(super) fn shaped_layout(t: &AddedText, line: &str, rtl: bool) -> Result<(Vec<Piece>, f64), EditError> {
    // unicode-bidi indexes the first level of a line, so an empty one would panic.
    if line.is_empty() {
        return Ok((Vec::new(), 0.0));
    }
    let base = if rtl { Level::rtl() } else { Level::ltr() };
    let info = ParagraphBidiInfo::new(line, Some(base));
    shaped_layout_bidi(t, line, &info)
}

pub(super) fn shaped_layout_bidi(t: &AddedText, line: &str, info: &ParagraphBidiInfo<'_>) -> Result<(Vec<Piece>, f64), EditError> {
    if line.is_empty() {
        return Ok((Vec::new(), 0.0));
    }
    let (levels, runs) = info.visual_runs(0..line.len());
    let han = pdfcraft_fonts::han_script(&t.text);
    let mut pieces = Vec::new();
    for run in runs {
        let run_rtl = levels.get(run.start).is_some_and(Level::is_rtl);
        // Runs lie on character boundaries; a missing slice is skipped, never a panic.
        let Some(text) = line.get(run) else { continue };
        // Arabic and Hebrew letters take their face; so do spaces and punctuation between them
        // (Hebrew's when they follow Hebrew), which the shaper then mirrors. Latin text (and what
        // the faces lack) keeps the item's font.
        let mut segments: Vec<(Option<ShapedScript>, String)> = Vec::new();
        let first_script = text.chars().find_map(|c| {
            if is_arabic(c) {
                Some(ShapedScript::Arabic)
            } else if is_hebrew(c) {
                Some(ShapedScript::Hebrew)
            } else if is_thai(c) {
                Some(ShapedScript::Thai)
            } else {
                None
            }
        });
        for c in text.chars().filter(|c| !is_bidi_control(*c)) {
            let previous = segments.last().and_then(|(kind, _)| *kind);
            if pdfcraft_fonts::embedding::default_ignorable(c) {
                let Some(kind) = previous.or(first_script) else { continue };
                match segments.last_mut() {
                    Some((script, s)) if *script == Some(kind) => s.push(c),
                    _ => segments.push((Some(kind), c.to_string())),
                }
                continue;
            }
            let after_hebrew = segments.last().is_some_and(|(kind, _)| *kind == Some(ShapedScript::Hebrew));
            let script = if is_thai(c) {
                Some(ShapedScript::Thai)
            } else if is_hebrew(c) || (run_rtl && after_hebrew && !c.is_alphanumeric() && pdfcraft_fonts::hebrew_has(c)) {
                Some(ShapedScript::Hebrew)
            } else if is_arabic(c) || (run_rtl && !c.is_alphanumeric() && pdfcraft_fonts::arabic_has(c)) {
                Some(ShapedScript::Arabic)
            } else {
                other_script(c, han)
            };
            match segments.last_mut() {
                Some((kind, s)) if *kind == script => s.push(c),
                _ => segments.push((script, c.to_string())),
            }
        }
        if run_rtl {
            segments.reverse();
        }
        for (script, s) in segments {
            pieces.push(if let Some(script) = script {
                let shaped = match script {
                    ShapedScript::Arabic => shape_arabic(&s, run_rtl).map_err(|e| arabic_error(e, &s))?,
                    // Added text segments never choose the bold instance (their weight is the box's).
                    ShapedScript::ArabicBold => pdfcraft_fonts::shape_arabic_bold(&s, run_rtl).map_err(|e| arabic_error(e, &s))?,
                    ShapedScript::Hebrew => shape_hebrew(&s, run_rtl).map_err(|e| hebrew_error(e, &s))?,
                    ShapedScript::Thai => shape_thai(&s).map_err(|e| thai_error(e, &s))?,
                    // Not a script this layout splits out; shaped as such all the same.
                    ShapedScript::Latin => {
                        pdfcraft_fonts::shape_latin(&s).map_err(|e| EditError::Invalid(pdfcraft_fonts::shaped_text::latin_message(e, &s)))?
                    }
                    other => pdfcraft_fonts::shape(&s, run_rtl, other).map_err(|e| script_error(other, e, &s))?,
                };
                Piece::Shaped(shaped)
            } else if run_rtl {
                Piece::Latin(s.chars().rev().map(mirrored).collect())
            } else {
                Piece::Latin(s)
            });
        }
    }
    let width = pdfcraft_fonts::shaped_text::pieces_width(&pieces, t.size, t.char_spacing, |s, _| latin_width(t, s));
    Ok((pieces, width))
}

/// The width of `s` in a shaped-text item; the item's font's estimate if it can't be shaped (drawing
/// then reports why).
pub(crate) fn shaped_width(t: &AddedText, s: &str, rtl: bool) -> f64 {
    shaped_layout(t, s, rtl).map(|(_, w)| w).unwrap_or_else(|_| latin_width(t, s))
}

pub(super) fn arabic_error(e: GlyphError, text: &str) -> EditError {
    EditError::Invalid(match e {
        GlyphError::NoFont => "Arabic text needs PdfCraft's Arabic font, which this build doesn't include \
                               (to build it in, set CRAFT_FONTS_DIR to a craft-fonts checkout that has an Arab face)"
            .into(),
        GlyphError::Missing => format!("the Arabic font can't show \"{text}\""),
        GlyphError::TooComplex => format!("the Arabic font's glyphs for \"{text}\" are too complex"),
    })
}

pub(super) fn hebrew_error(e: GlyphError, text: &str) -> EditError {
    EditError::Invalid(match e {
        GlyphError::NoFont => "Hebrew text needs PdfCraft's Hebrew font, which this build doesn't include \
                               (to build it in, set CRAFT_FONTS_DIR to a craft-fonts checkout that has a Hebr face)"
            .into(),
        GlyphError::Missing => format!("the Hebrew font can't show \"{text}\""),
        GlyphError::TooComplex => format!("the Hebrew font's glyphs for \"{text}\" are too complex"),
    })
}

pub(super) fn thai_error(e: GlyphError, text: &str) -> EditError {
    EditError::Invalid(pdfcraft_fonts::shaped_text::thai_message(e, text))
}

/// The box a text item occupies (height from its lines). Text the shaped writer draws (Arabic
/// or Hebrew with a face, invisible controls, and all Thai, as [`draw`] routes it) takes the
/// heights of the rows that writer lays out, which grow for stacked and positioned marks.
pub fn text_rect(t: &AddedText) -> [f64; 4] {
    let r = norm(t.rect);
    let h = if shaped_by_a_face(t) || t.text.chars().any(is_thai) {
        laid_lines(t)
            .map(|laid| {
                laid.iter()
                    .map(|(_, _, _, pieces, _)| {
                        let extents = line_extents(pieces, |cluster| pdfcraft_fonts::appearance_text::cluster_ink_bounds(cluster).ok());
                        (extents[0] + extents[1]) * t.size
                    })
                    .sum()
            })
            .unwrap_or_else(|_| wrapped(t).len().max(1) as f64 * t.size * 1.2)
    } else {
        wrapped(t).len().max(1) as f64 * t.size * 1.2
    };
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

/// Baseline distances in em units. Preserve the historical Latin box while allowing high and
/// low positioned marks to add room. Drawing supplies its already validated outline cache;
/// measuring supplies the shared cached glyph metrics.
pub(super) fn line_extents(pieces: &[Piece], bounds: impl Fn(&pdfcraft_fonts::ShapedCluster) -> Option<[f64; 4]>) -> [f64; 2] {
    let mut extents = [0.95f64, 0.25f64];
    for cluster in pieces.iter().flat_map(|piece| match piece {
        Piece::Shaped(cs) => cs.as_slice(),
        _ => &[],
    }) {
        if let Some(bounds) = bounds(cluster) {
            extents[0] = extents[0].max(bounds[3] + 0.05);
            extents[1] = extents[1].max(-bounds[1] + 0.05);
        }
    }
    extents
}

/// The widest explicit line before wrapping, measured with the PDF writing fonts.
pub fn text_width(t: &AddedText) -> f64 {
    t.text.split('\n').map(|line| shaped_width(t, line, unicode_bidi::get_base_direction(line) == unicode_bidi::Direction::Rtl)).fold(0.0, f64::max)
}

#[cfg(test)]
mod thai_wrap_tests {
    use super::{thai_words, wrap_words};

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
        let words = || vec![vec![("ab".into(), 2.0), (" ".into(), 1.0)], vec![("cd".into(), 2.0)]];
        assert_eq!(wrap_words(words(), 10.0), ["ab cd"]);
        // The space that ends a row hangs past it, and the next row doesn't begin with it.
        assert_eq!(wrap_words(words(), 3.0), ["ab", "cd"]);
        let long = vec![vec![("a".into(), 2.0), ("b".into(), 2.0), ("c".into(), 2.0)]];
        assert_eq!(wrap_words(long, 3.0), ["a", "b", "c"]);
        // Spaces that open a paragraph stay, and a word too wide for the rest of their row is split.
        let opening = vec![vec![(" ".into(), 1.0)], vec![("a".into(), 2.0), ("b".into(), 2.0)]];
        assert_eq!(wrap_words(opening, 3.0), [" a", "b"]);
        assert_eq!(wrap_words(Vec::new(), 3.0), [""]);
    }
}
