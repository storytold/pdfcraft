// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/text.rs.
//! Text in a standard-14 face chosen from the file's font.

use craft_metafile::{Font, HAlign, Item, PlacedItem, SYMBOL_CHARSET, VAlign};
use pdfcraft_cos::{Dict, ObjRef, Object};
use pdfcraft_fonts::{Std14, win_ansi_char};

use crate::EmfImportError;
use crate::emit::Emitter;
use crate::objects::{Res, name, write_number};

/// The em size, in text units, of a font that asks for the default height (`lfHeight` 0).
const DEFAULT_EM: f64 = 12.0;
/// Underline position and thickness below the baseline, in ems: the core-14 AFM values.
const UNDERLINE: (f64, f64) = (0.1, 0.05);
/// Strike-through height above the baseline as a fraction of the face's ascender.
const STRIKE_OF_ASCENDER: f64 = 0.35;

/// How the text is laid out in text space (x along the baseline, y down), in text units.
struct Layout {
    face: Std14,
    em: f64,
    /// The face's ascender, in ems: the strike-through position is measured from it.
    asc: f64,
    /// Ascent and descent of the Windows character cell, in ems: top and bottom alignment
    /// and the background box are measured from these.
    cell_asc: f64,
    cell_desc: f64,
    codes: Vec<u8>,
    /// Advance after each of `codes`.
    advances: Vec<f64>,
    /// Whether the file gave advances (they are written as `TJ` adjustments).
    explicit: bool,
}

/// The standard-14 face a font is drawn in: by family name, weight and slant.
pub(crate) fn choose_face(font: &Font) -> Std14 {
    let family = font.family.to_ascii_lowercase();
    let has = |names: &[&str]| names.iter().any(|n| family.contains(n));
    let bold = font.weight >= 600;
    let kind = if has(&["courier", "consolas", "mono", "lucida console", "terminal", "fixed"]) && !has(&["monotype"]) {
        2
    } else if !has(&["sans", "arial", "helvet", "verdana", "tahoma", "calibri", "segoe", "gothic"])
        && has(&["times", "serif", "georgia", "garamond", "palatino", "cambria", "book antiqua", "century", "roman", "minion"])
    {
        1
    } else {
        0
    };
    match (kind, bold, font.italic) {
        (2, false, false) => Std14::Courier,
        (2, true, false) => Std14::CourierBold,
        (2, false, true) => Std14::CourierOblique,
        (2, true, true) => Std14::CourierBoldOblique,
        (1, false, false) => Std14::TimesRoman,
        (1, true, false) => Std14::TimesBold,
        (1, false, true) => Std14::TimesItalic,
        (1, true, true) => Std14::TimesBoldItalic,
        (_, false, false) => Std14::Helvetica,
        (_, true, false) => Std14::HelveticaBold,
        (_, false, true) => Std14::HelveticaOblique,
        (_, true, true) => Std14::HelveticaBoldOblique,
    }
}

/// The published core-14 ascender and descender of a face, in ems.
fn ascent_descent(face: Std14) -> (f64, f64) {
    if face.is_fixed_pitch() {
        (0.629, 0.157)
    } else if matches!(face, Std14::TimesRoman | Std14::TimesBold | Std14::TimesItalic | Std14::TimesBoldItalic) {
        (0.683, 0.217)
    } else {
        (0.718, 0.207)
    }
}

/// The ascent and descent of the Windows character cell of the Arial, Times New Roman and
/// Courier New faces these standard faces stand in for, in ems.
fn cell_ascent_descent(face: Std14) -> (f64, f64) {
    if face.is_fixed_pitch() {
        (0.833, 0.300)
    } else if matches!(face, Std14::TimesRoman | Std14::TimesBold | Std14::TimesItalic | Std14::TimesBoldItalic) {
        (0.891, 0.216)
    } else {
        (0.905, 0.212)
    }
}

impl Layout {
    /// The layout of `text` at the font's size, or `None` when the size is not a usable number.
    /// The second value counts characters WinAnsi could not hold.
    fn new(t: &craft_metafile::Text) -> Option<(Self, usize)> {
        let face = choose_face(&t.font);
        let (asc, _) = ascent_descent(face);
        let (cell_asc, cell_desc) = cell_ascent_descent(face);
        let h = f64::from(t.font.height);
        let em = if h == 0.0 {
            DEFAULT_EM
        } else if h < 0.0 {
            -h
        } else {
            h / (cell_asc + cell_desc)
        };
        if !em.is_finite() || em <= 0.0 || em > 1.0e6 {
            return None;
        }
        let (mut codes, mut advances, mut replaced) = (Vec::new(), Vec::new(), 0usize);
        for (i, c) in t.text.chars().enumerate() {
            let control = c.is_control() && c != '\t';
            // A control character keeps the advance the file gives it, drawn as a space.
            if control && t.dx.get(i).is_none() {
                continue;
            }
            let code = if control { Some(b' ') } else { win_ansi_char(c) };
            let code = code.unwrap_or_else(|| {
                replaced = replaced.saturating_add(1);
                b'?'
            });
            let advance = t.dx.get(i).map_or_else(|| face.width(code) * em / 1000.0, |d| f64::from(*d));
            codes.push(code);
            advances.push(if advance.is_finite() { advance } else { 0.0 });
        }
        Some((Self { face, em, asc, cell_asc, cell_desc, codes, advances, explicit: !t.dx.is_empty() }, replaced))
    }

    fn width(&self) -> f64 {
        self.advances.iter().sum()
    }
}

impl Emitter<'_> {
    /// A string, drawn with its reference point at the text-space origin of its transform.
    pub(crate) fn text_item(&mut self, item: &PlacedItem) -> Result<(), EmfImportError> {
        let PlacedItem::Text { index, transform, clip, region, clips } = item else { return Ok(()) };
        let Some(Item::Text(t)) = self.pic.items.get(*index) else { return Ok(()) };
        // The reader decodes symbol-font bytes into U+F000..=U+F0FF, whatever charset is recorded.
        let symbol = t.font.charset == SYMBOL_CHARSET || t.text.chars().any(|c| ('\u{F000}'..='\u{F0FF}').contains(&c));
        let skip = symbol || t.color[3] == 0;
        let laid = if skip { None } else { Layout::new(t) };
        let Some((lay, replaced)) = laid else {
            self.notes.text_skipped = self.notes.text_skipped.saturating_add(usize::from(t.color[3] != 0));
            return Ok(());
        };
        if lay.codes.is_empty() {
            return Ok(());
        }
        self.notes.fonts_substituted = self.notes.fonts_substituted.saturating_add(1);
        self.notes.characters_replaced = self.notes.characters_replaced.saturating_add(replaced);
        let font = self.font_object(lay.face)?;
        let fname = self.canvas.name(Res::Font, font);
        let width = lay.width();
        let x0 = match t.h_align {
            HAlign::Left => 0.0,
            HAlign::Center => -width / 2.0,
            HAlign::Right => -width,
        };
        let baseline = match t.v_align {
            VAlign::Top => lay.cell_asc * lay.em,
            VAlign::Baseline => 0.0,
            VAlign::Bottom => -lay.cell_desc * lay.em,
        };
        self.begin(region.as_ref(), clips);
        if let Some(c) = clip {
            for v in [c.x0, c.y0, c.width(), c.height()] {
                self.canvas.num(v);
            }
            self.canvas.op("re");
            self.canvas.op("W");
            self.canvas.op("n");
        }
        let m = transform.as_coeffs();
        let cell = [x0, baseline - lay.cell_asc * lay.em, width, (lay.cell_asc + lay.cell_desc) * lay.em];
        if let Some(bg) = t.background.filter(|c| c[3] > 0) {
            self.text_box(m, cell, bg)?;
        }
        if t.font.underline {
            let (pos, thick) = UNDERLINE;
            self.text_box(m, [x0, baseline + pos * lay.em, width, thick * lay.em], t.color)?;
        }
        if t.font.strike {
            let h = lay.em * 0.05;
            self.text_box(m, [x0, baseline - lay.asc * lay.em * STRIKE_OF_ASCENDER - h / 2.0, width, h], t.color)?;
        }
        self.alpha(t.color[3])?;
        self.canvas.colour(t.color, false);
        self.show(&fname, &lay, m, (x0, baseline));
        self.end();
        Ok(())
    }

    /// Fill a rectangle `[x, y, w, h]` given in text space, in its own colour and alpha.
    fn text_box(&mut self, m: [f64; 6], r: [f64; 4], colour: [u8; 4]) -> Result<(), EmfImportError> {
        self.canvas.op("q");
        self.alpha(colour[3])?;
        self.canvas.colour(colour, false);
        self.canvas.cm(m);
        for v in r {
            self.canvas.num(v);
        }
        self.canvas.op("re");
        self.canvas.op("f");
        self.canvas.op("Q");
        Ok(())
    }

    /// `BT ... ET` for the glyphs, with the file's advances as `TJ` adjustments.
    fn show(&mut self, font: &[u8], lay: &Layout, m: [f64; 6], (x0, y0): (f64, f64)) {
        let [a, b, c, d, e, f] = m;
        self.canvas.op("BT");
        self.canvas.name_op(font, &format!("{} Tf", fmt(lay.em)));
        // Text space has y down and a glyph's y runs up, so the second axis is negated.
        for v in [a, b, -c, -d] {
            self.canvas.scale_num(v);
        }
        for v in [a * x0 + c * y0 + e, b * x0 + d * y0 + f] {
            self.canvas.num(v);
        }
        self.canvas.op("Tm");
        if lay.explicit {
            self.canvas.out.push(b'[');
            for (code, advance) in lay.codes.iter().zip(&lay.advances) {
                let natural = lay.face.width(*code) * lay.em / 1000.0;
                self.canvas.out.extend_from_slice(format!("<{code:02X}>").as_bytes());
                // A TJ number moves the next glyph left by that many thousandths of the size.
                self.canvas.num((natural - advance) * 1000.0 / lay.em);
            }
            self.canvas.out.extend_from_slice(b"] TJ\n");
        } else {
            let hex: String = lay.codes.iter().map(|c| format!("{c:02X}")).collect();
            self.canvas.out.extend_from_slice(format!("<{hex}> Tj\n").as_bytes());
        }
        self.canvas.op("ET");
    }

    /// The Type 1 font dictionary of a standard-14 face, shared by every string in it.
    fn font_object(&mut self, face: Std14) -> Result<ObjRef, EmfImportError> {
        if let Some(id) = self.fonts.get(&(face as usize)) {
            return Ok(*id);
        }
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), name(b"Font"));
        d.set(b"Subtype".to_vec(), name(b"Type1"));
        d.set(b"BaseFont".to_vec(), name(face.base_font().as_bytes()));
        d.set(b"Encoding".to_vec(), name(b"WinAnsiEncoding"));
        let id = self.table.push(Object::Dict(d))?;
        self.fonts.insert(face as usize, id);
        Ok(id)
    }
}

fn fmt(v: f64) -> String {
    let mut out = Vec::new();
    write_number(&mut out, v);
    String::from_utf8_lossy(&out).into_owned()
}
