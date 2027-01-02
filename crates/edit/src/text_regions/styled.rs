use super::super::interp::{Paint, TextState};
use super::grouping::{across, break_gap, is_centred, row_rect, unmarked_wrap};
use super::{
    BlockStyle, Dict, Document, EditError, EmbeddedFace, HashMap, LineEdit, MAX_TYPE3_GLYPHS, Matrix, Metrics, Object, Op, PdfString, Pieces,
    RangeStyle, TextBlock, TextLine, Type3Glyph, builtin_thai_choice, coincident_ops, content_streams, fallback_face, japanese_glyph_from,
    leans_right, needs_type3, no_fallback_font, no_glyph_for, page_dict, paragraph_separator, reveal_ops, rewritten_contents, row_break,
    source_encodes, source_family, source_program, source_show, source_space, source_width, splice, type3_faces, type3_glyph, write_type3_glyphs,
};

// The draft is capped at 4 MiB; also bound the outline data prepared across all fallback faces.
// A glyph budget worth 64 full batches (15,360 glyphs with the production batch size).
// Lowering the internal batch size for tests lowers the budget by the same ratio.
const MAX_STYLED_FALLBACK_BATCHES: usize = 64;

struct FallbackGroup {
    face: &'static EmbeddedFace,
    seen: std::collections::HashSet<char>,
    glyphs: Vec<Type3Glyph>,
    positions: Vec<usize>,
}

struct FallbackBuilder {
    groups: Vec<FallbackGroup>,
    names: std::collections::BTreeMap<(String, bool, char), usize>,
    glyphs: usize,
    per_font: usize,
    budget: usize,
}

struct FontResolver<'a> {
    doc: &'a mut Document,
    fonts: &'a mut Dict,
    metrics: &'a mut std::collections::BTreeMap<String, Metrics>,
    full_faces: HashMap<String, String>,
    programs: HashMap<String, Option<std::sync::Arc<Vec<u8>>>>,
}

impl FontResolver<'_> {
    fn complete_program(&mut self, name: &str, text: &str) -> Option<std::sync::Arc<Vec<u8>>> {
        self.programs
            .entry(name.to_owned())
            .or_insert_with(|| source_program(self.doc, self.fonts, name).map(std::sync::Arc::new))
            .clone()
            .filter(|bytes| pdfcraft_fonts::embedding::covers(bytes, text))
    }

    fn encodable_font(&mut self, source: &TextLine, text: &str, requested: Option<&str>) -> Result<Option<String>, EditError> {
        if let Some(resource) = requested {
            // A contextual glyph is drawn from the shaped run's own mapping, so the
            // selected PDF encoding need not have an independent code for its mark.
            if !self.metrics.get(resource).is_some_and(|metrics| source_encodes(metrics, text))
                && !(pdfcraft_fonts::source_shaping::required(text) && self.complete_program(resource, text).is_some())
            {
                return Err(EditError::Invalid(format!(
                    "the selected font resource {resource} cannot show U+{:04X}",
                    text.chars().next().map_or(0, u32::from)
                )));
            }
            return Ok(Some(resource.to_owned()));
        }
        if self.metrics.get(&source.font).is_some_and(|metrics| source_encodes(metrics, text)) {
            return Ok(Some(source.font.clone()));
        }
        if let Some((name, _)) = self.metrics.iter().find(|(_, metrics)| {
            pdfcraft_fonts::embedding::face_key(&metrics.base_font) == pdfcraft_fonts::embedding::face_key(&source.base_font)
                && source_encodes(metrics, text)
        }) {
            return Ok(Some(name.clone()));
        }
        if let Some(face) =
            pdfcraft_fonts::embedding::matching_faces(&source.base_font).into_iter().find(|face| pdfcraft_fonts::embedding::covers(face.bytes, text))
        {
            return self.embed_face(face.name(), face.bytes, face.family, "the full source font could not be loaded").map(Some);
        }
        let Some(bytes) = self.complete_program(&source.font, text) else {
            return Ok(None);
        };
        let key = format!("source {}", source.font);
        if let Some(name) = self.full_faces.get(&key) {
            return Ok(Some(name.clone()));
        }
        let family = pdfcraft_fonts::embedding::names(&bytes).map_or_else(|_| source.base_font.clone(), |(family, _)| family);
        self.embed_face(key, &bytes, &family, "the source font could not be loaded").map(Some)
    }

    fn embed_face(&mut self, key: String, bytes: &[u8], family: &str, missing_message: &str) -> Result<String, EditError> {
        if let Some(name) = self.full_faces.get(&key) {
            return Ok(name.clone());
        }
        let name = pdfcraft_fonts::embedding::embed(self.doc, self.fonts, bytes, family).map_err(EditError::Invalid)?;
        let font =
            self.fonts.get(name.as_bytes()).and_then(|resource| self.doc.dict(resource)).ok_or_else(|| EditError::Invalid(missing_message.into()))?;
        self.metrics.insert(name.clone(), Metrics::from_dict(self.doc, &font));
        self.full_faces.insert(key, name.clone());
        Ok(name)
    }

    fn substitute_font(&mut self, source: &TextLine) -> String {
        let family = source_family(&source.base_font);
        let base = family.base_font(source.bold, source.italic);
        let name = format!("PCEd{}", base.replace('-', ""));
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name(base));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        self.metrics.entry(name.clone()).or_insert_with(|| Metrics::from_dict(self.doc, &font));
        self.fonts.set(name.clone().into_bytes(), Object::Dict(font));
        name
    }
}

struct LegacyFace {
    /// Shared by every resource name of one font object: its program is decoded and kept once.
    glyphs: Option<std::rc::Rc<pdfcraft_fonts::pdf::LegacyThaiFont>>,
    metrics: Metrics,
    /// Weight and slant ([`FontStyle::of`]).
    style: FontStyle,
    /// The font object the resource names, when it is given by reference.
    object: Option<pdfcraft_cos::ObjRef>,
    /// Its text-space fallback ([`source_space`]), in ems.
    space: f64,
}

/// What one edit may decode of its THSarabunPSK subsets' font data: their programs (each at most
/// 16 MiB), which it keeps, and the streams of the metrics read to measure them and to adapt their
/// programs' cmaps: their CMaps and glyph maps, and a subset's program again, for which of its
/// glyphs have outlines. A page may name many of them. The metrics read to find the subsets among
/// the page's fonts aren't charged to it.
const MAX_THAI_PROGRAMS: usize = 64 << 20;

/// Largest source row the Thai shaping paths accept at once. Coalesced contextual spans stay
/// within it so shaping never refuses a paragraph whose rows each fit.
const MAX_THAI_ROW: usize = 262_144;

/// Largest glyph count one shaped run accepts; coalesced spans stay below it too.
const MAX_SHAPING_GLYPHS: usize = 65_534;

struct PreparedCharacters {
    values: Vec<StyledChar>,
    substituted: Option<String>,
    thai: ThaiShaping,
}

/// How the Thai spans of an edit are shaped, by the font name their characters carry.
#[derive(Default)]
struct ThaiShaping {
    /// Draft-only names drawn with the bundled Thai outlines.
    outlined: std::collections::HashSet<String>,
    /// Source faces shaped in their existing codes, by resource name.
    legacy: HashMap<String, LegacyFace>,
    /// Draft-only names whose rows, Latin ones included, are shaped and embedded with the
    /// complete program of this same-face resource: a span its subsets can't show in place.
    program: HashMap<String, String>,
}

/// How a Thai span keeps its source face ([`legacy_thai_font`]).
enum ThaiSpan {
    /// In this resource's existing codes.
    InPlace(String),
    /// Shaped by this same-face resource's complete program with its own layout.
    Program(String),
}

struct CharacterPreparation<'a> {
    doc: &'a mut Document,
    first: &'a TextLine,
    lines: &'a [TextLine],
    draft: &'a str,
    spans: Vec<(std::ops::Range<usize>, usize)>,
    style: &'a BlockStyle,
    overrides: &'a HashMap<usize, &'a RangeStyle>,
    fonts: &'a mut Dict,
    metrics: &'a mut std::collections::BTreeMap<String, Metrics>,
    max_glyphs: usize,
}

impl CharacterPreparation<'_> {
    fn prepare(self) -> Result<PreparedCharacters, EditError> {
        let Self { doc, first, lines, draft, spans, style, overrides, fonts, metrics, max_glyphs } = self;
        let thai_choice = builtin_thai_choice(fonts);
        let mut thai = ThaiShaping::default();
        let mut thai_programs = pdfcraft_cos::DecodeBudget::new(MAX_THAI_PROGRAMS, 0);
        let mut chars = Vec::new();
        let mut substituted = None;
        let mut fallback = FallbackBuilder::new(max_glyphs);
        let mut resolver = FontResolver { doc, fonts, metrics, full_faces: HashMap::new(), programs: HashMap::new() };
        // Draft-only aliases are shared by every span that selects the same face for one source
        // line, so calibration gives all of that face's spans the same shaped factor.
        let mut outline_aliases: HashMap<usize, String> = HashMap::new();
        let mut program_aliases: HashMap<(usize, String), String> = HashMap::new();
        for (range, index) in spans {
            let source = lines.get(index).unwrap_or(first);
            let span = draft.get(range.clone()).unwrap_or_default();
            // Keep the exact source face. A different Thai face requires an explicit choice.
            // Interface fallback fonts never enter a PDF.
            let selected_resource = overrides.get(&index).and_then(|r| r.resource.as_deref()).or(style.resource.as_deref());
            let use_thai_outlines = if selected_resource == Some(thai_choice.as_str()) {
                let face = pdfcraft_fonts::document_thai_font().ok_or_else(|| thai_face_missing(&thai_choice))?;
                if !covers_rows(face.bytes, span) {
                    let missing = span.chars().find(|&c| !row_break(c) && !pdfcraft_fonts::embedding::covers(face.bytes, c.encode_utf8(&mut [0; 4])));
                    return Err(EditError::Invalid(match missing {
                        Some(c) => format!("{} has no glyph for {c} (U+{:04X}); choose a font that covers the text", face.family, u32::from(c)),
                        None => format!("{} cannot show every character in this selection; choose a font that covers the text", face.family),
                    }));
                }
                substituted = Some(face.family.to_owned());
                true
            } else {
                selected_resource.is_none() && matching_thai_outline(resolver.doc, resolver.fonts, source, span)
            };
            if use_thai_outlines {
                substituted = pdfcraft_fonts::document_thai_font().map(|f| f.family.to_owned());
            }
            let existing_thai = if !use_thai_outlines {
                let chosen = match selected_resource {
                    None => Some(source.clone()),
                    Some(resource) => resolver.fonts.get(resource.as_bytes()).and(resolver.metrics.get(resource)).map(|metrics| {
                        let mut chosen = source.clone();
                        chosen.font = resource.to_owned();
                        chosen.base_font.clone_from(&metrics.base_font);
                        chosen
                    }),
                };
                match chosen {
                    Some(chosen) => legacy_thai_font(resolver.doc, resolver.fonts, &chosen, span, &mut thai.legacy, &mut thai_programs)?,
                    None => None,
                }
            } else {
                None
            };
            let outline_name = if use_thai_outlines {
                // A draft-only name prevents this choice from affecting another style span that
                // explicitly selects the original resource. It is never saved into the PDF.
                let name = if let Some(name) = outline_aliases.get(&index) {
                    name.clone()
                } else {
                    let mut name = format!("PCOutlineThai{index}");
                    while resolver.metrics.contains_key(&name) {
                        name.push('_');
                    }
                    if let Some(m) = resolver
                        .metrics
                        .get(&source.font)
                        .or_else(|| source.origin.state.font.as_ref().and_then(|(name, _)| resolver.metrics.get(name)))
                        .cloned()
                    {
                        resolver.metrics.insert(name.clone(), m);
                    }
                    thai.outlined.insert(name.clone());
                    outline_aliases.insert(index, name.clone());
                    name
                };
                Some(name)
            } else {
                None
            };
            let (existing_thai, program_name) = match existing_thai {
                Some(ThaiSpan::InPlace(name)) => (Some(name), None),
                Some(ThaiSpan::Program(resource)) => {
                    // Draft-only too: another span may still show this resource's existing codes.
                    let key = (index, resource.clone());
                    let name = if let Some(name) = program_aliases.get(&key) {
                        name.clone()
                    } else {
                        let mut name = format!("PCProgramThai{index}");
                        while resolver.metrics.contains_key(&name) {
                            name.push('_');
                        }
                        if let Some(m) = resolver.metrics.get(&source.font).cloned() {
                            resolver.metrics.insert(name.clone(), m);
                        }
                        thai.program.insert(name.clone(), resource);
                        program_aliases.insert(key, name.clone());
                        name
                    };
                    (None, Some(name))
                }
                None => (None, None),
            };
            let start = range.start;
            for (offset, ch) in draft.get(range).unwrap_or_default().char_indices() {
                // A row break moves to the next row instead of asking a font for a glyph. The CR
                // of a CRLF stays a `\r` the rows skip, so the pair is one break; every other break
                // is written as `\n`. Either way it keeps its place among the draft's characters,
                // which rows are counted in.
                if row_break(ch) {
                    let crlf = ch == '\r'
                        && start.checked_add(offset).and_then(|at| draft.get(at.saturating_add(1)..)).is_some_and(|rest| rest.starts_with('\n'));
                    chars.push((if crlf { '\r' } else { '\n' }, index, source.font.clone()));
                    continue;
                }
                // No font has a glyph for a tab, a form feed or other control white space (a list's
                // tab after its bullet reads back as one, #6145): written as a space, as the
                // paragraph rewritten in one style writes it, not handed to a font that can't show it.
                let ch = if ch.is_whitespace() && ch.is_control() { ' ' } else { ch };
                let text = ch.to_string();
                let requested = overrides.get(&index).and_then(|range| range.resource.as_deref()).or(style.resource.as_deref());
                let name = if let Some(name) = outline_name.as_ref().or(program_name.as_ref()) {
                    name.clone()
                } else if let Some(name) = &existing_thai {
                    name.clone()
                } else if let Some(name) = resolver.encodable_font(source, &text, requested)? {
                    name
                } else if needs_type3(&text) {
                    // The text's own font, before a range changed it, could draw the character: the
                    // font of any run the line was joined from (a later subset may be the one that
                    // encodes it), not only the first run's.
                    let drawn = source
                        .origin
                        .state
                        .font
                        .as_ref()
                        .map(|(name, _)| name.as_str())
                        .into_iter()
                        .chain(source.runs.iter().map(|run| run.3.as_str()))
                        .filter_map(|name| resolver.metrics.get(name))
                        .any(|metrics| source_encodes(metrics, &text));
                    fallback.prepare(source, overrides.get(&index).copied(), drawn, ch, &text, chars.len())?
                } else {
                    let name = resolver.substitute_font(source);
                    substituted = Some(source_family(&source.base_font).base_font(source.bold, source.italic).to_owned());
                    name
                };
                chars.push((ch, index, name));
            }
        }
        drop(resolver);
        for group in fallback.groups {
            let written = write_type3_glyphs(doc, fonts, group.face, false, group.glyphs, fallback.per_font);
            for name in &written.names {
                let font = fonts
                    .get(name.as_bytes())
                    .and_then(|resource| doc.dict(resource))
                    .ok_or_else(|| EditError::Invalid("the fallback font could not be loaded".into()))?;
                metrics.insert(name.clone(), Metrics::from_dict(doc, &font));
            }
            for position in group.positions {
                let item = chars.get_mut(position).ok_or_else(|| EditError::Invalid("the fallback character is missing".into()))?;
                let (font, _) = written.codes.get(&item.0).ok_or_else(|| EditError::Invalid("the fallback glyph is missing".into()))?;
                item.2 = written.names.get(*font).cloned().ok_or_else(|| EditError::Invalid("the fallback font is missing".into()))?;
            }
            substituted = Some(written.family.to_owned());
        }
        Ok(PreparedCharacters { values: chars, substituted, thai })
    }
}

impl FallbackBuilder {
    fn new(max_glyphs: usize) -> Self {
        let per_font = max_glyphs.clamp(1, MAX_TYPE3_GLYPHS);
        Self {
            groups: Vec::new(),
            names: std::collections::BTreeMap::new(),
            glyphs: 0,
            per_font,
            budget: per_font.saturating_mul(MAX_STYLED_FALLBACK_BATCHES),
        }
    }

    fn prepare(
        &mut self,
        source: &TextLine,
        range: Option<&RangeStyle>,
        drawn: bool,
        ch: char,
        text: &str,
        position: usize,
    ) -> Result<String, EditError> {
        let key = (source.base_font.clone(), source.bold, ch);
        let group_index = if let Some(index) = self.names.get(&key) {
            *index
        } else {
            let (faces, _) = type3_faces(text, source_family(&source.base_font), source.bold)?;
            let face = fallback_face(&faces, &[ch], |face, ch| japanese_glyph_from(face, ch).is_ok()).ok_or_else(|| no_fallback_font(text))?;
            let index = self.groups.iter().position(|group| std::ptr::eq(group.face, face)).unwrap_or_else(|| {
                let index = self.groups.len();
                self.groups.push(FallbackGroup { face, seen: Default::default(), glyphs: Vec::new(), positions: Vec::new() });
                index
            });
            self.names.insert(key, index);
            index
        };
        let group = self.groups.get_mut(group_index).ok_or_else(|| EditError::Invalid("the fallback face is missing".into()))?;
        // The generated fonts are upright, and not every face has a bold: what a range that sets
        // bold or italic without a font asks of a visible character and they can't draw is
        // refused, not dropped (#7275). So is the weight or slant the range leaves alone, when the
        // run's own font showed the character with it (`drawn`), but only for a range that sets a
        // weight or slant itself: one that sets only a color, size or the like draws as it always
        // did. A range that names a font draws as it always did.
        if let Some(range) = range.filter(|range| range.family.is_none() && (range.bold.is_some() || range.italic.is_some()) && !ch.is_whitespace()) {
            // Text whose matrix leans right is slanted whatever its glyphs are, so an italic the
            // range asks for is already there.
            let leans = leans_right(source.origin.tm, source.origin.ctm);
            let italic = match range.italic {
                Some(italic) => italic && !leans,
                None => drawn && source.italic,
            };
            let bold = range.bold.unwrap_or(drawn && source.bold);
            let lost = if italic { Some("italic") } else { (bold && !group.face.style.contains("Bold")).then_some("bold") };
            if let Some(lost) = lost {
                return Err(EditError::Invalid(format!(
                    "a range's {lost} can't be drawn on {ch} (U+{:04X}): its fallback glyphs from {} have no {lost}; set font_resource on the range to a font that has it, or leave {lost} off",
                    u32::from(ch),
                    group.face.family
                )));
            }
        }
        if group.seen.insert(ch) {
            if self.glyphs >= self.budget {
                return Err(EditError::Invalid(format!(
                    "the replacement needs more than {} fallback glyphs; edit a smaller paragraph or load a complete font",
                    self.budget
                )));
            }
            let (path, width) = type3_glyph(group.face, ch)?.ok_or_else(|| no_glyph_for(group.face, ch))?;
            let code = u8::try_from((group.glyphs.len() % self.per_font).saturating_add(1))
                .map_err(|_| EditError::Invalid("replacement text has too many unique characters".into()))?;
            group.glyphs.push(Type3Glyph { code, ch, path, width });
            self.glyphs = self.glyphs.saturating_add(1);
        }
        group.positions.push(position);
        Ok(String::new())
    }
}

/// The smallest size, in points, that rewritten text is drawn at.
const MIN_SIZE: f64 = 0.1;

struct StyledLines<'a> {
    lines: Vec<TextLine>,
    spans: Vec<(std::ops::Range<usize>, usize)>,
    underlines: HashMap<usize, bool>,
    overrides: HashMap<usize, &'a RangeStyle>,
    /// The original source line each styled line came from (`of(index)` for unmodified lines).
    source_of: HashMap<usize, usize>,
    changed_faces: std::collections::HashSet<usize>,
    /// The standard faces the ranges set, by the resource name each is drawn with.
    synthesized: std::collections::BTreeMap<String, String>,
}

type StyledChar = (char, usize, String);

/// End of a contiguous run sharing both its style and font resource.
fn styled_run_end(items: &[StyledChar], start: usize) -> usize {
    let Some(first) = items.get(start) else { return start };
    let mut end = start + 1;
    while items.get(end).is_some_and(|next| next.1 == first.1 && next.2 == first.2) {
        end += 1;
    }
    end
}

type StyledRows = Vec<Vec<StyledChar>>;
type RowRanges = Vec<std::ops::Range<usize>>;
/// Which rows a line break in the draft started, as against wrapping.
type ExplicitRows = Vec<bool>;
enum ShapedFont {
    Existing(Vec<(String, Vec<u8>)>),
    Program { bytes: Vec<u8>, family: String },
    ThaiOutlines,
}
struct ShapedText {
    run: pdfcraft_fonts::source_shaping::ShapedRun,
    font: ShapedFont,
}
type ShapedRunCache = HashMap<(usize, usize), ShapedText>;

struct ShapedRows {
    runs: ShapedRunCache,
    advances: HashMap<(usize, usize), f64>,
    char_advances: HashMap<(usize, usize), Vec<f64>>,
}

fn prepare_shaped_rows(
    doc: &Document,
    fonts: &Dict,
    thai: &ThaiShaping,
    rows: &[Vec<StyledChar>],
    kept: &[bool],
    advance: impl Fn(&StyledChar) -> f64,
) -> Result<ShapedRows, EditError> {
    let mut runs = HashMap::new();
    let mut advances = HashMap::new();
    let mut char_advances = HashMap::new();
    for (row_index, row) in rows.iter().enumerate().filter(|(index, _)| !kept.get(*index).copied().unwrap_or(false)) {
        let mut at = 0;
        while let Some(item) = row.get(at) {
            let end = styled_run_end(row, at);
            let segment = row.get(at..end).unwrap_or_default();
            let widths: Vec<f64> = segment.iter().map(&advance).collect();
            advances.insert((row_index, at), widths.iter().copied().sum());
            char_advances.insert((row_index, at), widths);
            let text: String = segment.iter().map(|character| character.0).collect();
            if let Some(shaped) = shape_source(doc, fonts, thai, &item.2, &text)? {
                runs.insert((row_index, at), shaped);
            }
            at = end;
        }
    }
    Ok(ShapedRows { runs, advances, char_advances })
}

type ShapedResources = HashMap<(usize, usize), Vec<(String, Vec<u8>)>>;

fn embed_shaped_resources(doc: &mut Document, fonts: &mut Dict, runs: &ShapedRunCache) -> Result<ShapedResources, EditError> {
    let mut resources = HashMap::new();
    for (key, shaped) in runs {
        let glyphs = match &shaped.font {
            ShapedFont::Existing(codes) => codes.clone(),
            ShapedFont::ThaiOutlines => crate::added::thai_glyph_resources(doc, fonts, &shaped.run)?,
            ShapedFont::Program { bytes, family } => {
                let mappings: Vec<_> = shaped.run.glyphs.iter().map(|glyph| (glyph.text.clone(), glyph.id)).collect();
                let resource = pdfcraft_fonts::embedding::embed_mapping(doc, fonts, bytes, family, &mappings).map_err(EditError::Invalid)?;
                (0..shaped.run.glyphs.len())
                    .map(|i| {
                        let code = u16::try_from(i.saturating_add(1)).map_err(|_| EditError::Invalid("shaped glyph limit".into()))?;
                        Ok((resource.clone(), code.to_be_bytes().to_vec()))
                    })
                    .collect::<Result<Vec<_>, EditError>>()?
            }
        };
        resources.insert(*key, glyphs);
    }
    Ok(resources)
}

/// A positioned glyph run, kept in one text object across Type 3 font shards.
struct ShapedRunDrawing<'a> {
    doc: &'a Document,
    fonts: &'a Dict,
    shaped: &'a pdfcraft_fonts::source_shaping::ShapedRun,
    resources: &'a [(String, Vec<u8>)],
    text: &'a str,
    matrix: [f64; 6],
    size: f64,
    thai: bool,
}

impl ShapedRunDrawing<'_> {
    /// Draw and return the run's advance in text space, including cluster-safe spacing.
    fn draw(&self, block_ops: &mut Vec<Op>, state: &mut TextState) -> Result<f64, EditError> {
        let Self { doc, fonts, shaped, resources, text, matrix: tm, size, thai } = *self;
        let n = pdfcraft_content::num;
        let (resource, _) = self.resources.first().ok_or_else(|| EditError::Invalid("shaped run has no glyphs".into()))?;
        let mut properties = Dict::new();
        properties.set(b"ActualText".to_vec(), Object::String(PdfString::text(text)));
        block_ops.push(Op::new("BDC", vec![Object::name("Span"), Object::Dict(properties)]));
        state.font = Some((resource.clone(), size));
        // One text object for the run: each glyph is placed where shaping put it by a TJ
        // adjustment from where the glyph before it ends (its advance in the embedded
        // font's widths), and raised by the text rise for a mark set above or below
        // (ISO 32000-1 §9.4.3, §9.3.7). Font-program codes are separate from Unicode;
        // ToUnicode and ActualText keep the logical text.
        let per_unit = 1000.0 / size;
        if !per_unit.is_finite() {
            return Err(EditError::Invalid("the shaped text has no size".into()));
        }
        let mut shown_fonts = HashMap::new();
        for (name, _) in resources {
            if !shown_fonts.contains_key(name) {
                let font = fonts.get(name.as_bytes()).and_then(|f| doc.dict(f)).ok_or_else(|| EditError::Invalid("shaped font is missing".into()))?;
                shown_fonts.insert(name.clone(), Metrics::from_dict(doc, &font));
            }
        }
        // Keep the original text settings. TJ compensates for the automatic PDF advance
        // after each glyph, while shaping keeps marks attached to their cluster.
        let (char_spacing, word_spacing, rise) = (state.char_spacing, state.word_spacing, state.rise);
        block_ops.push(Op::new("BT", vec![]));
        block_ops.extend(state.ops());
        block_ops.push(Op::new("Tm", tm.iter().map(|v| n(*v)).collect()));
        // `pen`: where the next glyph would start, in thousandths of the font size.
        let (mut pen, mut extra, mut raised) = (0.0, 0.0, rise);
        let mut shown_glyphs: Vec<Object> = Vec::new();
        let mut cluster_spacing = 0.0;
        let mut current_resource = resource.as_str();
        for (i, glyph) in shaped.glyphs.iter().enumerate() {
            let (name, code) = resources.get(i).ok_or_else(|| EditError::Invalid("shaped glyph resource is missing".into()))?;
            let shown = shown_fonts.get(name).ok_or_else(|| EditError::Invalid("shaped font is missing".into()))?;
            if name != current_resource {
                if !shown_glyphs.is_empty() {
                    block_ops.push(Op::new("TJ", vec![Object::Array(std::mem::take(&mut shown_glyphs))]));
                }
                block_ops.push(Op::new("Tf", vec![Object::name(name), n(size)]));
                current_resource = name;
            }
            if thai && !glyph.text.is_empty() {
                // Apply spacing only after a whole cluster, keeping marks on their base.
                extra += cluster_spacing;
                cluster_spacing = char_spacing * glyph.text.chars().count() as f64 + word_spacing * glyph.text.matches(' ').count() as f64;
            }
            let target = (glyph.position[0] * size + extra) * per_unit;
            let glyph_rise = rise + glyph.position[1] * size;
            if (glyph_rise - raised).abs() > 1e-9 || shown_glyphs.len() >= 4096 {
                if !shown_glyphs.is_empty() {
                    block_ops.push(Op::new("TJ", vec![Object::Array(std::mem::take(&mut shown_glyphs))]));
                }
                if (glyph_rise - raised).abs() > 1e-9 {
                    block_ops.push(Op::new("Ts", vec![n(glyph_rise)]));
                    raised = glyph_rise;
                }
            }
            if (target - pen).abs() > 1e-6 {
                shown_glyphs.push(n(pen - target));
            }
            shown_glyphs.push(Object::String(PdfString::literal(code.clone())));
            let cid = code.iter().fold(0_u32, |value, byte| value.saturating_mul(256).saturating_add(u32::from(*byte)));
            pen = target
                + if code.is_empty() {
                    0.0
                } else {
                    shown.width(cid) * 1000.0 + (char_spacing + if shown.is_space(cid, code.len()) { word_spacing } else { 0.0 }) * per_unit
                };
            if !thai {
                extra += char_spacing * glyph.text.chars().count() as f64 + word_spacing * glyph.text.matches(' ').count() as f64;
            }
        }
        let end = (shaped.advance * size + extra + cluster_spacing) * per_unit;
        if (end - pen).abs() > 1e-6 {
            shown_glyphs.push(n(pen - end));
        }
        if !shown_glyphs.is_empty() {
            block_ops.push(Op::new("TJ", vec![Object::Array(shown_glyphs)]));
        }
        if (raised - rise).abs() > 1e-9 {
            block_ops.push(Op::new("Ts", vec![n(rise)]));
        }
        block_ops.push(Op::new("ET", vec![]));
        (state.char_spacing, state.word_spacing) = (char_spacing, word_spacing);
        extra += cluster_spacing;
        block_ops.push(Op::new("EMC", vec![]));
        Ok(shaped.advance * size + extra)
    }
}

fn validate_contextual_rows(rows: &[Vec<StyledChar>], kept: &[bool]) -> Result<(), EditError> {
    for (row, _) in rows.iter().zip(kept).filter(|(_, retained)| !**retained) {
        let text: String = row.iter().map(|character| character.0).collect();
        if pdfcraft_fonts::source_shaping::required(&text)
            && row.first().is_some_and(|first| row.iter().any(|character| character.1 != first.1 || character.2 != first.2))
        {
            return Err(EditError::Invalid(
                "contextual/bidi text across font or style boundaries needs a uniform full-face row; mixed contextual runs are not yet supported"
                    .into(),
            ));
        }
    }
    Ok(())
}

fn line_nominal_width(
    index: usize,
    source: &TextLine,
    chars: &[(char, usize, String)],
    metrics: &std::collections::BTreeMap<String, Metrics>,
    space_of: &impl Fn(&str, &Metrics) -> f64,
) -> Option<f64> {
    // A line joined across several resources of one font (#3661) is measured run by run, in
    // each one's own encoding and widths: the first resource alone may not encode the others'
    // letters, which then measured nothing and stretched the rewrite up to `200 Tz` (#5769).
    // A space joining put between two runs is measured in the line's font. A run whose font
    // has no metrics leaves the line uncalibrated rather than measured in a font that may not
    // encode it. A row restyled into another face keeps the runs it was read from, but is
    // written in that face (`apply_range_styles`): it is measured whole in it, as before.
    // A word drawn in several fonts is a run that names none (`reordered_runs`): no one font
    // measures the line, wherever in it the word is.
    if source.runs.iter().any(|run| run.3.is_empty()) {
        return None;
    }
    let read_as_drawn = source.runs.first().is_some_and(|run| run.3 == source.font);
    if read_as_drawn && source.runs.iter().any(|run| run.3 != source.font) {
        return source.runs.iter().try_fold(0.0, |width, (text, _, spaced, font)| {
            let measure = |font: &str, text: &str| {
                metrics.get(font).map(|m| {
                    source_width(
                        m,
                        text,
                        source.origin.state.font.as_ref().map_or(1.0, |(_, s)| *s),
                        space_of(font, m),
                        source.origin.state.char_spacing,
                        source.origin.state.word_spacing,
                    )
                })
            };
            let gap = if *spaced { measure(&source.font, " ")? } else { 0.0 };
            Some(width + gap + measure(font, text)?)
        });
    }
    let font_name = metrics
        .get(&source.font)
        .filter(|m| source_encodes(m, &source.text))
        .map(|_| &source.font)
        .or_else(|| chars.iter().find(|c| c.1 == index && c.0 != '\n').map(|c| &c.2));
    let width_in = |name: &str, m: &Metrics, text: &str| {
        source_width(
            m,
            text,
            source.origin.state.font.as_ref().map_or(1.0, |(_, s)| *s),
            space_of(name, m),
            source.origin.state.char_spacing,
            source.origin.state.word_spacing,
        )
    };
    font_name.and_then(|name| metrics.get(name).filter(|m| source_encodes(m, &source.text)).map(|m| width_in(name, m, &source.text))).or_else(|| {
        // Generated same-face subsets can form one source line even though no one
        // subset encodes it all. Measure the ORIGINAL text, not the edited draft:
        // adding characters must retain the source's spacing, not squeeze to its width.
        // Shaped text has a separate authoritative advance below.
        if source.face.is_none() || pdfcraft_fonts::source_shaping::required(&source.text) {
            return None;
        }
        let face = pdfcraft_fonts::embedding::face_key(&source.base_font);
        source.text.chars().try_fold(0.0, |width, ch| {
            let text = ch.to_string();
            let (name, m) = metrics
                .get_key_value(&source.font)
                .filter(|(_, m)| source_encodes(m, &text))
                .or_else(|| metrics.iter().find(|(_, m)| pdfcraft_fonts::embedding::face_key(&m.base_font) == face && source_encodes(m, &text)))?;
            Some(width + width_in(name, m, &text))
        })
    })
}

/// The horizontal scale that makes each source line, rewritten in its own font and text state,
/// as wide as it is drawn (TJ kerning and justification are not in the text state), clamped to
/// 50–200 %. A line joined across several resources of one font is measured run by run, each run
/// in its own resource (see `line_nominal_width`). A line moved to a document font, or given a
/// family, a resource or another weight or slant by its own range (`changed_faces`), keeps factor 1. No factor is worked out for a line
/// whose measured width is not positive, or one with a run in a font that has no metrics.
#[allow(clippy::too_many_arguments)]
fn calibration_factors(
    lines: &[TextLine],
    original_lines: &[TextLine],
    source_of: &HashMap<usize, usize>,
    chars: &[(char, usize, String)],
    metrics: &std::collections::BTreeMap<String, Metrics>,
    style: &BlockStyle,
    overrides: &HashMap<usize, &RangeStyle>,
    indexes: &[usize],
    changed_faces: &std::collections::HashSet<usize>,
    space_of: impl Fn(&str, &Metrics) -> f64,
) -> HashMap<usize, f64> {
    let mut calibration = HashMap::new();
    for &index in indexes {
        let Some(styled_source) = lines.get(index) else { continue };
        // Calibration measures the original source state, before range styles changed its scale or
        // character spacing; synthetic styled lines map back to the line they came from.
        let mut source = styled_source.clone();
        if let Some(original) = source_of.get(&index).and_then(|original| original_lines.get(*original)) {
            source.origin.state.scale = original.origin.state.scale;
            source.origin.state.char_spacing = original.origin.state.char_spacing;
        }
        let source = &source;
        if let Some(nominal) = line_nominal_width(index, source, chars, metrics, &space_of) {
            let nominal = nominal * source.origin.state.scale * across(source);
            let changed_face = style.resource.is_some()
                || overrides.get(&index).is_some_and(|range| range.family.is_some() || range.resource.is_some())
                || changed_faces.contains(&index);
            let factor = if nominal > 0.0 && !changed_face { ((source.rect[2] - source.rect[0]) / nominal).clamp(0.5, 2.0) } else { 1.0 };
            calibration.insert(index, factor);
        }
    }
    calibration
}

/// The font each source index's prepared characters draw with, preferring a draft-only Thai
/// outline/program alias over the first character's fallback font.
fn source_font_choices(chars: &[StyledChar], thai: &ThaiShaping) -> HashMap<usize, String> {
    let mut choices = HashMap::new();
    let mut aliases = HashMap::new();
    for (_, line, name) in chars {
        choices.entry(*line).or_insert_with(|| name.clone());
        if thai.outlined.contains(name) || thai.program.contains_key(name) {
            aliases.entry(*line).or_insert_with(|| name.clone());
        }
    }
    choices.extend(aliases);
    choices
}

/// Calibration factors: a nominal factor for each source line, and, for a line whose draft uses a
/// different font for one of its spans, a shaped factor for that font only. A Latin span that shares
/// its source index with a bundled-outline Thai span keeps the nominal factor of its original font.
#[derive(Clone, Default)]
struct Calibration {
    nominal: HashMap<usize, f64>,
    by_font: HashMap<usize, HashMap<String, f64>>,
}

impl Calibration {
    fn get(&self, index: usize, font: &str) -> f64 {
        self.by_font.get(&index).and_then(|fonts| fonts.get(font)).or_else(|| self.nominal.get(&index)).copied().unwrap_or(1.0)
    }

    fn set_font(&mut self, index: usize, font: &str, factor: f64) {
        self.by_font.entry(index).or_default().insert(font.to_owned(), factor);
    }
}

/// The calibration factor of each source line: the nominal ratio from `calibration_factors`,
/// with a shaped source calibrated against its shaped advance rather than the nominal widths, then
/// fitted to the phrase size (`fit_to_phrase`).
#[allow(clippy::too_many_arguments)]
fn calibration_map(
    doc: &Document,
    fonts: &Dict,
    thai: &ThaiShaping,
    lines: &[TextLine],
    original_lines: &[TextLine],
    source_of: &HashMap<usize, usize>,
    chars: &[StyledChar],
    metrics: &std::collections::BTreeMap<String, Metrics>,
    font_choices: &HashMap<usize, String>,
    style: &BlockStyle,
    overrides: &HashMap<usize, &RangeStyle>,
    changed_faces: &std::collections::HashSet<usize>,
    indexes: &[usize],
    space_of: &impl Fn(&str, &Metrics) -> f64,
    phrase_size: Option<f64>,
) -> Calibration {
    let mut calibration = Calibration {
        nominal: calibration_factors(lines, original_lines, source_of, chars, metrics, style, overrides, indexes, changed_faces, space_of),
        ..Default::default()
    };
    let calibration_source = |index: usize| {
        let styled = lines.get(index)?;
        let mut source = styled.clone();
        if let Some(original) = source_of.get(&index).and_then(|original| original_lines.get(*original)) {
            source.origin.state.scale = original.origin.state.scale;
            source.origin.state.char_spacing = original.origin.state.char_spacing;
        }
        Some(source)
    };
    let calibrated_shaped_source = |index: usize| {
        calibration_source(index).is_some_and(|source| source.text.chars().any(|c| c.is_alphabetic() && !matches!(u32::from(c), 0x0e00..=0x0e7f)))
    };
    // For a shaped source, calibrate against its shaped advance rather than the nominal
    // widths: drawing and measuring apply the factor to that advance, so using the nominal
    // width would change the glyph scale again on every width-only edit.
    let mut aliases_by_source: HashMap<usize, Vec<String>> = HashMap::new();
    for (_, index, name) in chars {
        if thai.outlined.contains(name) || thai.program.contains_key(name) {
            let aliases = aliases_by_source.entry(*index).or_default();
            if !aliases.contains(name) {
                aliases.push(name.clone());
            }
        }
    }
    let shaping_required: std::collections::HashSet<usize> =
        chars.iter().filter(|c| pdfcraft_fonts::source_shaping::required(&c.0.to_string())).map(|c| c.1).collect();
    for &index in indexes {
        let Some(source) = calibration_source(index) else { continue };
        if !calibrated_shaped_source(index) || !calibration.nominal.contains_key(&index) {
            continue;
        }
        let changed_face = style.resource.is_some()
            || overrides.get(&index).is_some_and(|range| range.family.is_some() || range.resource.is_some())
            || changed_faces.contains(&index);
        if changed_face {
            continue;
        }
        // Shape with every font the prepared characters actually draw with: a bundled Thai
        // outline span uses its PCOutlineThai alias, not the original subset, and every prepared
        // alias gets its own factor so spans sharing a source line draw at the same scale.
        let mut font_names: Vec<std::borrow::Cow<'_, str>> = Vec::new();
        if let Some(name) = font_choices.get(&index) {
            font_names.push(std::borrow::Cow::Borrowed(name.as_str()));
        } else {
            font_names.push(std::borrow::Cow::Borrowed(source.font.as_str()));
        }
        for alias in aliases_by_source.get(&index).into_iter().flatten() {
            if !font_names.iter().any(|name| name.as_ref() == alias.as_str()) {
                font_names.push(std::borrow::Cow::Borrowed(alias.as_str()));
            }
        }
        for font_name in font_names {
            let font_name = font_name.as_ref();
            let shaped = match shape_source(doc, fonts, thai, font_name, &source.text) {
                Ok(Some(shaped)) => shaped,
                Ok(None) => continue,
                Err(_) => {
                    // Drop the shaped font's factor only when a draft run of this index is shaped; a
                    // Latin-only run keeps the nominal factor of its original font.
                    if shaping_required.contains(&index) {
                        calibration.set_font(index, font_name, 1.0);
                    }
                    continue;
                }
            };
            let font_size = source.origin.state.font.as_ref().map_or(source.size / source.origin.k.max(1e-6), |(_, size)| *size);
            let width = (shaped.run.advance * font_size
                + source.origin.state.char_spacing * source.text.chars().count() as f64
                + source.origin.state.word_spacing * source.text.matches(' ').count() as f64)
                * source.origin.state.scale
                * across(&source);
            if width.is_finite() && width > 0.0 {
                let factor = ((source.rect[2] - source.rect[0]) / width).clamp(0.5, 2.0);
                if factor.is_finite() {
                    calibration.set_font(index, font_name, factor);
                }
            }
        }
    }
    fit_to_phrase(&mut calibration, lines, phrase_size);
    calibration
}

/// The calibration factors fit each word to its box at its own size (its `Tf` in its text space,
/// which a range's size doesn't change). An OCR phrase drawn at one size needs the inverse ratio
/// too, so every word still spans the box the scan shows it in. The ratio is not clamped again:
/// a word OCR sized at three times the phrase's needs three times the calibration.
fn fit_to_phrase(calibration: &mut Calibration, lines: &[TextLine], phrase: Option<f64>) {
    let Some(phrase) = phrase else { return };
    let fitted = |index: usize, factor: f64| -> f64 {
        let own = lines.get(index).and_then(|source| Some(source.origin.state.font.as_ref()?.1 * source.origin.k));
        own.filter(|own| own.is_finite() && *own > 0.0).map_or(factor, |own| {
            let value = factor * own / phrase;
            if value.is_finite() { value } else { factor }
        })
    };
    for (index, factor) in calibration.nominal.iter_mut() {
        *factor = fitted(*index, *factor);
    }
    for (index, factors) in calibration.by_font.iter_mut() {
        for factor in factors.values_mut() {
            *factor = fitted(*index, *factor);
        }
    }
}

fn validated_ranges<'a>(draft: &str, style: &'a BlockStyle) -> Result<Vec<&'a RangeStyle>, EditError> {
    let mut ranges: Vec<_> = style.ranges.iter().collect();
    ranges.sort_by_key(|range| range.range.start);
    let invalid_range = ranges.iter().any(|range| {
        range.range.start >= range.range.end
            || draft.get(range.range.clone()).is_none()
            || [range.size, range.char_spacing, range.scale, range.rise].iter().flatten().any(|value| !value.is_finite())
            || range.rise.is_some_and(|value| value.abs() > 14_400.0)
            || range.size.is_some_and(|value| value <= 0.0 || value > 14_400.0)
            || range.color.is_some_and(|color| color.iter().any(|value| !value.is_finite() || !(0.0..=1.0).contains(value)))
    });
    if ranges.len() > 1024 || invalid_range || ranges.windows(2).any(|pair| pair[0].range.end > pair[1].range.start) {
        return Err(EditError::Invalid("text style ranges must be disjoint UTF-8 boundaries with finite formatting (at most 1024 ranges)".into()));
    }
    Ok(ranges)
}

pub(crate) fn replacement_text<'a>(block: &'a TextBlock, text: Option<&'a str>, style: &BlockStyle, width: bool) -> Result<&'a str, EditError> {
    let draft = match text {
        // An explicit text is the caller's draft, including a width handle's `reflow_text` and the
        // editor's typed text: width never replaces what the caller supplied, whatever ranges it
        // has. The paragraph's own joined text with no width is a style-only change and keeps the
        // rows; with style ranges and no new text, the old rows keep the range offsets the caller
        // addressed. With no text at all, width reflows the paragraph's own joined text.
        Some(text) if width || text != block.text => text,
        None if width && style.ranges.is_empty() && style.sources.is_empty() => &block.reflow_text,
        _ => &block.editor_text,
    };
    if draft.len() > 4_000_000 {
        return Err(EditError::Invalid("the replacement text is too large".into()));
    }
    Ok(draft)
}

fn has_no_effective_style_change(block: &TextBlock, draft: &str, style: &BlockStyle) -> bool {
    draft == block.editor_text && *style == BlockStyle::default()
}

fn page_font_metrics(
    doc: &Document,
    mut fonts: Dict,
    mut cached: HashMap<String, Metrics>,
    block: &TextBlock,
    lines: &[TextLine],
    synthesized: &std::collections::BTreeMap<String, String>,
) -> (Dict, std::collections::BTreeMap<String, Metrics>) {
    // Only the faces the ranges set are (re)built: a page resource a range selects by name, even
    // one an earlier edit named `PCRange…`, is kept as it is (#7275).
    for (name, base_font) in synthesized {
        cached.remove(name);
        fonts.set(name.as_bytes().to_vec(), Object::Dict(standard_face(base_font)));
    }
    let mut metrics = std::collections::BTreeMap::new();
    for (name, object) in fonts.iter().take(256) {
        let key = String::from_utf8_lossy(name).into_owned();
        if let Some(m) = cached.remove(&key) {
            metrics.insert(key, m);
        } else if let Some(font) = doc.resolve(object).as_dict() {
            metrics.insert(key, Metrics::from_dict(doc, font));
        }
    }
    // The paragraph's own fonts, the ranges' faces and the selected resources have metrics even past
    // the 256-font cap: each line's font, and each of its runs' (a line can join several resources of
    // one font, #3661).
    let shown = block
        .lines
        .iter()
        .filter_map(|index| lines.get(*index))
        .flat_map(|line| std::iter::once(&line.font).chain(line.runs.iter().map(|run| &run.3)));
    for name in shown.chain(synthesized.keys()) {
        if metrics.contains_key(name) {
            continue;
        }
        if let Some(m) = cached.remove(name) {
            metrics.insert(name.clone(), m);
        } else if let Some(font) = fonts.get(name.as_bytes()).and_then(|resource| doc.resolve(resource).as_dict().cloned()) {
            metrics.insert(name.clone(), Metrics::from_dict(doc, &font));
        }
    }
    // What is left of `cached` is what `resource_faces` read: the selected resources among it.
    for (name, m) in cached {
        metrics.entry(name).or_insert(m);
    }
    (fonts, metrics)
}

/// The font dictionary of a standard face a range sets.
fn standard_face(base_font: &str) -> Dict {
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name(base_font));
    font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    font
}

fn thai_face_missing(choice: &str) -> EditError {
    EditError::Invalid(format!(
        "the bundled Thai font ({choice}) is not in this build, which has no craft-fonts Thai face; load a complete Thai font or choose one the page lists"
    ))
}

fn paragraph_geometry(crop: [f64; 4], axes: Matrix, block: &TextBlock, style: &BlockStyle) -> Result<(f64, f64, f64), EditError> {
    if [style.size, style.line_spacing, style.paragraph_spacing, style.char_spacing, style.scale, style.width]
        .iter()
        .flatten()
        .any(|value| !value.is_finite())
        || style.color.is_some_and(|color| color.iter().any(|value| !value.is_finite()))
    {
        return Err(EditError::Invalid("the paragraph's formatting must use finite numbers".into()));
    }
    let [dx, dy] = style.offset.unwrap_or([0.0, 0.0]);
    if !dx.is_finite() || !dy.is_finite() || style.width.is_some_and(|width| !width.is_finite()) {
        return Err(EditError::Invalid("the paragraph's position and width must be finite".into()));
    }
    let (dx, dy) = axes.apply(dx, dy);
    let natural = if block.invisible || block.rows.len() == 1 {
        (crop[2] - 36.0 - (block.rect[0] + dx)).max(block.rect[2] - block.rect[0])
    } else {
        block.rect[2] - block.rect[0]
    };
    Ok((dx, dy, style.width.unwrap_or(natural).clamp(1.0, 14_400.0)))
}

/// How far below a row of `size` the next one is written: the source's leading unless a size
/// or line spacing is chosen.
fn row_step(style: &BlockStyle, size: f64, source_leading: f64) -> f64 {
    if style.line_spacing.is_none() && style.size.is_none() {
        source_leading
    } else {
        style.line_spacing.unwrap_or(1.5).clamp(0.5, 5.0) * style.size.unwrap_or(size)
    }
}

type WrappedStyledRows = (StyledRows, RowRanges, Vec<usize>, Vec<bool>, Vec<usize>, ExplicitRows);

/// For each of `chars`, whether a row may end just before it inside a run of non-space characters
/// (Chinese, Japanese and Thai), worked out once per run: Thai words need the whole run, not just
/// two neighbours.
fn styled_break_before(chars: &[StyledChar]) -> Vec<bool> {
    let mut break_before = vec![false; chars.len()];
    let mut run_start = 0;
    while run_start < chars.len() {
        let mut run_end = run_start;
        while chars.get(run_end).is_some_and(|c| !c.0.is_whitespace()) {
            run_end += 1;
        }
        let run: String = chars.get(run_start..run_end).unwrap_or_default().iter().map(|c| c.0).collect();
        for (i, cut) in crate::linebreak::breaks_before_chars(&run).into_iter().enumerate() {
            if let Some(slot) = break_before.get_mut(run_start.saturating_add(i)) {
                *slot = cut;
            }
        }
        run_start = run_end.max(run_start.saturating_add(1));
    }
    break_before
}

fn wrap_styled_rows(
    chars: &[StyledChar],
    width: f64,
    measure: impl Fn(&[StyledChar]) -> Result<f64, EditError>,
) -> Result<WrappedStyledRows, EditError> {
    let break_before = styled_break_before(chars);
    let mut rows: Vec<Vec<StyledChar>> = Vec::new();
    let mut row_ranges = Vec::new();
    // True when this row starts because the previous word did not fit, not because of a newline.
    let mut row_soft = Vec::new();
    let mut next_soft = false;
    // How many separator characters a wrap trimmed off the row that just ended, for the row
    // about to start (0 for a Chinese, Japanese or Thai word split, which trims none; meaningless unless
    // the row it belongs to is soft). Mirrors `next_soft`.
    let mut row_gap = Vec::new();
    let mut next_gap = 0usize;
    // Logical draft rows drive per-paragraph alignment independently of soft wraps.
    let mut row_lines: Vec<usize> = Vec::new();
    let mut draft_line = 0usize;
    let mut row_start = 0;
    // Which rows a line break in the draft started, as against wrapping: the paragraph spacing,
    // when one is set, goes before those.
    let mut explicit: ExplicitRows = vec![false];
    let mut row = Vec::new();
    let mut row_width = 0.0;
    let mut at = 0;
    while at < chars.len() {
        let Some(item) = chars.get(at) else { break };
        if item.0 == '\r' {
            at += 1;
            continue;
        }
        if item.0 == '\n' {
            row_soft.push(next_soft);
            next_soft = false;
            row_gap.push(next_gap);
            next_gap = 0;
            row_ranges.push(row_start..row_start + row.len());
            row_lines.push(draft_line);
            draft_line = draft_line.saturating_add(1);
            rows.push(std::mem::take(&mut row));
            explicit.push(true);
            row_width = 0.0;
            at += 1;
            row_start = at;
            continue;
        }
        let mut end = at + 1;
        if !item.0.is_whitespace() {
            // A word ends at a space, or where Chinese, Japanese or Thai text may break inside it.
            while chars.get(end).is_some_and(|c| !c.0.is_whitespace()) && !break_before.get(end).copied().unwrap_or(false) {
                end += 1;
            }
        }
        let word = chars.get(at..end).unwrap_or_default();
        let word_width = measure(word)?;
        if !row.is_empty() && !item.0.is_whitespace() && row_width + word_width > width + 0.5 {
            let mut trimmed = 0usize;
            while row.last().is_some_and(|c: &StyledChar| c.0.is_whitespace()) {
                row.pop();
                trimmed += 1;
            }
            row_soft.push(next_soft);
            next_soft = true;
            row_gap.push(next_gap);
            next_gap = trimmed;
            row_ranges.push(row_start..row_start + row.len());
            row_lines.push(draft_line);
            rows.push(std::mem::take(&mut row));
            explicit.push(false);
            row_width = 0.0;
            row_start = at;
        }
        row.extend_from_slice(word);
        row_width += word_width;
        at = end;
    }
    if !row.is_empty() {
        row_soft.push(next_soft);
        row_gap.push(next_gap);
        row_ranges.push(row_start..row_start + row.len());
        row_lines.push(draft_line);
        rows.push(row);
    }
    Ok((rows, row_ranges, row_lines, row_soft, row_gap, explicit))
}

/// The standard family a `/BaseFont` name really names, when it names one or an accepted alias of
/// one (`Arial` for Helvetica, `TimesNewRoman` for Times, `CourierNew` for Courier). The whole
/// name, less its subset tag, must be the family and at most style words (`Bold`, `Italic`,
/// `Oblique`, `Regular`, `Roman`) and the `MT`/`PS` foundry suffixes: [`source_family`] only guesses
/// from the name, so "Georgia" is a serif hint for Times and Symbol is none of the three, and a
/// look-alike such as `HelveticaNeue` or `ArialNarrow` is a different typeface that merely contains
/// a family name.
fn named_family(base_font: &str) -> Option<crate::added::Family> {
    use crate::added::Family;
    let name = base_font.rsplit('+').next().unwrap_or(base_font);
    let flat: String = name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
    let (family, mut rest) = [
        ("helvetica", Family::Helvetica),
        ("arial", Family::Helvetica),
        ("timesnewroman", Family::Times),
        ("times", Family::Times),
        ("couriernew", Family::Courier),
        ("courier", Family::Courier),
    ]
    .into_iter()
    .find_map(|(stem, family)| flat.strip_prefix(stem).map(|rest| (family, rest)))?;
    'words: while !rest.is_empty() {
        for word in ["bold", "italic", "oblique", "regular", "roman", "psmt", "mt", "ps"] {
            if let Some(after) = rest.strip_prefix(word) {
                rest = after;
                continue 'words;
            }
        }
        return None;
    }
    Some(family)
}

fn apply_range_styles<'a>(
    first: &TextLine,
    lines: &[TextLine],
    sources: Vec<(std::ops::Range<usize>, usize)>,
    ranges: &[&'a RangeStyle],
    style: &BlockStyle,
    page: &PageFaces<'_>,
    phrase_size: Option<f64>,
) -> Result<StyledLines<'a>, EditError> {
    let mut styled_lines = lines.to_vec();
    let mut styled_spans = Vec::new();
    let mut underlines = HashMap::new();
    let mut overrides = HashMap::new();
    let mut source_of = HashMap::new();
    let mut changed_faces = std::collections::HashSet::new();
    let mut synthesized = std::collections::BTreeMap::new();
    for (span, source) in sources {
        let mut edges = vec![span.start, span.end];
        for range in ranges {
            for edge in [range.range.start, range.range.end] {
                if span.contains(&edge) {
                    edges.push(edge);
                }
            }
        }
        edges.sort_unstable();
        edges.dedup();
        for bounds in edges.windows(2) {
            let (Some(start), Some(end)) = (bounds.first().copied(), bounds.get(1).copied()) else { continue };
            let selected = ranges.iter().find(|range| range.range.contains(&start)).copied();
            let mut index = source;
            if selected.is_some() || style.family.is_some() || style.bold.is_some() {
                let default_range = RangeStyle {
                    range: start..end,
                    family: None,
                    bold: None,
                    italic: None,
                    resource: None,
                    size: None,
                    color: None,
                    underline: None,
                    char_spacing: None,
                    scale: None,
                    rise: None,
                };
                let range = selected.unwrap_or(&default_range);
                let original = lines.get(source).unwrap_or(first);
                // Text can be slanted by its matrix in an upright font, which no face a range picks
                // changes: a range's italic is already there when it asks for it, and can't be
                // taken away by a face when it doesn't (#7275).
                let leaning;
                let range = if range.family.is_none() && leans_right(original.origin.tm, original.origin.ctm) {
                    match range.italic {
                        Some(false) => {
                            return Err(EditError::Invalid(
                                "a range's italic can't be turned off: the text is slanted by its text matrix, not by its font; leave italic off the range or remove the slant from the text matrix"
                                    .into(),
                            ));
                        }
                        Some(true) => {
                            leaning = RangeStyle { italic: None, ..range.clone() };
                            &leaning
                        }
                        None => range,
                    }
                } else {
                    range
                };
                let original_style =
                    page.faces.get(&original.font).map_or(FontStyle { bold: original.bold, italic: original.italic }, |face| face.style);
                let mut line = original.clone();
                // A substitute for a character the run's font lacks is chosen by these.
                if range.bold.is_some() || range.italic.is_some() {
                    line.bold = original_style.bold;
                    line.italic = original_style.italic;
                }
                let block = style.family.or_else(|| style.bold.map(|b| (source_family(&line.base_font), b, original_style.italic)));
                // A font resource, the range's own or else the paragraph's, is one concrete font,
                // and it is the font each glyph is asked of, so a range's face asked of it is kept
                // only when that font already has it; anything else would be dropped without a
                // word (#7275).
                let resource_face = |family: Option<crate::added::Family>, bold: Option<bool>, italic: Option<bool>| {
                    let (resource, whose) = match (&range.resource, &style.resource) {
                        (Some(resource), _) => (resource, "the range's"),
                        (None, Some(resource)) => (resource, "the paragraph's"),
                        (None, None) => return Ok(false),
                    };
                    // A resource that can't be drawn with at all is its own refusal, not a matter
                    // of which face was asked of it.
                    let Some(face) = page.faces.get(resource) else {
                        return Err(if *resource == page.thai_choice {
                            thai_face_missing(resource)
                        } else {
                            EditError::Invalid(format!("the selected font resource {resource:?} is not one of the page's fonts"))
                        });
                    };
                    let has = family.is_none_or(|family| face.family == Some(family))
                        && bold.is_none_or(|bold| bold == face.style.bold)
                        && italic.is_none_or(|italic| italic == face.style.italic);
                    if has {
                        Ok(true)
                    } else {
                        Err(EditError::Invalid(format!(
                            "a range's font, bold or italic cannot change {whose} font resource {resource:?}: set font_resource on the range to a font of that face"
                        )))
                    }
                };
                let face = match range.family {
                    Some((family, bold, italic)) if resource_face(Some(family), Some(bold), Some(italic))? => None,
                    Some(family) => Some(family),
                    None if range.resource.is_some() => {
                        if range.bold.is_some() || range.italic.is_some() {
                            resource_face(None, range.bold, range.italic)?;
                        }
                        None
                    }
                    None if range.bold.is_none() && range.italic.is_none() => block,
                    None => {
                        let (bold, italic) = match block {
                            Some((_, b, i)) => (range.bold.unwrap_or(b), range.italic.unwrap_or(i)),
                            None => (range.bold.unwrap_or(original_style.bold), range.italic.unwrap_or(original_style.italic)),
                        };
                        let unchanged = block.is_none() && bold == original_style.bold && italic == original_style.italic;
                        // A resource that draws the range is checked first: when it has the face,
                        // the source's family plays no part.
                        if resource_face(None, range.bold, range.italic)? || unchanged {
                            None
                        } else {
                            // The range asks for a new face. When the paragraph sets a family or
                            // bold, it goes on the paragraph's face, in that face's family. Alone,
                            // it keeps the source's family, which only a face the document really
                            // names can give it: a guess from another name would set the range in a
                            // different typeface (#7275). The recognised family is used as it is:
                            // a guess from the whole name would read a subset tag such as
                            // `MONOAA+` as a hint.
                            let family = match block {
                                Some((family, _, _)) => family,
                                None => named_family(&original.base_font).ok_or_else(|| {
                                    EditError::Invalid(format!(
                                        "a range's bold or italic keeps the family of {:?}, which is not a standard font: name a font (helvetica, times or courier) or set font_resource on the range",
                                        original.base_font
                                    ))
                                })?,
                            };
                            Some((family, bold, italic))
                        }
                    }
                };
                let mut face_changed = false;
                if let Some((family, bold, italic)) = face {
                    // A chosen face is always the standard one, even when the source names the same
                    // face with its own widths, so a range's font is measured as the new face it is.
                    let base = family.base_font(bold, italic);
                    // Only a weight or slant the range itself sets, other than the paragraph's: one
                    // from the paragraph alone keeps the row's width, as without ranges.
                    face_changed = (range.bold.is_some() || range.italic.is_some())
                        && block != Some((family, bold, italic))
                        && (base != original.base_font || bold != original_style.bold || italic != original_style.italic);
                    line.font = page.range_face_name(base);
                    line.base_font = base.to_owned();
                    line.bold = bold;
                    line.italic = italic;
                }
                if let Some(resource) = &range.resource {
                    line.font = resource.clone();
                } else if face.is_some() {
                    synthesized.insert(line.font.clone(), line.base_font.clone());
                }
                if let Some(size) = range.size {
                    line.size = size;
                }
                if let Some(color) = range.color {
                    line.color = color;
                    line.origin.state.fill = vec![Op::new("rg", color.map(Object::Real).to_vec())];
                }
                // A range's scale and spacing are left out of the clone: calibration measures it
                // against the source box at the source's own scale and spacing, and the run is
                // drawn at the range's (with its override). Writing them here would make
                // calibration shrink the run by exactly what the range widened it, cancelling the
                // request (#7275).
                if let Some(rise) = range.rise {
                    // The baseline read is the raised one; keep the line's own baseline where it was.
                    let unraised = line.origin.baseline - line.rise();
                    let drawn = range.size.or(style.size).or(phrase_size).unwrap_or(line.size);
                    line.origin.state.rise = text_space_rise(&line, drawn, rise)?;
                    line.origin.baseline = unraised + line.rise();
                }
                index = styled_lines.len();
                styled_lines.push(line);
                source_of.insert(index, source);
                if face_changed {
                    changed_faces.insert(index);
                }
                if let Some(range) = selected {
                    overrides.insert(index, range);
                }
                if let Some(underline) = range.underline {
                    underlines.insert(index, underline);
                }
            }
            styled_spans.push((start..end, index));
        }
    }
    Ok(StyledLines { lines: styled_lines, spans: styled_spans, underlines, overrides, source_of, changed_faces, synthesized })
}

/// The `Ts` operand that raises `line` by `rise` points, drawn at `size` points, the size the run ends up with. An error when the
/// page can't hold it: numbers are written rounded, so a rise or a text matrix too small is
/// written as zero, a `Tf` size scaled into text space written as zero, and a size under [`MIN_SIZE`] is drawn larger than asked.
fn text_space_rise(line: &TextLine, size: f64, rise: f64) -> Result<f64, EditError> {
    if rise == 0.0 {
        return Ok(0.0);
    }
    let written = |value: f64| pdfcraft_content::num(value).as_f64().unwrap_or(0.0);
    let operand = rise / line.rise_scale();
    let [_, _, c, d, _, _] = line.origin.tm;
    let tf = size.max(MIN_SIZE) / line.origin.k.max(1e-6);
    let lost = !operand.is_finite() || written(operand) == 0.0 || written(tf) == 0.0 || (written(c) == 0.0 && written(d) == 0.0);
    if lost || size < MIN_SIZE {
        return Err(EditError::Invalid("the text is too small to raise or lower".into()));
    }
    Ok(operand)
}

/// Select one existing subset of the exact source face for a Thai span. Never replace its
/// family/weight to make an edit succeed; missing glyphs need an explicit font choice. The
/// subsets' programs are read within `budget`, shared by the edit's spans.
fn legacy_thai_font(
    doc: &Document,
    fonts: &Dict,
    source: &TextLine,
    span: &str,
    cache: &mut HashMap<String, LegacyFace>,
    budget: &mut pdfcraft_cos::DecodeBudget,
) -> Result<Option<ThaiSpan>, EditError> {
    if !source.base_font.rsplit('+').next().unwrap_or(&source.base_font).starts_with("THSarabunPSK")
        || !span.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f))
    {
        return Ok(None);
    }
    let family = pdfcraft_fonts::embedding::face_key(&source.base_font);
    let mut candidates = vec![source.font.clone()];
    // Every name on the page is read here for its face name alone, aliases of one font and other
    // faces' fonts too, with no total, as before: charged to the edit's allowance, each alias would
    // pay again and other faces would spend what the face's subsets need.
    candidates.extend(fonts.iter().filter_map(|(name, font)| {
        let font = doc.dict(font)?;
        (pdfcraft_fonts::embedding::face_key(&Metrics::from_dict(doc, &font).base_font) == family).then(|| String::from_utf8_lossy(name).into_owned())
    }));
    for name in candidates.into_iter().take(128) {
        if cache.contains_key(&name) {
            continue;
        }
        let Some(resource) = fonts.get(name.as_bytes()) else { continue };
        let Some(font) = doc.dict(resource) else { continue };
        let object = resource.as_ref();
        let face = match object.and_then(|o| cache.values().find(|face| face.object == Some(o))) {
            Some(alias) => LegacyFace { glyphs: alias.glyphs.clone(), metrics: alias.metrics.clone(), object, ..*alias },
            None => {
                // Read within the edit's allowance; past it the subset goes unread, and the edit is
                // refused below.
                let metrics = Metrics::from_dict_within(doc, &font, budget);
                let (space, glyphs) = if metrics.past_allowance {
                    (0.0, None)
                } else {
                    let space = source_space(doc, fonts, &metrics);
                    (space, pdfcraft_fonts::pdf::LegacyThaiFont::from_pdf(doc, &font, space, budget).ok().flatten().map(std::rc::Rc::new))
                };
                let style = FontStyle::of(doc, &font, &metrics);
                LegacyFace { glyphs, metrics, style, object, space }
            }
        };
        cache.insert(name, face);
    }
    // A subset left unread would count as unusable, silently changing which subset draws the text.
    // A read refused for want of the allowance is what refuses the edit: reads that spent it to the
    // byte refused nothing.
    if budget.refused() > 0 {
        return Err(EditError::Invalid(format!(
            "the page's {} subsets need more than {} MiB of font data for one edit; choose a replacement font for this text",
            source.base_font.rsplit('+').next().unwrap_or(&source.base_font),
            MAX_THAI_PROGRAMS >> 20
        )));
    }
    // A face none of whose subsets can be shaped in place (no Thai, or neither positioned nor in
    // the legacy glyph order) is shaped like any other source font (`shape_source`).
    if !has_thai_source_face(cache, &family) {
        return Ok(None);
    }
    let rows = || span.split(row_break).filter(|row| !row.is_empty());
    for row in rows() {
        if let Err(error) = shape_existing_thai(cache, &source.font, row) {
            // Not in the face's existing codes. A complete program of the face that shapes every
            // row with its own layout (one Load font added as CFF, or whose contextual glyphs it
            // gave no code yet) takes the whole span, so no cluster is split between fonts.
            let Some(source_font) = fonts.get(source.font.as_bytes()).and_then(|f| doc.dict(f)) else { return Err(error) };
            let complete = program_candidates(doc, fonts, &source.font, source_font, &source.base_font)
                .into_iter()
                .find(|(_, font)| rows().all(|row| shape_with_program(doc, font, row).is_some()));
            return match complete {
                Some((name, _)) => Ok(Some(ThaiSpan::Program(name))),
                None => Err(error),
            };
        }
    }
    Ok(Some(ThaiSpan::InPlace(source.font.clone())))
}

/// Whether a subset of the face `family` (a [`face_key`](pdfcraft_fonts::embedding::face_key))
/// in `cache` can be shaped in place: a THSarabunPSK program with its own Thai mark positioning,
/// or a verified legacy positional one.
fn has_thai_source_face(cache: &HashMap<String, LegacyFace>, family: &str) -> bool {
    cache.values().any(|face| face.glyphs.is_some() && pdfcraft_fonts::embedding::face_key(&face.metrics.base_font) == family)
}

/// A visual row may use several subsets of the same exact face (often a separate subset for
/// punctuation). Shape Thai clusters intact, and retain each glyph's original PDF font/code.
fn shape_existing_thai(cache: &HashMap<String, LegacyFace>, primary: &str, text: &str) -> Result<ShapedText, EditError> {
    if text.len() > MAX_THAI_ROW {
        return Err(EditError::Invalid("the Thai source row exceeds its shaping budget".into()));
    }
    let first = cache.get(primary).ok_or_else(|| EditError::Invalid("the Thai source face is missing".into()))?;
    let family = pdfcraft_fonts::embedding::face_key(&first.metrics.base_font);
    let mut candidates = vec![(primary, first)];
    candidates.extend(
        cache
            .iter()
            .filter(|(name, face)| {
                name.as_str() != primary && face.style == first.style && pdfcraft_fonts::embedding::face_key(&face.metrics.base_font) == family
            })
            .map(|(name, face)| (name.as_str(), face)),
    );
    // Stable source-first choice, then resource name; never depend on hash iteration order.
    if let Some(tail) = candidates.get_mut(1..) {
        tail.sort_by_key(|(name, _)| *name);
    }
    let thai = |c: char| matches!(u32::from(c), 0x0e01..=0x0e5b | 0xf700..=0xf71a);
    let mut run = pdfcraft_fonts::source_shaping::ShapedRun { glyphs: Vec::new(), advance: 0.0 };
    let mut resources = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if thai(ch) {
            let mut end = at + ch.len_utf8();
            while let Some(&(next, c)) = chars.peek() {
                if !thai(c) {
                    break;
                }
                chars.next();
                end = next + c.len_utf8();
            }
            let segment = text.get(at..end).ok_or_else(|| EditError::Invalid("invalid Thai character boundary".into()))?;
            let unshaped = |why: String| {
                EditError::Invalid(format!(
                    "{} cannot keep this edit in the original face: {}; load the complete original font or explicitly choose a replacement",
                    first.metrics.base_font,
                    if why.is_empty() { "its source glyph program is incomplete" } else { &why }
                ))
            };
            // The whole run in one subset keeps any kerning between its clusters. A subsetter may
            // instead have split the run's glyphs across subsets of the face: then each cluster
            // (a base and the marks on it, which shape together) comes from a subset that has it.
            let pieces = match shape_in_one_subset(&candidates, segment) {
                Ok(whole) => vec![whole],
                Err(_) => thai_clusters(segment)
                    .into_iter()
                    .map(|cluster| shape_in_one_subset(&candidates, cluster).map_err(unshaped))
                    .collect::<Result<Vec<_>, _>>()?,
            };
            for (name, shaped) in pieces {
                for (mut glyph, code) in shaped.shaped.glyphs.into_iter().zip(shaped.codes) {
                    glyph.position[0] += run.advance;
                    resources.push((name.to_owned(), code));
                    run.glyphs.push(glyph);
                }
                run.advance += shaped.shaped.advance;
            }
        } else {
            let logical = ch.to_string();
            let found = candidates.iter().find_map(|(name, face)| {
                let code = face.metrics.encode(&logical)?;
                let first = face.metrics.codes(&code).first()?.0;
                // `encode` accepts a CID the subset emptied (#1443): drawing it would show nothing.
                // Try the next subset; a space then falls back to its measured gap below.
                if face.metrics.has_outline(first) == Some(false) {
                    return None;
                }
                Some((*name, code, face.metrics.width(first)))
            });
            let (name, code, width) = if let Some(found) = found {
                found
            } else if ch == ' ' {
                // The source subset may omit spaces. Use a gap measured from a matching
                // document subset, then the face's existing text-space fallback.
                let width = candidates
                    .iter()
                    .find_map(|(_, f)| {
                        let code = f.metrics.encode(" ")?;
                        Some(f.metrics.width(f.metrics.codes(&code).first()?.0))
                    })
                    .unwrap_or(first.space);
                (primary, Vec::new(), width)
            } else {
                return Err(EditError::Invalid(format!(
                    "{} has no source glyph for {ch} (U+{:04X}); load the complete original face or explicitly select a replacement",
                    first.metrics.base_font,
                    u32::from(ch)
                )));
            };
            run.glyphs.push(pdfcraft_fonts::source_shaping::ShapedGlyph { id: Default::default(), position: [run.advance, 0.0], text: logical });
            resources.push((name.to_owned(), code));
            run.advance += width;
        }
        if run.glyphs.len() > 65_534 || !run.advance.is_finite() {
            return Err(EditError::Invalid("the Thai source row exceeds its shaping budget".into()));
        }
    }
    Ok(ShapedText { run, font: ShapedFont::Existing(resources) })
}

/// Shape `text` in the first candidate subset that has every glyph it needs, and name it. The
/// error is the first subset's reason (empty when no candidate has a usable glyph program).
fn shape_in_one_subset<'a>(candidates: &[(&'a str, &LegacyFace)], text: &str) -> Result<(&'a str, pdfcraft_fonts::pdf::ExistingThaiRun), String> {
    let mut why = String::new();
    for (name, face) in candidates {
        let Some(font) = &face.glyphs else { continue };
        match font.shape(text) {
            Ok(shaped) => return Ok((name, shaped)),
            Err(e) if why.is_empty() => why = e,
            Err(_) => {}
        }
    }
    Err(why)
}

/// `text` (a run of Thai characters) cut before each character that doesn't attach to the one
/// before it: a cluster is a base or leading vowel with the vowels and tone marks above and below
/// it, and Sara Am, whose Nikhahit sits on the base. Legacy presentation forms (U+F700–U+F71A)
/// are kept with what precedes them.
fn thai_clusters(text: &str) -> Vec<&str> {
    let attaches = |c: char| matches!(u32::from(c), 0x0e31 | 0x0e33..=0x0e3a | 0x0e47..=0x0e4e | 0xf700..=0xf71a);
    let mut starts: Vec<usize> = text.char_indices().filter(|(at, c)| *at == 0 || !attaches(*c)).map(|(at, _)| at).collect();
    starts.push(text.len());
    // Each boundary is a `char_indices` position or the end, strictly increasing: every `get`
    // succeeds and no cluster is empty.
    starts.windows(2).filter_map(|w| text.get(*w.first()?..*w.get(1)?)).collect()
}

/// Whether the approved Thai face can replace this source, whose embedded subset cannot
/// shape the replacement. A usable complete source program always takes precedence.
fn matching_thai_outline(doc: &Document, fonts: &Dict, source: &TextLine, span: &str) -> bool {
    let Some(face) = pdfcraft_fonts::document_thai_font() else { return false };
    // The bundled face is Regular and upright. A source its descriptor or name marks bold or
    // italic keeps that style, so completing it with these outlines would be a silent change:
    // it needs an explicit choice instead. (Variable-font instances often keep the family name.)
    let style = fonts
        .get(source.font.as_bytes())
        .and_then(|f| doc.dict(f))
        .map_or(FontStyle { bold: source.bold, italic: source.italic }, |f| FontStyle::of(doc, &f, &Metrics::from_dict(doc, &f)));
    if style.bold || style.italic {
        return false;
    }
    if !span.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f))
        || !pdfcraft_fonts::embedding::matching_faces(&source.base_font).iter().any(|f| std::ptr::eq(*f, face))
        || !covers_rows(face.bytes, span)
    {
        return false;
    }
    // A registered complete matching program also completes the source subset.
    // Do not replace it with bundled outlines merely because the original resource is a subset.
    // Only one in the source's style does (`program_candidates`), so only that one counts here.
    let family = pdfcraft_fonts::embedding::face_key(&source.base_font);
    !fonts.iter().filter_map(|(_, font)| doc.dict(font)).any(|font| {
        let metrics = Metrics::from_dict(doc, &font);
        pdfcraft_fonts::embedding::face_key(&metrics.base_font) == family
            && FontStyle::of(doc, &font, &metrics) == style
            && pdfcraft_fonts::pdf::embedded_sfnt(doc, &font).is_some_and(|bytes| {
                pdfcraft_fonts::embedding::validate(&bytes).is_ok()
                    && pdfcraft_fonts::source_shaping::has_thai_layout(&bytes)
                    && covers_rows(&bytes, span)
                    && span.split(row_break).all(|row| pdfcraft_fonts::source_shaping::shape(&bytes, row).is_ok())
            })
    })
}

/// Whether a complete program draws every row of `span`. [`row_break`] characters move to the next
/// row and are never drawn, so they need no glyph (#6272); `embedding::covers` exempts only CR and LF.
fn covers_rows(bytes: &[u8], span: &str) -> bool {
    span.split(row_break).all(|row| pdfcraft_fonts::embedding::covers(bytes, row))
}

/// Use the same Thai script selection and mark/cluster positioning as Add Text, including
/// rows beginning with Latin or digits (guessing from their first character would select Latin).
fn shape_thai_row(text: &str) -> Result<pdfcraft_fonts::source_shaping::ShapedRun, EditError> {
    if text.len() > MAX_THAI_ROW || text.contains(row_break) {
        return Err(EditError::Invalid("shape one bounded text row at a time".into()));
    }
    let clusters =
        pdfcraft_fonts::shape_thai(text).map_err(|e| EditError::Invalid(format!("the matching Thai font cannot shape this text ({e:?})")))?;
    let mut glyphs = Vec::new();
    let mut advance = 0.0;
    for cluster in clusters {
        for (i, (id, [x, y])) in cluster.glyphs.into_iter().enumerate() {
            if glyphs.len() >= 65_534 {
                return Err(EditError::Invalid("shaped row exceeds its geometry budget".into()));
            }
            glyphs.push(pdfcraft_fonts::source_shaping::ShapedGlyph {
                id: id.into(),
                position: [advance + x, y],
                text: if i == 0 { cluster.text.clone() } else { String::new() },
            });
        }
        advance += cluster.advance;
    }
    if !advance.is_finite() {
        return Err(EditError::Invalid("shaped row exceeds its geometry budget".into()));
    }
    Ok(pdfcraft_fonts::source_shaping::ShapedRun { glyphs, advance })
}

/// The resources whose complete program may shape text in the face of `base_font`: `source`
/// (the resource `name`) first, then the page's other fonts of that face (at most 128).
fn program_candidates(doc: &Document, fonts: &Dict, name: &str, source: Dict, base_font: &str) -> Vec<(String, Dict)> {
    let key = pdfcraft_fonts::embedding::face_key(base_font);
    let style = FontStyle::of(doc, &source, &Metrics::from_dict(doc, &source));
    let mut candidates = vec![(name.to_owned(), source)];
    candidates.extend(
        fonts
            .iter()
            .filter_map(|(n, f)| Some((String::from_utf8_lossy(n).into_owned(), doc.dict(f)?)))
            .filter(|(_, f)| {
                let m = Metrics::from_dict(doc, f);
                pdfcraft_fonts::embedding::face_key(&m.base_font) == key && FontStyle::of(doc, f, &m) == style
            })
            .take(128),
    );
    candidates
}

/// A font's weight and slant, for matching subsets and complete programs of one face: a Regular
/// program never completes text that a descriptor marks bold, say.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FontStyle {
    bold: bool,
    italic: bool,
}

impl FontStyle {
    /// Bold from the name or the descriptor's weight ([`Metrics`]); italic from the name or a
    /// non-zero `/ItalicAngle`. The descriptor's Italic flag alone isn't trusted: exporters set
    /// it on upright faces (a THSarabunPSK subset with `/Flags 96` and `/ItalicAngle 0`).
    fn of(doc: &Document, font: &Dict, metrics: &Metrics) -> Self {
        let descendant =
            font.get(b"DescendantFonts").and_then(|d| doc.resolve(d).as_array().and_then(|a| a.first()).cloned()).and_then(|d| doc.dict(&d));
        let descriptor = descendant.as_ref().unwrap_or(font).get(b"FontDescriptor").and_then(|d| doc.dict(d));
        let angle = descriptor.as_ref().and_then(|d| d.get(b"ItalicAngle")).and_then(|a| doc.resolve(a).as_f64()).unwrap_or(0.0);
        // Less the subset tag: `ITALIC+Helvetica` is an upright face whose tag happens to spell it.
        let name = metrics.base_font.rsplit('+').next().unwrap_or(&metrics.base_font).to_ascii_lowercase();
        Self { bold: metrics.bold, italic: name.contains("italic") || name.contains("oblique") || (angle.is_finite() && angle.abs() > 0.1) }
    }
}

/// The face a font resource draws in, which a range's font, bold or italic is checked against.
#[derive(Clone, Copy, Debug)]
struct ResourceFace {
    family: Option<crate::added::Family>,
    style: FontStyle,
}

/// What the ranges' formatting is checked against and their faces are named from: the page's
/// fonts as they were before the edit.
struct PageFaces<'a> {
    doc: &'a Document,
    fonts: &'a Dict,
    /// The name that selects the bundled Thai face on this page ([`builtin_thai_choice`]).
    thai_choice: String,
    /// By resource name; one that can't be drawn with is left out ([`resource_faces`]).
    faces: HashMap<String, ResourceFace>,
}

impl PageFaces<'_> {
    /// The resource name a range's standard face is drawn with: one the page doesn't use, or
    /// already uses for exactly that font (an earlier edit's), so no other text's font is replaced.
    fn range_face_name(&self, base_font: &str) -> String {
        let face = standard_face(base_font);
        let mut name = format!("PCRange{}", base_font.replace('-', ""));
        while self.fonts.get(name.as_bytes()).is_some_and(|font| self.doc.resolve(font).as_dict() != Some(&face)) {
            name.push('_');
        }
        name
    }
}

/// The faces of the paragraph's, the ranges', and the source runs' font resources, read as
/// drawing reads them: the bundled Thai choice is its upright regular face when this build has it,
/// and a page font is judged by [`FontStyle`], not by a descriptor flag exporters set on upright
/// faces. A name that resolves to neither is left out, so asking it for a face is refused. The
/// parsed [`Metrics`] are returned alongside so [`page_font_metrics`] can reuse them.
fn resource_faces<'a>(
    doc: &'a Document,
    page_fonts: &'a Dict,
    first: &TextLine,
    lines: &[TextLine],
    sources: &[(std::ops::Range<usize>, usize)],
    style: &BlockStyle,
) -> (PageFaces<'a>, HashMap<String, Metrics>) {
    let thai_choice = builtin_thai_choice(page_fonts);
    let mut faces = HashMap::new();
    let mut parsed = HashMap::new();
    for name in style
        .resource
        .iter()
        .chain(style.ranges.iter().filter_map(|range| range.resource.as_ref()))
        .chain(std::iter::once(&first.font))
        .chain(sources.iter().filter_map(|(_, index)| lines.get(*index).map(|line| &line.font)))
    {
        if faces.contains_key(name) {
            continue;
        }
        if *name == thai_choice {
            if pdfcraft_fonts::document_thai_font().is_some() {
                faces.insert(name.clone(), ResourceFace { family: None, style: FontStyle { bold: false, italic: false } });
            }
            continue;
        }
        let Some(font) = page_fonts.get(name.as_bytes()).and_then(|font| doc.resolve(font).as_dict().cloned()) else {
            continue;
        };
        let metrics = Metrics::from_dict(doc, &font);
        let face = ResourceFace { family: named_family(&metrics.base_font), style: FontStyle::of(doc, &font, &metrics) };
        parsed.insert(name.clone(), metrics);
        faces.insert(name.clone(), face);
    }
    (PageFaces { doc, fonts: page_fonts, thai_choice, faces }, parsed)
}

/// `text` shaped by `font`'s embedded program with its own layout, when the program covers it and
/// may be embedded again (`embed_mapping` refuses one that may not, so a later program is tried).
fn shape_with_program(doc: &Document, font: &Dict, text: &str) -> Option<(Vec<u8>, pdfcraft_fonts::source_shaping::ShapedRun)> {
    let bytes = pdfcraft_fonts::pdf::embedded_sfnt(doc, font)?;
    if pdfcraft_fonts::embedding::validate(&bytes).is_err() || !pdfcraft_fonts::embedding::covers(&bytes, text) {
        return None;
    }
    let shaped = pdfcraft_fonts::source_shaping::shape(&bytes, text).ok()?;
    Some((bytes, shaped))
}

/// Shape in the source or an explicitly registered matching full face. Never use interface fonts.
fn shape_source(doc: &Document, fonts: &Dict, thai: &ThaiShaping, name: &str, text: &str) -> Result<Option<ShapedText>, EditError> {
    if thai.outlined.contains(name) {
        let shaped = shape_thai_row(text)?;
        return Ok(Some(ShapedText { run: shaped, font: ShapedFont::ThaiOutlines }));
    }
    if let Some(resource) = thai.program.get(name) {
        let font = fonts
            .get(resource.as_bytes())
            .and_then(|f| doc.dict(f))
            .ok_or_else(|| EditError::Invalid("the complete font resource is missing".into()))?;
        let family = Metrics::from_dict(doc, &font).base_font;
        let (bytes, shaped) = shape_with_program(doc, &font, text)
            .ok_or_else(|| EditError::Invalid(format!("{family} cannot shape this text with its own layout; choose a font that covers it")))?;
        return Ok(Some(ShapedText { run: shaped, font: ShapedFont::Program { bytes, family } }));
    }
    if !pdfcraft_fonts::source_shaping::required(text) {
        return Ok(None);
    }
    let source =
        fonts.get(name.as_bytes()).and_then(|f| doc.dict(f)).ok_or_else(|| EditError::Invalid("the shaped text has no font resource".into()))?;
    let family = Metrics::from_dict(doc, &source).base_font;
    // In the face's existing codes first; what they can't show, a complete program of the face
    // may (`legacy_thai_font` already gave the span to one that can).
    let in_place = (family.rsplit('+').next().unwrap_or(&family).starts_with("THSarabunPSK")
        && text.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f))
        && has_thai_source_face(&thai.legacy, &pdfcraft_fonts::embedding::face_key(&family)))
    .then(|| shape_existing_thai(&thai.legacy, name, text));
    let in_place = match in_place {
        Some(Ok(shaped)) => return Ok(Some(shaped)),
        Some(Err(error)) => Some(error),
        None => None,
    };
    for (_, font) in program_candidates(doc, fonts, name, source, &family) {
        if let Some((bytes, shaped)) = shape_with_program(doc, &font, text) {
            return Ok(Some(ShapedText { run: shaped, font: ShapedFont::Program { bytes, family } }));
        }
    }
    if let Some(error) = in_place {
        return Err(error);
    }
    let fallback = pdfcraft_fonts::document_thai_font()
        .filter(|_| text.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f)))
        .map(|face| format!("; or select {} in the document-font menu to replace it", face.family))
        .unwrap_or_default();
    Err(EditError::Invalid(format!(
        "complex text in {} needs its complete source TrueType/OpenType font; use Load font to keep it{fallback}",
        family.rsplit('+').next().unwrap_or(&family)
    )))
}

/// Where a paragraph spacing puts each row. The space before a paragraph, when a paragraph
/// spacing is set: the draft breaks every source row, so a break starts a paragraph only where
/// the edit inserted it, or at a source break whose row was already set apart from the row above
/// by more than the ordinary row step; there the set spacing replaces the space it had. A row
/// that starts a source row keeps that row's step from the row drawn above it, so the rows below
/// an inserted break or spacing move down with it instead of being drawn over it.
struct RowSpacing<'a> {
    block: &'a TextBlock,
    lines: &'a [TextLine],
    first: &'a TextLine,
    gap: f64,
    /// Whether the spacing was asked for. Unset, the default gap goes only before a paragraph the
    /// page did not have: a row it already had, whether set apart or not, keeps where it was, so
    /// choosing a family or applying the draft again moves no source row.
    set: bool,
    row_step: f64,
    /// The source row each output row starts, if any.
    sources: Vec<Option<usize>>,
    explicit: ExplicitRows,
    /// Rows keep their source baselines unless the size or the line spacing is changed.
    follow_source: bool,
    /// The baseline the row above was drawn on.
    previous: Option<f64>,
}

impl<'a> RowSpacing<'a> {
    fn new(
        block: &'a TextBlock,
        lines: &'a [TextLine],
        first: &'a TextLine,
        style: &BlockStyle,
        row_ranges: &[std::ops::Range<usize>],
        draft: &str,
        explicit: ExplicitRows,
    ) -> Result<Self, EditError> {
        let (gap, set) = match style.paragraph_spacing {
            Some(p) if p.is_finite() => (p.clamp(0.0, 14_400.0), true),
            Some(_) => return Err(EditError::Invalid("the paragraph spacing must be a number".into())),
            // Half the size, for a paragraph the page did not have (see `set`).
            None => (style.size.unwrap_or(first.size) / 2.0, false),
        };
        let row_step = source_row_step(block, lines, first.size * 1.5);
        let sources = row_sources(block, lines, draft, row_ranges, &explicit);
        Ok(Self {
            block,
            lines,
            first,
            gap,
            set,
            row_step,
            sources,
            explicit,
            follow_source: style.line_spacing.is_none() && style.size.is_none(),
            previous: None,
        })
    }

    fn run_of(&self, row: usize) -> Option<&'a TextLine> {
        self.block.rows.get(row).and_then(|r| r.first()).and_then(|i| self.lines.get(*i))
    }

    /// The baseline of output row `row_index`, given the one the row above ended on (`baseline`),
    /// and the source run the row is styled from.
    fn place(&mut self, row_index: usize, mut baseline: f64) -> (f64, &'a TextLine) {
        let source_row = self.sources.get(row_index).copied().flatten();
        let anchor = source_row.and_then(|j| self.run_of(j));
        // The baseline of the source row above the source row this row starts, without its rise:
        // rows are placed on unraised baselines and each run's rise is drawn on top.
        let above = source_row.and_then(|j| self.run_of(j.checked_sub(1)?)).map(|l| l.origin.baseline - l.rise());
        // The space this row already had above it, beyond the ordinary row step.
        let existing = source_row.map_or(0.0, |j| existing_gap(self.block, self.lines, self.row_step, j));
        let starts_paragraph =
            row_index > 0 && self.explicit.get(row_index).copied().unwrap_or(false) && (anchor.is_none() || (self.set && existing > 0.5));
        let paragraph = starts_paragraph.then_some(self.gap);
        if self.follow_source {
            match (anchor, above, self.previous) {
                // The source's step down from the row above, kept from where that row was drawn;
                // written `here - (above - previous)` so a row below unmoved rows lands exactly
                // on its source baseline.
                (Some(a), Some(above), Some(previous)) => {
                    baseline = a.origin.baseline - a.rise() - (above - previous) - paragraph.map_or(0.0, |gap| gap - existing);
                }
                (Some(a), _, None) => baseline = a.origin.baseline - a.rise(),
                _ => baseline -= paragraph.unwrap_or(0.0),
            }
        } else {
            baseline -= paragraph.unwrap_or(0.0);
        }
        self.previous = Some(baseline);
        (baseline, anchor.or_else(|| self.run_of(row_index)).unwrap_or(self.first))
    }
}

/// For each output row (a range of the draft's characters), whether it is exactly the source row
/// at the same position: the same characters, none of them inserted or changed by the edit.
fn untouched_rows(block: &TextBlock, draft: &str, rows: &[std::ops::Range<usize>]) -> Vec<bool> {
    let old: Vec<char> = block.editor_text.chars().collect();
    let new: Vec<char> = draft.chars().collect();
    let origins = Origins::new(&old, &new);
    let mut source_rows = Vec::new();
    let mut start = 0;
    for (i, ch) in old.iter().enumerate() {
        if *ch == '\n' {
            source_rows.push(start..i);
            start = i + 1;
        }
    }
    source_rows.push(start..old.len());
    // A line break inside a source run would pair editor rows with the wrong visual rows.
    if source_rows.len() != block.rows.len() {
        return vec![false; rows.len()];
    }
    rows.iter()
        .enumerate()
        .map(|(r, range)| {
            source_rows.get(r).is_some_and(|source| {
                !range.is_empty() && range.len() == source.len() && range.clone().zip(source.clone()).all(|(i, j)| origins.of(i) == Some(j))
            })
        })
        .collect()
}

fn segment_underline_runs(
    widths: &[f64],
    segment_width: f64,
    x: f64,
    default_style: usize,
    row_styles: Option<&[Option<usize>]>,
    pos: usize,
) -> Vec<(usize, f64, f64)> {
    let width_sum = widths.iter().copied().sum::<f64>();
    let width_scale = if width_sum > 1e-6 { segment_width / width_sum } else { 0.0 };
    let mut cursor = x;
    let mut runs: Vec<(usize, f64, f64)> = Vec::new();
    for (offset, width) in widths.iter().enumerate() {
        let style_index = row_styles.and_then(|styles| styles.get(pos.saturating_add(offset))).and_then(|style| *style).unwrap_or(default_style);
        let next = cursor + *width * width_scale;
        match runs.last_mut() {
            Some((prev, _, to)) if *prev == style_index => *to = next,
            _ => runs.push((style_index, cursor, next)),
        }
        cursor = next;
    }
    runs
}

/// Keep spaces in a subset without a space glyph attached to an adjacent glyph-bearing segment on
/// the same row so `source_show` wraps them in one `/ActualText` span (#4229).
///
/// The returned slot is the space's style index from before that reassignment, where the
/// grouping key changed. Underlines stay with that style; the row itself keeps the neighbour's
/// key so the space is not a group of its own.
fn assign_subset_space_fonts(row: &mut [(char, usize, String)], metrics: &std::collections::BTreeMap<String, Metrics>) -> Vec<Option<usize>> {
    let mut right_any = vec![None; row.len()];
    let mut next_any: Option<(usize, String)> = None;
    for (i, item) in row.iter().enumerate().rev() {
        if item.0 != ' ' {
            next_any = Some((item.1, item.2.clone()));
        } else if let Some(slot) = right_any.get_mut(i) {
            *slot = next_any.clone();
        }
    }
    let mut prev_any: Option<(usize, String)> = None;
    let mut underline_style = vec![None; row.len()];
    for (i, item) in row.iter_mut().enumerate() {
        if item.0 != ' ' {
            prev_any = Some((item.1, item.2.clone()));
            continue;
        }
        if metrics.get(&item.2).is_none_or(|m| m.encode(" ").is_some()) {
            continue;
        }
        if let Some((style, font)) = prev_any.as_ref().or_else(|| right_any.get(i).and_then(Option::as_ref)) {
            let original = item.1;
            item.1 = *style;
            item.2 = font.clone();
            if let Some(slot) = underline_style.get_mut(i)
                && item.1 != original
            {
                *slot = Some(original);
            }
        }
    }
    underline_style
}

/// Operator index of the paragraph's first text object, and of the next line's text object
/// when one follows.
fn paragraph_span(block: &TextBlock, lines: &[TextLine]) -> Option<(usize, Option<usize>)> {
    let belongs: std::collections::HashSet<usize> = block.lines.iter().copied().collect();
    let start = block.lines.iter().filter_map(|i| lines.get(*i)).map(|line| line.origin.bt_op).min()?;
    let end =
        block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ops.iter().copied().chain(std::iter::once(line.origin.bt_op))).max()?;
    let next = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !belongs.contains(index))
        .filter_map(|(_, line)| (line.origin.bt_op > end).then_some(line.origin.bt_op))
        .min();
    Some((start, next))
}

/// The scope shared by every line of the paragraph, when each one is in the same marked region.
fn shared_scope(block: &TextBlock, lines: &[TextLine]) -> Option<usize> {
    let mut scopes = block.lines.iter().filter_map(|i| lines.get(*i)).map(|line| line.scope);
    let first = scopes.next().flatten()?;
    scopes.all(|scope| scope == Some(first)).then_some(first)
}

/// Where an extra `/P` marker belongs.
///
/// The marker is omitted when the paragraph is already one marked region and the next line is
/// in a different one. Otherwise it closes after the paragraph's last `ET` (`ops.len()` means
/// append it after the stream). Closing at the next line's `BT` is too late when that line's
/// region opened with `BDC` before the `BT`: the `EMC` would end the neighbour's region. Closing
/// inside the rewritten operators leaves a kept source row outside the marker.
///
/// A neighbour in the same text object has no `BT` of its own. Closing after the shared `ET`
/// would take that neighbour into the marker. The marker then opens after `BT` and closes
/// before the neighbour's text, so `BT` and `ET` stay matched.
fn paragraph_marker(block: &TextBlock, lines: &[TextLine], ops: &[Op]) -> Option<(usize, Option<usize>, usize)> {
    let (start, next) = paragraph_span(block, lines)?;
    if let Some(region) = shared_scope(block, lines)
        && let Some(at) = next
    {
        let next_scope = lines.iter().find(|line| line.origin.bt_op == at).map(|line| line.scope);
        if next_scope != Some(Some(region)) {
            return None;
        }
    }
    let belongs: std::collections::HashSet<usize> = block.lines.iter().copied().collect();
    let end =
        block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ops.iter().copied().chain(std::iter::once(line.origin.bt_op))).max()?;
    let after_text = ops
        .iter()
        .enumerate()
        .skip(end.saturating_add(1))
        .find(|(_, op)| op.op.as_slice() == b"ET")
        .map(|(index, _)| index.saturating_add(1))
        .unwrap_or(ops.len());
    let neighbour = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !belongs.contains(index))
        .filter_map(|(_, line)| line.ops.iter().copied().filter(|op| *op > end).min())
        .min();
    let open = block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ops.iter().copied()).min()?;
    if let Some(op) = neighbour.filter(|op| *op < after_text) {
        // `BT` stays outside the marker. Both ends are inside the one text object.
        if open > start {
            return Some((open, None, op));
        }
    }
    // The last paragraph of a shared text object has no neighbour after it. Opening at the
    // shared `BT` would take the preceding paragraph into the marker. Open at this paragraph's
    // first operator instead, and close before the shared `ET`, so both ends stay inside it.
    let preceding =
        lines.iter().enumerate().filter(|(index, _)| !belongs.contains(index)).any(|(_, line)| line.ops.iter().any(|op| *op > start && *op < open));
    if preceding {
        if let Some(et) = after_text.checked_sub(1).filter(|index| ops.get(*index).is_some_and(|op| op.op.as_slice() == b"ET"))
            && open > start
            && open < et
        {
            return Some((open, None, et));
        }
        return None;
    }
    // `None` is the next-line index: the close is after this paragraph's `ET`, not at the
    // following line's `BT`.
    Some((start, None, after_text))
}

struct RewriteAnchor<'a> {
    lead: &'a TextLine,
    drop: std::collections::HashSet<usize>,
    start: usize,
    split: bool,
}

fn rewrite_anchor<'a>(
    block: &TextBlock,
    lines: &'a [TextLine],
    first: &'a TextLine,
    ops: &[Op],
    kept_lines: &std::collections::HashSet<usize>,
    kept: &mut [bool],
) -> RewriteAnchor<'a> {
    let rewritten: Vec<&TextLine> = block.lines.iter().filter(|index| !kept_lines.contains(index)).filter_map(|index| lines.get(*index)).collect();
    let lead = rewritten
        .last()
        .copied()
        .filter(|_| !rewritten.iter().flat_map(|line| &line.ops).any(|index| ops.get(*index).is_some_and(|op| op.is("'") || op.is("\""))));
    let (members, lead) = match lead {
        Some(lead) if !kept_lines.is_empty() => (rewritten, lead),
        _ => {
            kept.iter_mut().for_each(|value| *value = false);
            let all: Vec<&TextLine> = block.lines.iter().filter_map(|index| lines.get(*index)).collect();
            let last = all.last().copied().unwrap_or(first);
            (all, last)
        }
    };
    let origin = &lead.origin;
    let mut drop = coincident_ops(lines, &members);
    drop.extend(members.iter().flat_map(|line| line.ops.iter().copied()));
    let start = lead.ops.first().copied().unwrap_or(origin.bt_op);
    let split = ops
        .get(origin.bt_op..start)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .any(|(index, op)| matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"") && !drop.contains(&(origin.bt_op + index)));
    RewriteAnchor { lead, drop, start, split }
}

/// Which source character each draft character is, where the edit left it alone. The text is
/// aligned a line at a time first: the lines the source and the draft share at their start and
/// at their end are the same lines, so a whole line inserted exactly at a line boundary is
/// attributed to the lines between them, whatever the characters around it are (a character
/// prefix and suffix cannot tell `Two\nNew\nThree` from `Two\nThree` where the break is). Between
/// them, what is left of each is aligned by its common character prefix and suffix.
struct Origins {
    of: Vec<Option<usize>>,
}

/// The lines of `text` as character ranges, each with its line break (the last has none).
fn line_ranges(text: &[char]) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, ch) in text.iter().enumerate() {
        if *ch == '\n' {
            lines.push(start..i + 1);
            start = i + 1;
        }
    }
    lines.push(start..text.len());
    lines
}

impl Origins {
    fn new(old: &[char], new: &[char]) -> Self {
        let (old_lines, new_lines) = (line_ranges(old), line_ranges(new));
        // A line's text without its break, and whether it has one: lines are the same when the
        // text is, and a break is shared only when both have it.
        let text = |chars: &'_ [char], r: &std::ops::Range<usize>| -> (usize, usize) {
            let end = if r.end > r.start && chars[r.end - 1] == '\n' { r.end - 1 } else { r.end };
            (r.start, end)
        };
        let same = |o: &std::ops::Range<usize>, n: &std::ops::Range<usize>| {
            let ((os, oe), (ns, ne)) = (text(old, o), text(new, n));
            old[os..oe] == new[ns..ne]
        };
        let mut of = vec![None; new.len()];
        let mut pair = |o: &std::ops::Range<usize>, n: &std::ops::Range<usize>, with_break: bool| {
            let ((os, oe), (ns, ne)) = (text(old, o), text(new, n));
            for k in 0..oe - os {
                of[ns + k] = Some(os + k);
            }
            if with_break && o.end > oe && n.end > ne {
                of[ne] = Some(oe);
            }
        };
        let (ol, nl) = (old_lines.len(), new_lines.len());
        let limit = ol.min(nl);
        let head = (0..limit).take_while(|&k| same(&old_lines[k], &new_lines[k])).count();
        let tail = (0..limit - head).take_while(|&k| same(&old_lines[ol - 1 - k], &new_lines[nl - 1 - k])).count();
        let (old_gap, new_gap) = (ol - head - tail, nl - head - tail);
        for k in 0..head {
            // The break after the last of them is the source's only when nothing lies between.
            let last = k + 1 == head;
            pair(&old_lines[k], &new_lines[k], !last || (old_gap == 0 && new_gap == 0));
        }
        for k in 1..=tail {
            pair(&old_lines[ol - k], &new_lines[nl - k], true);
        }
        let from_here = |lines: &[std::ops::Range<usize>], at: usize, len: usize| lines.get(at).map_or(len, |r| r.start);
        if old_gap > 0 && new_gap > 0 {
            // Lines the edit changed: aligned by the characters they share at their start and
            // at their end, from the break before them to the break after.
            let before = |lines: &[std::ops::Range<usize>]| if head > 0 { lines[head - 1].end - 1 } else { 0 };
            let old_mid = before(&old_lines)..from_here(&old_lines, ol - tail, old.len());
            let new_mid = before(&new_lines)..from_here(&new_lines, nl - tail, new.len());
            let (om, nm) = (&old[old_mid.clone()], &new[new_mid.clone()]);
            let prefix = om.iter().zip(nm).take_while(|(a, b)| a == b).count();
            let suffix = om.iter().rev().zip(nm.iter().rev()).take(om.len().min(nm.len()) - prefix).take_while(|(a, b)| a == b).count();
            for k in 0..prefix {
                of[new_mid.start + k] = Some(old_mid.start + k);
            }
            for k in 1..=suffix {
                of[new_mid.end - k] = Some(old_mid.end - k);
            }
            // The same number of lines on both sides: each is the line at its own position, so
            // the breaks between them are the source's (an edited row is still that row).
            if old_gap == new_gap {
                for k in 0..old_gap {
                    let (o, n) = (&old_lines[head + k], &new_lines[head + k]);
                    if old[o.end - 1] == '\n' && new[n.end - 1] == '\n' {
                        of[n.end - 1] = Some(o.end - 1);
                    }
                }
            }
        } else if tail > 0 {
            // A whole line (or lines) inserted or removed: the break before the first line that
            // follows is the same break in both, and no other break in between is the source's.
            if let (Some(n), Some(o)) = (new_lines[nl - tail].start.checked_sub(1), old_lines[ol - tail].start.checked_sub(1)) {
                of[n] = Some(o);
            }
        }
        Self { of }
    }

    /// The source character the draft character `i` is, if the edit left it alone.
    fn of(&self, i: usize) -> Option<usize> {
        self.of.get(i).copied().flatten()
    }
}

/// The unraised baseline of source row `row`'s first run.
fn source_baseline(block: &TextBlock, lines: &[TextLine], row: usize) -> Option<f64> {
    block.rows.get(row).and_then(|r| r.first()).and_then(|i| lines.get(*i)).map(|l| l.origin.baseline - l.rise())
}

/// The ordinary step between the block's source rows: the smallest, or `fallback` for one row.
pub(crate) fn source_row_step(block: &TextBlock, lines: &[TextLine], fallback: f64) -> f64 {
    (1..block.rows.len())
        .filter_map(|r| Some(source_baseline(block, lines, r - 1)? - source_baseline(block, lines, r)?))
        .filter(|v| *v > 0.0)
        .fold(None, |min: Option<f64>, v| Some(min.map_or(v, |m| m.min(v))))
        .unwrap_or(fallback)
}

/// The space source row `row` already had above it, beyond the ordinary `row_step`.
pub(crate) fn existing_gap(block: &TextBlock, lines: &[TextLine], row_step: f64, row: usize) -> f64 {
    match (source_baseline(block, lines, row), row.checked_sub(1).and_then(|r| source_baseline(block, lines, r))) {
        (Some(here), Some(above)) => (above - here - row_step).max(0.0),
        _ => 0.0,
    }
}

/// For each output row (a range of the draft's characters), the source row it starts: row 0
/// starts row 0, and a row the draft's line break started (`explicit`) starts the source row
/// after that break when the break is one of the source's, left alone by the edit. A wrapped
/// row, or one after a break the edit inserted, starts none. When the source rows can't be told
/// apart by their line breaks, each row is paired with the source row at its own position.
/// A width-only reflow (the draft is the block's `reflow_text`) rejoined only soft wraps, so its
/// line breaks are the source's typed ones, in order, wherever the wraps around them moved.
pub(crate) fn row_sources(
    block: &TextBlock,
    lines: &[TextLine],
    draft: &str,
    rows: &[std::ops::Range<usize>],
    explicit: &[bool],
) -> Vec<Option<usize>> {
    let old: Vec<char> = block.editor_text.chars().collect();
    let breaks: Vec<usize> = old.iter().enumerate().filter(|(_, c)| **c == '\n').map(|(i, _)| i).collect();
    if breaks.len().saturating_add(1) != block.rows.len() {
        return (0..rows.len()).map(Some).collect();
    }
    let new: Vec<char> = draft.chars().collect();
    let origins = Origins::new(&old, &new);
    // The plain rewrite normalizes control whitespace before calling here; recognize the same
    // reflow draft in that form while keeping the raw draft comparison for styled callers.
    let plain_reflow = || {
        block
            .reflow_text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| match c {
                c if row_break(c) => '\n',
                c if paragraph_separator(c) => ' ',
                c => c,
            })
            .collect::<String>()
    };
    let typed = if draft == block.reflow_text || draft == plain_reflow() { typed_breaks(block, lines, &new) } else { None };
    rows.iter()
        .enumerate()
        .map(|(r, range)| {
            if r == 0 {
                return Some(0);
            }
            if !explicit.get(r).copied().unwrap_or(false) {
                return None;
            }
            // The draft's line break is the character just before the row.
            let at = range.start.checked_sub(1)?;
            if let Some(typed) = &typed {
                return typed.binary_search_by_key(&at, |(i, _)| *i).ok().and_then(|k| typed.get(k)).map(|t| t.1);
            }
            let source = origins.of(at)?;
            breaks.binary_search(&source).ok().map(|k| k + 1)
        })
        .collect()
}

/// The line breaks of a `reflow_text` draft (`new`), each as (draft char index, the source row it
/// starts): the k-th break is the k-th row [`break_gap`] kept a typed break before. `None` when
/// the counts differ, so the caller aligns by characters instead.
fn typed_breaks(block: &TextBlock, lines: &[TextLine], new: &[char]) -> Option<Vec<(usize, usize)>> {
    let at: Vec<usize> = new.iter().enumerate().filter(|(_, c)| **c == '\n').map(|(i, _)| i).collect();
    let typed: Vec<usize> = (1..block.rows.len()).filter(|r| break_gap(block, lines, *r).is_none()).collect();
    (at.len() == typed.len()).then(|| at.into_iter().zip(typed).collect())
}

/// Open (`op` is `"BMC"`) or close (`"EMC"`) the `/P` marker that wraps the whole rewrite when
/// `marked` (every row is in this rewrite, see [`rewrite_styled_block`]), so the paragraph
/// cannot be mistaken for a neighbour by geometry alone (#2517).
fn push_whole_paragraph_marker(block_ops: &mut Vec<Op>, marked: bool, op: &str) {
    if !marked {
        return;
    }
    let operands = if op == "BMC" { vec![Object::name("P")] } else { Vec::new() };
    block_ops.push(Op::new(op, operands));
}

/// An empty marker between two rows of one rewrite. `/PCHard` is a newline that was already in
/// the text. `/PCSoft` is a wrap and rejoins when the box widens, with `/N` the exact number of
/// separator characters it consumed (0 for a Chinese, Japanese or Thai word split), so a rejoin restores
/// what was actually there instead of guessing a single space (#2529). Neither is a paragraph
/// region, so the lines stay in one scope.
fn push_row_break_marker(block_ops: &mut Vec<Op>, row_soft: &[bool], row_gap: &[usize], row_index: usize) {
    if row_soft.get(row_index).copied().unwrap_or(false) {
        let mut properties = Dict::new();
        let gap = row_gap.get(row_index).copied().unwrap_or(1);
        properties.set(b"N".to_vec(), Object::Int(i64::try_from(gap).unwrap_or(i64::MAX)));
        block_ops.push(Op::new("BDC", vec![Object::name("PCSoft"), Object::Dict(properties)]));
    } else {
        block_ops.push(Op::new("BMC", vec![Object::name("PCHard")]));
    }
    block_ops.push(Op::new("EMC", vec![]));
}

/// [`splice`] with the rewritten rows spliced in at `at`, and (when `marker` names one) a `/P`
/// marker opened at its start and closed at its `next` line or, when nothing follows, after the
/// paragraph's own last `ET` (appended past the stream's last operator when that close is at or
/// beyond `ops.len()`, since `splice`'s callback never visits that index). A dropped operator
/// `i` leaves `left_behind(i, keep)` in its place: its line move, spacing and advance.
fn splice_with_marker(
    pieces: &Pieces,
    ops: &[Op],
    marker: Option<(usize, Option<usize>, usize)>,
    at: usize,
    mut block_ops: Vec<Op>,
    drop: &std::collections::HashSet<usize>,
    mut left_behind: impl FnMut(usize, bool) -> Vec<Op>,
) -> Vec<Vec<u8>> {
    let data = splice(pieces, ops, |i| {
        let mut insert = Vec::new();
        if let Some((start_at, next, close)) = marker {
            if i == start_at {
                insert.push(Op::new("BMC", vec![Object::name("P")]));
            }
            if next.is_none() && i == close {
                insert.push(Op::new("EMC", vec![]));
            }
            if next == Some(i) {
                insert.push(Op::new("EMC", vec![]));
            }
        }
        if i == at {
            insert.append(&mut block_ops);
        }
        let keep = !drop.contains(&i);
        insert.extend(left_behind(i, keep));
        (insert, keep)
    });
    if !marker.is_some_and(|(_, next, close)| next.is_none() && close >= ops.len()) {
        return data;
    }
    let mut data = data;
    if let Some(last) = data.last_mut() {
        if last.last().is_some_and(|byte| !byte.is_ascii_whitespace()) {
            last.push(b'\n');
        }
        // `splice` never visits `ops.len()`, so a close after the final operator is appended.
        last.extend_from_slice(&pdfcraft_content::serialize_ops(&[Op::new("EMC", vec![])]));
    }
    data
}

/// Source runs for a reflow with no text edit: join soft wraps without treating the changed
/// separators as insertions (the diff limit in [`TextBlock::edited_spans`] otherwise falls back to
/// one run for a paragraph of many wrapped rows and loses interior styles).
/// `block.text` trims each row's surrounding whitespace (including trailing NBSP) and joins rows
/// with ASCII spaces (or drops a row-ending hyphen). Map that normalized draft back to the source
/// characters directly when it equals `draft`.
fn normalized_reflow_sources(block: &TextBlock, draft: &str, at: &[usize]) -> Option<Vec<(std::ops::Range<usize>, usize)>> {
    let rows: Vec<Vec<(usize, char)>> = block.editor_text.char_indices().fold(vec![Vec::new()], |mut rows, (b, ch)| {
        if ch == '\n' {
            rows.push(Vec::new());
        } else if let Some(row) = rows.last_mut() {
            row.push((b, ch));
        }
        rows
    });
    let mut normalized = String::new();
    let mut origin: Vec<usize> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            if normalized.ends_with('-') {
                normalized.pop();
                origin.pop();
            } else {
                normalized.push(' ');
                origin.push(usize::MAX);
            }
        }
        let start = row.iter().position(|(_, c)| !paragraph_separator(*c)).unwrap_or(row.len());
        let end = row.iter().rposition(|(_, c)| !paragraph_separator(*c)).map_or(start, |i| i + 1);
        for &(b, ch) in &row[start..end] {
            normalized.push(ch);
            origin.push(b);
        }
    }
    if normalized != draft {
        return None;
    }
    let mut out: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
    for ((db, ch), eb) in draft.char_indices().zip(origin) {
        let source = if eb == usize::MAX {
            out.last().map(|(_, source)| *source)?
        } else {
            match *at.get(eb)? {
                usize::MAX => out.last().map(|(_, source)| *source)?,
                source => source,
            }
        };
        let end = db + ch.len_utf8();
        match out.last_mut() {
            Some((range, last)) if *last == source && range.end == db => range.end = end,
            _ => out.push((db..end, source)),
        }
    }
    Some(out)
}

/// A soft wrap: the editor's row break is the draft's joining space, styled as the text before it.
/// Returns `true` when the space started a wrap, or was the next row's own leading space after the
/// newline was skipped.
fn soft_wrap_space(
    draft: &str,
    editor: &[(usize, char)],
    out: &mut [(std::ops::Range<usize>, usize)],
    e: &mut usize,
    (db, ch): (usize, char),
    deleted_hyphens: &[usize],
    gap_left: &mut usize,
) -> bool {
    if ch != ' ' || !editor.get(*e).is_some_and(|(_, c)| *c == '\n') || !out.last().is_some_and(|(range, _)| range.end == db) {
        return false;
    }
    let draft_run = draft[db..].chars().take_while(|c| *c == ' ').count();
    // Count the next row's own leading spaces past any soft-wrapped rows whose deleted
    // hyphen and newline the mapping skips before matching.
    let mut at = *e + 1;
    let mut literal = 0usize;
    loop {
        if at < editor.len() && deleted_hyphens.binary_search(&editor[at].0).is_ok() {
            at += 1;
            if editor.get(at).is_some_and(|(_, c)| *c == '\n') {
                at += 1;
            }
            continue;
        }
        if editor.get(at).is_some_and(|(_, c)| *c == ' ') {
            literal += 1;
            at += 1;
            continue;
        }
        break;
    }
    if draft_run > literal {
        if let Some((range, _)) = out.last_mut() {
            range.end = db + 1;
        }
        *gap_left = draft_run - 1 - literal;
        *e += 1;
        true
    } else {
        // The space is the next row's own leading space: skip only the newline and let the
        // caller map this draft character to it.
        *e += 1;
        false
    }
}

/// Advance through the editor text to the character matching `ch`, skipping the separators a soft
/// wrap may remove. Returns `None` when only characters the wrap could not remove stand between.
fn match_editor_char(editor: &[(usize, char)], deleted_hyphens: &[usize], mut e: usize, ch: char) -> Option<usize> {
    loop {
        // A soft wrap removes the row's trailing hyphen: skip it and the wrap's newline before
        // matching the next row's surviving characters. A hyphen before a typed break keeps
        // its own row and is matched below.
        if e < editor.len() && deleted_hyphens.binary_search(&editor[e].0).is_ok() {
            e += 1;
            if editor.get(e).is_some_and(|(_, c)| *c == '\n') {
                e += 1;
            }
            continue;
        }
        if e >= editor.len() || editor[e].1 == ch {
            return Some(e);
        }
        // Only the wrap's own separators may disappear: a typed break or hyphen, or whitespace.
        if !(editor[e].1.is_whitespace() || editor[e].1 == '-') {
            return None;
        }
        e += 1;
    }
}

fn reflow_sources(block: &TextBlock, draft: &str, deleted_hyphens: &[usize]) -> Option<Vec<(std::ops::Range<usize>, usize)>> {
    // Match the direct mapping limit so oversized sources use the bounded fallback first.
    if block.editor_text.len() > 4_000_000 || draft.len() > 4_000_000 {
        return None;
    }
    let mut at = vec![usize::MAX; block.editor_text.len()];
    for (range, source) in &block.spans {
        for b in range.clone() {
            if let Some(slot) = at.get_mut(b) {
                *slot = *source;
            }
        }
    }
    // Literal whitespace in `reflow_text` keeps the path below.
    if draft == block.text
        && draft != block.reflow_text
        && let Some(out) = normalized_reflow_sources(block, draft, &at)
    {
        return Some(out);
    }
    let editor: Vec<(usize, char)> = block.editor_text.char_indices().collect();
    let mut e = 0usize;
    let mut out: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
    // Spaces the current wrap added beyond its first, not yet placed: `/PCSoft`'s `/N` minus one.
    // Counted at the wrap, so the next row's own leading spaces are not mistaken for them.
    let mut gap_left = 0usize;
    for (db, ch) in draft.char_indices() {
        if soft_wrap_space(draft, &editor, &mut out, &mut e, (db, ch), deleted_hyphens, &mut gap_left) {
            continue;
        }
        // The wrap's further spaces (a `/PCSoft` gap of two or more) come first: the editor has no
        // character for them, so they join the run before the wrap without moving through the
        // editor text. The row's own leading spaces follow and match below like any character.
        if ch == ' '
            && gap_left > 0
            && let Some((range, _)) = out.last_mut()
            && range.end == db
        {
            range.end = db + 1;
            gap_left -= 1;
            continue;
        }
        gap_left = 0;
        e = match_editor_char(&editor, deleted_hyphens, e, ch)?;
        let (eb, _) = *editor.get(e)?;
        // A character no span covers (a typed line break, a space put between two runs) takes the
        // run before it; nothing precedes the very first character, so that one can't be placed.
        let source = match *at.get(eb)? {
            usize::MAX => out.last().map(|(_, s)| *s)?,
            source => source,
        };
        let end = db + ch.len_utf8();
        match out.last_mut() {
            Some((range, last)) if *last == source && range.end == db => range.end = end,
            _ => out.push((db..end, source)),
        }
        e += 1;
    }
    Some(out)
}

/// Whether two text states are equal where the runs were shown, not where their operators sit in
/// the stream. The leading is ignored too: it only sets where `T*`, `'` and `"` and `TD` move the
/// next row, and the rewritten rows are placed with explicit `Tm` positions, so rows that differ
/// only in it (`Td` against `0 -19.2 TD`) draw alike.
fn same_state(a: &TextState, b: &TextState) -> bool {
    let placed = |state: &TextState| {
        let mut state = state.clone();
        // The raw `Tf` name and size are compared through the effective font identity and size.
        state.font = None;
        state.leading = 0.0;
        for op in state.fill.iter_mut().chain(state.stroke.iter_mut()) {
            op.span = Default::default();
        }
        state
    };
    placed(a) == placed(b)
}

/// Whether two font resource names draw with the same underlying font object.
fn same_font_resource(fonts: &Dict, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (fonts.get(a.as_bytes()).and_then(|font| font.as_ref()), fonts.get(b.as_bytes()).and_then(|font| font.as_ref())) {
        (Some(ra), Some(rb)) => ra == rb,
        _ => false,
    }
}

/// The drawing properties of one source run after the paragraph's whole-run overrides. The text
/// payload and boxes stay on the original line, which remains untouched for calibration.
struct Drawing {
    font: String,
    base_font: String,
    size: f64,
    bold: bool,
    italic: bool,
    color: [f64; 3],
    k: f64,
    state: TextState,
    paint: Paint,
    linear: [f64; 4],
}

fn effective_drawing(line: &TextLine, style: &BlockStyle) -> Drawing {
    let mut font = line.font.clone();
    let mut base_font = line.base_font.clone();
    let mut bold = line.bold;
    let mut italic = line.italic;
    let mut size = line.size;
    let mut color = line.color;
    let mut state = line.origin.state.clone();
    if let Some(override_color) = style.color {
        color = override_color;
        state.fill = vec![Op::new("rg", override_color.map(Object::Real).to_vec())];
    }
    if let Some(override_size) = style.size {
        size = override_size;
    }
    if let Some(spacing) = style.char_spacing {
        state.char_spacing = spacing / line.origin.k.max(1e-6);
    }
    if let Some(scale) = style.scale {
        state.scale = (scale / 100.0).clamp(0.1, 10.0);
    }
    if let Some((family, override_bold, override_italic)) =
        style.family.or_else(|| style.bold.map(|b| (source_family(&line.base_font), b, line.italic)))
    {
        let base = family.base_font(override_bold, override_italic);
        font = format!("PCRange{}", base.replace('-', ""));
        base_font = base.to_owned();
        bold = override_bold;
        italic = override_italic;
    }
    if let Some(resource) = &style.resource {
        font = resource.clone();
    }
    let linear = Matrix(line.origin.tm).then(&Matrix(line.origin.ctm)).0;
    Drawing {
        font,
        base_font,
        size,
        bold,
        italic,
        color,
        k: line.origin.k,
        state,
        paint: line.paint.clone(),
        linear: [linear[0], linear[1], linear[2], linear[3]],
    }
}

/// Two source runs drawn alike: one resource at one size, in one text and graphics state, colour and
/// orientation. Only their position differs, which the layout replaces.
fn same_drawing(fonts: &Dict, a: &Drawing, b: &Drawing, style: &BlockStyle) -> bool {
    same_font_resource(fonts, &a.font, &b.font)
        && (style.resource.is_some() || (a.base_font == b.base_font && a.bold == b.bold && a.italic == b.italic))
        && a.size == b.size
        && a.color == b.color
        && a.k == b.k
        && same_state(&a.state, &b.state)
        && a.paint == b.paint
        && a.linear.iter().zip(&b.linear).all(|(x, y)| (x - y).abs() <= 1e-9)
}

/// Contextual text split only by a soft wrap or by joining source rows is one run: Thai and other
/// shaped scripts can't be shaped in pieces, and the run takes one font choice. Never across a row
/// break (it always starts a new output row). Runs that differ in any drawing property stay apart,
/// and `validate_contextual_rows` still refuses a row mixing them.
fn coalesce_contextual_sources(
    fonts: &Dict,
    lines: &[TextLine],
    draft: &str,
    style: &BlockStyle,
    sources: Vec<(std::ops::Range<usize>, usize)>,
    compatible: impl Fn(usize, usize) -> bool,
) -> Vec<(std::ops::Range<usize>, usize)> {
    let required = pdfcraft_fonts::source_shaping::required;
    let mut drawings: HashMap<usize, Drawing> = HashMap::new();
    for &(_, index) in &sources {
        if let Some(line) = lines.get(index) {
            drawings.entry(index).or_insert_with(|| effective_drawing(line, style));
        }
    }
    let mut out: Vec<(std::ops::Range<usize>, usize)> = Vec::with_capacity(sources.len());
    // Collect the complete drawing-equivalent group before deciding whether it needs shaping: a
    // group whose only contextual span comes last must still salvage the earlier spans.
    let mut start = 0;
    while start < sources.len() {
        let mut end = start + 1;
        while end < sources.len() {
            let (prev, next) = (&sources[end - 1].0, &sources[end].0);
            let next_source = sources[end].1;
            let joinable = prev.end == next.start
                && !draft.get(prev.clone()).is_some_and(|text| text.ends_with(row_break))
                && !draft.get(next.clone()).is_some_and(|text| text.starts_with(row_break))
                && (sources[start].1 == next_source
                    || drawings.get(&sources[start].1).zip(drawings.get(&next_source)).is_some_and(|(a, b)| same_drawing(fonts, a, b, style)));
            if !joinable {
                break;
            }
            end += 1;
        }
        // Coalesce maximally while the drawing choices stay compatible, so an incompatible later
        // run does not prevent an earlier compatible prefix from joining.
        let mut at = start;
        while at < end {
            let mut last = at;
            let glyphs_in = |range: &std::ops::Range<usize>| {
                draft.get(range.clone()).map_or(usize::MAX, |text| text.chars().filter(|c| !matches!(c, '\n' | '\r')).count())
            };
            let mut glyphs = glyphs_in(&sources[at].0);
            while last + 1 < end && compatible(sources[last].1, sources[last + 1].1) {
                let next = &sources[last + 1].0;
                if next.end.saturating_sub(sources[at].0.start) > MAX_THAI_ROW {
                    break;
                }
                let next_glyphs = glyphs_in(next);
                if glyphs.saturating_add(next_glyphs) > MAX_SHAPING_GLYPHS {
                    break;
                }
                glyphs = glyphs.saturating_add(next_glyphs);
                last += 1;
            }
            let range = sources[at].0.start..sources[last].0.end;
            if last > at && draft.get(range.clone()).is_some_and(required) {
                out.push((range, sources[at].1));
            } else {
                out.extend(sources[at..=last].iter().cloned());
            }
            at = last + 1;
        }
        start = end;
    }
    out
}

/// The source run each part of the draft is styled from: the ones given, which must cover the draft
/// in order, on character boundaries, from the block's runs, or else the edit's own.
fn draft_sources(block: &TextBlock, lines: &[TextLine], draft: &str, style: &BlockStyle) -> Result<Vec<(std::ops::Range<usize>, usize)>, EditError> {
    if style.sources.is_empty() {
        // A width change with no text edit is a wrap normalization, not an edit: carry the source
        // runs character by character instead of diffing every joined boundary.
        if style.width.is_some() && (draft == block.reflow_text || draft == block.text) {
            let newlines: Vec<usize> = block.editor_text.char_indices().filter(|(_, c)| *c == '\n').map(|(i, _)| i).collect();
            let mut deleted_hyphens = Vec::new();
            // The normalized text drops every row-ending hyphen; `reflow_text` only those at an
            // unmarked wrap.
            if newlines.len() + 1 == block.rows.len() {
                for (row, newline) in (1..).zip(newlines) {
                    if newline > 0
                        && block.editor_text.as_bytes().get(newline - 1) == Some(&b'-')
                        && (draft != block.reflow_text || unmarked_wrap(block, lines, row))
                    {
                        deleted_hyphens.push(newline - 1);
                    }
                }
            }
            if let Some(sources) = reflow_sources(block, draft, &deleted_hyphens) {
                return Ok(sources);
            }
        }
        if block.editor_text.len() > 4_000_000 {
            return Err(EditError::Invalid("the replacement text is too large".into()));
        }
        return Ok(block.edited_spans(draft));
    }
    let mut at = 0;
    for (range, source) in &style.sources {
        if range.start != at || range.start >= range.end || draft.get(range.clone()).is_none() || !block.lines.contains(source) {
            return Err(EditError::Invalid("the text's style sources must cover it in order with the paragraph's own runs".into()));
        }
        at = range.end;
    }
    if at != draft.len() {
        return Err(EditError::Invalid("the text's style sources must cover it in order with the paragraph's own runs".into()));
    }
    Ok(style.sources.clone())
}

/// Bounds in layout coordinates. The page rotation only interchanges or reverses axes.
fn turned_bounds(axes: Matrix, rect: [f64; 4]) -> [f64; 4] {
    let (x0, y0) = axes.apply(rect[0], rect[1]);
    let (x1, y1) = axes.apply(rect[2], rect[3]);
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

/// The source runs the first calibration uses, with the same Thai shaping choices the final
/// calibration sees, so the factors the join test compares are the effective factors drawing
/// will use.
fn base_styled_sources(
    doc: &mut Document,
    res: &Dict,
    block: &TextBlock,
    lines: &[TextLine],
    draft: &str,
    style: &BlockStyle,
) -> Result<Vec<(std::ops::Range<usize>, usize)>, EditError> {
    let base = draft_sources(block, lines, draft, style)?;
    let page_fonts = res.get(b"Font").and_then(|fonts| doc.resolve(fonts).as_dict().cloned()).unwrap_or_default();
    let (fonts, metrics) = page_font_metrics(doc, page_fonts, HashMap::new(), block, lines, &std::collections::BTreeMap::new());
    let base_spaces: std::cell::RefCell<HashMap<String, f64>> = std::cell::RefCell::new(HashMap::new());
    let base_space_of = |name: &str, m: &Metrics| {
        if let Some(w) = base_spaces.borrow().get(name) {
            return *w;
        }
        let w = source_space(doc, &fonts, m);
        base_spaces.borrow_mut().insert(name.to_owned(), w);
        w
    };
    let mut base_thai = ThaiShaping::default();
    let mut base_thai_programs = pdfcraft_cos::DecodeBudget::new(MAX_THAI_PROGRAMS, 0);
    let thai_choice = builtin_thai_choice(&fonts);
    let selected_resource = style.resource.as_deref();
    let mut base_fonts: HashMap<usize, String> = HashMap::new();
    let mut spans_by_line: HashMap<usize, Vec<&str>> = HashMap::new();
    for (range, index) in &base {
        if let Some(span) = draft.get(range.clone()) {
            spans_by_line.entry(*index).or_default().push(span);
        }
    }
    for &index in &block.lines {
        let Some(source) = lines.get(index) else { continue };
        let mut spans = spans_by_line.remove(&index).unwrap_or_default();
        if spans.is_empty() {
            spans.push(source.text.as_str());
        }
        // Match CharacterPreparation: an explicit resource selects that face (or the bundled
        // outline font), and automatic source matching only runs when no resource is chosen.
        let use_thai_outline = if selected_resource == Some(thai_choice.as_str()) {
            pdfcraft_fonts::document_thai_font().is_some()
        } else {
            selected_resource.is_none() && spans.iter().any(|span| matching_thai_outline(doc, &fonts, source, span))
        };
        if use_thai_outline {
            let name = format!("PCOutlineThai{index}");
            base_thai.outlined.insert(name.clone());
            base_fonts.insert(index, name);
            continue;
        }
        let chosen_source = selected_resource.filter(|resource| *resource != thai_choice.as_str()).and_then(|resource| {
            metrics.get(resource).map(|m| {
                let mut line = source.clone();
                line.font = resource.to_owned();
                line.base_font = m.base_font.clone();
                line
            })
        });
        let thai_source = chosen_source.as_ref().unwrap_or(source);
        let mut program = None;
        for span in spans {
            match legacy_thai_font(doc, &fonts, thai_source, span, &mut base_thai.legacy, &mut base_thai_programs) {
                Ok(Some(ThaiSpan::Program(resource))) => {
                    program = Some(resource);
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if let Some(resource) = program {
            let name = format!("PCProgramThai{index}");
            base_thai.program.insert(name.clone(), resource);
            base_fonts.insert(index, name);
        } else if let Some(resource) = selected_resource {
            base_fonts.insert(index, resource.to_owned());
        }
    }
    let base_chars: Vec<StyledChar> = block
        .lines
        .iter()
        .filter_map(|&index| {
            let line = lines.get(index)?;
            line.text.chars().find(|c| *c != '\n').map(|c| (c, index, line.font.clone()))
        })
        .collect();
    let mut base_font_choices = source_font_choices(&base_chars, &base_thai);
    base_font_choices.extend(base_fonts);
    let calibration = calibration_map(
        doc,
        &fonts,
        &base_thai,
        lines,
        lines,
        &HashMap::new(),
        &base_chars,
        &metrics,
        &base_font_choices,
        style,
        &HashMap::new(),
        &std::collections::HashSet::new(),
        &block.lines,
        &base_space_of,
        block.phrase_size(),
    );
    let calibrated_shaped_sources: Vec<bool> =
        lines.iter().map(|source| source.text.chars().any(|c| c.is_alphabetic() && !matches!(u32::from(c), 0x0e00..=0x0e7f))).collect();
    let effective_factor = |index: usize| {
        let shaped = lines.get(index).is_some_and(|source| pdfcraft_fonts::source_shaping::required(&source.text));
        let eligible = calibrated_shaped_sources.get(index).copied().unwrap_or(false);
        if shaped && !eligible {
            1.0
        } else {
            let font = base_font_choices.get(&index).map_or_else(|| lines.get(index).map_or("", |line| line.font.as_str()), String::as_str);
            calibration.get(index, font)
        }
    };
    enum BaseFace<'a> {
        BundledOutline,
        Program(&'a str),
        Resource(&'a str, Option<pdfcraft_cos::ObjRef>),
    }
    impl PartialEq for BaseFace<'_> {
        fn eq(&self, other: &Self) -> bool {
            match (self, other) {
                (Self::BundledOutline, Self::BundledOutline) => true,
                (Self::Program(a), Self::Program(b)) => a == b,
                (Self::Resource(a, ao), Self::Resource(b, bo)) => a == b || (ao.is_some() && ao == bo),
                _ => false,
            }
        }
    }
    impl Eq for BaseFace<'_> {}
    // Aliases are draft-only per-source names: compare the face or resource each source
    // actually draws with, not the alias names themselves.
    let base_faces: HashMap<usize, BaseFace<'_>> = base_font_choices
        .iter()
        .map(|(&index, name)| {
            let face = if base_thai.outlined.contains(name) {
                BaseFace::BundledOutline
            } else if let Some(program) = base_thai.program.get(name) {
                BaseFace::Program(program.as_str())
            } else {
                BaseFace::Resource(name.as_str(), fonts.get(name.as_bytes()).and_then(|font| font.as_ref()))
            };
            (index, face)
        })
        .collect();
    let mut chosen: Vec<usize> = base.iter().map(|(_, index)| *index).collect();
    chosen.sort_unstable();
    chosen.dedup();
    let factors: HashMap<usize, f64> = chosen.into_iter().map(|index| (index, effective_factor(index))).collect();
    Ok(coalesce_contextual_sources(&fonts, lines, draft, style, base, |previous, next| {
        (factors.get(&previous).copied().unwrap_or(1.0) - factors.get(&next).copied().unwrap_or(1.0)).abs() <= 1e-9
            && base_faces.get(&previous) == base_faces.get(&next)
    }))
}

/// Rewrite visual rows while keeping the source style on each surviving character. Resource
/// names may differ between Unicode subsets of the same face; encoding searches those subsets.
pub(crate) fn rewrite_styled_block(
    doc: &mut Document,
    page: usize,
    block: &TextBlock,
    lines: &[TextLine],
    text: Option<&str>,
    style: &BlockStyle,
    max_glyphs: usize,
) -> Result<LineEdit, EditError> {
    let first_index = block.lines.first().copied().ok_or_else(|| EditError::Invalid("the paragraph has no source runs".into()))?;
    let source_first = lines.get(first_index).ok_or_else(|| EditError::Invalid("the paragraph's source run is missing".into()))?;
    let draft = replacement_text(block, text, style, style.width.is_some())?;
    if has_no_effective_style_change(block, draft, style) {
        return Ok(LineEdit { substituted: None });
    }
    let ranges = validated_ranges(draft, style)?;
    let source_count = lines.len();
    let p = page_dict(doc, page)?;
    let res = p.dict.get(b"Resources").and_then(|resource| doc.resolve(resource).as_dict().cloned()).unwrap_or_default();
    let sources = base_styled_sources(doc, &res, block, lines, draft, style)?;
    let source_lines = lines;
    let source_block = block;
    let p = page_dict(doc, page)?;
    let mut res = p.dict.get(b"Resources").and_then(|resource| doc.resolve(resource).as_dict().cloned()).unwrap_or_default();
    let page_fonts = res.get(b"Font").and_then(|fonts| doc.resolve(fonts).as_dict().cloned()).unwrap_or_default();
    let (faces, cached_metrics) = resource_faces(doc, &page_fonts, source_first, lines, &sources, style);
    let mut styled = apply_range_styles(source_first, lines, sources, &ranges, style, &faces, block.phrase_size())?;
    let mut crop = p.crop(doc);
    let mut axes = Matrix::IDENTITY;
    let mut layout_block = std::borrow::Cow::Borrowed(block);
    if style.resource.is_some() && block.lines.iter().filter_map(|i| lines.get(*i)).any(|line| !line.upright()) {
        let rotation = p.rotation(doc);
        let inverse_rotation = (360 - rotation) % 360;
        // Pure rotation keeps the existing PDF units. With a nonzero crop origin
        // the transformed crop and all the transformed baselines still agree.
        axes = Matrix(pdfcraft_model::view_matrix_for(inverse_rotation, [0.0; 4]));
        let upright_on_screen = block.lines.iter().filter_map(|i| lines.get(*i)).all(|line| {
            let (x, y) = line.direction();
            let (x, y) = axes.apply(x, y);
            (x - 1.0).abs() < 1e-3 && y.abs() < 1e-3
        });
        if !upright_on_screen {
            return Err(EditError::Invalid("choosing a document font requires text that is upright on the displayed page".into()));
        }
        crop = turned_bounds(axes, crop);
        layout_block.to_mut().rect = turned_bounds(axes, block.rect);
        // Rows and widths use display axes. Keep the actual PDF matrices for
        // emitting glyphs, restoring graphics state and covering the source ink.
        for line in &mut styled.lines {
            line.rect = turned_bounds(axes, line.rect);
            (line.origin.x, line.origin.baseline) = axes.apply(line.origin.x, line.origin.baseline);
        }
    }
    let block = layout_block.as_ref();
    let lines = styled.lines.as_slice();
    // apply_range_styles starts with the original lines in their source order.
    let first = &lines[first_index];
    let mut calibration_indexes = block.lines.clone();
    calibration_indexes.extend(styled.spans.iter().map(|(_, index)| *index));
    calibration_indexes.sort_unstable();
    calibration_indexes.dedup();
    let styled_spans = styled.spans;
    let underlines = styled.underlines;
    let overrides = styled.overrides;
    let source_of = styled.source_of;
    let changed_faces = styled.changed_faces;
    let (mut fonts, mut metrics) = page_font_metrics(doc, page_fonts, cached_metrics, block, lines, &styled.synthesized);
    let (dx, dy, width) = paragraph_geometry(crop, axes, block, style)?;
    let prepared = CharacterPreparation {
        doc,
        first,
        lines,
        draft,
        spans: styled_spans,
        style,
        overrides: &overrides,
        fonts: &mut fonts,
        metrics: &mut metrics,
        max_glyphs,
    }
    .prepare()?;
    let thai = prepared.thai;
    let chars = prepared.values;
    let substituted = prepared.substituted;
    let phrase_size = block.phrase_size();
    let size_of = |source: &TextLine, index: usize| {
        overrides.get(&index).and_then(|r| r.size).or(style.size).or(phrase_size).unwrap_or(source.size).max(MIN_SIZE) / source.origin.k.max(1e-6)
    };
    // A source run may carry TJ kerning/justification that is absent from its text state.
    // Keep its measured advance when rebuilding the run instead of making it wrap on entry.
    // Each font's space width, worked out once: when a font can't show a space, finding one
    // reads every font on the page, and doing that for every character of a paragraph made each
    // keystroke in a long paragraph take half a second (#2616).
    // Only for the fonts the paragraph uses, when first asked: working out every page font's width
    // up front would scan the page once per font for a short edit on a page of many fonts.
    let spaces: std::cell::RefCell<HashMap<String, f64>> = std::cell::RefCell::new(HashMap::new());
    let space_of = |name: &str, m: &Metrics| {
        if let Some(w) = spaces.borrow().get(name) {
            return *w;
        }
        let w = source_space(doc, &fonts, m);
        spaces.borrow_mut().insert(name.to_owned(), w);
        w
    };
    let calibrated_shaped_sources: Vec<bool> =
        lines.iter().map(|source| source.text.chars().any(|c| c.is_alphabetic() && !matches!(u32::from(c), 0x0e00..=0x0e7f))).collect();
    let calibrated_shaped_source = |index: usize| calibrated_shaped_sources.get(index).copied().unwrap_or(false);
    let font_choices = source_font_choices(&chars, &thai);
    let calibration = calibration_map(
        doc,
        &fonts,
        &thai,
        lines,
        source_lines,
        &source_of,
        &chars,
        &metrics,
        &font_choices,
        style,
        &overrides,
        &changed_faces,
        &calibration_indexes,
        &space_of,
        phrase_size,
    );
    let advance = |item: &(char, usize, String)| -> f64 {
        let source = lines.get(item.1).unwrap_or(first);
        let Some(m) = metrics.get(&item.2) else { return 0.0 };
        source_width(
            m,
            &item.0.to_string(),
            size_of(source, item.1),
            space_of(&item.2, m),
            overrides
                .get(&item.1)
                .and_then(|r| r.char_spacing)
                .or(style.char_spacing)
                .map_or(source.origin.state.char_spacing, |c| c / source.origin.k.max(1e-6)),
            source.origin.state.word_spacing,
        ) * overrides.get(&item.1).and_then(|r| r.scale).or(style.scale).map_or(source.origin.state.scale, |s| (s / 100.0).clamp(0.1, 10.0))
            * across(source)
            * calibration.get(item.1, &item.2)
    };
    let measure = |items: &[(char, usize, String)]| -> Result<f64, EditError> {
        let mut width = 0.0;
        let mut at = 0;
        while let Some(item) = items.get(at) {
            let end = styled_run_end(items, at);
            let segment = items.get(at..end).unwrap_or_default();
            let string: String = segment.iter().map(|v| v.0).collect();
            if let Some(shaped) = shape_source(doc, &fonts, &thai, &item.2, &string)? {
                let shaped = &shaped.run;
                let source = lines.get(item.1).unwrap_or(first);
                let scale =
                    overrides.get(&item.1).and_then(|r| r.scale).or(style.scale).map_or(source.origin.state.scale, |s| (s / 100.0).clamp(0.1, 10.0));
                let spacing = overrides
                    .get(&item.1)
                    .and_then(|r| r.char_spacing)
                    .or(style.char_spacing)
                    .map_or(source.origin.state.char_spacing, |s| s / source.origin.k.max(1e-6));
                let calibration = if calibrated_shaped_source(item.1) { calibration.get(item.1, &item.2) } else { 1.0 };
                width += (shaped.advance * size_of(source, item.1)
                    + spacing * string.chars().count() as f64
                    + source.origin.state.word_spacing * string.matches(' ').count() as f64)
                    * scale
                    * calibration
                    * across(source);
            } else {
                width += segment.iter().map(&advance).sum::<f64>();
            }
            at = end;
        }
        Ok(width)
    };
    let (mut rows, row_ranges, row_lines, row_soft, row_gap, explicit) = wrap_styled_rows(&chars, width, measure)?;
    let space_styles: Vec<_> = rows.iter_mut().map(|row| assign_subset_space_fonts(row, &metrics)).collect();
    let streams = content_streams(doc, &p.dict)?;
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    // A row the edit doesn't reach keeps its source operators, so its kerning, TJ word gaps and
    // glyph widths stay exactly as they were instead of being rebuilt from the text state. A row
    // aligned on its own is reached; the rows around it are not.
    let plain = BlockStyle { ranges: Vec::new(), sources: Vec::new(), aligns: Vec::new(), ..style.clone() } == BlockStyle::default();
    let mut kept = if plain {
        untouched_rows(block, draft, &row_ranges)
            .into_iter()
            .zip(&rows)
            .zip(&row_lines)
            .map(|((same, row), line)| same && row.iter().all(|c| c.1 < source_count) && style.aligns.get(*line).copied().flatten().is_none())
            .collect()
    } else {
        vec![false; rows.len()]
    };
    let kept_lines: std::collections::HashSet<usize> =
        kept.iter().enumerate().filter(|(_, k)| **k).filter_map(|(r, _)| block.rows.get(r)).flatten().copied().collect();
    // The rewrite is placed after the last rewritten row unless a text-show operator there
    // would make a kept following row depend on that position.
    let anchor = rewrite_anchor(source_block, source_lines, source_first, &ops, &kept_lines, &mut kept);
    let RewriteAnchor { lead, drop, start, split } = anchor;
    let o = &lead.origin;
    // What is in force where the rewrite is drawn, and what the text after it expects.
    let after = if split { &o.state } else { &o.bt_state };
    let at = if split { start } else { o.bt_op };
    validate_contextual_rows(&rows, &kept)?;
    let measured: Vec<_> = rows.iter().map(|row| measure(row)).collect::<Result<_, _>>()?;
    let shaped = prepare_shaped_rows(doc, &fonts, &thai, &rows, &kept, advance)?;
    let ShapedRows { runs: shaped_runs, advances: segment_advances, char_advances } = shaped;
    let glyph_resources = embed_shaped_resources(doc, &mut fonts, &shaped_runs)?;
    let n = pdfcraft_content::num;
    let mut block_ops = vec![Op::new("q", vec![])];
    block_ops.extend(reveal_ops(source_block, source_lines, style, o.ctm)?);
    let layout_ctm = Matrix(o.ctm).then(&axes).0;
    let back = Matrix([layout_ctm[0], layout_ctm[1], layout_ctm[2], layout_ctm[3], 0.0, 0.0])
        .invert()
        .ok_or_else(|| EditError::Invalid("the paragraph is drawn in a space it cannot be edited in".into()))?;
    let (tx, ty) = back.apply(dx, dy);
    block_ops.push(Op::new("cm", vec![n(1.0), n(0.0), n(0.0), n(1.0), n(tx), n(ty)]));
    let run_ctm = Matrix([1.0, 0.0, 0.0, 1.0, tx, ty]).then(&Matrix(o.ctm)).0;
    // A new row can land one leading above the next paragraph and look like the same
    // paragraph. When every row is in this rewrite, a paragraph marker keeps them in one
    // scope so the neighbour stays out (#2517). A row left in the source stream cannot share
    // that marker, so it is omitted and geometry groups those rows as before.
    let marked = kept.iter().all(|row| !*row);
    push_whole_paragraph_marker(&mut block_ops, marked, "BMC");
    let centered = is_centred(block, lines, (crop[0] + crop[2]) / 2.0, first.size);
    let source_leading = block
        .rows
        .windows(2)
        .filter_map(|rows| {
            let a = rows[0].first().and_then(|i| lines.get(*i))?;
            let b = rows[1].first().and_then(|i| lines.get(*i))?;
            Some(((a.origin.baseline - a.rise()) - (b.origin.baseline - b.rise())).abs())
        })
        .rfind(|v| *v > 0.0)
        .unwrap_or(first.size * 1.5);
    let mut spacing = RowSpacing::new(block, lines, first, style, &row_ranges, draft, explicit)?;
    // Revealed OCR text that something is painted over goes on top of the page, where it starts
    // from the initial state.
    let largest =
        block.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.size).chain(style.ranges.iter().filter_map(|r| r.size)).fold(first.size, f64::max);
    // At least one line of the largest glyphs, so a larger range reaches up as far as it draws.
    const LINE_EM: f64 = 1.2;
    let pitch = source_leading.max(row_step(style, largest, source_leading)).max(largest * LINE_EM);
    let widest = measured.iter().copied().fold(width, f64::max);
    let reach = crate::Reach {
        rect: source_block.rect,
        offset: style.offset.unwrap_or_default(),
        width: widest,
        rows: rows.len(),
        pitch,
        upright: first.upright(),
    };
    let over = crate::revealed_under_paint(doc, page, block.invisible, reach.bounds(), &ops, at);
    let initial = TextState::initial();
    let drawn_from = if over { &initial } else { after };
    let mut baseline = first.origin.baseline - first.rise();
    for (row_index, row) in rows.iter().enumerate() {
        let anchor;
        (baseline, anchor) = spacing.place(row_index, baseline);
        if kept.get(row_index).copied().unwrap_or(false) {
            // Kept rows only occur without spacing or size changes, so this is the step below.
            baseline -= source_leading;
            continue;
        }
        if !row.is_empty() && row_index > 0 {
            push_row_break_marker(&mut block_ops, &row_soft, &row_gap, row_index);
        }
        let w = measured.get(row_index).copied().unwrap_or(0.0);
        // The row's own alignment, or the paragraph's.
        let asked = row_lines.get(row_index).and_then(|l| style.aligns.get(*l)).copied().flatten().or(style.align);
        let align = asked.unwrap_or(if centered { crate::added::Align::Center } else { crate::added::Align::Left });
        let original_rect = block.rows.get(row_index).and_then(|row| row_rect(row, lines)).unwrap_or(block.rect);
        let left = if style.width.is_none() && asked.is_none() { original_rect[0] } else { block.rect[0] };
        let available = if style.width.is_none() && asked.is_none() { original_rect[2] - original_rect[0] } else { width };
        let mut x = left
            + match align {
                crate::added::Align::Center => (available - w) / 2.0,
                crate::added::Align::Right => available - w,
                _ => 0.0,
            };
        let mut pos = 0;
        while pos < row.len() {
            let Some(item) = row.get(pos) else { break };
            let source = lines.get(item.1).unwrap_or(first);
            let end = styled_run_end(row, pos);
            let segment = row.get(pos..end).unwrap_or_default();
            let string: String = segment.iter().map(|c| c.0).collect();
            let m = metrics.get(&item.2).ok_or_else(|| EditError::Invalid("the paragraph font is missing".into()))?;
            let mut state = source.origin.state.clone();
            state.font = Some((item.2.clone(), size_of(source, item.1)));
            if let Some(c) = overrides.get(&item.1).and_then(|r| r.char_spacing).or(style.char_spacing) {
                state.char_spacing = c / source.origin.k.max(1e-6);
            }
            if let Some(s) = overrides.get(&item.1).and_then(|r| r.scale).or(style.scale) {
                state.scale = (s / 100.0).clamp(0.1, 10.0);
            }
            if !shaped_runs.contains_key(&(row_index, pos)) || calibrated_shaped_source(item.1) {
                state.scale *= calibration.get(item.1, &item.2);
            }
            if let Some([r, g, b]) = overrides.get(&item.1).and_then(|r| r.color).or(style.color) {
                state.fill = vec![Op::new("rg", vec![n(r), n(g), n(b)])];
            }
            let inverse = Matrix(o.ctm).invert().ok_or_else(|| EditError::Invalid("the paragraph has a singular transform".into()))?;
            let mut tm = Matrix(source.origin.tm).then(&Matrix(source.origin.ctm)).then(&inverse).0;
            let (ax, ay) = back.apply(x - source.origin.x, baseline - (source.origin.baseline - source.rise()));
            tm[4] += ax;
            tm[5] += ay;
            let mut segment_width = segment_advances.get(&(row_index, pos)).copied().unwrap_or(0.0);
            // Each run in its own graphics state, restating what its source set inside its text
            // object (`gs`, stroke, line width, `Tr`; #3508/#3509) from the state the rewrite is
            // drawn in: a `gs` has no inverse, so one run's ExtGState would stay for the next.
            block_ops.push(Op::new("q", vec![]));
            block_ops.extend(state.paint_ops(drawn_from, run_ctm));
            if let Some(shaped) = shaped_runs.get(&(row_index, pos)) {
                let resources = glyph_resources.get(&(row_index, pos)).ok_or_else(|| EditError::Invalid("shaped font is missing".into()))?;
                let drawing = ShapedRunDrawing {
                    doc,
                    fonts: &fonts,
                    shaped: &shaped.run,
                    resources,
                    text: &string,
                    matrix: tm,
                    size: size_of(source, item.1),
                    thai: string.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f)),
                };
                segment_width = drawing.draw(&mut block_ops, &mut state)? * state.scale * across(source);
            } else {
                block_ops.push(Op::new("BT", vec![]));
                block_ops.extend(state.ops());
                block_ops.push(Op::new("Tm", tm.iter().map(|v| n(*v)).collect()));
                block_ops.extend(source_show(
                    m,
                    &string,
                    size_of(source, item.1),
                    spaces.borrow().get(&item.2).copied().unwrap_or_else(|| source_space(doc, &fonts, m)),
                    state.char_spacing,
                    state.word_spacing,
                )?);
                block_ops.push(Op::new("ET", vec![]));
            }
            // A space reassigned onto a neighbour keeps that neighbour's grouping key, and its
            // own style for the underline. Stroke each run of one underline style separately.
            let widths = char_advances.get(&(row_index, pos)).map(Vec::as_slice).unwrap_or(&[]);
            for (style_index, from, to) in
                segment_underline_runs(widths, segment_width, x, item.1, space_styles.get(row_index).map(Vec::as_slice), pos)
            {
                let source = lines.get(style_index).unwrap_or(first);
                if underlines.get(&style_index).copied().or(style.underline) != Some(true) || to <= from {
                    continue;
                }
                let [r, g, b] = overrides.get(&style_index).and_then(|r| r.color).or(style.color).unwrap_or(source.color);
                let underline_size = size_of(source, style_index) * source.origin.k;
                // Under the run where it is drawn: a raised or lowered run's underline moves with it.
                let y = baseline + source.rise() - layout_ctm[5] - underline_size * 0.12;
                let (x0, y0) = back.apply(from - layout_ctm[4], y);
                let (x1, y1) = back.apply(to - layout_ctm[4], y);
                block_ops.push(Op::new("RG", vec![n(r), n(g), n(b)]));
                block_ops.push(Op::new("w", vec![n(underline_size * 0.06 / o.ctm[2].hypot(o.ctm[3]).max(1e-6))]));
                block_ops.push(Op::new("m", vec![n(x0), n(y0)]));
                block_ops.push(Op::new("l", vec![n(x1), n(y1)]));
                block_ops.push(Op::new("S", vec![]));
            }
            block_ops.push(Op::new("Q", vec![]));
            x += segment_width;
            pos = end;
        }
        baseline -= row_step(style, anchor.size, source_leading);
    }
    push_whole_paragraph_marker(&mut block_ops, marked, "EMC");
    block_ops.push(Op::new("Q", vec![]));
    let on_top = crate::lift_on_top(over, &mut block_ops);
    block_ops.extend(after.ops());
    if split {
        block_ops.insert(0, Op::new("ET", vec![]));
        block_ops.extend(crate::text::reopen_text_object(o.tlm, o.tm, after.font.as_ref().map(|(_, size)| *size), after.scale));
    }
    // A kept source row sits outside `block_ops`. Bound the whole paragraph when a marker is
    // safe. The close is not part of `block_ops`: that vector can end inside a text object
    // when the rewrite splits one, and a kept row's operators come later in the stream.
    let marker = if marked { None } else { paragraph_marker(block, lines, &ops) };
    // A dropped `'` or `"` leaves its line move and spacing, and a dropped show its advance.
    let mut advances = crate::text::dropped_advances(doc, &ops, &res, &drop);
    let split_at = split.then_some(start);
    let left_behind = |i: usize, keep: bool| {
        let mut out = crate::text::dropped_side_effects(&ops, i, keep, split_at);
        out.extend(advances.remove(&i));
        out
    };
    let data = splice_with_marker(&pieces, &ops, marker, at, block_ops, &drop, left_behind);
    let contents = rewritten_contents(doc, &streams, data)?;
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), contents);
        d.set(b"Resources".to_vec(), Object::Dict(res));
    })?;
    crate::draw_on_top(doc, &p, o.ctm, &on_top)?;
    Ok(LineEdit { substituted })
}

#[cfg(test)]
mod tests {
    use super::{Metrics, draft_sources, line_nominal_width, reflow_sources, styled_run_end};

    /// A line with a word drawn in several fonts is not measured in its first font, also when it
    /// starts with that word (#2509).
    #[test]
    fn a_line_with_a_run_without_a_font_has_no_nominal_width() {
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
        let doc = crate::tests::build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
            &crate::tests::stream("", "BT /F1 12 Tf 40 500 Td (ab) Tj ( ba) Tj ET"),
            font,
        ]);
        let mut line = crate::text_lines(&doc, 0).unwrap().remove(0);
        let font = doc.get(pdfcraft_cos::ObjRef::new(5, 0));
        let metrics = std::collections::BTreeMap::from([(line.font.clone(), Metrics::from_dict(&doc, font.as_dict().unwrap()))]);
        let width = |line: &_| line_nominal_width(0, line, &[], &metrics, &|_, _| 0.25);
        assert!(width(&line).is_some_and(|width| width > 0.0));
        for i in 0..2 {
            let named = std::mem::take(&mut line.runs[i].3);
            assert_eq!(width(&line), None, "run {i}");
            line.runs[i].3 = named;
        }
    }

    /// A paragraph whose `spans` are given; every other field as in a plain Helvetica block.
    fn block(editor_text: &str, reflow_text: &str, spans: Vec<(std::ops::Range<usize>, usize)>, rows: usize) -> crate::text::TextBlock {
        crate::text::TextBlock {
            text: reflow_text.replace('\n', " "),
            rect: [0.0; 4],
            base_font: "Helvetica".into(),
            size: 12.0,
            bold: false,
            italic: false,
            color: [0.0; 3],
            rotation: 0.0,
            lines: (0..spans.len()).collect(),
            rows: (0..rows).map(|r| vec![r]).collect(),
            editor_text: editor_text.into(),
            reflow_text: reflow_text.into(),
            spans,
            invisible: false,
            clips: false,
        }
    }

    #[test]
    fn a_joined_soft_wrap_keeps_the_source_run_before_it() {
        let block = crate::text::TextBlock {
            text: "aa bb cc".into(),
            rect: [0.0; 4],
            base_font: "Helvetica".into(),
            size: 12.0,
            bold: false,
            italic: false,
            color: [0.0; 3],
            rotation: 0.0,
            lines: vec![0, 1, 2],
            rows: vec![vec![0], vec![1], vec![2]],
            editor_text: "aa\nbb\ncc".into(),
            reflow_text: "aa bb cc".into(),
            spans: vec![(0..2, 0), (3..5, 1), (6..8, 2)],
            invisible: false,
            clips: false,
        };
        let sources = reflow_sources(&block, &block.reflow_text, &[]).expect("soft wraps reflow without a diff");
        assert_eq!(sources, vec![(0..3, 0), (3..6, 1), (6..8, 2)]);
    }

    /// A hyphen deleted by a soft wrap is skipped, so a surviving hyphen from the next row keeps
    /// that row's run instead of matching the deleted one.
    #[test]
    fn a_hyphen_kept_after_a_wrapped_hyphen_keeps_its_own_run() {
        let wrapped = block("a-\n-b", "a-b", vec![(0..2, 0), (3..5, 1)], 2);
        let sources = reflow_sources(&wrapped, &wrapped.reflow_text, &[1]).expect("a wrapped hyphen reflows");
        assert_eq!(sources, vec![(0..1, 0), (1..3, 1)]);
        let typed = block("a-\nb", "a-\nb", vec![(0..2, 0), (3..4, 1)], 2);
        let sources = reflow_sources(&typed, &typed.reflow_text, &[]).expect("a typed break with a hyphen reflows");
        assert_eq!(sources, vec![(0..3, 0), (3..4, 1)]);
    }

    /// A long paragraph with a typed break widens without a diff: every word keeps its own run,
    /// past the changed-word limit of `edited_spans`.
    #[test]
    fn a_long_paragraph_with_a_typed_break_keeps_every_run_when_reflowed() {
        let words: Vec<String> = (0..40).map(|i| format!("w{i:02}")).collect();
        let editor = words.join("\n");
        // Row 10 was ended by a typed break; every other row is a soft wrap.
        let reflow: String = words
            .iter()
            .enumerate()
            .map(|(i, w)| match i {
                0 => w.clone(),
                11 => format!("\n{w}"),
                _ => format!(" {w}"),
            })
            .collect();
        let spans = words.iter().enumerate().map(|(i, _)| (i * 4..i * 4 + 3, i)).collect();
        let block = block(&editor, &reflow, spans, 40);
        let style = crate::text::BlockStyle { width: Some(500.0), ..Default::default() };
        let sources = draft_sources(&block, &[], &block.reflow_text, &style).unwrap();
        for (i, w) in words.iter().enumerate() {
            let at = block.reflow_text.find(w.as_str()).unwrap();
            let run = sources.iter().find(|(r, _)| r.contains(&at)).map(|(_, s)| *s);
            assert_eq!(run, Some(i), "{w} lost its run: {sources:?}");
        }
    }

    /// A wrap rejoined with two spaces, and a space put between two runs of a row, map without a diff,
    /// even before a row that starts with its own space.
    #[test]
    fn a_wide_wrap_gap_and_a_space_between_runs_keep_their_runs() {
        let wide = block("aa\nbb", "aa  bb", vec![(0..2, 0), (3..5, 1)], 2);
        assert_eq!(reflow_sources(&wide, &wide.reflow_text, &[]).expect("a two-space wrap reflows"), vec![(0..4, 0), (4..6, 1)]);
        let between = block("aa bb", "aa bb", vec![(0..2, 0), (3..5, 1)], 1);
        assert_eq!(reflow_sources(&between, &between.reflow_text, &[]).expect("an inter-run space reflows"), vec![(0..3, 0), (3..5, 1)]);
        // Two gap spaces, then the next row's own leading space (its run covers that space).
        let leading = block("aa\n bb", "aa   bb", vec![(0..2, 0), (3..6, 1)], 2);
        assert_eq!(
            reflow_sources(&leading, &leading.reflow_text, &[]).expect("a wide wrap before a leading space reflows"),
            vec![(0..4, 0), (4..7, 1)]
        );
        // A row ending in a space needs no wrap separator: the second row's leading space stays
        // in its own run.
        let trailing = block("aa \n bb", "aa  bb", vec![(0..3, 0), (4..7, 1)], 2);
        assert_eq!(reflow_sources(&trailing, &trailing.reflow_text, &[]).expect("a wrap after a trailing space reflows"), vec![(0..3, 0), (3..6, 1)]);
    }

    #[test]
    fn styled_runs_stop_at_style_or_font_changes() {
        let items = vec![('a', 0, "F1".into()), (' ', 0, "F1".into()), ('b', 1, "F1".into()), ('c', 1, "F2".into())];
        assert_eq!(styled_run_end(&items, 0), 2);
        assert_eq!(styled_run_end(&items, 1), 2);
        assert_eq!(styled_run_end(&items, 2), 3);
        assert_eq!(styled_run_end(&items, 3), 4);
        assert_eq!(styled_run_end(&items, 4), 4);
        assert_eq!(styled_run_end(&[], 0), 0);
    }
}
