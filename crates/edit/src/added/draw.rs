use super::layout::{
    Piece, arabic_error, hebrew_error, inter_run_width, is_bidi_control, is_hebrew, is_thai, latin_width, needs_inter_face, norm, shaped_arabic,
    shaped_layout, text_rect, thai_error, wrapped,
};
use super::types::{AddedText, Align, Family, Ink};
use super::{
    Content, Dict, Document, EditError, GlyphError, GlyphOutline, Object, PdfString, ShapedScript, align_code, literal, matrix_number, n,
    shaped_glyph, win_ansi,
};
use pdfcraft_fonts::{
    shaped_text::{self, ShapedFonts},
    source_shaping::{ShapedRun, shape_directional, shape_paragraph_row},
};
use unicode_bidi::ParagraphBidiInfo;

fn standard_font(t: &AddedText) -> Dict {
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name(t.family.base_font(t.bold, t.italic)));
    if t.family != Family::Courier || !t.text.is_ascii() {
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    }
    font
}

fn font_name(doc: &Document, t: &AddedText, taken: &Dict) -> String {
    let base = format!("PCF{}", t.family.base_font(t.bold, t.italic).replace('-', ""));
    let font = standard_font(t);
    let mut name = base.clone();
    let mut suffix = 0usize;
    // A PDF may already use our preferred name for a different font or encoding. Reuse only
    // the exact font we would write, its entries in any order, so repeated edits do not
    // accumulate new resources.
    let same =
        |f: &Object| doc.resolve(f).as_dict().is_some_and(|d| d.len() == font.len() && font.iter().all(|(key, value)| d.get(key) == Some(value)));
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
/// with a ToUnicode map for copy and search. Other text uses the item's standard font or Inter.
fn draw_shaped(doc: &mut Document, t: &AddedText, taken: &Dict, fonts: &mut Dict, out: &mut Vec<u8>) -> Result<(), EditError> {
    let laid = wrapped(t)
        .into_iter()
        .map(|line| shaped_layout(t, &line.painted, line.rtl, line.inter).map(|(pieces, w)| (line.logical, line.rtl, line.paragraph, pieces, w)))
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
    let latin = font_name(doc, t, taken);
    let clusters = laid.iter().flat_map(|(_, _, _, pieces, _)| pieces).flat_map(|piece| match piece {
        Piece::Shaped(clusters) => clusters.as_slice(),
        _ => &[],
    });
    let shaped = ShapedFonts::new(clusters, outline, taken, fonts, "PCAr", &mut |o| Object::Ref(doc.add(o))).map_err(|(e, c)| match c.script {
        ShapedScript::Arabic => arabic_error(e, &c.text),
        ShapedScript::Hebrew => hebrew_error(e, &c.text),
        ShapedScript::Thai => thai_error(e, &c.text),
        ShapedScript::Latin => EditError::Invalid(pdfcraft_fonts::shaped_text::latin_message(e, &c.text)),
    })?;
    let inter = embed_inter_runs(doc, t, taken, fonts, laid)?;
    out.extend(format!("BT {}\n", t.fill_op()).bytes());
    if t.char_spacing != 0.0 {
        out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
    }
    let paragraphs: Vec<usize> = laid.iter().map(|(_, _, p, ..)| *p).collect();
    for (i, (line, rtl, _, pieces, w)) in laid.iter().enumerate() {
        // Shaped glyphs are painted in visual order. Keep the original line's typing order
        // explicitly, including marks, ligatures, digits and mixed-script punctuation.
        begin_actual_text(out, line);
        let spaces = pieces.iter().map(painted_spaces).sum();
        let (x, tw) = placed(t, r, &paragraphs, i, *w, spaces, *rtl);
        let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
        let mut pen = x;
        let mut current = None;
        for piece in pieces {
            match piece {
                Piece::Latin(s) => {
                    out.extend(format!("/{latin} {} Tf {} Tw 1 0 0 1 {} {} Tm ", n(t.size), n(tw), n(pen), n(y)).bytes());
                    out.extend(literal(&win_ansi(s)));
                    out.extend_from_slice(b" Tj\n");
                    current = None;
                    pen += latin_width(t, s) + tw * s.matches(' ').count() as f64;
                }
                Piece::Shaped(clusters) => pen = shaped.show(out, clusters, pen, y, t.size, t.char_spacing, tw, &mut current),
                Piece::Inter(run) => {
                    let font = inter.as_ref().ok_or_else(|| EditError::Invalid("missing embedded Inter run".into()))?;
                    out.extend(format!("/{} {} Tf\n", font.name, n(t.size)).bytes());
                    let codes = run.glyphs.iter().map(|g| font.codes.get(&(g.id.to_u32(), g.text.as_str())).copied().unwrap_or_default());
                    show_positioned_run(out, t, run, [pen, y], tw, codes);
                    pen += inter_run_width(t, run) + tw * painted_spaces(piece) as f64;
                    current = None;
                }
            }
        }
        out.extend_from_slice(b"EMC\n");
    }
    out.extend_from_slice(b"ET\n");
    Ok(())
}

fn painted_spaces(piece: &Piece) -> usize {
    match piece {
        Piece::Latin(s) => s.matches(' ').count(),
        Piece::Shaped(clusters) => clusters.iter().filter(|c| c.text == " ").count(),
        Piece::Inter(run) => run.glyphs.iter().map(|g| g.text.matches(' ').count()).sum(),
    }
}

struct InterResources<'a> {
    name: String,
    codes: std::collections::HashMap<(u32, &'a str), usize>,
}

fn embed_inter_runs<'a>(
    doc: &mut Document,
    t: &AddedText,
    taken: &Dict,
    fonts: &mut Dict,
    lines: &'a [LaidLine],
) -> Result<Option<InterResources<'a>>, EditError> {
    use std::collections::hash_map::Entry;
    let mut codes = std::collections::HashMap::new();
    let mut mappings = Vec::new();
    let glyphs = lines.iter().flat_map(|(_, _, _, pieces, _)| pieces).flat_map(|piece| match piece {
        Piece::Inter(run) => run.glyphs.as_slice(),
        _ => &[],
    });
    for glyph in glyphs {
        if let Entry::Vacant(entry) = codes.entry((glyph.id.to_u32(), glyph.text.as_str())) {
            if mappings.len() >= 65_534 {
                return Err(EditError::Invalid("shaped font mapping exceeds its budget".into()));
            }
            mappings.push((glyph.text.clone(), glyph.id));
            entry.insert(mappings.len());
        }
    }
    if mappings.is_empty() {
        return Ok(None);
    }
    let face =
        pdfcraft_fonts::document_latin_fonts(t.bold).into_iter().next().ok_or_else(|| EditError::Invalid("missing bundled Inter face".into()))?;
    let mut mapped = Dict::new();
    let embedded = pdfcraft_fonts::embedding::embed_mapping(doc, &mut mapped, face.bytes, face.family, &mappings).map_err(EditError::Invalid)?;
    let font = mapped.get(embedded.as_bytes()).cloned().ok_or_else(|| EditError::Invalid("missing embedded Inter run".into()))?;
    // These CIDs describe this item's runs. Its font is removed when the item is replaced.
    let name = crate::text::unique_font_name(taken, "PCFullInter");
    fonts.set(name.as_bytes().to_vec(), font);
    Ok(Some(InterResources { name, codes }))
}

fn show_positioned_run(out: &mut Vec<u8>, t: &AddedText, run: &ShapedRun, [x, y]: [f64; 2], word_spacing: f64, codes: impl Iterator<Item = usize>) {
    let mut extra = 0.0;
    let mut after_cluster = 0.0;
    for (glyph, cid) in run.glyphs.iter().zip(codes) {
        if !glyph.text.is_empty() {
            extra += after_cluster;
            after_cluster = t.char_spacing + word_spacing * glyph.text.matches(' ').count() as f64;
        }
        let gx = x + glyph.position[0] * t.size + extra;
        let gy = y + glyph.position[1] * t.size;
        out.extend(format!("1 0 0 1 {} {} Tm <{cid:04X}> Tj\n", n(gx), n(gy)).bytes());
    }
}

fn begin_actual_text(out: &mut Vec<u8>, text: &str) {
    let logical: String = text.encode_utf16().map(|u| format!("{u:04X}")).collect();
    out.extend(format!("/Span <</ActualText <FEFF{logical}>>> BDC\n").bytes());
}

/// A painted row and its source text, including a space consumed by soft wrapping.
struct MeasuredLine<'a> {
    painted: &'a str,
    logical: &'a str,
    paragraph: usize,
    start: usize,
}

/// Wrap each paragraph using advances from the face that will actually draw it.
fn wrap_measured(t: &AddedText, measure: impl Fn(&str) -> Result<f64, EditError>) -> Result<Vec<MeasuredLine<'_>>, EditError> {
    wrap_measured_spans(t, || measure(" "), |_, _, word| measure(word))
}

/// Word measurement can use the word's position in its original paragraph.
fn wrap_measured_spans(
    t: &AddedText,
    measure_space: impl FnOnce() -> Result<f64, EditError>,
    measure_word: impl Fn(usize, usize, &str) -> Result<f64, EditError>,
) -> Result<Vec<MeasuredLine<'_>>, EditError> {
    let width = (t.rect[2] - t.rect[0]).abs().max(t.size);
    let space = if t.text.contains(' ') { measure_space()? } else { 0.0 };
    let mut out = Vec::new();
    for (paragraph, text) in t.text.split('\n').enumerate() {
        let mut words = text.split(' ');
        let first = words.next().unwrap_or_default();
        let (mut start, mut end) = (0usize, first.len());
        let mut line_width = measure_word(paragraph, 0, first)?;
        for word in words {
            // `split(' ')` guarantees that these offsets are UTF-8 boundaries.
            let next = end.saturating_add(1);
            let word_width = measure_word(paragraph, next, word)?;
            let candidate_width = line_width + space + word_width;
            if end > start && candidate_width > width {
                out.push(MeasuredLine {
                    painted: text.get(start..end).unwrap_or_default(),
                    logical: text.get(start..next).unwrap_or_default(),
                    paragraph,
                    start,
                });
                start = next;
                line_width = word_width;
            } else {
                line_width = candidate_width;
            }
            end = next.saturating_add(word.len());
        }
        let last = text.get(start..).unwrap_or_default();
        out.push(MeasuredLine { painted: last, logical: last, paragraph, start });
    }
    Ok(out)
}

/// Shape complex text with the chosen embedded or bundled face. The output CIDs map to
/// shaped glyphs. ActualText keeps each line in logical Unicode order for copying.
fn draw_mapped_shaped(
    doc: &mut Document,
    t: &AddedText,
    taken: &Dict,
    bytes: &[u8],
    family: &str,
    missing_arabic: bool,
    mut out: Vec<u8>,
) -> Result<DrawnItem, EditError> {
    let bidi: Vec<_> = t.text.split('\n').map(|text| ParagraphBidiInfo::new(text, None)).collect();
    let paint = |c| {
        if missing_arabic && is_bidi_control(c) {
            None
        } else if missing_arabic && shaped_arabic(c) {
            Some('?')
        } else {
            Some(c)
        }
    };
    let shape_span = |paragraph: usize, start: usize, s: &str| {
        shape_paragraph_row(bytes, &bidi[paragraph], start..start + s.len(), paint).map_err(EditError::Invalid)
    };
    let lines = wrap_measured_spans(
        t,
        || shape_directional(bytes, " ", false).map(|run| inter_run_width(t, &run)).map_err(EditError::Invalid),
        |paragraph, start, word| shape_span(paragraph, start, word).map(|run| inter_run_width(t, &run)),
    )?;
    let runs = lines.iter().map(|line| shape_span(line.paragraph, line.start, line.painted)).collect::<Result<Vec<_>, _>>()?;
    let mappings: Vec<_> = runs.iter().flat_map(|run| run.glyphs.iter().map(|g| (g.text.clone(), g.id))).collect();
    let mut fonts = Dict::new();
    let embedded = pdfcraft_fonts::embedding::embed_mapping(doc, &mut fonts, bytes, family, &mappings).map_err(EditError::Invalid)?;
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
    let paragraphs: Vec<_> = lines.iter().map(|line| line.paragraph).collect();
    let mut cid = 0usize;
    for (i, (line, run)) in lines.iter().zip(&runs).enumerate() {
        let rtl = bidi[line.paragraph].paragraph_level.is_rtl();
        let (x, word_spacing) = placed(t, rect, &paragraphs, i, inter_run_width(t, run), line.painted.matches(' ').count(), rtl);
        let y = rect[3] - (i as f64 * 1.2 + 0.95) * t.size;
        begin_actual_text(&mut out, line.logical);
        out.extend(format!("BT /{resource} {} Tf {}\n", n(t.size), t.fill_op()).bytes());
        let start = cid.saturating_add(1);
        cid = cid.saturating_add(run.glyphs.len());
        show_positioned_run(&mut out, t, run, [x, y], word_spacing, start..=cid);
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
fn draw_inter_face(doc: &mut Document, t: &AddedText, taken: &Dict, missing_arabic: bool, mut out: Vec<u8>) -> Result<DrawnItem, EditError> {
    let face = pdfcraft_fonts::document_latin_fonts(t.bold)
        .into_iter()
        .next()
        .ok_or_else(|| EditError::Invalid("this build has no bundled Latin, Greek and Cyrillic face".into()))?;
    if missing_arabic || pdfcraft_fonts::source_shaping::required(&t.text) {
        return draw_mapped_shaped(doc, t, taken, face.bytes, face.family, missing_arabic, out);
    }
    let mut fonts = Dict::new();
    seed_full_fonts(&mut fonts, taken);
    let name = pdfcraft_fonts::embedding::embed(doc, &mut fonts, face.bytes, face.family).map_err(EditError::Invalid)?;
    let font = fonts.reference(name.as_bytes()).ok_or_else(|| EditError::Invalid("the bundled face could not be added".into()))?;
    let dict = doc.dict(&Object::Ref(font)).ok_or_else(|| EditError::Invalid("the bundled face could not be read".into()))?;
    let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(doc, &dict);
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    let show = |s: &str| s.replace('\u{ad}', "-");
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
    let paragraphs: Vec<usize> = all.iter().map(|line| line.paragraph).collect();
    let space_code = metrics.encode(" ").and_then(|bytes| metrics.codes(&bytes).first().map(|&(code, _)| code));
    for (i, line) in all.iter().enumerate() {
        let encoded = metrics.encode(&show(line.painted)).ok_or_else(|| {
            let unencodable = line.painted.chars().find(|c| metrics.encode(&show(&c.to_string())).is_none()).unwrap_or('?');
            EditError::Invalid(format!("the bundled Inter face cannot show '{unencodable}' (U+{:04X})", u32::from(unencodable)))
        })?;
        let codes = metrics.codes(&encoded);
        let glyph_w: f64 = codes.iter().map(|(c, _)| metrics.width(*c) * t.size).sum();
        let w = glyph_w + t.char_spacing * line.painted.chars().count() as f64;
        let spaces = line.painted.matches(' ').count();
        let (x, tw) = placed(t, r, &paragraphs, i, w, spaces, false);
        let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
        begin_actual_text(&mut out, line.logical);
        out.extend(format!("1 0 0 1 {} {} Tm\n", n(x), n(y)).bytes());
        let text = |bytes| Object::String(PdfString { bytes, hex: true });
        let op = if tw > 0.0 {
            // Tw only applies to the single-byte code 0x20. Inter uses two-byte CIDs.
            let mut chunks = Vec::new();
            let (mut start, mut end) = (0, 0);
            for (code, len) in codes {
                end += len;
                if Some(code) == space_code {
                    chunks.push(text(encoded[start..end].to_vec()));
                    chunks.push(pdfcraft_content::num(-1000.0 * tw / t.size));
                    start = end;
                }
            }
            if start < encoded.len() {
                chunks.push(text(encoded[start..].to_vec()));
            }
            pdfcraft_content::Op::new("TJ", vec![Object::Array(chunks)])
        } else {
            pdfcraft_content::Op::new("Tj", vec![text(encoded)])
        };
        out.extend(pdfcraft_content::serialize_ops(&[op]));
        out.extend_from_slice(b"EMC\n");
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
                    let bytes = pdfcraft_fonts::pdf::embedded_sfnt(doc, &font_dict).ok_or_else(|| {
                        EditError::Invalid("the selected PDF font has no embedded font program for shaping; choose an installed font".into())
                    })?;
                    let family =
                        font_dict.get(b"BaseFont").and_then(Object::as_name).and_then(|name| std::str::from_utf8(name).ok()).unwrap_or("Selected");
                    return draw_mapped_shaped(doc, t, taken, &bytes, family, false, out);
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
                let paragraphs: Vec<usize> = all.iter().map(|line| line.paragraph).collect();
                const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";
                for (i, row) in all.iter().enumerate() {
                    let line = row.painted;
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
            let name = font_name(doc, t, taken);
            let font = standard_font(t);
            let mut fonts = Dict::new();
            // Reusing a matching name must preserve its existing indirect reference as well
            // as its appearance. Only new names need a resource entry in the merge.
            if !taken.contains(name.as_bytes()) {
                fonts.set(name.clone().into_bytes(), Object::Dict(font));
            }
            let face_or_new = |has: fn(char) -> bool, face: bool| t.text.chars().any(has) && (face || !existing);
            let arabic_available = pdfcraft_fonts::document_arabic_font().is_some();
            if t.text.chars().any(is_thai)
                || face_or_new(shaped_arabic, arabic_available)
                || face_or_new(is_hebrew, pdfcraft_fonts::document_hebrew_font(false).is_some())
            {
                draw_shaped(doc, t, taken, &mut fonts, &mut out)?;
                res.set(b"Font".to_vec(), Object::Dict(fonts));
                out.extend_from_slice(b"Q\n");
                return Ok(DrawnItem { stream: out, resources: res, custom_rect: None });
            }
            if needs_inter_face(&t.text) {
                let missing_arabic = !arabic_available && t.text.chars().any(shaped_arabic);
                return draw_inter_face(doc, t, taken, missing_arabic, out);
            }
            res.set(b"Font".to_vec(), Object::Dict(fonts));
            let r = text_rect(t);
            out.extend(format!("BT /{name} {} Tf {}\n", n(t.size), t.fill_op()).bytes());
            if t.char_spacing != 0.0 {
                out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
            }
            let all = wrapped(t);
            let paragraphs: Vec<usize> = all.iter().map(|line| line.paragraph).collect();
            for (i, row) in all.iter().enumerate() {
                let line = &row.painted;
                let w = latin_width(t, line);
                // Baseline: 0.8 em below the line top.
                let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
                // Justified: word spacing makes every line of a paragraph but its last fill the box.
                let (x, tw) = placed(t, r, &paragraphs, i, w, line.matches(' ').count(), false);
                out.extend(format!("1 0 0 1 {} {} Tm {} Tw ", n(x), n(y), n(tw)).bytes());
                out.extend(literal(&win_ansi(line)));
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
