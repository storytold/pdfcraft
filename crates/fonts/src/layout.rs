//! A line of new text as a drawing path shows it: the pieces to paint, their advance, and the
//! first character that would come out as `?`.
//!
//! A path that draws text (a text box, a header, a footer, a watermark) must answer three
//! questions about the same line: how wide it is, whether it can be drawn at all, and what to
//! paint. Answering them in separate places is how a gate comes to accept text that the painter
//! writes as `?`. [`layout_line`] and [`relayout_line`] answer all three from one set of pieces,
//! and [`undrawable_of`] is the gate read off those pieces.
//!
//! What this does not certify: a shaped glyph's outline can still fail later, when the appearance
//! builds its Type 3 fonts. A caller that needs that guarantee must prepare the fonts before it
//! reports success (the marks path already does, in `MarkText::new`).

use crate::GlyphError;
use crate::shaped_text::{Piece, fallback_pieces, pieces_width};

/// The fallback faces a drawing path's appearance can use beside the standard font.
///
/// These are the capabilities the code has today: the craft-fonts Thai face, and the bundled
/// Inter face for the Latin, Greek and Cyrillic characters the standard fonts lack. A path that
/// can use neither still lays out plain text, and [`Line::undrawable`] reports what the standard
/// font cannot encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutConfig {
    /// The craft-fonts Thai face, as text boxes and marks have always drawn Thai.
    pub thai: bool,
    /// The bundled Inter face, as Add text draws the Latin, Greek and Cyrillic characters the
    /// standard fonts lack. Add text does not go through this module yet.
    pub latin: bool,
}

impl LayoutConfig {
    /// A text box, Fill & Sign text, a header, footer or watermark: Thai, and the rest in the
    /// standard font.
    pub const TEXT_BOX: Self = Self { thai: true, latin: false };
    /// Add text: Thai and the bundled Inter face's scripts.
    pub const ADD_TEXT: Self = Self { thai: true, latin: true };
}

/// A character that would be painted as `?`, and why the run it belongs to could not be shaped.
#[derive(Clone, Debug, PartialEq)]
pub struct Undrawable {
    /// The first character the appearance would write as `?`.
    pub c: char,
    /// Why the face could not draw its run: no face in this build, or no glyph for a character.
    /// [`GlyphError::Missing`] also covers a character the standard font cannot encode, where no
    /// shaping was attempted. The failing run need not be the run [`Undrawable::c`] sits in.
    pub why: GlyphError,
}

/// One line as a call site will draw it: a plan holding the pieces in drawing order, the width
/// those pieces take, and the first character that would come out as `?`.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// The line in drawing order: shaped runs, and the text left to the standard font.
    pub pieces: Vec<Piece>,
    /// The line's width at the size it was laid out for, in points.
    pub advance: f64,
    /// The first character that would be painted as `?`, if any.
    pub undrawable: Option<Undrawable>,
}

impl Line {
    /// The source text the pieces stand for, in typing order.
    ///
    /// This reconstructs what was laid out; it does not read a saved PDF back, and it therefore
    /// says nothing about an encoder's `/ToUnicode` map or about extraction.
    pub fn drawn_text(&self) -> String {
        self.pieces
            .iter()
            .map(|p| match p {
                Piece::Latin(s) => s.clone(),
                Piece::Shaped(clusters) => clusters.iter().map(|c| c.text.as_str()).collect(),
            })
            .collect()
    }
}

/// The first character `pieces` would draw as `?`: one left in a run for the standard font that
/// WinAnsiEncoding cannot encode. A shaped run draws what it was shaped from.
///
/// This is the gate for the pieces a painter will use, so the two agree on the same pieces. It
/// does not check that each shaped glyph's outline can be built; see the module docs.
pub fn undrawable_of(pieces: &[Piece]) -> Option<char> {
    pieces.iter().find_map(|p| match p {
        Piece::Latin(s) => s.chars().find(|c| !crate::win_ansi_encodable(*c)),
        Piece::Shaped(_) => None,
    })
}

/// Whether `cfg`'s faces were asked to draw anything in `text`: the same test
/// [`crate::shaped_text::fallback_pieces`] uses to decide whether to split runs at all.
fn needs_a_face(text: &str, cfg: LayoutConfig) -> bool {
    text.chars().any(|c| (cfg.thai && crate::shaped_text::is_thai(c)) || (cfg.latin && crate::shaped_text::latin_fallback(c)))
}

/// Lay `text` out for a path whose appearance has `cfg`'s faces, at `size` points, measuring the
/// text left to the standard font with `standard`.
///
/// Fails when a run needs a face this build does not have, or a character the face lacks, so the
/// caller can refuse the text rather than save it as `?`. A run the standard font cannot encode
/// does not fail here; it is reported by [`Line::undrawable`], because a path may choose to draw
/// what it can and mark the rest. `text` may hold one line; a path that wraps a paragraph splits
/// it first and lays each line out. Empty text is one empty standard-font piece, which is the
/// piece the painters already write for an empty line.
pub fn layout_line(text: &str, size: f64, cfg: LayoutConfig, standard: impl Fn(&str, f64) -> f64) -> Result<Line, Undrawable> {
    let pieces = if needs_a_face(text, cfg) {
        fallback_pieces(text, cfg.thai, cfg.latin).map_err(|why| Undrawable {
            // The character the caller names: the first one the standard font cannot encode, which
            // is the same character the old gate reported for a line whose shaping failed.
            c: text.chars().find(|c| !crate::win_ansi_encodable(*c)).unwrap_or('\u{FFFD}'),
            why,
        })?
    } else {
        // Nothing in the line asks for a fallback face, so there is no run to split: this is the
        // line as the standard font draws it.
        vec![Piece::Latin(text.to_string())]
    };
    let undrawable = undrawable_of(&pieces).map(|c| Undrawable { c, why: GlyphError::Missing });
    Ok(Line { advance: pieces_width(&pieces, size, 0.0, standard), undrawable, pieces })
}

/// [`layout_line`] for text that is being redrawn rather than typed, and for the new marks that
/// share their painting path: when the runs cannot be shaped, the **whole line** is left to the
/// standard font, so the rest of the document still draws, and [`Line::undrawable`] says what came
/// out as `?`. A new annotation refuses instead.
pub fn relayout_line(text: &str, size: f64, cfg: LayoutConfig, standard: impl Fn(&str, f64) -> f64) -> Line {
    match layout_line(text, size, cfg, &standard) {
        Ok(line) => line,
        Err(undrawable) => Line { pieces: vec![Piece::Latin(text.to_string())], advance: standard(text, size), undrawable: Some(undrawable) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helvetica(text: &str, size: f64) -> f64 {
        crate::Std14::Helvetica.text_width(text, size)
    }

    #[test]
    fn a_western_line_is_one_standard_font_piece() {
        let line = layout_line("Café — 5€", 12.0, LayoutConfig::TEXT_BOX, helvetica).expect("WinAnsi draws this");
        assert_eq!(line.pieces, vec![Piece::Latin("Café — 5€".into())]);
        assert_eq!(line.advance, helvetica("Café — 5€", 12.0));
        assert_eq!(line.undrawable, None);
    }

    #[test]
    fn the_advance_is_the_width_of_the_pieces() {
        for text in ["Hello", "สวัสดี 123", "日本語", "مرحبا", "שלום"] {
            let Ok(line) = layout_line(text, 11.0, LayoutConfig::TEXT_BOX, helvetica) else { continue };
            assert_eq!(line.advance, pieces_width(&line.pieces, 11.0, 0.0, helvetica), "{text:?}");
        }
    }

    #[test]
    fn each_script_lands_in_the_pieces_it_should() {
        // A script no face here draws stays in the standard font's run and is reported, not lost.
        for text in ["日本語", "مرحبا", "שלום"] {
            let line = layout_line(text, 11.0, LayoutConfig::TEXT_BOX, helvetica).expect("no face is needed");
            assert_eq!(line.pieces, vec![Piece::Latin(text.into())], "{text:?}");
            assert_eq!(line.drawn_text(), text);
            assert!(line.undrawable.is_some(), "{text:?} must be reported");
        }
        // Thai is shaped when its face is built in, and reported when it is not.
        let thai = "สวัสดี Hello";
        if crate::thai_has('ส') {
            let line = layout_line(thai, 11.0, LayoutConfig::TEXT_BOX, helvetica).expect("the Thai face draws this");
            assert_eq!(line.pieces.len(), 2, "{line:?}: one shaped run, then the standard font's");
            assert!(matches!(line.pieces[0], Piece::Shaped(_)), "{line:?}");
            assert_eq!(line.pieces[1], Piece::Latin(" Hello".into()), "{line:?}");
            assert_eq!(line.undrawable, None);
            assert_eq!(line.drawn_text(), thai);
        } else {
            let refusal = layout_line(thai, 11.0, LayoutConfig::TEXT_BOX, helvetica).expect_err("no Thai face");
            assert_eq!(refusal.c, 'ส');
            assert!(matches!(refusal.why, GlyphError::NoFont), "{refusal:?}");
        }
    }

    #[test]
    fn a_character_the_standard_font_lacks_is_the_undrawable_one() {
        let line = layout_line("Café 中", 11.0, LayoutConfig::TEXT_BOX, helvetica).expect("no face is needed for this line");
        assert_eq!(line.undrawable.as_ref().map(|u| u.c), Some('中'));
    }

    #[test]
    fn thai_without_its_face_is_refused_but_a_redraw_keeps_the_line() {
        let thai = "สวัสดี Hello";
        match layout_line(thai, 11.0, LayoutConfig::TEXT_BOX, helvetica) {
            Ok(_) => {
                // This build has the Thai face; the face-less case is covered by the refusal
                // branch of `each_script_lands_in_the_pieces_it_should` in such a build.
            }
            Err(refusal) => {
                let redrawn = relayout_line(thai, 11.0, LayoutConfig::TEXT_BOX, helvetica);
                assert_eq!(redrawn.pieces, vec![Piece::Latin(thai.into())], "the redraw keeps the line in the standard font");
                assert_eq!(redrawn.advance, helvetica(thai, 11.0));
                assert_eq!(redrawn.undrawable.map(|u| u.c), Some(refusal.c));
            }
        }
    }

    #[test]
    fn a_failed_run_names_the_first_character_the_standard_font_lacks() {
        // Without a Thai face the run fails on the Thai, but the character named is the first one
        // the caller would have seen as `?`, which can sit in another run. Runs only in a build
        // without craft-fonts, as the Windows CI job is.
        if crate::document_thai_font().is_some() {
            return;
        }
        let refusal = layout_line("中ก", 11.0, LayoutConfig::TEXT_BOX, helvetica).expect_err("no Thai face");
        assert_eq!(refusal.c, '中');
        assert!(matches!(refusal.why, GlyphError::NoFont), "{refusal:?}");
    }

    #[test]
    fn a_plain_line_needs_no_face_and_no_run_split() {
        let line = layout_line("Page 3 of 12", 9.0, LayoutConfig::TEXT_BOX, helvetica).expect("plain text");
        assert_eq!(line.pieces, vec![Piece::Latin("Page 3 of 12".into())]);
        assert_eq!(line.advance, helvetica("Page 3 of 12", 9.0));
        assert_eq!(line.undrawable, None);
    }
}
