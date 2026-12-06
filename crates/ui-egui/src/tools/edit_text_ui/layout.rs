use craft::ui::fonts::{FaceBytes, FaceState, FontRef};
use craft::ui::primitives::FacesCx;

use std::collections::{HashMap, HashSet};

use pdfcraft_fonts::FitKind;

use egui::{Color32, FontFamily, FontId};

use super::{Arc, BTreeMap, LineEditor, Rect};

/// The look shown for a paragraph: the family and weight guessed from its PDF font name.
pub(super) fn source_look(base_font: &str, size: f64, color: [f64; 3], detected_bold: bool, detected_italic: bool) -> pdfcraft_engine::AddedText {
    use pdfcraft_engine::FontFamily as F;
    let name = base_font.to_ascii_lowercase();
    let family = if ["courier", "mono", "consolas", "menlo", "monaco", "lucida console"].iter().any(|s| name.contains(s)) {
        F::Courier
    } else if !name.contains("sans") && ["times", "serif", "roman", "cambria", "georgia", "palatino", "garamond"].iter().any(|s| name.contains(s)) {
        F::Times
    } else {
        F::Helvetica
    };
    pdfcraft_engine::AddedText {
        family,
        bold: detected_bold || ["bold", "black", "heavy", "semibold", "demi"].iter().any(|s| name.contains(s)),
        italic: detected_italic || ["italic", "oblique", "slanted"].iter().any(|s| name.contains(s)),
        size: (size * 10.0).round() / 10.0,
        color,
        ..Default::default()
    }
}

pub(super) fn look_of(b: &pdfcraft_engine::TextBlock) -> pdfcraft_engine::AddedText {
    source_look(&b.base_font, b.size, b.color, b.bold, b.italic)
}

pub(crate) fn editor_font(look: &pdfcraft_engine::AddedText, size: f32) -> FontId {
    let family = match (look.family, look.bold) {
        (pdfcraft_engine::FontFamily::Courier, _) => FontFamily::Monospace,
        (_, true) => FontFamily::Name("semibold".into()),
        (_, false) => FontFamily::Proportional,
    };
    FontId::new(size, family)
}

pub(super) fn color32(color: [f64; 3]) -> Color32 {
    Color32::from_rgb(
        (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// The dark box behind text too pale to read on white.
pub(super) const DARK_EDITOR_FILL: Color32 = Color32::from_gray(0x26);

/// WCAG relative luminance of an sRGB colour.
pub(super) fn luminance(c: Color32) -> f32 {
    let channel = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

/// WCAG contrast ratio between two colours (1 to 21).
pub(super) fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The inline editor's background for text drawn in `text`: white, or a dark box when the text
/// reads better on that (white or pale text, which would vanish on white).
pub(crate) fn editor_fill(text: Color32) -> Color32 {
    if contrast(text, Color32::WHITE) >= contrast(text, DARK_EDITOR_FILL) { Color32::WHITE } else { DARK_EDITOR_FILL }
}

/// The faces of `page`'s embedded font programs that are ready to draw, by the page's font resource.
/// One editor lays out every source run, so each run takes the face of its own resource. A face still
/// being added (or one that cannot load) is left out, and its runs use the interface family for that
/// pass. Bundled replacement selectors are menu choices, never source resource names, so they are
/// never asked for.
///
/// The key carries the program's length: resource names such as `F1` repeat across documents.
/// Word-created PDFs often split one face into several subsets: each face chains the page's other
/// subsets of the same face, so a character one subset lacks takes a sibling's glyph before the
/// interface family's.
pub(crate) fn source_faces(cx: &impl FacesCx, ctx: &egui::Context, doc: &pdfcraft_engine::Document, page: usize) -> BTreeMap<String, FontRef> {
    let programs: Vec<_> = doc.text_editor_fonts(page).into_iter().filter(|font| !font.choice_only).collect();
    // Each program's face (key, weight and slant), its resource and its document-face key.
    let keys: Vec<(FaceStyle, &str, String)> = programs
        .iter()
        .map(|p| (FaceStyle::of(&p.face, p.bold, p.italic), p.resource.as_str(), format!("pdf-source-{}-{}", p.resource, p.bytes.len())))
        .collect();
    let mut faces = BTreeMap::new();
    for (program, (face, resource, key)) in programs.iter().zip(&keys) {
        let siblings: Vec<String> = keys.iter().filter(|(f, r, _)| f == face && r != resource).map(|(.., k)| k.clone()).collect();
        // The load runs as a job: it takes the face already made, so the program's bytes are copied once, here.
        let state = cx.document_face(key, || {
            let face = FaceBytes::new(Arc::from(program.bytes.as_slice()), 0).chain(siblings);
            move || Some(face)
        });
        if let FaceState::Ready(face) = state {
            let id = facts_id(&face);
            if ctx.data(|d| d.get_temp::<FaceFacts>(id)).is_none() {
                let inked = pdfcraft_fonts::face_inked_chars(&program.bytes, MAX_INKED_CHARS);
                let tops = [FitKind::Hebrew, FitKind::Digit]
                    .into_iter()
                    .flat_map(FitKind::references)
                    .filter(|c| inked.contains(c))
                    .filter_map(|c| Some((c, pdfcraft_fonts::glyph_top(&program.bytes, c)?)))
                    .collect();
                let facts = FaceFacts {
                    inked: Arc::new(inked),
                    tops: Arc::new(tops),
                    face: Arc::new(FaceStyle::of(&program.face, program.bold, program.italic)),
                };
                ctx.data_mut(|d| d.insert_temp(id, facts));
            }
            faces.insert(program.resource.clone(), face);
        }
    }
    // The rewrite takes the Hebrew face of the paragraph's weight, so both are kept.
    for bold in [false, true] {
        let Some(face) = pdfcraft_fonts::document_hebrew_font(bold) else { continue };
        let key = format!("pdf-fallback-{}-{}", face.family, face.style);
        let state = cx.document_face(&key, || {
            let bytes = FaceBytes::new(Arc::from(face.bytes), face.index);
            move || Some(bytes)
        });
        if let FaceState::Ready(face) = state {
            faces.insert(hebrew_fallback(bold).to_owned(), face);
        }
    }
    faces
}

/// The key, among [`source_faces`], of the face a rewrite draws Hebrew text of that weight with
/// where none of the paragraph's fonts has a character. No PDF font resource is named so: a name
/// holds no NUL.
pub(super) fn hebrew_fallback(bold: bool) -> &'static str {
    if bold { "\u{0}hebrew-bold" } else { "\u{0}hebrew" }
}

/// How many of a program's character-map entries are checked for ink.
const MAX_INKED_CHARS: usize = 20_000;

/// What the editor keeps about a source face, once worked out.
#[derive(Clone)]
struct FaceFacts {
    /// The characters its program draws ink for.
    inked: Arc<HashSet<char>>,
    /// How far above the baseline it draws the characters stand-in glyphs are fitted by
    /// ([`FitKind::references`]), in ems.
    tops: Arc<HashMap<char, f64>>,
    /// Its face, the same for every subset of one face.
    face: Arc<FaceStyle>,
}

/// A source font's face as the rewrite tells subsets apart: its name
/// ([`pdfcraft_fonts::embedding::face_key`]), weight and slant.
#[derive(Clone, PartialEq)]
struct FaceStyle {
    key: String,
    bold: bool,
    italic: bool,
}

impl FaceStyle {
    fn of(face: &str, bold: bool, italic: bool) -> Self {
        Self { key: pdfcraft_fonts::embedding::face_key(face), bold, italic }
    }
}

/// Where `face`'s [`FaceFacts`] are kept.
fn facts_id(face: &FontRef) -> egui::Id {
    egui::Id::unique(("pdf-source-facts", face.family()))
}

/// The characters each of the paragraph's embedded fonts drew, the font that drew more of it
/// first, as the rewrite takes them. A subset holds the glyphs of what its page drew, while its
/// character map may still list others, which it draws as an empty box. Only the paragraph's own
/// fonts count, as in the rewrite: a heading's bold face that drew a letter elsewhere on the page
/// is not the paragraph's. Each font also counts what its program has an outline for (a fuller
/// font draws letters the paragraph never used).
///
/// The page's other subsets of the paragraph's faces follow, with what they have an outline for: a
/// writer splits one face into subsets, and the digit typed into an amount may be in the subset
/// that drew the date. The rewrite looks there too, before its fallback face.
fn drawn_by_font<'a>(
    ctx: &egui::Context,
    block: &pdfcraft_engine::TextBlock,
    lines: &'a [pdfcraft_engine::TextLine],
    faces: &'a BTreeMap<String, FontRef>,
) -> Vec<(&'a str, HashSet<char>)> {
    let facts = |face: &FontRef| ctx.data(|d| d.get_temp::<FaceFacts>(facts_id(face)));
    let runs = || block.lines.iter().filter_map(|i| lines.get(*i));
    let mut drawn: Vec<(&str, HashSet<char>)> = Vec::new();
    let mut own: Vec<Arc<FaceStyle>> = Vec::new();
    for font in pdfcraft_engine::TextBlock::fonts_by_use(runs()) {
        let Some(face) = faces.get(font) else { continue };
        let mut chars: HashSet<char> = runs().filter(|line| line.font == font).flat_map(|line| line.text.chars()).collect();
        if let Some(facts) = facts(face) {
            chars.extend(facts.inked.iter().copied());
            own.push(facts.face);
        }
        drawn.push((font, chars));
    }
    for (resource, face) in faces {
        if drawn.iter().any(|(font, _)| *font == resource.as_str()) {
            continue;
        }
        if let Some(facts) = facts(face).filter(|facts| !facts.face.key.is_empty() && own.contains(&facts.face)) {
            drawn.push((resource.as_str(), facts.inked.iter().copied().collect()));
        }
    }
    drawn
}

/// The scale at which the rewrite draws `c`, a character none of the paragraph's fonts (`drawn`)
/// has, in its stand-in face: as tall as the paragraph's own letters or digits, not as the
/// stand-in's design has them at that size. Kept once worked out: it reads glyph outlines.
fn stand_in_scale(
    ctx: &egui::Context,
    block: &pdfcraft_engine::TextBlock,
    drawn: &[(&str, HashSet<char>)],
    faces: &BTreeMap<String, FontRef>,
    c: char,
) -> f32 {
    let Some(kind) = FitKind::of(c) else { return 1.0 };
    let fonts: Vec<FontFamily> = drawn.iter().filter_map(|(font, _)| faces.get(*font).map(FontRef::family)).collect();
    let id = egui::Id::unique(("pdf-stand-in-scale", fonts, block.bold, c));
    if let Some(scale) = ctx.data(|d| d.get_temp::<f32>(id)) {
        return scale;
    }
    let top = |reference: char| {
        drawn.iter().filter(|(_, chars)| chars.contains(&reference)).find_map(|(font, _)| {
            let facts = ctx.data(|d| d.get_temp::<FaceFacts>(facts_id(faces.get(*font)?)))?;
            facts.tops.get(&reference).copied()
        })
    };
    let stand_ins = block.hebrew_stand_ins();
    let scale = stand_ins
        .iter()
        .find(|face| pdfcraft_fonts::glyph_top(face.bytes, c).is_some())
        .map_or(1.0, |face| pdfcraft_fonts::stand_in_fit(kind, top, face.bytes) as f32);
    ctx.data_mut(|d| d.insert_temp(id, scale));
    scale
}

/// `piece`, a stretch of the draft, in the fonts it is drawn in. Each character is drawn in
/// `prefer` where that font drew it, else in the first font of `drawn` that did, rather than as
/// the empty box a subset has for it. A character no font drew is `None`: the rewrite draws it in
/// its fallback face, and so does the editor. Spaces stay in `prefer`; without one, a space no
/// font drew is in the first font.
pub(super) fn drawn_pieces<'a>(
    piece: &str,
    prefer: Option<&'a str>,
    drawn: &[(&'a str, HashSet<char>)],
) -> Vec<(std::ops::Range<usize>, Option<&'a str>)> {
    let has = |resource: &str, c: char| drawn.iter().any(|(f, chars)| *f == resource && chars.contains(&c));
    let mut out: Vec<(std::ops::Range<usize>, Option<&'a str>)> = Vec::new();
    for (at, c) in piece.char_indices() {
        let chosen = if c.is_whitespace() && prefer.is_some() {
            prefer
        } else {
            prefer
                .filter(|font| has(font, c))
                .or_else(|| drawn.iter().find(|(_, chars)| chars.contains(&c)).map(|(f, _)| *f))
                .or_else(|| drawn.first().map(|(f, _)| *f).filter(|_| c.is_whitespace()))
        };
        let end = at + c.len_utf8();
        match out.last_mut() {
            Some((range, last)) if *last == chosen => range.end = end,
            _ => out.push((at..end, chosen)),
        }
    }
    out
}

pub(super) fn editor_job(
    ctx: &egui::Context,
    ed: &LineEditor,
    faces: &BTreeMap<String, FontRef>,
    text: &str,
    scale: f32,
    width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    // An unchanged PDF row already has an authoritative line break. Do not rewrap it
    // because font rounding or a fallback face measures a fraction of a pixel wider.
    job.wrap.max_width = if text == ed.original && ed.look == ed.look0 && ed.extras == ed.extras0 { f32::INFINITY } else { width };
    if let Some((block, lines)) = &ed.source {
        let lefts: Vec<_> = block.rows.iter().filter_map(|r| r.first().and_then(|i| lines.get(*i)).map(|l| l.rect[0])).collect();
        let left_span = lefts.iter().copied().fold(f64::NEG_INFINITY, f64::max) - lefts.iter().copied().fold(f64::INFINITY, f64::min);
        let centered = block.rows.len() > 1
            && left_span > block.size * 0.5
            && block.rows.iter().all(|row| {
                let rect = row
                    .iter()
                    .filter_map(|i| lines.get(*i))
                    .map(|l| l.rect)
                    .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
                rect.is_some_and(|r| ((r[0] + r[2] - block.rect[0] - block.rect[2]) / 2.0).abs() < block.size)
            });
        if centered {
            job.halign = egui::Align::Center;
        }
        // An OCR phrase is set in one size, as the engine redraws it: each word's own is a guess
        // from its box. Its words still keep their widths.
        let phrase = block.phrase_size();
        let drawn = drawn_by_font(ctx, block, lines, faces);
        let drew = |font: &str, c: char| drawn.iter().any(|(f, chars)| *f == font && chars.contains(&c));
        // Hebrew text is written back in one size and colour, its first run's, and each character
        // in the font that drew more of the paragraph and has it: the editor shows that, not each
        // run's own look, which the rewrite will not keep.
        let one_style = pdfcraft_engine::TextBlock::rewrites_in_one_style(text);
        let first = block.lines.first().and_then(|i| lines.get(*i)).filter(|_| one_style);
        // Where the first run's font has all of the text, the rewrite sets all of it in that font.
        let reused = first.map(|line| line.font.as_str()).filter(|font| text.chars().all(|c| c.is_whitespace() || drew(font, c)));
        // With no Hebrew letter in the paragraph's fonts, the rewrite sets all of it in its fallback.
        let hebrew = |c: char| matches!(c, '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}');
        let none_drawn = !text.chars().any(|c| hebrew(c) && drawn.iter().any(|(_, chars)| chars.contains(&c)));
        for (range, index) in block.edited_spans(text) {
            let Some(line) = lines.get(index) else { continue };
            let own = phrase.unwrap_or(line.size);
            let styled = first.unwrap_or(line);
            let base = phrase.unwrap_or(styled.size);
            let mut look = source_look(&line.base_font, base, styled.color, line.bold, line.italic);
            look.size = base;
            if ed.look.family != ed.look0.family || ed.family_chosen {
                look.family = ed.look.family;
            }
            if ed.look.bold != ed.look0.bold {
                look.bold = ed.look.bold;
            }
            if ed.look.italic != ed.look0.italic {
                look.italic = ed.look.italic;
            }
            if ed.look.color != ed.look0.color {
                look.color = ed.look.color;
            }
            if ed.look.size != ed.look0.size {
                look.size = ed.look.size;
            }
            let mut font = editor_font(&look, (look.size as f32 * scale).clamp(1.0, 300.0));
            let original_face =
                ed.look.family == ed.look0.family && !ed.family_chosen && ed.look.bold == ed.look0.bold && ed.look.italic == ed.look0.italic;
            let source_face = faces.get(&line.font).filter(|_| original_face);
            let embedded = source_face.is_some();
            let fallback = font.family.clone();
            if let Some(face) = source_face {
                font.family = face.family();
            }
            let native_width = ctx.fonts_mut(|f| f.layout_no_wrap(line.text.clone(), font.clone(), Color32::BLACK).size().x);
            let target_width = ((line.rect[2] - line.rect[0]) * look.size / own.max(0.01)) as f32 * scale;
            let spacing = if original_face { (target_width - native_width) / line.text.chars().count().saturating_sub(1).max(1) as f32 } else { 0.0 };
            let piece = text.get(range).unwrap_or_default();
            let pieces = if one_style && original_face && !drawn.is_empty() {
                if none_drawn { vec![(0..piece.len(), None)] } else { drawn_pieces(piece, reused, &drawn) }
            } else if source_face.is_some() {
                drawn_pieces(piece, Some(line.font.as_str()), &drawn)
            } else {
                vec![(0..piece.len(), Some(line.font.as_str()))]
            };
            // A stretch of stand-in glyphs is split where their scale changes (a letter, then a digit).
            let stand_in = faces.get(hebrew_fallback(block.bold)).filter(|_| one_style);
            let fitted = stand_in.is_some() && !none_drawn;
            let mut parts: Vec<(std::ops::Range<usize>, Option<&str>, f32)> = Vec::new();
            for (part, resource) in pieces {
                if resource.is_some() || !fitted {
                    parts.push((part, resource, 1.0));
                    continue;
                }
                for (at, c) in piece.get(part.clone()).unwrap_or_default().char_indices() {
                    let (at, fit) = (part.start + at, stand_in_scale(ctx, block, &drawn, faces, c));
                    match parts.last_mut() {
                        Some((range, None, last)) if *last == fit && range.end == at => range.end = at + c.len_utf8(),
                        _ => parts.push((at..at + c.len_utf8(), None, fit)),
                    }
                }
            }
            for (part, resource, fit) in parts {
                let mut font = font.clone();
                let mut embedded = embedded;
                match resource {
                    Some(resource) if resource != line.font => {
                        if let Some(face) = faces.get(resource) {
                            font.family = face.family();
                            embedded = true;
                        }
                    }
                    Some(_) => {}
                    // The rewrite draws it in its Hebrew face when the text has Hebrew, digits too.
                    None => {
                        font.family = stand_in.map_or_else(|| fallback.clone(), FontRef::family);
                        font.size *= fit;
                    }
                }
                job.append(
                    piece.get(part).unwrap_or_default(),
                    0.0,
                    egui::TextFormat {
                        font_id: font,
                        extra_letter_spacing: spacing + ed.extras.char_spacing as f32 * scale,
                        color: color32(look.color),
                        italics: look.italic && !embedded,
                        ..Default::default()
                    },
                );
            }
        }
    } else {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: editor_font(&ed.look, ed.size),
                color: color32(ed.look.color),
                italics: ed.look.italic,
                ..Default::default()
            },
        );
    }
    job
}

/// Align the editable galley's baselines to the source rows instead of egui's interface
/// leading. Glyphs, meshes, caret and selection receive the same transform.
pub(super) fn editor_galley(
    ctx: &egui::Context,
    ed: &LineEditor,
    faces: &BTreeMap<String, FontRef>,
    text: &str,
    scale: f32,
    width: f32,
) -> Arc<egui::Galley> {
    let mut job = editor_job(ctx, ed, faces, text, scale, width);
    let centered = job.halign == egui::Align::Center;
    job.halign = egui::Align::LEFT;
    let mut galley = ctx.fonts_mut(|fonts| fonts.layout_job(job));
    let Some((block, lines)) = &ed.source else { return galley };
    let sources: Vec<_> = block
        .rows
        .iter()
        .filter_map(|row| {
            let first = row.first().and_then(|i| lines.get(*i))?;
            let rect = row
                .iter()
                .filter_map(|i| lines.get(*i))
                .map(|l| l.rect)
                .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
            Some((first.baseline()[1], rect))
        })
        .collect();
    let Some((first_baseline, first_rect)) = sources.first().copied() else { return galley };
    let leading = if ed.extras.line_spacing > 0.0 {
        ed.extras.line_spacing * ed.look.size
    } else {
        let fallback = if block.lines.len() == 1 && !text.contains('\n') {
            block.lines.first().and_then(|i| lines.get(*i)).map_or(block.size * 1.2, |line| line.wrap_leading())
        } else {
            block.size * 1.5
        };
        sources.windows(2).map(|r| (r[0].0 - r[1].0).abs()).rfind(|v| *v > 0.0).unwrap_or(fallback)
    };
    let g = Arc::make_mut(&mut galley);
    // Which line of the text (between `\n`s) each row is on: rows aligned on their own go where
    // the rewrite will put them, in the paragraph's width.
    let mut line = 0usize;
    for (index, placed) in g.rows.iter_mut().enumerate() {
        let own = ed.look.aligns.get(line).copied().flatten();
        if placed.ends_with_newline {
            line = line.saturating_add(1);
        }
        let (last_baseline, last_rect) = sources.last().copied().unwrap_or((first_baseline, first_rect));
        let (baseline, source_rect) = sources
            .get(index)
            .copied()
            .unwrap_or((last_baseline - index.saturating_add(1).saturating_sub(sources.len()) as f64 * leading, last_rect));
        let changed_size = ed.look.size != ed.look0.size;
        let ratio = if changed_size { ed.look.size / ed.look0.size.max(0.01) } else { 1.0 };
        let ascent = (source_rect[3] - sources.get(index).map_or(last_baseline, |s| s.0)) as f32 * scale * ratio as f32;
        let descent = (sources.get(index).map_or(last_baseline, |s| s.0) - source_rect[1]) as f32 * scale * ratio as f32;
        let base_y = (block.rect[3] - baseline) as f32 * scale;
        let row = Arc::make_mut(&mut placed.row);
        placed.pos.y = base_y - ascent;
        let free = (width - row.size.x).max(0.0);
        placed.pos.x = match own {
            Some(pdfcraft_engine::TextAlign::Center) => free / 2.0,
            Some(pdfcraft_engine::TextAlign::Right) => free,
            Some(pdfcraft_engine::TextAlign::Left | pdfcraft_engine::TextAlign::Justify) => 0.0,
            None if centered => (width - row.size.x) / 2.0,
            None => (source_rect[0] - block.rect[0]) as f32 * scale,
        };
        for glyph in &mut row.glyphs {
            let dy = ascent - glyph.pos.y;
            glyph.pos.y = ascent;
            glyph.font_ascent = ascent;
            glyph.font_height = ascent + descent;
            glyph.line_height = ascent + descent;
            if !glyph.uv_rect.is_nothing() {
                for vertex in row.visuals.mesh.vertices.iter_mut().skip(glyph.first_vertex as usize).take(4) {
                    vertex.pos.y += dy;
                }
            }
        }
        row.size.y = (ascent + descent).max(1.0);
    }
    if text == ed.original && ed.look == ed.look0 && ed.extras == ed.extras0 && block.rotation.abs() < 0.5 {
        place_on_source_words(g, block, lines, text, scale);
    }
    let mut bounds = Rect::NOTHING;
    let mut meshes = Rect::NOTHING;
    for placed in &mut g.rows {
        let row = Arc::make_mut(&mut placed.row);
        row.visuals.mesh_bounds = row.visuals.mesh.vertices.iter().fold(Rect::NOTHING, |r, v| r.union(Rect::from_min_max(v.pos, v.pos)));
        bounds = bounds.union(Rect::from_min_size(placed.pos, row.size));
        meshes = meshes.union(row.visuals.mesh_bounds.translate(placed.pos.to_vec2()));
    }
    g.rect = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(bounds.right().max(0.0), bounds.bottom().max(0.0)));
    g.mesh_bounds = meshes;
    galley
}

/// While a paragraph is unchanged the page shows its own text, and the editor's galley is drawn
/// unseen: it only places the caret and the selection. Put each source word's glyphs across that
/// word's box on the page, so a click or a drag lands on the word under the pointer. The editor's
/// face is often a stand-in whose advances differ from the PDF's (a font program it can't load, or
/// an OCR layer whose every word has its own size), and stretching each run to its width still let
/// every word boundary drift, so a drag over one word selected another two words along.
///
/// A word takes its `ink` box when the run's words and boxes pair up, else the run's box spans all
/// its words. Within a word the stand-in's proportions are kept; spaces fill the gaps between
/// words. A row with a character this can't place, or with boxes out of reading order, is left as
/// laid out.
fn place_on_source_words(g: &mut egui::Galley, block: &pdfcraft_engine::TextBlock, lines: &[pdfcraft_engine::TextLine], text: &str, scale: f32) {
    let starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let chars: Vec<char> = text.chars().collect();
    let x = |user: f64| ((user - block.rect[0]) * f64::from(scale)) as f32;
    // Each character's glyph advance, in the galley's character order (a newline has no glyph).
    let mut advance = vec![0.0f32; chars.len()];
    let mut at = 0usize;
    for placed in &g.rows {
        for (glyph, slot) in placed.row.glyphs.iter().zip(advance.iter_mut().skip(at)) {
            *slot = glyph.advance_width.max(0.0);
        }
        at = at.saturating_add(placed.row.glyphs.len()).saturating_add(usize::from(placed.ends_with_newline));
    }
    if at != chars.len() {
        return;
    }
    // Where each character goes: its left edge and width, in galley coordinates.
    let mut target: Vec<Option<(f32, f32)>> = vec![None; chars.len()];
    let place = |range: std::ops::Range<usize>, left: f32, right: f32, target: &mut [Option<(f32, f32)>]| {
        let natural: f32 = advance.get(range.clone()).map_or(0.0, |a| a.iter().sum());
        let count = range.len().max(1) as f32;
        let mut pos = left;
        for i in range {
            let share = if natural > 0.0 { advance.get(i).copied().unwrap_or(0.0) / natural } else { 1.0 / count };
            let width = ((right - left) * share).max(0.0);
            if let Some(slot) = target.get_mut(i) {
                *slot = Some((pos, width));
            }
            pos += width;
        }
    };
    for (range, index) in &block.spans {
        let Some(line) = lines.get(*index) else { continue };
        let (first, end) = (starts.partition_point(|b| *b < range.start), starts.partition_point(|b| *b < range.end));
        let mut words = Vec::new();
        let mut i = first;
        while i < end {
            if chars.get(i).is_some_and(|c| c.is_whitespace()) {
                i += 1;
                continue;
            }
            let from = i;
            while i < end && chars.get(i).is_some_and(|c| !c.is_whitespace()) {
                i += 1;
            }
            words.push(from..i);
        }
        let (Some(head), Some(tail)) = (words.first().cloned(), words.last().cloned()) else { continue };
        if line.ink.len() == words.len() {
            for (word, ink) in words.iter().zip(&line.ink) {
                place(word.clone(), x(ink[0]), x(ink[2]), &mut target);
            }
        } else {
            place(head.start..tail.end, x(line.rect[0]), x(line.rect[2]), &mut target);
        }
    }
    let mut first = 0usize;
    for placed in &mut g.rows {
        let row = Arc::make_mut(&mut placed.row);
        let range = first..first.saturating_add(row.glyphs.len());
        first = range.end.saturating_add(usize::from(placed.ends_with_newline));
        let Some(mut spots) = target.get(range.clone()).map(<[_]>::to_vec) else { continue };
        let row_chars = chars.get(range).unwrap_or_default();
        // Spaces between two placed characters share the gap between them; at the row's ends
        // they sit against the nearest placed character.
        let mut i = 0;
        while i < spots.len() {
            if spots.get(i).is_some_and(Option::is_some) {
                i += 1;
                continue;
            }
            let from = i;
            while i < spots.len() && spots.get(i).is_some_and(Option::is_none) {
                i += 1;
            }
            if row_chars.get(from..i).is_none_or(|c| !c.iter().all(|c| c.is_whitespace())) {
                break;
            }
            let left = from.checked_sub(1).and_then(|p| spots.get(p).copied().flatten()).map(|(at, w)| at + w);
            let right = spots.get(i).copied().flatten().map(|(at, _)| at);
            let (left, right) = match (left, right) {
                (Some(l), Some(r)) => (l, r.max(l)),
                (Some(l), None) => (l, l),
                (None, Some(r)) => (r, r),
                (None, None) => break,
            };
            let width = (right - left) / (i - from) as f32;
            for (k, spot) in spots.iter_mut().enumerate().take(i).skip(from) {
                *spot = Some((left + width * (k - from) as f32, width));
            }
        }
        let placed_all: Option<Vec<(f32, f32)>> = spots.into_iter().collect();
        let Some(spots) = placed_all else { continue };
        if spots.iter().any(|(at, w)| !at.is_finite() || !w.is_finite()) || spots.windows(2).any(|p| p[1].0 + 0.01 < p[0].0) {
            continue;
        }
        for (glyph, (at, width)) in row.glyphs.iter_mut().zip(spots) {
            let new_x = at - placed.pos.x;
            let dx = new_x - glyph.pos.x;
            glyph.pos.x = new_x;
            glyph.advance_width = width;
            if !glyph.uv_rect.is_nothing() {
                for vertex in row.visuals.mesh.vertices.iter_mut().skip(glyph.first_vertex as usize).take(4) {
                    vertex.pos.x += dx;
                }
            }
        }
        row.size.x = row.glyphs.iter().map(|g| g.pos.x + g.advance_width).fold(row.size.x.min(0.0), f32::max);
    }
}
