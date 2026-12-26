use super::layout::{
    Piece, arabic_error, hebrew_error, is_arabic, is_hebrew, is_thai, latin_encoding, latin_width, norm, shaped_layout, text_rect, thai_error,
    wrapped,
};
use super::types::{AddedText, Align, Family, Ink};
use super::{
    Content, Dict, Document, EditError, GlyphError, GlyphOutline, Object, PdfString, ShapedScript, Stream, align_code, literal, matrix_number, n,
    shaped_glyph, win_ansi,
};
use pdfcraft_fonts::LatinEncoding;
use pdfcraft_fonts::shaped_text::{self, ShapedFonts};

/// The standard font dict `t` is drawn with, but for the `/ToUnicode` a `latin` encoding also
/// needs ([`latin_font`] adds it). With `latin` ([`latin_encoding`], #2098) the Central European
/// letters get codes of their own through `/Differences`, and the font carries their widths by
/// code: a widely used viewer takes neither widths nor text from the glyph names, so it drew the
/// letters on top of one another and copied them without their accents (review on #3076).
fn standard_font(t: &AddedText, latin: Option<&LatinEncoding>) -> Dict {
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name(t.family.base_font(t.bold, t.italic)));
    if let Some(e) = latin {
        let mut differences = Vec::new();
        for (code, glyph) in e.differences() {
            differences.push(Object::Int(i64::from(code)));
            differences.push(Object::name(glyph));
        }
        let mut encoding = Dict::new();
        encoding.set(b"Type".to_vec(), Object::name("Encoding"));
        encoding.set(b"BaseEncoding".to_vec(), Object::name("WinAnsiEncoding"));
        encoding.set(b"Differences".to_vec(), Object::Array(differences));
        font.set(b"Encoding".to_vec(), Object::Dict(encoding));
        font.set(b"FirstChar".to_vec(), Object::Int(0));
        font.set(b"LastChar".to_vec(), Object::Int(255));
        let face = t.family.std14(t.bold, t.italic);
        font.set(b"Widths".to_vec(), Object::Array(e.widths(face).into_iter().map(Object::Real).collect()));
    } else if t.family != Family::Courier || !t.text.is_ascii() {
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    }
    font
}

/// [`standard_font`] with its `/ToUnicode` CMap added to `doc` when `latin` needs one.
fn latin_font(doc: &mut Document, t: &AddedText, latin: Option<&LatinEncoding>) -> Dict {
    let mut font = standard_font(t, latin);
    if let Some(e) = latin {
        let cmap = doc.add(Object::Stream(Stream::flate(Dict::new(), e.to_unicode().as_bytes())));
        font.set(b"ToUnicode".to_vec(), Object::Ref(cmap));
    }
    font
}

/// Whether `found` (a value on the page, perhaps indirect) is `want`, a value we would write:
/// numbers alike whatever their type (a width written `278` reads back as an integer), arrays
/// and dictionaries entry by entry, `depth` levels deep at most.
fn same_value(doc: &Document, found: &Object, want: &Object, depth: u8) -> bool {
    let Some(depth) = depth.checked_sub(1) else { return false };
    let found = doc.resolve(found);
    match (&*found, want) {
        (Object::Dict(f), Object::Dict(w)) => {
            f.len() == w.len() && w.iter().all(|(key, value)| f.get(key).is_some_and(|v| same_value(doc, v, value, depth)))
        }
        (Object::Array(f), Object::Array(w)) => f.len() == w.len() && f.iter().zip(w).all(|(v, value)| same_value(doc, v, value, depth)),
        (f, w) => match (f.as_f64(), w.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-6,
            _ => f == w,
        },
    }
}

/// The resource name for `t`'s standard font (`latin`: its encoding, see [`latin_encoding`]): a
/// name already on the page (`taken`) when that font is the one we would write, else a free one.
fn font_name(doc: &Document, t: &AddedText, latin: Option<&LatinEncoding>, taken: &Dict) -> String {
    let face = format!("PCF{}", t.family.base_font(t.bold, t.italic).replace('-', ""));
    // Each set of Central European letters has a font entry of its own, so items with other
    // letters never redraw one another's codes (#2098).
    let base = match latin {
        Some(e) => format!("{face}L{}", e.tag()),
        None => face,
    };
    let font = standard_font(t, latin);
    let to_unicode = latin.map(LatinEncoding::to_unicode);
    let mut name = base.clone();
    let mut suffix = 0usize;
    // A PDF may already use our preferred name for a different font or encoding. Reuse only
    // the exact font we would write, its entries in any order, so repeated edits do not
    // accumulate new resources. A Latin font's `/ToUnicode` must hold the CMap we would write.
    let same = |f: &Object| {
        let resolved = doc.resolve(f);
        let Some(d) = resolved.as_dict() else { return false };
        let cmap = match &to_unicode {
            None => d.get(b"ToUnicode").is_none(),
            Some(want) => d.get(b"ToUnicode").is_some_and(
                |c| matches!(&*doc.resolve(c), Object::Stream(s) if s.decoded_within(64 * 1024).is_ok_and(|b| b[..] == *want.as_bytes())),
            ),
        };
        let own = d.iter().filter(|(key, _)| key.as_slice() != b"ToUnicode").count();
        cmap && own == font.len() && font.iter().all(|(key, value)| d.get(key).is_some_and(|v| same_value(doc, v, value, 4)))
    };
    while taken.get(name.as_bytes()).is_some_and(|f| !same(f)) {
        suffix = suffix.saturating_add(1);
        name = format!("{base}{suffix}");
    }
    name
}

#[cfg(test)]
pub(super) use pdfcraft_fonts::shaped_text::GLYPHS_PER_FONT;

/// A line of a shaped-text item after layout: its text, whether its paragraph runs right to left,
/// its paragraph, its pieces in drawing order and its width at the item's size.
pub(super) type LaidLine = (String, bool, usize, Vec<Piece>, f64);

/// Where line `i` (`w` wide unstretched, with `spaces` spaces) starts in the box `r`, and its word
/// spacing. `paragraphs` holds each line's paragraph: a line takes its paragraph's alignment, and
/// every line of a justified paragraph but its last is stretched to the box's width.
fn placed(t: &AddedText, r: [f64; 4], paragraphs: &[usize], i: usize, w: f64, spaces: usize, rtl: bool) -> (f64, f64) {
    let paragraph = paragraphs.get(i).copied().unwrap_or(0);
    let align = t.paragraph_align(paragraph);
    let ends_paragraph = paragraphs.get(i + 1) != Some(&paragraph);
    let tw = if align == Align::Justify && !ends_paragraph && spaces > 0 { ((r[2] - r[0]) - w).max(0.0) / spaces as f64 } else { 0.0 };
    let x = match align {
        // A right-to-left paragraph's unstretched last line ends at the right edge.
        Align::Justify if rtl => r[2] - w - tw * spaces as f64,
        Align::Left | Align::Justify => r[0],
        Align::Center => r[0] + ((r[2] - r[0]) - w) / 2.0,
        Align::Right => r[2] - w,
    };
    (x, tw)
}

/// Draw a text item that has Arabic, Hebrew or Thai in it. Each line is laid out in display order; their glyphs
/// come from Type 3 fonts drawn from the craft-fonts face's outlines (no font file is embedded),
/// with a ToUnicode map for copy and search. Other text uses the item's standard font.
fn draw_shaped(doc: &mut Document, t: &AddedText, taken: &Dict, fonts: &mut Dict, out: &mut Vec<u8>) -> Result<(), EditError> {
    let laid = wrapped(t)
        .into_iter()
        .map(|(line, rtl, paragraph)| shaped_layout(t, &line, rtl).map(|(pieces, w)| (line, rtl, paragraph, pieces, w)))
        .collect::<Result<Vec<_>, _>>()?;
    draw_laid_shaped(doc, t, &laid, taken, fonts, out, shaped_glyph)
}

/// [`draw_shaped`] for lines that are already laid out. `outline` is the source of glyph outlines
/// for a script's face (the craft-fonts faces, or a stand-in in tests).
pub(super) fn draw_laid_shaped(
    doc: &mut Document,
    t: &AddedText,
    laid: &[LaidLine],
    taken: &Dict,
    fonts: &mut Dict,
    out: &mut Vec<u8>,
    outline: impl Fn(ShapedScript, u32) -> Result<GlyphOutline, GlyphError>,
) -> Result<(), EditError> {
    let r = text_rect(t);
    // Shaped text has a letter the standard fonts lack, so it never has a Latin encoding: its
    // Latin runs are WinAnsi, or drawn with the bundled Inter face below.
    let latin = font_name(doc, t, None, taken);
    let shaped =
        ShapedFonts::new(shaped_text::clusters(laid.iter().map(|(_, _, _, pieces, _)| pieces.as_slice())), outline, taken, fonts, "PCAr", &mut |o| {
            Object::Ref(doc.add(o))
        })
        .map_err(|(e, c)| match c.script {
            ShapedScript::Arabic => arabic_error(e, &c.text),
            ShapedScript::Hebrew => hebrew_error(e, &c.text),
            ShapedScript::Thai => thai_error(e, &c.text),
            ShapedScript::Latin => EditError::Invalid(pdfcraft_fonts::shaped_text::latin_message(e, &c.text)),
        })?;
    // A run the shaped layout leaves as a `Piece::Latin` but that WinAnsi cannot encode (Greek or
    // Cyrillic) is drawn with the bundled Inter face, embedded, so it is not silently lost to
    // WinAnsi `?`. The face is added only when a run needs it, so pure Hebrew stays as before.
    const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let needs = laid.iter().any(|(_, _, _, pieces, _)| pieces.iter().any(|p| matches!(p, Piece::Latin(s) if piece_needs_inter_face(s))));
    let inter: Option<(String, pdfcraft_fonts::pdf::Metrics)> = if needs {
        match pdfcraft_fonts::document_latin_fonts(t.bold).into_iter().next() {
            Some(face) => {
                seed_full_fonts(fonts, taken);
                let name = pdfcraft_fonts::embedding::embed(doc, fonts, face.bytes, face.family).map_err(EditError::Invalid)?;
                let font = fonts.reference(name.as_bytes()).ok_or_else(|| EditError::Invalid("the bundled face could not be added".into()))?;
                let dict = doc.dict(&Object::Ref(font)).ok_or_else(|| EditError::Invalid("the bundled face could not be read".into()))?;
                let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(doc, &dict);
                Some((name, metrics))
            }
            None => None,
        }
    } else {
        None
    };
    out.extend(format!("BT {}\n", t.fill_op()).bytes());
    if t.char_spacing != 0.0 {
        out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
    }
    let paragraphs: Vec<usize> = laid.iter().map(|(_, _, p, ..)| *p).collect();
    for (i, (line, rtl, _, pieces, w)) in laid.iter().enumerate() {
        // Shaped glyphs are painted in visual order. Keep the original line's typing order
        // explicitly, including marks, ligatures, digits and mixed-script punctuation.
        let logical: String = line.encode_utf16().map(|u| format!("{u:04X}")).collect();
        out.extend(format!("/Span <</ActualText <FEFF{logical}>>> BDC\n").bytes());
        let spaces = line.matches(' ').count();
        let (x, tw) = placed(t, r, &paragraphs, i, *w, spaces, *rtl);
        let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
        let mut pen = x;
        let mut current = None;
        for piece in pieces {
            match piece {
                Piece::Latin(s) => {
                    // A run WinAnsi cannot encode (Greek or Cyrillic) is drawn with the bundled Inter
                    // face; every other run stays on the standard font as before.
                    let inter_pick = inter.as_ref().filter(|_| piece_needs_inter_face(s));
                    // The face has no soft hyphen: draw it as a hyphen, as `draw_inter_face` does.
                    let encoded = inter_pick.as_ref().and_then(|(_, m)| m.encode(&s.replace('\u{ad}', "-")));
                    if let (Some((name, metrics)), Some(encoded)) = (inter_pick, encoded) {
                        out.extend(format!("/{name} {} Tf {} Tw 1 0 0 1 {} {} Tm <", n(t.size), n(tw), n(pen), n(y)).bytes());
                        for &b in &encoded {
                            out.push(HEX_DIGITS[(b >> 4) as usize]);
                            out.push(HEX_DIGITS[(b & 0x0F) as usize]);
                        }
                        out.extend_from_slice(b"> Tj\n");
                        let glyph_w: f64 = metrics.codes(&encoded).iter().map(|(c, _)| metrics.width(*c) * t.size).sum();
                        pen += glyph_w + t.char_spacing * s.chars().count() as f64 + tw * s.matches(' ').count() as f64;
                        current = None;
                    } else {
                        out.extend(format!("/{latin} {} Tf {} Tw 1 0 0 1 {} {} Tm ", n(t.size), n(tw), n(pen), n(y)).bytes());
                        out.extend(literal(&win_ansi(s)));
                        out.extend_from_slice(b" Tj\n");
                        current = None;
                        pen += latin_width(t, s) + tw * s.matches(' ').count() as f64;
                    }
                }
                Piece::Shaped(clusters) => pen = shaped.show(out, clusters, pen, y, t.size, t.char_spacing, tw, &mut current),
            }
        }
        out.extend_from_slice(b"EMC\n");
    }
    out.extend_from_slice(b"ET\n");
    Ok(())
}

/// Wrap each paragraph using advances from the face that will actually draw it.
fn wrap_measured(t: &AddedText, measure: impl Fn(&str) -> Result<f64, EditError>) -> Result<Vec<(String, usize)>, EditError> {
    let width = (t.rect[2] - t.rect[0]).abs().max(t.size);
    let space = if t.text.contains(' ') { measure(" ")? } else { 0.0 };
    let mut out = Vec::new();
    for (paragraph, text) in t.text.split('\n').enumerate() {
        let mut words = text.split(' ');
        let mut line = words.next().unwrap_or_default().to_string();
        let mut line_width = measure(&line)?;
        for word in words {
            let word_width = measure(word)?;
            if !line.is_empty() && line_width + space + word_width > width {
                out.push((std::mem::take(&mut line), paragraph));
                line_width = 0.0;
            } else {
                line.push(' ');
                line_width += space;
            }
            line.push_str(word);
            line_width += word_width;
        }
        out.push((line, paragraph));
    }
    Ok(out)
}

/// Shape complex text with the selected PDF font program. The output CIDs map to
/// shaped glyphs. ActualText keeps each line in logical Unicode order for copying.
fn draw_selected_shaped(doc: &mut Document, t: &AddedText, taken: &Dict, font: &Dict, mut out: Vec<u8>) -> Result<DrawnItem, EditError> {
    use pdfcraft_fonts::source_shaping::{ShapedRun, shape};
    let bytes = pdfcraft_fonts::pdf::embedded_sfnt(doc, font)
        .ok_or_else(|| EditError::Invalid("the selected PDF font has no embedded font program for shaping; choose an installed font".into()))?;
    let width = |run: &ShapedRun| run.advance * t.size + t.char_spacing * run.glyphs.iter().filter(|g| !g.text.is_empty()).count() as f64;
    let lines = wrap_measured(t, |word| shape(&bytes, word).map(|run| width(&run)).map_err(EditError::Invalid))?;
    let runs = lines.iter().map(|(line, _)| shape(&bytes, line).map_err(EditError::Invalid)).collect::<Result<Vec<_>, _>>()?;
    let mappings: Vec<_> = runs.iter().flat_map(|run| run.glyphs.iter().map(|g| (g.text.clone(), g.id))).collect();
    let mut fonts = Dict::new();
    let family = font.get(b"BaseFont").and_then(Object::as_name).and_then(|name| std::str::from_utf8(name).ok()).unwrap_or("Selected");
    let embedded = pdfcraft_fonts::embedding::embed_mapping(doc, &mut fonts, &bytes, family, &mappings).map_err(EditError::Invalid)?;
    let program = fonts.get(embedded.as_bytes()).cloned().ok_or_else(|| EditError::Invalid("missing shaped font".into()))?;
    // Own only the mapping for this item. The selected page resource remains available
    // to other items after this one is removed. own_fonts cleans up our PCAr names.
    let resource = crate::text::unique_font_name(taken, "PCArSource");
    let mut used = Dict::new();
    used.set(resource.as_bytes().to_vec(), program);
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(used));
    let mut rect = norm(t.rect);
    rect[1] = rect[3] - runs.len().max(1) as f64 * t.size * 1.2;
    let paragraphs: Vec<_> = lines.iter().map(|(_, paragraph)| *paragraph).collect();
    let mut cid = 0;
    for (i, ((line, _), run)) in lines.iter().zip(&runs).enumerate() {
        let rtl = unicode_bidi::get_base_direction(line.as_str()) == unicode_bidi::Direction::Rtl;
        let (x, word_spacing) = placed(t, rect, &paragraphs, i, width(run), line.matches(' ').count(), rtl);
        let y = rect[3] - (i as f64 * 1.2 + 0.95) * t.size;
        let logical: String = line.encode_utf16().map(|unit| format!("{unit:04X}")).collect();
        out.extend(format!("/Span <</ActualText <FEFF{logical}>>> BDC\nBT /{resource} {} Tf {}\n", n(t.size), t.fill_op()).bytes());
        let mut extra = 0.0;
        let mut after_cluster = 0.0;
        for glyph in &run.glyphs {
            if !glyph.text.is_empty() {
                extra += after_cluster;
                after_cluster = t.char_spacing + word_spacing * glyph.text.matches(' ').count() as f64;
            }
            let gx = x + glyph.position[0] * t.size + extra;
            let gy = y + glyph.position[1] * t.size;
            cid += 1;
            out.extend(format!("1 0 0 1 {} {} Tm <{cid:04X}> Tj\n", n(gx), n(gy)).bytes());
        }
        out.extend_from_slice(b"ET\nEMC\n");
    }
    out.extend_from_slice(b"Q\n");
    Ok(DrawnItem { stream: out, resources: res, custom_rect: Some(rect) })
}

/// Content and resources produced by drawing an added item.
pub(super) struct DrawnItem {
    /// Content stream operations.
    pub stream: Vec<u8>,
    /// Added resources for fonts or images.
    pub resources: Dict,
    /// Adjusted bounding box if drawn with custom font metrics.
    pub custom_rect: Option<[f64; 4]>,
}

/// Whether `t` has a character its standard font can't draw, which the bundled Inter face draws:
/// the text is set in the embedded face, as `doc_create` does. The Central European letters the
/// chosen face carries stay in that face ([`latin_encoding`], #2098), so this is Greek, Cyrillic,
/// the comma-below letters, those letters in Courier, or more of them than codes to spare, and the
/// whole text then goes to the Inter face. Arabic, Hebrew and Thai go to their own shaped face (or
/// are drawn as `?` when it's missing), not the Inter face.
fn needs_inter_face(t: &AddedText) -> bool {
    latin_encoding(t).is_none()
        && t.text
            .chars()
            .any(|c| !matches!(c, '\n' | '\r') && !pdfcraft_fonts::win_ansi_encodable(c) && !is_arabic(c) && !is_hebrew(c) && !is_thai(c))
}

/// Whether a run the shaped layout leaves as a `Piece::Latin` must be drawn with the bundled Inter
/// face instead of WinAnsi: it holds a character WinAnsi cannot encode that the shaped face does
/// not shape (Greek or Cyrillic). WinAnsi-encodable and shaped-script runs stay on WinAnsi.
fn piece_needs_inter_face(s: &str) -> bool {
    s.chars().any(|c| !matches!(c, '\n' | '\r') && !pdfcraft_fonts::win_ansi_encodable(c) && !is_arabic(c) && !is_hebrew(c) && !is_thai(c))
}

/// Copy the page's own `PCFull*` fonts into `fonts` before the bundled face is embedded. `embed`
/// names a new resource by looking only at the dict it is given, so an empty dict always yields
/// `PCFull0`, which `write` would then set over a different font the page already has under that
/// name. Seeded, it picks a free name, or reuses an identical face already on the page.
fn seed_full_fonts(fonts: &mut Dict, taken: &Dict) {
    for (key, value) in taken.iter().filter(|(key, _)| key.starts_with(b"PCFull")) {
        fonts.set(key.to_vec(), value.clone());
    }
}

/// Draw `t` with the bundled Inter face, embedded: its real outlines, for the Latin, Greek and
/// Cyrillic letters WinAnsiEncoding lacks. A soft hyphen is drawn as a hyphen, as the face has
/// no glyph for it.
fn draw_inter_face(doc: &mut Document, t: &AddedText, taken: &Dict, mut out: Vec<u8>) -> Result<DrawnItem, EditError> {
    let face = pdfcraft_fonts::document_latin_fonts(t.bold)
        .into_iter()
        .next()
        .ok_or_else(|| EditError::Invalid("this build has no bundled Latin, Greek and Cyrillic face".into()))?;
    let mut fonts = Dict::new();
    seed_full_fonts(&mut fonts, taken);
    let name = pdfcraft_fonts::embedding::embed(doc, &mut fonts, face.bytes, face.family).map_err(EditError::Invalid)?;
    let font = fonts.reference(name.as_bytes()).ok_or_else(|| EditError::Invalid("the bundled face could not be added".into()))?;
    let dict = doc.dict(&Object::Ref(font)).ok_or_else(|| EditError::Invalid("the bundled face could not be read".into()))?;
    let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(doc, &dict);
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    // A soft hyphen is drawn as a hyphen: the face has no glyph for it.
    let show = |s: &str| s.chars().map(|c| if c == '\u{ad}' { '-' } else { c }).collect::<String>();
    let all = wrap_measured(t, |s| {
        let encoded = metrics.encode(&show(s)).ok_or_else(|| {
            let missing = s.chars().find(|c| metrics.encode(&show(&c.to_string())).is_none()).unwrap_or('?');
            EditError::Invalid(format!("the bundled Inter face can't show U+{:04X}", u32::from(missing)))
        })?;
        Ok(metrics.codes(&encoded).iter().map(|(code, _)| metrics.width(*code) * t.size).sum::<f64>() + t.char_spacing * s.chars().count() as f64)
    })?;
    let norm_r = norm(t.rect);
    let h = all.len().max(1) as f64 * t.size * 1.2;
    let r = [norm_r[0], norm_r[3] - h, norm_r[2], norm_r[3]];
    // Painted like standard-font text: its gray or CMYK ink when it has one, else RGB.
    out.extend_from_slice(b"BT ");
    out.extend(pdfcraft_content::serialize_ops(&[pdfcraft_content::Op::new("Tf", vec![Object::name(name.as_str()), Object::Real(t.size)])]));
    out.extend(format!("{}\n", t.fill_op()).bytes());
    if t.char_spacing != 0.0 {
        out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
    }
    let paragraphs: Vec<usize> = all.iter().map(|(_, p)| *p).collect();
    const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    for (i, (line, _)) in all.iter().enumerate() {
        let encoded = metrics.encode(&show(line)).ok_or_else(|| {
            let unencodable = line.chars().find(|c| metrics.encode(&show(&c.to_string())).is_none()).unwrap_or('?');
            EditError::Invalid(format!("the bundled Inter face cannot show '{unencodable}' (U+{:04X})", u32::from(unencodable)))
        })?;
        let glyph_w: f64 = metrics.codes(&encoded).iter().map(|(c, _)| metrics.width(*c) * t.size).sum();
        let w = glyph_w + t.char_spacing * line.chars().count() as f64;
        let spaces = line.matches(' ').count();
        let (x, tw) = placed(t, r, &paragraphs, i, w, spaces, false);
        let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
        out.extend(format!("1 0 0 1 {} {} Tm {} Tw <", n(x), n(y), n(tw)).bytes());
        for &b in &encoded {
            out.push(HEX_DIGITS[(b >> 4) as usize]);
            out.push(HEX_DIGITS[(b & 0x0F) as usize]);
        }
        out.extend_from_slice(b"> Tj\n");
    }
    out.extend_from_slice(b"ET\n");
    out.extend_from_slice(b"Q\n");
    Ok(DrawnItem { stream: out, resources: res, custom_rect: Some(r) })
}

/// Content and resources for an item; `view` maps display space to user space. `taken` holds the
/// page's font names. `existing`: the item is being replaced, so a build without the Arabic or
/// Hebrew face keeps drawing that text as `?`, as before it was supported, rather than refusing to
/// move it.
pub(super) fn draw(doc: &mut Document, c: &Content, view: [f64; 6], taken: &Dict, existing: bool) -> Result<DrawnItem, EditError> {
    let mut res = Dict::new();
    let mut out = format!(
        "q {} {} {} {} {} {} cm\n",
        matrix_number(view[0]),
        matrix_number(view[1]),
        matrix_number(view[2]),
        matrix_number(view[3]),
        matrix_number(view[4]),
        matrix_number(view[5])
    )
    .into_bytes();
    match c {
        Content::Text(t) => {
            if let Some(resource) = &t.font_resource {
                let font_obj = taken
                    .get(resource.as_bytes())
                    .cloned()
                    .ok_or_else(|| EditError::Invalid(format!("font resource /{resource} not found on page")))?;
                let font_dict = doc
                    .resolve(&font_obj)
                    .as_dict()
                    .cloned()
                    .ok_or_else(|| EditError::Invalid(format!("font resource /{resource} is not a dictionary")))?;
                if pdfcraft_fonts::source_shaping::required(&t.text) {
                    return draw_selected_shaped(doc, t, taken, &font_dict, out);
                }
                let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(doc, &font_dict);
                let mut fonts = Dict::new();
                fonts.set(resource.as_bytes().to_vec(), font_obj);
                res.set(b"Font".to_vec(), Object::Dict(fonts));
                let all = wrap_measured(t, |s| {
                    let encoded = metrics.encode(s).ok_or_else(|| {
                        let missing = s.chars().find(|c| metrics.encode(&c.to_string()).is_none()).unwrap_or('?');
                        EditError::Invalid(format!("the selected font /{resource} cannot show U+{:04X}", u32::from(missing)))
                    })?;
                    Ok(metrics.codes(&encoded).iter().map(|(code, _)| metrics.width(*code) * t.size).sum::<f64>()
                        + t.char_spacing * s.chars().count() as f64)
                })?;
                let norm_r = norm(t.rect);
                let h = all.len().max(1) as f64 * t.size * 1.2;
                let r = [norm_r[0], norm_r[3] - h, norm_r[2], norm_r[3]];
                // Painted like standard-font text: its gray or CMYK ink when it has one, else RGB.
                out.extend_from_slice(b"BT ");
                out.extend(pdfcraft_content::serialize_ops(&[pdfcraft_content::Op::new(
                    "Tf",
                    vec![Object::name(resource.as_str()), Object::Real(t.size)],
                )]));
                out.extend(format!("{}\n", t.fill_op()).bytes());
                if t.char_spacing != 0.0 {
                    out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
                }
                let paragraphs: Vec<usize> = all.iter().map(|(_, p)| *p).collect();
                const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";
                for (i, (line, _)) in all.iter().enumerate() {
                    let encoded = metrics.encode(line).ok_or_else(|| {
                        let unencodable = line.chars().find(|c| metrics.encode(&c.to_string()).is_none()).unwrap_or('?');
                        EditError::Invalid(format!(
                            "the selected font resource {resource} cannot show '{unencodable}' (U+{:04X})",
                            u32::from(unencodable)
                        ))
                    })?;
                    let glyph_w: f64 = metrics.codes(&encoded).iter().map(|(c, _)| metrics.width(*c) * t.size).sum();
                    let w = glyph_w + t.char_spacing * line.chars().count() as f64;
                    let spaces = line.matches(' ').count();
                    let (x, tw) = placed(t, r, &paragraphs, i, w, spaces, false);
                    let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
                    out.extend(format!("1 0 0 1 {} {} Tm {} Tw <", n(x), n(y), n(tw)).bytes());
                    for &b in &encoded {
                        out.push(HEX_DIGITS[(b >> 4) as usize]);
                        out.push(HEX_DIGITS[(b & 0x0F) as usize]);
                    }
                    out.extend_from_slice(b"> Tj\n");
                }
                out.extend_from_slice(b"ET\n");
                out.extend_from_slice(b"Q\n");
                return Ok(DrawnItem { stream: out, resources: res, custom_rect: Some(r) });
            }
            // Central European letters (č ć đ ł ő …) the standard fonts have but WinAnsi has no
            // code for get codes of their own in `/Differences` (#2098), drawn in the chosen face.
            let latin = latin_encoding(t);
            let name = font_name(doc, t, latin.as_ref(), taken);
            let mut fonts = Dict::new();
            // Reusing a matching name must preserve its existing indirect reference as well
            // as its appearance. Only new names need a resource entry in the merge.
            if !taken.contains(name.as_bytes()) {
                fonts.set(name.clone().into_bytes(), Object::Dict(latin_font(doc, t, latin.as_ref())));
            }
            let face_or_new = |has: fn(char) -> bool, face: bool| t.text.chars().any(has) && (face || !existing);
            if t.text.chars().any(is_thai)
                || face_or_new(is_arabic, pdfcraft_fonts::document_arabic_font().is_some())
                || face_or_new(is_hebrew, pdfcraft_fonts::document_hebrew_font(false).is_some())
            {
                draw_shaped(doc, t, taken, &mut fonts, &mut out)?;
                res.set(b"Font".to_vec(), Object::Dict(fonts));
                out.extend_from_slice(b"Q\n");
                return Ok(DrawnItem { stream: out, resources: res, custom_rect: None });
            }
            if needs_inter_face(t) {
                return draw_inter_face(doc, t, taken, out);
            }
            res.set(b"Font".to_vec(), Object::Dict(fonts));
            let r = text_rect(t);
            out.extend(format!("BT /{name} {} Tf {}\n", n(t.size), t.fill_op()).bytes());
            if t.char_spacing != 0.0 {
                out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
            }
            let all = wrapped(t);
            let paragraphs: Vec<usize> = all.iter().map(|(_, _, p)| *p).collect();
            for (i, (line, ..)) in all.iter().enumerate() {
                let w = latin_width(t, line);
                // Baseline: 0.8 em below the line top.
                let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
                // Justified: word spacing makes every line of a paragraph but its last fill the box.
                let (x, tw) = placed(t, r, &paragraphs, i, w, line.matches(' ').count(), false);
                out.extend(format!("1 0 0 1 {} {} Tm {} Tw ", n(x), n(y), n(tw)).bytes());
                out.extend(literal(&latin.as_ref().map_or_else(|| win_ansi(line), |e| e.encode(line))));
                out.extend_from_slice(b" Tj\n");
            }
            out.extend_from_slice(b"ET\n");
        }
        Content::Image(i) => {
            if !matches!(&*doc.get(i.image), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image")) {
                return Err(EditError::Invalid("not an image".into()));
            }
            let r = norm(i.rect);
            let name = format!("PCImg{}", i.image.num);
            let mut xo = Dict::new();
            xo.set(name.clone().into_bytes(), Object::Ref(i.image));
            res.set(b"XObject".to_vec(), Object::Dict(xo));
            let [a, b, c, d, e, f] = i.matrix().0;
            // Clip to the box: the cropped-away parts stay hidden.
            out.extend(
                format!(
                    "{} {} {} {} re W n {} {} {} {} {} {} cm /{name} Do\n",
                    n(r[0]),
                    n(r[1]),
                    n(r[2] - r[0]),
                    n(r[3] - r[1]),
                    n(a),
                    n(b),
                    n(c),
                    n(d),
                    n(e),
                    n(f)
                )
                .bytes(),
            );
        }
    }
    out.extend_from_slice(b"Q\n");
    Ok(DrawnItem { stream: out, resources: res, custom_rect: None })
}

/// Extracts the parameters of an added item into a `/PCAdded` dictionary.
pub(super) fn params(c: &Content) -> Dict {
    let mut d = Dict::new();
    let arr = |v: &[f64]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
    match c {
        Content::Text(t) => {
            d.set(b"Kind".to_vec(), Object::name("Text"));
            d.set(b"Text".to_vec(), PdfString::text(&t.text));
            d.set(b"Font".to_vec(), Object::name(t.family.base_font(t.bold, t.italic)));
            if let Some(font_resource) = &t.font_resource {
                d.set(b"FontResource".to_vec(), Object::name(font_resource));
            }
            d.set(b"Size".to_vec(), Object::Real(t.size));
            d.set(b"Color".to_vec(), arr(&t.color));
            // The ink beside its RGB look, which a reader that knows no ink keeps showing.
            match t.painted_ink() {
                Some(Ink::Gray(g)) => d.set(b"Gray".to_vec(), Object::Real(g)),
                Some(Ink::Cmyk(c)) => d.set(b"CMYK".to_vec(), arr(&c)),
                None => {}
            }
            d.set(b"Align".to_vec(), Object::Int(align_code(t.align)));
            // Each paragraph's own alignment, or null where it follows /Align.
            let aligns = crate::paragraph_align::tidy(t.aligns.clone(), t.align);
            if !aligns.is_empty() {
                d.set(b"Aligns".to_vec(), Object::Array(aligns.iter().map(|a| a.map_or(Object::Null, |a| Object::Int(align_code(a)))).collect()));
            }
            d.set(b"Rect".to_vec(), arr(&text_rect(t)));
            if t.char_spacing != 0.0 {
                d.set(b"CharSpacing".to_vec(), Object::Real(t.char_spacing));
            }
        }
        Content::Image(i) => {
            d.set(b"Kind".to_vec(), Object::name("Image"));
            d.set(b"Image".to_vec(), Object::Ref(i.image));
            d.set(b"Rect".to_vec(), arr(&norm(i.rect)));
            if i.rotation % 4 != 0 {
                d.set(b"Rotate".to_vec(), Object::Int(i64::from(i.rotation % 4) * 90));
            }
            if i.flip_h {
                d.set(b"FlipH".to_vec(), Object::Bool(true));
            }
            if i.flip_v {
                d.set(b"FlipV".to_vec(), Object::Bool(true));
            }
            if i.crop != [0.0; 4] {
                d.set(b"Crop".to_vec(), arr(&i.crop));
            }
        }
    }
    d
}

/// Existing Thai text uses absolute shaped glyph positions. Reuse Add Text's bounded outline
/// writer instead of trying to embed the matching craft-fonts variable program as a static face.
pub(crate) fn thai_glyph_resources(
    doc: &mut Document,
    fonts: &mut Dict,
    shaped: &pdfcraft_fonts::source_shaping::ShapedRun,
) -> Result<Vec<(String, Vec<u8>)>, EditError> {
    if shaped.glyphs.len() > 65_534 {
        return Err(EditError::Invalid("shaped row exceeds its geometry budget".into()));
    }
    let mut outlines = std::collections::HashMap::new();
    let mut clusters = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut indices = Vec::new();
    for glyph in &shaped.glyphs {
        let id = glyph.id.to_u32();
        let key = (ShapedScript::Thai, id);
        if let std::collections::hash_map::Entry::Vacant(entry) = outlines.entry(key) {
            entry.insert(shaped_glyph(ShapedScript::Thai, id).map_err(|e| thai_error(e, &glyph.text))?);
        }
        let at = *index.entry((id, glyph.text.as_str())).or_insert_with(|| {
            let at = clusters.len();
            let width = outlines.get(&key).map_or(0.0, |g| g.width);
            clusters.push(pdfcraft_fonts::ShapedCluster {
                script: ShapedScript::Thai,
                glyphs: vec![(id, [0.0, 0.0])],
                advance: width,
                text: glyph.text.clone(),
            });
            at
        });
        indices.push(at);
    }
    // Validate all outlines before adding resources. Type 3 character codes are single bytes;
    // shard long rows and return the appropriate resource/code for every positioned glyph.
    let mut names = Vec::new();
    for chunk in clusters.chunks(shaped_text::GLYPHS_PER_FONT) {
        let refs: Vec<_> = chunk.iter().collect();
        let font = shaped_text::add_type3_font(doc, &refs, &outlines);
        doc.update_dict(font, |f| f.set(b"Name".to_vec(), Object::name("PCThai")))?;
        let mut name = format!("PCThai{}", font.num);
        while fonts.contains(name.as_bytes()) {
            name.push('_');
        }
        fonts.set(name.as_bytes().to_vec(), Object::Ref(font));
        names.push(name);
    }
    indices
        .into_iter()
        .map(|at| {
            let name = names.get(at / shaped_text::GLYPHS_PER_FONT).ok_or_else(|| EditError::Invalid("Thai font resource is missing".into()))?;
            let code = u8::try_from(at % shaped_text::GLYPHS_PER_FONT + 1).map_err(|_| EditError::Invalid("Thai glyph limit".into()))?;
            Ok((name.clone(), vec![code]))
        })
        .collect()
}
