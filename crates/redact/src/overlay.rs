//! Prepare bounded redaction appearances before the document is changed.

use std::borrow::Cow;
use std::collections::HashMap;

use pdfcraft_cos::{Dict, Document, Object};
use pdfcraft_fonts::shaped_text::{Piece, ShapedFonts, clusters, is_thai, pieces_width, store_streams, thai_message, thai_pieces, thai_reach};

use super::{Mark, RedactError};

/// Shared by every selected page, including fills, text and PDF operators.
pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The most distinct overlay text with Thai in it that one apply shapes, in bytes: far more than
/// any box shows, and it bounds the work a hostile mark can ask for.
const MAX_THAI_BYTES: usize = 64 * 1024;

/// The baseline of the only row of a box, below the box's middle, in ems.
const BASELINE: f64 = 0.35;

/// The marks' overlay texts that have Thai, shaped once each, and the Type 3 fonts that draw the
/// Thai, shared by every page.
#[derive(Default)]
pub(super) struct ThaiText<'a> {
    lines: HashMap<&'a str, ThaiLine>,
    shaped: ShapedFonts,
    /// The fonts by resource name, as direct objects: the document isn't changed until every
    /// overlay is known to fit.
    fonts: Dict,
}

struct ThaiLine {
    pieces: Vec<Piece>,
    /// How far its Thai reaches below and above the baseline, in ems.
    reach: [f64; 2],
}

impl ThaiLine {
    /// How far apart its rows are in a box `height` ems high, and how far below a row's top its
    /// baseline is, in ems: as for other text, or further when its marks need it.
    fn row(&self, height: f64) -> (f64, f64) {
        let [below, above] = self.reach;
        let lead = (above - below).max(1.2);
        let rise = lead / 2.0 + BASELINE;
        // A box lower than a row has one, centred as its size was chosen for.
        (lead, if height < lead { rise } else { rise.min(lead + below).max(above) })
    }
}

impl<'a> ThaiText<'a> {
    /// Shape the Thai of `marks`' overlay texts, its fonts under names not in `taken` (the marked
    /// pages' fonts). Refused when this build can't draw it.
    pub(super) fn new(marks: &[&'a Mark], taken: &Dict) -> Result<Self, RedactError> {
        let refused = |page: usize, why: String| {
            RedactError::Undrawable(format!(
                "{why}; change or clear the overlay text of the redaction mark on page {}, then apply again (nothing was redacted)",
                page + 1
            ))
        };
        let mut lines: HashMap<&str, ThaiLine> = HashMap::new();
        let mut room = MAX_THAI_BYTES;
        for m in marks {
            let text = m.overlay.as_str();
            if lines.contains_key(text) || !text.chars().any(is_thai) {
                continue;
            }
            room = room.checked_sub(text.len()).ok_or(RedactError::OverlayLimit)?;
            let pieces = thai_pieces(text).map_err(|e| refused(m.page, thai_message(e, text)))?;
            lines.insert(text, ThaiLine { pieces, reach: thai_reach(text).unwrap_or_default() });
        }
        let mut fonts = Dict::new();
        let shaped = ShapedFonts::new(
            clusters(lines.values().map(|l| l.pieces.as_slice())),
            pdfcraft_fonts::shaped_glyph,
            taken,
            &mut fonts,
            "PCTh",
            &mut |o| o,
        )
        .map_err(|(e, c)| {
            let page = marks.iter().find(|m| m.overlay.contains(&c.text)).map_or(0, |m| m.page);
            refused(page, thai_message(e, &c.text))
        })?;
        Ok(Self { lines, shaped, fonts })
    }

    /// Add the fonts to `doc`, once for every page: references by resource name.
    pub(super) fn add_fonts(self, doc: &mut Document) -> Dict {
        let mut fonts = self.fonts;
        store_streams(doc, &mut fonts);
        let mut added = Dict::new();
        for (name, font) in fonts.iter() {
            added.set(name.clone(), Object::Ref(doc.add(font.clone())));
        }
        added
    }
}

/// The Thai `fonts` the overlays of a page's `marks` draw with: none without Thai.
pub(super) fn fonts_for(marks: &[&Mark], fonts: &Dict) -> Dict {
    if marks.iter().any(|m| m.overlay.chars().any(is_thai)) { fonts.clone() } else { Dict::new() }
}

/// The fonts of `pages`, by resource name.
pub(super) fn page_fonts<'a>(doc: &Document, pages: impl Iterator<Item = &'a pdfcraft_model::Page>) -> Dict {
    let mut all = Dict::new();
    for page in pages {
        let resources = page.dict.get(b"Resources").map(|r| doc.resolve(r));
        let fonts = resources.as_ref().and_then(|r| r.as_dict()).and_then(|r| r.get(b"Font")).map(|f| doc.resolve(f));
        for (name, font) in fonts.as_ref().and_then(|f| f.as_dict()).into_iter().flat_map(Dict::iter) {
            all.set(name.clone(), font.clone());
        }
    }
    all
}

struct Output<'a> {
    bytes: Vec<u8>,
    remaining: &'a mut usize,
}

impl Output<'_> {
    fn push(&mut self, bytes: impl AsRef<[u8]>) -> Result<(), RedactError> {
        let bytes = bytes.as_ref();
        let left = self.remaining.checked_sub(bytes.len()).ok_or(RedactError::OverlayLimit)?;
        self.bytes.try_reserve(bytes.len()).map_err(|_| RedactError::OverlayLimit)?;
        self.bytes.extend_from_slice(bytes);
        *self.remaining = left;
        Ok(())
    }
}

fn repeat_line(text: &str, across: f64, down: f64, remaining: usize) -> Result<(String, usize), RedactError> {
    // Check floating-point counts before casting, and the product before allocating.
    if !across.is_finite() || !down.is_finite() || across > remaining as f64 || down > remaining as f64 {
        return Err(RedactError::OverlayLimit);
    }
    let (across, down) = (across as usize, down as usize);
    let bytes = text.len().checked_add(1).and_then(|n| n.checked_mul(across)).and_then(|n| n.checked_sub(1));
    let bytes = bytes.filter(|n| *n <= remaining).ok_or(RedactError::OverlayLimit)?;
    let mut line = String::new();
    line.try_reserve_exact(bytes).map_err(|_| RedactError::OverlayLimit)?;
    for i in 0..across {
        if i > 0 {
            line.push(' ');
        }
        line.push_str(text);
    }
    Ok((line, down))
}

/// The boxes and overlay text of `marks`, their Thai drawn from `thai`.
pub(super) fn content(marks: &[&Mark], thai: &ThaiText, remaining: &mut usize) -> Result<Vec<u8>, RedactError> {
    let n = |v: f64| {
        let s = format!("{:.3}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    let mut c = Output { bytes: Vec::new(), remaining };
    for m in marks {
        let Some(fill) = m.fill else { continue };
        if !fill.iter().all(|v| v.is_finite()) || m.rects.iter().flatten().any(|v| !v.is_finite()) {
            return Err(RedactError::OverlayLimit);
        }
        c.push(format!("q {} {} {} rg\n", n(fill[0]), n(fill[1]), n(fill[2])))?;
        for r in &m.rects {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            if !w.is_finite() || !h.is_finite() {
                return Err(RedactError::OverlayLimit);
            }
            c.push(format!("{} {} {} {} re f\n", n(r[0]), n(r[1]), n(w), n(h)))?;
        }
        c.push(b"Q\n")?;
        if m.overlay.is_empty() {
            continue;
        }
        if m.overlay.len() > *c.remaining {
            return Err(RedactError::OverlayLimit);
        }
        let look = &m.look;
        if !look.size.is_finite() || !look.color.iter().all(|v| v.is_finite()) {
            return Err(RedactError::OverlayLimit);
        }
        // Keep upstream's standard-14 metrics when preparing the bounded appearance.
        let (res, face) = match look.font {
            pdfcraft_annot::OverlayFont::Helvetica => ("PCHelv", pdfcraft_fonts::Std14::Helvetica),
            pdfcraft_annot::OverlayFont::Times => ("PCTimes", pdfcraft_fonts::Std14::TimesRoman),
            pdfcraft_annot::OverlayFont::Courier => ("PCCour", pdfcraft_fonts::Std14::Courier),
        };
        let latin_width = move |s: &str, size: f64| face.text_width(s, size);
        let thai_line = thai.lines.get(m.overlay.as_str());
        let width = |s: &str, size: f64| match thai_line {
            Some(line) => pieces_width(&line.pieces, size, 0.0, latin_width),
            None => latin_width(s, size),
        };
        let [cr, cg, cb] = look.color.map(|v| v.clamp(0.0, 1.0));
        for r in &m.rects {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            let mut size = if look.size > 0.0 { look.size } else { (h * 0.7).min(12.0) };
            let tw = width(&m.overlay, size);
            if look.size <= 0.0 && tw > w - 2.0 && tw > 0.0 {
                size *= (w - 2.0).max(0.0) / tw;
            }
            if let Some(ThaiLine { reach: [below, above], .. }) = thai_line
                && look.size <= 0.0
            {
                // Stacked vowels and tone marks reach higher than capitals: they stay in the box.
                size = size.min(h * 0.5 / (above - BASELINE).max(BASELINE - below).max(0.5));
            }
            if size < 2.0 {
                continue;
            }
            // How far apart the text's repeats on a row start, and how many rows and repeats there are.
            let unit = width(&m.overlay, size) + latin_width(" ", size);
            let (lead, rise) = thai_line.map_or((1.2, 0.95), |line| line.row(h / size));
            let down = (h / (size * lead)).floor().max(1.0);
            let (encoded, across, count, lw) = if thai_line.is_some() {
                let (across, down) = if look.repeat { (((w - 2.0) / unit.max(0.01)).floor().max(1.0), down) } else { (1.0, 1.0) };
                // Checked before casting; each repeat takes more than a byte.
                let shows = across * down;
                if !shows.is_finite() || shows > *c.remaining as f64 {
                    return Err(RedactError::OverlayLimit);
                }
                (Vec::new(), across as usize, down as usize, across * unit - latin_width(" ", size))
            } else {
                let (line, count) = if look.repeat {
                    let unit = width(&format!("{} ", m.overlay), size).max(0.01);
                    let across = ((w - 2.0) / unit).floor().max(1.0);
                    let (line, count) = repeat_line(&m.overlay, across, down, *c.remaining)?;
                    (Cow::Owned(line), count)
                } else {
                    (Cow::Borrowed(m.overlay.as_str()), 1)
                };
                // Every row is identical: measure and encode it once, without a Vec of copies.
                let encoded = pdfcraft_fonts::literal(&pdfcraft_fonts::win_ansi(&line));
                if encoded.len().checked_add(4).and_then(|n| n.checked_mul(count)).is_none_or(|n| n > *c.remaining) {
                    return Err(RedactError::OverlayLimit);
                }
                let lw = width(&line, size);
                (encoded, 1, count, lw)
            };
            let x = match look.align {
                0 => r[0] + 1.0,
                2 => r[2] - 1.0 - lw,
                _ => r[0] + (w - lw) / 2.0,
            };
            let block = count as f64 * size * lead;
            let mut y = r[1] + (h + block) / 2.0 - size * rise;
            if !lw.is_finite() || !x.is_finite() || !y.is_finite() {
                return Err(RedactError::OverlayLimit);
            }
            c.push(format!("q {} {} {} {} re W n BT {} {} {} rg /{res} {} Tf ", n(r[0]), n(r[1]), n(w), n(h), n(cr), n(cg), n(cb), n(size)))?;
            // The Thai font the text state has selected, if any.
            let mut current = None;
            for _ in 0..count {
                if let Some(line) = thai_line {
                    for i in 0..across {
                        let mut shown = Vec::new();
                        let at = x + i as f64 * unit;
                        let latin = |s: &str| latin_width(s, size);
                        thai.shaped.show_line(&mut shown, &line.pieces, at, y, size, res, pdfcraft_fonts::win_ansi, latin, &mut current);
                        c.push(&shown)?;
                    }
                } else {
                    c.push(format!("1 0 0 1 {} {} Tm ", n(x), n(y)))?;
                    c.push(&encoded)?;
                    c.push(b" Tj ")?;
                }
                y -= size * lead;
            }
            c.push(b"ET Q\n")?;
        }
    }
    Ok(c.bytes)
}
