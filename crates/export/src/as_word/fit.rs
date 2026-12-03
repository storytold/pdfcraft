//! A run in a text box keeps the width the PDF sets it in. The PDF gives each glyph's advance (the
//! font's `Widths`, ISO 32000-2 §9.2.4, with `Tc`, `Tw` and `Tz`), and Word sets the run in a
//! substitute (Arial for Helvetica Neue, say), which may be wider or narrower. Where the
//! substitute is one whose widths are the standard 14 fonts' (Arial, Times New Roman, Courier
//! New), the run's width in it is known; where Word has the PDF's own face, its widths are the
//! PDF's ([`Natural`]). The glyphs are scaled by as much as the PDF's are wider or narrower than
//! Word's, and a character spacing makes up the spacing the PDF sets them with, within limits, so
//! bad data can't distort the text.

pub(super) use crate::layout::Natural;
use craft_wordmodel::CharProps;
use craft_wordmodel::font_kind::GenericFamily;
use pdfcraft_fonts::{Std14, win_ansi_char};

/// The horizontal scale a run may take, percent.
const MIN_SCALE: f64 = 85.0;
const MAX_SCALE: f64 = 105.0;
/// The character spacing a run may take on top of its scale, points.
const MIN_SPACING: f64 = -2.0;
const MAX_SPACING: f64 = 1.0;
/// The spacing never takes more than this share of the text size from or to a character.
const MAX_SPACING_SHARE: f64 = 0.06;
/// The substitute is at most this much wider than the PDF's run, and at most [`MAX_WIDER`]
/// narrower; a run the PDF measures wider than that holds a gap (a tab, leader dots set apart)
/// that the substitute's widths don't know, and the run is left as it is.
const MAX_NARROWER: f64 = 1.3;
const MAX_WIDER: f64 = 1.1;
/// Smaller adjustments than these are left out: Word stores spacing in twentieths of a point.
const MIN_SPACING_STEP: f64 = 0.05;

const SANS: [Std14; 4] = [Std14::Helvetica, Std14::HelveticaBold, Std14::HelveticaOblique, Std14::HelveticaBoldOblique];
const SERIF: [Std14; 4] = [Std14::TimesRoman, Std14::TimesBold, Std14::TimesItalic, Std14::TimesBoldItalic];
const MONO: [Std14; 4] = [Std14::Courier, Std14::CourierBold, Std14::CourierOblique, Std14::CourierBoldOblique];

/// Of `faces` (regular, bold, italic, bold italic), the one `props` asks for.
fn styled(props: &CharProps, faces: [Std14; 4]) -> Option<Std14> {
    let k = usize::from(props.bold == Some(true)) | usize::from(props.italic == Some(true)) << 1;
    faces.get(k).copied()
}

/// The standard-14 face whose widths Word's `family` has, set bold and italic as `props` asks.
fn face(props: &CharProps) -> Option<Std14> {
    match props.font.as_deref()? {
        "Arial" => styled(props, SANS),
        "Times New Roman" => styled(props, SERIF),
        "Courier New" => styled(props, MONO),
        _ => None,
    }
}

/// The families Word has wherever it runs: the fonts Windows installs and those Office installs
/// with Word (Microsoft's published lists of the fonts supplied with Windows and with Office), by
/// name in lower case without spaces. Word sets a run in one of them in the face itself, so the
/// run keeps the widths the PDF set it in and no substitute stands in for it.
const WORD_SHIPS: &[&str] = &[
    "aptos",
    "arial",
    "arialblack",
    "arialnarrow",
    "bahnschrift",
    "bookantiqua",
    "bookmanoldstyle",
    "calibri",
    "calibrilight",
    "cambria",
    "cambriamath",
    "candara",
    "century",
    "centurygothic",
    "comicsansms",
    "consolas",
    "constantia",
    "corbel",
    "couriernew",
    "ebrima",
    "franklingothicmedium",
    "gabriola",
    "gadugi",
    "garamond",
    "georgia",
    "gillsansmt",
    "impact",
    "lucidaconsole",
    "lucidasansunicode",
    "microsoftsansserif",
    "palatinolinotype",
    "segoeprint",
    "segoescript",
    "segoeui",
    "sylfaen",
    "symbol",
    "tahoma",
    "timesnewroman",
    "trebuchetms",
    "verdana",
    "webdings",
    "wingdings",
];

/// Whether Word has `family` wherever it runs ([`WORD_SHIPS`]).
pub(super) fn word_ships(family: &str) -> bool {
    let key = crate::clip::family_key(family);
    WORD_SHIPS.contains(&key.as_str())
}

/// The standard-14 face whose widths Word sets `props` in where it lacks the family: the family's
/// own ([`face`]), or else the standard face of the font's generic family (ECMA-376 Part 1
/// §17.18.30: roman, swiss or modern): Times New Roman, Arial or Courier New
/// ([`standard_family`]). The Word export writes the text in that family, so the reader draws
/// the face its lines were fitted to; other writers name the font and leave the reader to pick
/// a substitute, with this one's widths as the best guess. A family Word
/// has ([`word_ships`]) is set in its own widths, which the PDF's are, and has no substitute: the
/// substitute's width is compared with the PDF's only for a run whose own font is replaced. A
/// font the document embeds is not replaced either ([`condensed_in`]).
fn substitute(props: &CharProps) -> Option<Std14> {
    face(props).or_else(|| {
        let family = props.font.as_deref()?;
        if word_ships(family) {
            return None;
        }
        let faces = match GenericFamily::of(family) {
            GenericFamily::Roman => SERIF,
            GenericFamily::Swiss => SANS,
            GenericFamily::Modern => MONO,
        };
        styled(props, faces)
    })
}

/// The family Word has with the widths of the standard faces of `generic` ([`face`]): the face a
/// reader without a font of that generic family is to draw, and the one [`substitute`] measures
/// its text in.
pub(super) fn standard_family(generic: GenericFamily) -> &'static str {
    match generic {
        GenericFamily::Roman => "Times New Roman",
        GenericFamily::Swiss => "Arial",
        GenericFamily::Modern => "Courier New",
    }
}

/// The share of an em a fixed-width space takes, as the Unicode Standard gives it (§6.2, General
/// Punctuation, Table 6-2 "Unicode Space Characters"): an en space half an em, a three-per-em
/// space a third, a thin space a fifth. The figure and punctuation spaces (U+2007, U+2008) are as
/// wide as a digit and a period of the font, not a fixed share, and are left out.
fn fixed_space_em(c: char) -> Option<f64> {
    match c {
        '\u{2002}' => Some(1.0 / 2.0),
        '\u{2003}' => Some(1.0),
        '\u{2004}' => Some(1.0 / 3.0),
        '\u{2005}' => Some(1.0 / 4.0),
        '\u{2006}' => Some(1.0 / 6.0),
        '\u{2009}' => Some(1.0 / 5.0),
        _ => None,
    }
}

/// How wide `text` sets in `face` at `size`, points, character by character: a WinAnsi character
/// at the face's own width (its AFM), a fixed-width space at its share of the em
/// ([`fixed_space_em`]). `None` when it holds any other character, whose width is not known.
fn face_width(face: Std14, text: &str, size: f64) -> Option<f64> {
    // In thousandths of an em, scaled once, as `Std14::text_width` sums them: a WinAnsi text
    // measures exactly as it does there.
    let mut sum = 0.0;
    for c in text.chars() {
        sum += match win_ansi_char(c) {
            Some(code) => face.width(code),
            None => fixed_space_em(c)? * 1000.0,
        };
    }
    let width = sum * size / 1000.0;
    width.is_finite().then_some(width)
}

/// How wide Word sets a piece of text (points): the whole of it, and its visible glyphs alone.
#[derive(Clone, Copy, Debug)]
struct Widths {
    whole: f64,
    glyphs: f64,
}

/// [`Widths`] of `text` in Word's font for `props`. `face` is the standard-14 face whose widths
/// Word's font has. Without one, a family Word has ([`word_ships`]), or one the document embeds
/// (`own`), is the PDF's own face, which Word sets in the PDF's widths ([`Natural`], what `text`
/// measures in the PDF's fonts): its glyphs as wide as there, and each space as wide as the
/// font's own space. `None` when neither is known.
fn word_widths(face: Option<Std14>, own: bool, props: &CharProps, text: &str, natural: Option<Natural>) -> Option<Widths> {
    let size = props.size.map_or(12.0, f64::from);
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let widths = match face {
        Some(face) => {
            let ink: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            Widths { whole: face_width(face, text, size)?, glyphs: face_width(face, &ink, size)? }
        }
        None => {
            if !own && !props.font.as_deref().is_some_and(word_ships) {
                return None;
            }
            let natural = natural?;
            let spaces = text.chars().filter(|c| c.is_whitespace()).count();
            // Text without spaces needs no space width, which a font without a space lacks.
            let space = if spaces == 0 { 0.0 } else { spaces as f64 * natural.space? };
            Widths { whole: natural.glyphs + space, glyphs: natural.glyphs }
        }
    };
    (widths.whole.is_finite() && widths.glyphs.is_finite() && widths.whole > 0.0).then_some(widths)
}

/// How wide `text` sets on one line in Word's substitute font for `props`, points; `None` when the
/// substitute's widths are not known.
pub(super) fn width(props: &CharProps, text: &str) -> Option<f64> {
    let size = props.size.map_or(12.0, f64::from);
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    face_width(face(props)?, text, size)
}

/// `props` for the run `text`, with the scale and spacing that keep it as wide in Word's font as
/// the PDF sets `measured`, which is `text` with the spaces the PDF's width covers after it:
/// `pdf_width` points, its glyphs `natural` wide in the PDF's own fonts. The glyphs take the
/// scale that makes them as wide as the PDF's, and the spacing what the PDF adds between them
/// (its `Tc`, `Tw` and justification); without `natural` the scale takes the whole difference.
/// `props` as they are when Word's widths are not known or the two widths are too far apart to
/// be the same text's.
pub(super) fn fit(mut props: CharProps, text: &str, measured: &str, pdf_width: f64, natural: Option<Natural>) -> CharProps {
    let text = text.trim_end();
    let chars = text.chars().count();
    let size = props.size.map_or(12.0, f64::from);
    if chars < 2 || !pdf_width.is_finite() || pdf_width <= 0.0 || !size.is_finite() || size <= 0.0 {
        return props;
    }
    let Some(word) = word_widths(face(&props), false, &props, measured, natural) else { return props };
    let within = |r: f64| r.is_finite() && (1.0 / MAX_NARROWER..=MAX_WIDER).contains(&r);
    let ratio = pdf_width / word.whole;
    if !within(ratio) {
        return props;
    }
    // The PDF's glyphs against Word's, like with like: the spacing is left out of both.
    let glyph_ratio = natural.map(|n| n.glyphs / word.glyphs).filter(|r| within(*r)).unwrap_or(ratio);
    let scale = (glyph_ratio * 100.0).round().clamp(MIN_SCALE, MAX_SCALE);
    let word_width = word.whole;
    if scale != 100.0 {
        props.scale = Some(scale as f32);
    }
    // Word adds the spacing after every character.
    let rest = (pdf_width - word_width * scale / 100.0) / measured.chars().count().max(1) as f64;
    let limit = MAX_SPACING_SHARE * size;
    let spacing = rest.clamp(MIN_SPACING.max(-limit), MAX_SPACING.min(limit));
    let spacing = (spacing / MIN_SPACING_STEP).round() * MIN_SPACING_STEP;
    if spacing.abs() >= MIN_SPACING_STEP {
        props.spacing = Some(spacing as f32);
    }
    props
}

/// How much wider (points; negative when narrower) Word sets `text` than the PDF's `pdf_width`,
/// once [`fit`] has scaled and spaced it, where `measured` is the text the PDF's width covers and
/// `natural` what it measures in the PDF's fonts. `None` when Word's widths are not known: then
/// nothing says how wide Word sets it.
pub(super) fn overflow(props: &CharProps, text: &str, measured: &str, pdf_width: f64, natural: Option<Natural>) -> Option<f64> {
    let fitted = fit(props.clone(), text, measured, pdf_width, natural);
    let natural = word_widths(face(&fitted), false, &fitted, measured, natural)?.whole;
    let scale = fitted.scale.map_or(100.0, f64::from) / 100.0;
    let spacing = fitted.spacing.map_or(0.0, f64::from) * measured.chars().count() as f64;
    let set = natural * scale + spacing;
    (set.is_finite() && pdf_width.is_finite()).then_some(set - pdf_width)
}

/// Whether a row's `text` is what the PDF sets `pdf_width` wide, so that Word must keep it to that
/// width. The substitute's width (`word_width`) tells where it is near the PDF's: a row it sets
/// far wider than the PDF is taken for another text (a gap, a run cut short). The PDF's own widths
/// of it (`natural`) tell however wide the substitute is: the row is its text when the page sets
/// it within the spacing a run is fitted with ([`MAX_NARROWER`], [`MAX_WIDER`]) of what its glyphs
/// and spaces measure, as a face much narrower than its substitute is.
fn same_text(text: &str, pdf_width: f64, natural: Option<Natural>, word_width: f64) -> bool {
    let own = natural.map(|n| n.glyphs + text.chars().filter(|c| c.is_whitespace()).count() as f64 * n.space.unwrap_or(0.0));
    word_width <= pdf_width * MAX_WIDER || own.is_some_and(|own| own > 0.0 && (1.0 / MAX_NARROWER..=MAX_WIDER).contains(&(pdf_width / own)))
}

/// The most a paragraph is condensed, as a share of its text size per character.
const MAX_CONDENSE_SHARE: f64 = 0.03;
/// The narrowest a paragraph's glyphs are scaled (percent) where tightening alone leaves it too
/// wide: layout programs' justification lets glyphs scale by up to 3% either way, as far as a
/// reader does not see it; past that the face looks distorted.
const MIN_CONDENSE_SCALE: f64 = 97.0;

/// How a paragraph is condensed to keep its lines: a character spacing (points, negative) and a
/// horizontal glyph scale (percent), each `None` when it needs none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Condense {
    pub spacing: Option<f64>,
    pub scale: Option<f64>,
}

impl Condense {
    /// The tighter of two: the one more condensed each way.
    pub(super) fn tighter(self, other: Condense) -> Condense {
        let pick = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        Condense { spacing: pick(self.spacing, other.spacing), scale: pick(self.scale, other.scale) }
    }
}

/// The character spacing and glyph scale that set each of `rows`, a row's text with the width the
/// PDF sets it in and what it measures in the PDF's fonts, no wider in Word's font for `props`
/// (its [`substitute`], or the PDF's own face where Word has it) than in the PDF: a justified line the PDF set with its word spaces shrunk (as TeX does), or in a font a
/// little narrower than the substitute, would not fit on its line in Word, and each such line
/// would push a word onto a line more, and a page's last lines onto a page of their own. The
/// spacing comes first, at most [`MAX_CONDENSE_SHARE`] of the size; what it leaves, the scale,
/// down to [`MIN_CONDENSE_SCALE`]. `None` when every row fits or no row's width in the substitute
/// is known. A row that is not that text at that width ([`same_text`]) is left out.
#[cfg(test)]
pub(super) fn condensed<'s>(props: &CharProps, rows: impl IntoIterator<Item = (&'s str, f64, Option<Natural>)>) -> Option<Condense> {
    condensed_in(props, rows, false)
}

/// [`condensed`], for a font the document embeds when `own`: Word sets it in the PDF's own
/// widths, not in a substitute's.
pub(super) fn condensed_in<'s>(props: &CharProps, rows: impl IntoIterator<Item = (&'s str, f64, Option<Natural>)>, own: bool) -> Option<Condense> {
    let size = props.size.map_or(12.0, f64::from);
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let cap = MAX_CONDENSE_SHARE * size;
    let mut need: f64 = 0.0;
    let mut scale: f64 = 1.0;
    let face = if own { None } else { substitute(props) };
    for (text, pdf_width, natural) in rows {
        let text = text.trim();
        let chars = text.chars().count();
        if chars < 2 || !pdf_width.is_finite() || pdf_width <= 0.0 {
            continue;
        }
        let Some(word_width) = word_widths(face, own, props, text, natural).map(|w| w.whole) else {
            continue;
        };
        if word_width > pdf_width && same_text(text, pdf_width, natural, word_width) {
            let per_char = (word_width - pdf_width) / chars as f64;
            need = need.max(per_char);
            if per_char > cap {
                scale = scale.min((pdf_width + cap * chars as f64) / word_width);
            }
        }
    }
    let need = ((need / MIN_SPACING_STEP).ceil() * MIN_SPACING_STEP).min(cap);
    let scale = (scale * 100.0).floor().max(MIN_CONDENSE_SCALE);
    let out = Condense { spacing: (need >= MIN_SPACING_STEP).then_some(-need), scale: (scale < 100.0).then_some(scale) };
    (out != Condense::default()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word in a font with no space glyph is still measured; text with spaces in it isn't.
    #[test]
    fn a_word_in_a_font_without_a_space_is_measured() {
        let props = CharProps { size: Some(10.0), font: Some("Arial".into()), ..CharProps::default() };
        let natural = Some(Natural { glyphs: 30.0, space: None });
        assert_eq!(word_widths(None, true, &props, "TOTAL", natural).map(|w| w.whole), Some(30.0));
        assert!(word_widths(None, true, &props, "TO TAL", natural).is_none());
    }

    fn arial(size: f32) -> CharProps {
        CharProps { font: Some("Arial".into()), size: Some(size), ..CharProps::default() }
    }

    /// A run the PDF sets narrower than Arial does is condensed to about the PDF's width, and one
    /// set wider is spread; a width too far from the text's own is not the run's and changes
    /// nothing, nor does a font whose widths are not known.
    #[test]
    fn a_run_keeps_its_pdf_width_in_a_substitute_font() {
        let text = "Single, head of household";
        let width = Std14::Helvetica.text_width(text, 9.0);
        let set = |p: &CharProps| width * f64::from(p.scale.unwrap_or(100.0)) / 100.0 + f64::from(p.spacing.unwrap_or(0.0)) * text.len() as f64;
        let narrow = fit(arial(9.0), text, text, width * 0.88, None);
        assert!(set(&narrow) < width * 0.9, "condensed: {narrow:?}");
        assert!((set(&narrow) - width * 0.88).abs() < 1.0, "to the PDF's width: {narrow:?}");
        let wide = fit(arial(9.0), text, text, width * 1.04, None);
        assert!(set(&wide) > width * 1.02, "spread: {wide:?}");
        assert_eq!(fit(arial(9.0), text, text, width, None), arial(9.0), "already as wide");
        assert_eq!(fit(arial(9.0), text, text, width * 1.3, None), arial(9.0), "a gap in the run");
        let other = CharProps { font: Some("Open Sans".into()), ..arial(9.0) };
        assert_eq!(fit(other.clone(), text, text, width * 0.88, None), other);
    }

    /// How wide `text` sets in `face` at `size` once condensed by `c` (Word adds the spacing after
    /// every character).
    fn set_width(face: Std14, text: &str, size: f64, c: Option<Condense>) -> f64 {
        let c = c.unwrap_or_default();
        face.text_width(text, size) * c.scale.unwrap_or(100.0) / 100.0 + c.spacing.unwrap_or(0.0) * text.chars().count() as f64
    }

    /// A face whose widths are not known (an Adobe or Google face the reader may lack) is measured
    /// in the standard face of its generic family, the one a reader without it draws: rows the PDF
    /// sets a little narrower are condensed until they fit, at any size, serif or sans.
    #[test]
    fn an_unknown_face_is_measured_in_its_generic_substitute() {
        let text = "a cidade de seus habitantes, nos termos da lei complementar";
        for (family, face) in [("Minion Pro", Std14::TimesRoman), ("Mukta", Std14::Helvetica), ("Source Serif", Std14::TimesRoman)] {
            for size in [7.0, 9.5, 11.0, 16.0] {
                let props = CharProps { font: Some(family.into()), size: Some(size as f32), ..CharProps::default() };
                let natural = face.text_width(text, size);
                for narrower in [0.01, 0.03, 0.06] {
                    let pdf = natural * (1.0 - narrower);
                    let c = condensed(&props, [(text, pdf, None)]);
                    assert!(c.is_some() && set_width(face, text, size, c) <= pdf + 0.01, "{family} {size} {narrower}: {c:?}");
                }
                assert_eq!(condensed(&props, [(text, natural * 1.01, None)]), None, "{family} {size}: it fits");
            }
        }
    }

    /// A face Word has whose widths are not known here (Calibri, which Carlito stands in for, or
    /// Cambria, Segoe UI) is set in its own widths, which are the PDF's: it is never measured in
    /// the generic substitute, however much narrower than that the PDF sets it.
    #[test]
    fn a_face_word_has_is_not_measured_in_a_substitute() {
        let text = "This is an example of a data table, set in the face itself";
        for (family, generic) in
            [("Calibri", Std14::Helvetica), ("Cambria", Std14::TimesRoman), ("Segoe UI", Std14::Helvetica), ("Book Antiqua", Std14::TimesRoman)]
        {
            for size in [8.0, 11.0, 16.0] {
                let props = CharProps { font: Some(family.into()), size: Some(size as f32), ..CharProps::default() };
                for narrower in [0.02, 0.05, 0.08] {
                    let pdf = generic.text_width(text, size) * (1.0 - narrower);
                    assert_eq!(condensed(&props, [(text, pdf, None)]), None, "{family} {size} {narrower}");
                }
            }
        }
    }

    /// Tightening comes first, within its share of the size; the glyphs are scaled only for what
    /// it leaves, and never below the scale a reader does not see.
    #[test]
    fn glyphs_scale_only_past_the_spacing_and_within_bounds() {
        let text = "Health insurance is a plan or policy that covers all or a portion";
        let props = |size: f64| CharProps { font: Some("Arial".into()), size: Some(size as f32), ..CharProps::default() };
        for size in [8.0, 11.0, 14.0] {
            let natural = Std14::Helvetica.text_width(text, size);
            let slight = condensed(&props(size), [(text, natural * 0.99, None)]).unwrap_or_default();
            assert!(slight.spacing.is_some() && slight.scale.is_none(), "{size}: {slight:?}");
            // Beyond what the spacing can take: scaled, and then it fits.
            let pdf = natural * 0.92;
            let more = condensed(&props(size), Some((text, pdf, None)));
            let scale = more.and_then(|c| c.scale).unwrap_or(100.0);
            assert!((MIN_CONDENSE_SCALE..100.0).contains(&scale), "{size}: {more:?}");
            assert!(set_width(Std14::Helvetica, text, size, more) <= pdf + 0.01, "{size}: {more:?}");
            // At the most the substitute is taken to be wider: within the bounds.
            // Capitals are wide, so the spacing takes a smaller share of them.
            let caps = "HEALTH INSURANCE PLAN OR POLICY";
            let far = condensed(&props(size), Some((caps, Std14::Helvetica.text_width(caps, size) * 0.915, None))).unwrap_or_default();
            assert!(far.scale.is_some_and(|s| s >= MIN_CONDENSE_SCALE), "{size}: {far:?}");
            assert!(far.spacing.is_some_and(|s| s >= -MAX_CONDENSE_SHARE * size - 1e-9), "{size}: {far:?}");
        }
    }

    /// How wide Word sets `text` in `face` at `size` with `props`' scale and spacing.
    fn fitted_width(face: Std14, text: &str, size: f64, props: &CharProps) -> f64 {
        face.text_width(text, size) * f64::from(props.scale.unwrap_or(100.0)) / 100.0
            + f64::from(props.spacing.unwrap_or(0.0)) * text.chars().count() as f64
    }

    /// The PDF's own glyph widths tell its spacing from its glyphs: a run set wider than its glyphs
    /// (character or word spacing, justification) keeps Word's glyphs and is spaced out, and a run
    /// whose glyphs are narrower than the substitute's (a narrower face, `Tz`) is scaled. Either
    /// way it ends as wide as the PDF sets it.
    #[test]
    fn the_pdfs_glyph_widths_part_the_scale_from_the_spacing() {
        for text in ["Total income for the year", "Sign here and date it"] {
            let ink: String = text.chars().filter(|c| *c != ' ').collect();
            for size in [8.0, 10.0, 14.0] {
                let glyphs = Std14::Helvetica.text_width(&ink, size);
                let natural = Std14::Helvetica.text_width(text, size);
                // Glyphs as wide as Arial's, set 4% wider: spacing, not a wider face.
                let pdf = natural * 1.04;
                let spaced = fit(arial(size as f32), text, text, pdf, Some(Natural { glyphs, space: None }));
                assert_eq!(spaced.scale, None, "{text} {size}: {spaced:?}");
                assert!(spaced.spacing.is_some_and(|s| s > 0.0), "{text} {size}: {spaced:?}");
                assert!((fitted_width(Std14::Helvetica, text, size, &spaced) - pdf).abs() < 0.05 * text.len() as f64, "{spaced:?}");
                // Glyphs 8% narrower, set at their own width: a narrower face, scaled.
                let narrow = fit(arial(size as f32), text, text, natural * 0.92, Some(Natural { glyphs: glyphs * 0.92, space: None }));
                assert!(narrow.scale.is_some_and(|s| (91.0..=93.0).contains(&s)), "{text} {size}: {narrow:?}");
            }
        }
    }

    /// A face Word has is set in the PDF's own widths: a run the PDF sets wider or narrower than its
    /// glyphs and spaces is spaced to the PDF's width, never scaled, and one whose space width the
    /// font doesn't give is left as it is.
    #[test]
    fn a_face_word_has_is_fitted_to_its_own_widths() {
        let text = "Plan year begins on the first day";
        let spaces = text.chars().filter(|c| *c == ' ').count() as f64;
        for family in ["Calibri", "Cambria", "Georgia"] {
            for size in [9.0_f32, 11.0, 13.0] {
                let props = CharProps { font: Some(family.into()), size: Some(size), ..CharProps::default() };
                let glyphs = 0.45 * f64::from(size) * (text.len() as f64 - spaces);
                let space = 0.23 * f64::from(size);
                let natural = Some(Natural { glyphs, space: Some(space) });
                let own = glyphs + spaces * space;
                for set in [own * 0.97, own * 1.05] {
                    let fitted = fit(props.clone(), text, text, set, natural);
                    assert_eq!(fitted.scale, None, "{family} {size}: {fitted:?}");
                    let width = own + f64::from(fitted.spacing.unwrap_or(0.0)) * text.chars().count() as f64;
                    assert!((width - set).abs() < 0.05 * text.len() as f64, "{family} {size} {set}: {fitted:?}");
                    assert!(fitted.spacing.is_some(), "{family} {size} {set}");
                }
                assert_eq!(fit(props.clone(), text, text, own * 1.05, Some(Natural { glyphs, space: None })), props);
                // Lines set tighter than the face's natural width are condensed to fit.
                let c = condensed(&props, [(text, own * 0.98, natural)]);
                assert!(c.is_some_and(|c| c.spacing.is_some()), "{family} {size}: {c:?}");
                assert_eq!(condensed(&props, [(text, own * 1.02, natural)]), None, "{family} {size}");
            }
        }
    }

    /// A row whose PDF width its own glyph widths account for is that text, however much wider
    /// the substitute sets it: it is condensed as far as the bounds allow, at any size and in any
    /// generic family. A row set far wider than its glyphs holds a gap and is left out.
    #[test]
    fn a_row_its_own_widths_account_for_is_condensed_however_wide_the_substitute() {
        let text = "providers that have agreed to offer health care services at negotiated rates";
        let spaces = text.chars().filter(|c| c.is_whitespace()).count() as f64;
        for (family, face) in [("Mukta", Std14::Helvetica), ("Minion Pro", Std14::TimesRoman)] {
            for size in [8.0, 11.0, 14.0] {
                let props = CharProps { font: Some(family.into()), size: Some(size as f32), ..CharProps::default() };
                let word = face.text_width(text, size);
                for narrower in [0.85, 0.88] {
                    // The PDF's face is that much narrower than the substitute, and the page sets the
                    // row at its own width.
                    let space = 0.25 * size * narrower;
                    let natural = Some(Natural { glyphs: word * narrower - spaces * space, space: Some(space) });
                    let pdf = word * narrower;
                    let c = condensed(&props, [(text, pdf, natural)]);
                    assert!(c.is_some_and(|c| c.scale == Some(MIN_CONDENSE_SCALE) && c.spacing.is_some()), "{family} {size} {narrower}: {c:?}");
                    // The same row set with a gap the text does not hold.
                    let gapped = Some(Natural { glyphs: word * 0.5 - spaces * space, space: Some(space) });
                    assert_eq!(condensed(&props, [(text, pdf, gapped)]), None, "{family} {size}: a gap");
                }
            }
        }
    }

    /// A row holding fixed-width spaces (a label's gap, "Art.\u{2004} 13.\u{2002}") is measured
    /// with each space at its share of the em, so a row the PDF sets narrower is condensed like any
    /// other; a character whose width is not known still leaves the row out.
    #[test]
    fn a_row_with_fixed_width_spaces_is_measured_and_condensed() {
        let text = "Art.\u{2004} 13.\u{2002} A l\u{ed}ngua portuguesa \u{e9} o idioma oficial da Rep\u{fa}blica";
        for size in [9.0_f32, 11.0, 12.0] {
            let props = CharProps { font: Some("Times New Roman".into()), size: Some(size), ..CharProps::default() };
            let size = f64::from(size);
            let plain = text.replace(['\u{2002}', '\u{2004}'], "");
            let expect = Std14::TimesRoman.text_width(&plain, size) + size / 2.0 + size / 3.0;
            let measured = width(&props, text).unwrap_or(0.0);
            assert!((measured - expect).abs() < 1e-9, "{size}: {measured} {expect}");
            let c = condensed(&props, [(text, expect * 0.98, None)]);
            assert!(c.is_some_and(|c| c.spacing.is_some()), "{size}: {c:?}");
            assert_eq!(condensed(&props, [(text, expect * 1.01, None)]), None, "{size}: it fits");
            for (c, em) in [('\u{2003}', 1.0), ('\u{2005}', 0.25), ('\u{2006}', 1.0 / 6.0), ('\u{2009}', 0.2)] {
                let w = width(&props, &format!("a{c}b")).unwrap_or(0.0);
                assert!((w - Std14::TimesRoman.text_width("ab", size) - em * size).abs() < 1e-9, "{c:?}");
            }
            for other in ["a\u{2007}b", "a\u{2008}b", "\u{3042}b"] {
                assert_eq!(width(&props, other), None, "{other:?}");
                assert_eq!(condensed(&props, [(other, 1.0, None)]), None, "{other:?}");
            }
        }
    }

    /// A font the document embeds is set in the PDF's own widths: a row as wide as they are is not
    /// condensed for its substitute's, and one the page sets tighter is condensed by as much.
    #[test]
    fn an_embedded_face_is_measured_in_its_own_widths() {
        let text = "providers that have agreed to offer health care services at negotiated rates";
        let spaces = text.chars().filter(|c| c.is_whitespace()).count() as f64;
        let size = 11.0;
        let props = CharProps { font: Some("Mukta Light".into()), size: Some(size as f32), ..CharProps::default() };
        let word = Std14::Helvetica.text_width(text, size);
        let space = 0.25 * size * 0.88;
        let natural = Some(Natural { glyphs: word * 0.88 - spaces * space, space: Some(space) });
        let pdf = word * 0.88;
        assert!(condensed_in(&props, [(text, pdf, natural)], false).is_some(), "in the substitute it would not fit");
        assert_eq!(condensed_in(&props, [(text, pdf, natural)], true), None, "in its own widths it fits");
        let tight = condensed_in(&props, [(text, pdf * 0.99, natural)], true);
        assert!(tight.is_some_and(|c| c.spacing.is_some() && c.scale.is_none()), "{tight:?}");
    }
}
