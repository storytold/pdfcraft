use craft::ui::fonts::{FaceBytes, FaceState, FontRef};
use craft::ui::primitives::FacesCx;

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

/// A page font program's face, ready to draw, and what the editor needs to know to draw a run in it.
#[derive(Clone)]
pub(crate) struct SourceFace {
    pub(crate) font: FontRef,
    /// The face it is a subset (or the approved complete program) of: [`face_group`].
    face: String,
    /// What its own tables do with Thai marks: a printed subset may have lost the tables that place them.
    thai: pdfcraft_fonts::source_shaping::ThaiMarks,
}

impl SourceFace {
    pub(crate) fn new(font: FontRef, face: &str, bytes: &[u8]) -> SourceFace {
        SourceFace { font, face: face_group(face, bytes), thai: pdfcraft_fonts::source_shaping::ThaiMarks::of(bytes) }
    }
}

/// The face to draw `text`, a run of source resource `resource`, in: the resource's own face when its
/// tables place the run's marks as the page shows them, else another program of the same face that
/// does (the approved complete face), else none, and the interface family draws it. A subset printed
/// without its layout tables would draw a tone mark over the vowel under it, or not at all (#10957).
pub(super) fn run_face<'a>(faces: &'a BTreeMap<String, SourceFace>, resource: &str, text: &str) -> Option<&'a FontRef> {
    let own = faces.get(resource)?;
    if !own.thai.has_thai || own.thai.places(text) {
        return Some(&own.font);
    }
    faces.values().find(|other| other.face == own.face && other.thai.places(text)).map(|other| &other.font)
}

/// The faces of `page`'s embedded font programs that are ready to draw, by the page's font resource.
/// One editor lays out every source run, so each run takes the face of its own resource ([`run_face`]).
/// A face still being added (or one that cannot load) is left out, and its runs use the interface
/// family for that pass. Bundled replacement selectors are menu choices, never source resource names,
/// so they are never asked for.
///
/// The key names the program by its content ([`source_face_keys`]).
/// Word-created PDFs often split one face into several subsets: each face chains the page's other
/// subsets of the same face, so a character one subset lacks takes a sibling's glyph before the
/// interface family's.
pub(crate) fn source_faces(cx: &impl FacesCx, doc: &pdfcraft_engine::Document, page: usize) -> BTreeMap<String, SourceFace> {
    let programs: Vec<_> = doc.text_editor_fonts(page).into_iter().filter(|font| !font.choice_only).collect();
    let keys = source_face_keys(programs.iter().map(|p| (p.face.as_str(), p.resource.as_str(), p.bytes.as_slice())));
    let mut faces = BTreeMap::new();
    for (program, SourceFaceKey { key, chain }) in programs.iter().zip(keys) {
        // The load runs as a job: it takes the face already made, so the program's bytes are copied once, here.
        let state = cx.document_face(&key, || {
            let face = FaceBytes::new(Arc::from(program.bytes.as_slice()), 0).chain(chain);
            move || Some(face)
        });
        if let FaceState::Ready(face) = state {
            faces.insert(program.resource.clone(), SourceFace::new(face, &program.face, &program.bytes));
        }
    }
    faces
}

/// Which face a program named `face` is a subset of: its name without the subset tag, and its weight
/// from its own tables. A producer may name a family's bold and regular subsets alike (#10957): as
/// one face, each would draw what the other lacks, so typed regular text could come out bold.
fn face_group(face: &str, bytes: &[u8]) -> String {
    let weight = if pdfcraft_fonts::embedding::is_bold(bytes) { "bold" } else { "regular" };
    format!("{}/{weight}", pdfcraft_fonts::embedding::face_key(face))
}

/// A source font program's document-face key, and the keys of the page's other subsets of its face,
/// which its face chains to.
pub(super) struct SourceFaceKey {
    pub(super) key: String,
    pub(super) chain: Vec<String>,
}

/// Each program's [`SourceFaceKey`], in order, for programs given as their face name, resource and
/// bytes. The subsets of one face are grouped here alone, so the key and the chain take the same ones.
///
/// The document faces are one registry for every open document, and resource names such as `F1`,
/// and even programs' lengths, repeat across documents. So the document-face key names the program
/// by its content, and by the resource and content of every subset of its face on the page, in the
/// page's order: a face is shared only where it draws the same glyphs from the same chain, so the
/// editor draws the program the save keeps (#9469).
pub(super) fn source_face_keys<'a>(programs: impl IntoIterator<Item = (&'a str, &'a str, &'a [u8])>) -> Vec<SourceFaceKey> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let programs: Vec<(String, &str, u64)> = programs
        .into_iter()
        .map(|(face, resource, bytes)| {
            let mut content = DefaultHasher::new();
            content.write(bytes);
            (face_group(face, bytes), resource, content.finish())
        })
        .collect();
    // Each program's group: the page's subsets of its face, itself included, by index in the page's order.
    let groups: Vec<Vec<usize>> =
        programs.iter().map(|(face, ..)| programs.iter().enumerate().filter(|(_, (f, ..))| f == face).map(|(i, _)| i).collect()).collect();
    // Each key takes the whole group in the page's order, the program's own place in it included:
    // a sibling's key changes with the group, so a face's chain changes with it too. A face found
    // by its key keeps the chain it was loaded with, so one key must always mean one chain.
    let keys: Vec<String> = programs
        .iter()
        .zip(&groups)
        .map(|((_, resource, content), group)| {
            let mut key = DefaultHasher::new();
            resource.hash(&mut key);
            key.write_u64(*content);
            for (_, member, content) in group.iter().filter_map(|i| programs.get(*i)) {
                member.hash(&mut key);
                key.write_u64(*content);
            }
            format!("pdf-source-{resource}-{:016x}", key.finish())
        })
        .collect();
    // A face chains the rest of its group, in the page's order.
    groups
        .iter()
        .enumerate()
        .zip(&keys)
        .map(|((at, group), key)| SourceFaceKey {
            key: key.clone(),
            chain: group.iter().filter(|i| **i != at).filter_map(|i| keys.get(*i).cloned()).collect(),
        })
        .collect()
}

/// The letter spacing, in points, a run is laid out with once more to count the gaps it widens.
const GAP_PROBE: f32 = 64.0;

fn source_spacing(before: &str, run: &str, target: f32, native: f32, probe: f32) -> f32 {
    let mut gaps = ((probe - native) / GAP_PROBE).round();
    if !before.is_empty() && !before.ends_with('\n') && !run.starts_with('\n') {
        gaps += 1.0;
    }
    (target - native) / gaps.max(1.0)
}

pub(super) fn editor_job(
    ctx: &egui::Context,
    ed: &LineEditor,
    faces: &BTreeMap<String, SourceFace>,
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
        for (range, index) in block.edited_spans(text) {
            let Some(line) = lines.get(index) else { continue };
            let base = phrase.unwrap_or(line.size);
            let mut look = source_look(&line.base_font, base, line.color, line.bold, line.italic);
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
            let run = text.get(range).unwrap_or_default();
            let source_face = run_face(faces, &line.font, run).filter(|_| original_face);
            let embedded = source_face.is_some();
            if let Some(face) = source_face {
                font.family = face.family();
            }
            let spaced = |spacing: f32| {
                let format = egui::TextFormat { font_id: font.clone(), extra_letter_spacing: spacing, ..Default::default() };
                ctx.fonts_mut(|f| f.layout_job(egui::text::LayoutJob::single_section(line.text.clone(), format)).size().x)
            };
            let native_width = spaced(0.0);
            let target_width = ((line.rect[2] - line.rect[0]) * look.size / base.max(0.01)) as f32 * scale;
            // Letter spacing goes between clusters, never between a letter and its marks: a Thai
            // run has far fewer gaps than characters, so spread over every character the run came
            // out narrower or wider than the page's and rewrapped (#10957). Measure the gaps.
            let spacing = if original_face { source_spacing(&job.text, run, target_width, native_width, spaced(GAP_PROBE)) } else { 0.0 };
            job.append(
                run,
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
    faces: &BTreeMap<String, SourceFace>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_latin_run_keeps_its_face_when_thai_text_is_added() {
        let font = FontRef::named("Latin subset");
        let source = SourceFace { font: font.clone(), face: "Latin".into(), thai: Default::default() };
        let faces = BTreeMap::from([("F1".into(), source)]);
        assert_eq!(run_face(&faces, "F1", "Latin กิ"), Some(&font));
    }

    #[test]
    fn a_later_section_counts_the_gap_before_its_first_cluster() {
        let width = 12.0;
        let probe = width + GAP_PROBE;
        assert_eq!(source_spacing("", "กิข", 16.0, width, probe), 4.0);
        assert_eq!(source_spacing("A", "กิข", 16.0, width, probe), 2.0);
        assert_eq!(source_spacing("A\n", "กิข", 16.0, width, probe), 4.0);
        assert_eq!(source_spacing("A", "\nกิข", 16.0, width, probe), 4.0);
    }
}
