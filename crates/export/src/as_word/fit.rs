//! A run in a text box keeps the width the PDF sets it in. The PDF gives each glyph's advance (the
//! font's `Widths`, ISO 32000-2 §9.2.4, with `Tc`, `Tw` and `Tz`), and Word sets the run in a
//! substitute (Arial for Helvetica Neue, say), which may be wider or narrower. Where the
//! substitute is one whose widths are the standard 14 fonts' (Arial, Times New Roman, Courier
//! New), the run's width in it is known, and a horizontal scale and character spacing make up the
//! difference, within limits, so bad data can't distort the text.

use craft_wordmodel::CharProps;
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

/// The standard-14 face whose widths Word's `family` has, set bold and italic as `props` asks.
fn face(props: &CharProps) -> Option<Std14> {
    let styled = |faces: [Std14; 4]| {
        let k = usize::from(props.bold == Some(true)) | usize::from(props.italic == Some(true)) << 1;
        faces.get(k).copied()
    };
    match props.font.as_deref()? {
        "Arial" => styled([Std14::Helvetica, Std14::HelveticaBold, Std14::HelveticaOblique, Std14::HelveticaBoldOblique]),
        "Times New Roman" => styled([Std14::TimesRoman, Std14::TimesBold, Std14::TimesItalic, Std14::TimesBoldItalic]),
        "Courier New" => styled([Std14::Courier, Std14::CourierBold, Std14::CourierOblique, Std14::CourierBoldOblique]),
        _ => None,
    }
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

/// The character spacing (points, negative) that sets each of `rows`, a row's text with the width
/// the PDF sets it in, no wider in Word's substitute font for `props` than in the PDF: a justified
/// line the PDF set with its word spaces shrunk (as TeX does), or in a font a little narrower
/// than the substitute, would not fit on its line in Word, and each such line would push a word
/// onto a line more. At most [`MAX_CONDENSE_SHARE`] of the size; `None` when every row fits or
/// no row's width in the substitute is known. A row the substitute sets far wider than the PDF
/// is not that text at that width, and is left out.
pub(super) fn condensed<'s>(props: &CharProps, rows: impl IntoIterator<Item = (&'s str, f64)>) -> Option<f64> {
    let size = props.size.map_or(12.0, f64::from);
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let mut need: f64 = 0.0;
    for (text, pdf_width) in rows {
        let text = text.trim();
        let chars = text.chars().count();
        if chars < 2 || !pdf_width.is_finite() || pdf_width <= 0.0 {
            continue;
        }
        let Some(word_width) = width(props, text) else { continue };
        if word_width > pdf_width && word_width <= pdf_width * MAX_WIDER {
            need = need.max((word_width - pdf_width) / chars as f64);
        }
    }
    let need = ((need / MIN_SPACING_STEP).ceil() * MIN_SPACING_STEP).min(MAX_CONDENSE_SHARE * size);
    (need >= MIN_SPACING_STEP).then_some(-need)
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
}
