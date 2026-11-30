//! A run in a text box keeps the width the PDF sets it in. The PDF gives each glyph's advance (the
//! font's `Widths`, ISO 32000-2 §9.2.4, with `Tc`, `Tw` and `Tz`), and Word sets the run in a
//! substitute (Arial for Helvetica Neue, say), which may be wider or narrower. Where the
//! substitute is one whose widths are the standard 14 fonts' (Arial, Times New Roman, Courier
//! New), the run's width in it is known, and a horizontal scale and character spacing make up the
//! difference, within limits, so bad data can't distort the text.

use craft_wordmodel::CharProps;
use craft_wordmodel::font_kind::GenericFamily;
use pdfcraft_fonts::{Std14, fits_win_ansi};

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
fn word_ships(family: &str) -> bool {
    let key: String = family.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect();
    WORD_SHIPS.contains(&key.as_str())
}

/// The standard-14 face whose widths Word sets `props` in where it lacks the family: the family's
/// own ([`face`]), or else the standard face of the generic family the document's font table
/// names for it (ECMA-376 Part 1 §17.8.3.10 and §17.18.30: roman, swiss or modern), which a
/// reader without the font draws instead: Times New Roman, Arial or Courier New. A family Word
/// has ([`word_ships`]) is set in its own widths, which the PDF's are, and has no substitute: the
/// substitute's width is compared with the PDF's only for a run whose own font is replaced. (A
/// document that embedded the font would not be replaced either; the export embeds none.)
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

/// How wide `text` sets on one line in Word's substitute font for `props`, points; `None` when the
/// substitute's widths are not known.
pub(super) fn width(props: &CharProps, text: &str) -> Option<f64> {
    let size = props.size.map_or(12.0, f64::from);
    if !fits_win_ansi(text) || !size.is_finite() || size <= 0.0 {
        return None;
    }
    Some(face(props)?.text_width(text, size)).filter(|w| w.is_finite())
}

/// `props` for the run `text`, with the scale and spacing that keep it as wide in Word's substitute
/// font as the PDF sets `measured`, which is `text` with the spaces the PDF's width covers after
/// it: `pdf_width` points. `props` as they are when the substitute's widths are not known or the
/// two widths are too far apart to be the same text's.
pub(super) fn fit(mut props: CharProps, text: &str, measured: &str, pdf_width: f64) -> CharProps {
    let text = text.trim_end();
    let chars = text.chars().count();
    let Some(face) = face(&props) else { return props };
    let size = props.size.map_or(12.0, f64::from);
    if chars < 2 || !fits_win_ansi(measured) || !pdf_width.is_finite() || pdf_width <= 0.0 || !size.is_finite() || size <= 0.0 {
        return props;
    }
    let word_width = face.text_width(measured, size);
    if !word_width.is_finite() || word_width <= 0.0 {
        return props;
    }
    let ratio = pdf_width / word_width;
    if !(1.0 / MAX_NARROWER..=MAX_WIDER).contains(&ratio) {
        return props;
    }
    let scale = (ratio * 100.0).round().clamp(MIN_SCALE, MAX_SCALE);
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
/// once [`fit`] has scaled and spaced it, where `measured` is the text the PDF's width covers.
/// `None` when the substitute's widths are not known: then nothing says how wide Word sets it.
pub(super) fn overflow(props: &CharProps, text: &str, measured: &str, pdf_width: f64) -> Option<f64> {
    let fitted = fit(props.clone(), text, measured, pdf_width);
    let natural = width(&fitted, measured)?;
    let scale = fitted.scale.map_or(100.0, f64::from) / 100.0;
    let spacing = fitted.spacing.map_or(0.0, f64::from) * measured.chars().count() as f64;
    let set = natural * scale + spacing;
    (set.is_finite() && pdf_width.is_finite()).then_some(set - pdf_width)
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
/// PDF sets it in, no wider in Word's substitute font for `props` ([`substitute`]) than in the
/// PDF: a justified line the PDF set with its word spaces shrunk (as TeX does), or in a font a
/// little narrower than the substitute, would not fit on its line in Word, and each such line
/// would push a word onto a line more, and a page's last lines onto a page of their own. The
/// spacing comes first, at most [`MAX_CONDENSE_SHARE`] of the size; what it leaves, the scale,
/// down to [`MIN_CONDENSE_SCALE`]. `None` when every row fits or no row's width in the substitute
/// is known. A row the substitute sets far wider than the PDF is not that text at that width,
/// and is left out.
pub(super) fn condensed<'s>(props: &CharProps, rows: impl IntoIterator<Item = (&'s str, f64)>) -> Option<Condense> {
    let size = props.size.map_or(12.0, f64::from);
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let cap = MAX_CONDENSE_SHARE * size;
    let mut need: f64 = 0.0;
    let mut scale: f64 = 1.0;
    for (text, pdf_width) in rows {
        let text = text.trim();
        let chars = text.chars().count();
        if chars < 2 || !pdf_width.is_finite() || pdf_width <= 0.0 {
            continue;
        }
        let Some(word_width) = substitute(props).filter(|_| fits_win_ansi(text)).map(|f| f.text_width(text, size)).filter(|w| w.is_finite()) else {
            continue;
        };
        if word_width > pdf_width && word_width <= pdf_width * MAX_WIDER {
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
        let narrow = fit(arial(9.0), text, text, width * 0.88);
        assert!(set(&narrow) < width * 0.9, "condensed: {narrow:?}");
        assert!((set(&narrow) - width * 0.88).abs() < 1.0, "to the PDF's width: {narrow:?}");
        let wide = fit(arial(9.0), text, text, width * 1.04);
        assert!(set(&wide) > width * 1.02, "spread: {wide:?}");
        assert_eq!(fit(arial(9.0), text, text, width), arial(9.0), "already as wide");
        assert_eq!(fit(arial(9.0), text, text, width * 1.3), arial(9.0), "a gap in the run");
        let other = CharProps { font: Some("Open Sans".into()), ..arial(9.0) };
        assert_eq!(fit(other.clone(), text, text, width * 0.88), other);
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
                    let c = condensed(&props, [(text, pdf)]);
                    assert!(c.is_some() && set_width(face, text, size, c) <= pdf + 0.01, "{family} {size} {narrower}: {c:?}");
                }
                assert_eq!(condensed(&props, [(text, natural * 1.01)]), None, "{family} {size}: it fits");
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
                    assert_eq!(condensed(&props, [(text, pdf)]), None, "{family} {size} {narrower}");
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
            let slight = condensed(&props(size), [(text, natural * 0.99)]).unwrap_or_default();
            assert!(slight.spacing.is_some() && slight.scale.is_none(), "{size}: {slight:?}");
            // Beyond what the spacing can take: scaled, and then it fits.
            let pdf = natural * 0.92;
            let more = condensed(&props(size), Some((text, pdf)));
            let scale = more.and_then(|c| c.scale).unwrap_or(100.0);
            assert!((MIN_CONDENSE_SCALE..100.0).contains(&scale), "{size}: {more:?}");
            assert!(set_width(Std14::Helvetica, text, size, more) <= pdf + 0.01, "{size}: {more:?}");
            // At the most the substitute is taken to be wider: within the bounds.
            // Capitals are wide, so the spacing takes a smaller share of them.
            let caps = "HEALTH INSURANCE PLAN OR POLICY";
            let far = condensed(&props(size), Some((caps, Std14::Helvetica.text_width(caps, size) * 0.915))).unwrap_or_default();
            assert!(far.scale.is_some_and(|s| s >= MIN_CONDENSE_SCALE), "{size}: {far:?}");
            assert!(far.spacing.is_some_and(|s| s >= -MAX_CONDENSE_SHARE * size - 1e-9), "{size}: {far:?}");
        }
    }
}
