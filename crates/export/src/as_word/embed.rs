//! The PDF's own fonts, embedded in the Word document (ECMA-376 Part 1 §17.8.1): a font Word
//! lacks is set in the PDF's program for it rather than in a substitute whose widths differ, so
//! the text wraps where the PDF's does.
//!
//! Each font is embedded only when its licence permits editable embedding and its program is a
//! TrueType font that maps the text written in it ([`pdfcraft_fonts::word::word_face`]); every
//! other font Word lacks is set in a substitute as before, and the export says why
//! ([`FontNote`]). A font the PDF splits across several programs under one name, none of which
//! draws all its text, is embedded as their merge ([`pdfcraft_fonts::word::merged_word_face`]),
//! when they are one face. An embedded font is named for its face (`ABCDEF+Mukta-Light` → `Mukta
//! Light`), filling the font table slot its own style bits give it, and its runs ask for that
//! slot. The font table names it with `w:embedRegular` (or `w:embedBold`…) and the part's
//! obfuscation key (§17.8.3.3), and the settings say the document embeds TrueType fonts and only
//! the characters it uses (`w:embedTrueTypeFonts`, `w:saveSubsetFonts`, §17.15.1.41, §17.15.1.75).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use craft_wordmodel::font_kind::GenericFamily;
use craft_wordmodel::symbol_fonts::is_symbol_font;
use craft_wordmodel::walk::{each_para, each_para_mut};
use craft_wordmodel::{CharProps, Document, Paragraph};
use pdfcraft_fonts::word::{Refusal, merged_word_face, word_face};

use super::Page;
use crate::clip::without_subset_tag;

/// Most fonts one document embeds.
const MAX_FACES: usize = 64;
/// Most bytes of fonts one document embeds.
const MAX_FACE_BYTES: usize = 64 << 20;
/// Most fonts the font table names (as craft-docx's own table: hostile input may set a font
/// per run).
const MAX_TABLE_FONTS: usize = 1000;
/// Longest font name the table keeps, bytes (as craft-docx's own table).
const MAX_NAME: usize = 256;

/// craft-docx's bookkeeping in `Document::passthrough`: the parts a font table relates
/// (`P\tpart\tcontent type` and `R\tpart\tid\ttype\ttarget\tI` lines), and the settings a written
/// `word/settings.xml` is merged into. The font table itself is kept under its part name.
const MANIFEST: &str = "wordcraft:embedded.parts";
const SETTINGS: &str = "wordcraft:settings.orig";
const FONT_TABLE: &str = "word/fontTable.xml";

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const M: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const FONT_TABLE_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml";
const OBFUSCATED_TYPE: &str = "application/vnd.openxmlformats-officedocument.obfuscatedFont";
const FONT_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/font";

/// A font program a PDF embeds, by the `/BaseFont` its text names it with.
#[derive(Clone, Debug, PartialEq)]
pub struct FontProgram {
    /// `/BaseFont`, subset tag and all (`ABCDEF+Mukta-Light`), as [`crate::Block::font`] has it.
    pub base_font: String,
    /// The program, with the Unicode `cmap` the PDF's maps give it
    /// ([`pdfcraft_fonts::pdf::embedded_sfnt`]).
    pub program: Vec<u8>,
}

/// What a PDF font's descriptor says of its face (ISO 32000-1 §9.8): its `/Flags` and the
/// PANOSE classification its `/Style` gives (§9.8.3.2), by the `/BaseFont` its text names it with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontDescriptor {
    /// `/BaseFont`, subset tag and all, as [`crate::Block::font`] has it.
    pub base_font: String,
    /// `/Flags` (§9.8.2, Table 123).
    pub flags: Option<u32>,
    /// The 10-byte PANOSE number: the last ten bytes of `/Style`'s 12-byte `/Panose` string,
    /// whose first two are the font's sFamilyClass.
    pub panose: Option<[u8; 10]>,
}

/// `/Flags` bits (ISO 32000-1 §9.8.2, Table 123, bit 1 the lowest): FixedPitch, Serif, Script
/// and Nonsymbolic.
const FIXED_PITCH: u32 = 1;
const SERIF: u32 = 1 << 1;
const SCRIPT: u32 = 1 << 3;
const NONSYMBOLIC: u32 = 1 << 5;

impl FontDescriptor {
    /// The generic family the flags give the face: fixed pitch is modern, serifs roman, and a
    /// face set in the standard Latin character set (Nonsymbolic) without serifs swiss. A
    /// symbolic face's flags say nothing of its letters (pdfTeX writes 4, Symbolic alone, for
    /// every face, serif or not): `None`.
    fn generic(&self) -> Option<GenericFamily> {
        let flags = self.flags?;
        if flags & FIXED_PITCH != 0 {
            Some(GenericFamily::Modern)
        } else if flags & SERIF != 0 {
            Some(GenericFamily::Roman)
        } else if flags & NONSYMBOLIC != 0 {
            Some(GenericFamily::Swiss)
        } else {
            None
        }
    }

    /// The face's font table entry before its embedded programs, in the order CT_Font takes
    /// them (ECMA-376 Part 1 §17.8.3): its PANOSE number (`w:panose1`), its generic family
    /// (`w:family`, §17.18.30; a script face's is `script`) and its pitch (`w:pitch`). `None`
    /// when the flags don't tell the family.
    fn table_entry(&self) -> Option<String> {
        let flags = self.flags?;
        let family = if flags & SCRIPT != 0 { "script" } else { self.generic()?.name() };
        let pitch = if flags & FIXED_PITCH != 0 { "fixed" } else { "variable" };
        let panose = self.panose.map_or_else(String::new, |p| {
            let hex: String = p.iter().map(|b| format!("{b:02X}")).collect();
            format!(r#"<w:panose1 w:val="{hex}"/>"#)
        });
        Some(format!(r#"{panose}<w:family w:val="{family}"/><w:pitch w:val="{pitch}"/>"#))
    }
}

/// What a font table says of a face besides its name: its generic family, `None` for a symbol
/// font, whose family says nothing of its letters; and whether its pitch is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TableFace {
    family: Option<GenericFamily>,
    fixed: bool,
}

impl TableFace {
    /// The face the font named `name` has by its name, as craft-docx's own font table gives it:
    /// a symbol font's family is none, a font the settings list as roman (`roman`) is roman, any
    /// other the family its name tells; fixed pitch when that family is.
    fn named(name: &str, roman: bool) -> TableFace {
        if is_symbol_font(name) {
            return TableFace { family: None, fixed: false };
        }
        let family = if roman { GenericFamily::Roman } else { GenericFamily::of(name) };
        TableFace { family: Some(family), fixed: family.fixed_pitch() }
    }

    /// The face `descriptor`'s flags give: their generic family ([`FontDescriptor::generic`]) and
    /// pitch. `None` when they don't tell the family.
    fn described(descriptor: &FontDescriptor) -> Option<TableFace> {
        let family = descriptor.generic()?;
        Some(TableFace { family: Some(family), fixed: descriptor.flags.is_some_and(|f| f & FIXED_PITCH != 0) })
    }

    /// The face's RTF font table controls after the font number (RTF 1.9.1, Font Table,
    /// `<fontinfo>`): its family (`\froman`, `\fswiss` or `\fmodern`; `\fnil`, unknown, for
    /// none), the character set `charset`, and its pitch (`\fprq1` fixed, `\fprq2` variable).
    fn rtf(self, charset: &str) -> String {
        let family = match self.family {
            None => r"\fnil",
            Some(GenericFamily::Roman) => r"\froman",
            Some(GenericFamily::Swiss) => r"\fswiss",
            Some(GenericFamily::Modern) => r"\fmodern",
        };
        let pitch = if self.fixed { 1 } else { 2 };
        format!(r"{family}{charset}\fprq{pitch}")
    }
}

/// What the Word export did with a font Word lacks: embedded it, or set it in a substitute and
/// why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontNote {
    /// `/BaseFont`.
    pub font: String,
    /// The name the document gives the embedded font; `None` when it is not embedded.
    pub embedded: Option<String>,
    /// Why it is not embedded; empty when it is.
    pub reason: String,
}

/// A font the document embeds.
struct Face {
    family: String,
    bold: bool,
    italic: bool,
    /// The face (`/BaseFont` without its subset tag) and whether the PDF's program is a subset.
    source: String,
    subset: bool,
    bytes: Vec<u8>,
}

/// The fonts a document embeds, and the PDF fonts set in each.
#[derive(Default)]
pub(crate) struct Plan {
    faces: Vec<Face>,
    /// `/BaseFont` → index into `faces`.
    fonts: HashMap<String, usize>,
    /// `/BaseFont` → the family Word has that the text set in it is written in, for each font Word
    /// lacks that the document doesn't embed ([`substitute`]).
    substitutes: HashMap<String, &'static str>,
    /// Each embedded family's font table entry before its programs, from its descriptor
    /// ([`FontDescriptor::table_entry`]).
    entries: HashMap<String, String>,
    /// The face of each family the text is written in, as the descriptor of a PDF font written in
    /// it gives it ([`TableFace::described`]): a substitute's is the generic family it was chosen
    /// for.
    described: HashMap<String, TableFace>,
    pub notes: Vec<FontNote>,
}

/// How many times [`family`] names a name again before it gives up. A step takes off what a
/// name says besides its family (a style, a producer's suffix) and spaces its words, and a family
/// Word sets in another face names that face, so a name settles in two or three steps; one that
/// still changes at the fourth names no font Word would ask for.
const MAX_NAME_STEPS: usize = 4;

/// The family Word has that text set in the PDF font `base_font` is written in when Word lacks
/// the font and the document doesn't embed it: the family with the standard widths of its generic
/// family ([`super::fit::standard_family`]), the face [`super::fit`] measures the text in. A
/// reader without the font draws a substitute of its own choosing, which need not be the one the
/// export measured with (WordCraft draws a roman face it lacks in Cambria, 5% wider than Times
/// New Roman, and ignores the font table's `w:altName`, ECMA-376 Part 1 §17.8.3): written in
/// the substitute, the text is drawn in the widths its lines were fitted to. The generic family
/// is the one the font's `descriptor` gives ([`FontDescriptor::generic`]), else the one its name
/// tells. `None` for a font Word has, or one whose family can't be told.
fn substitute(base_font: &str, descriptor: Option<&FontDescriptor>) -> Option<&'static str> {
    let word = super::word_font(base_font)?;
    if super::fit::word_ships(&word) {
        return None;
    }
    let generic = descriptor.and_then(FontDescriptor::generic).unwrap_or_else(|| GenericFamily::of(&word));
    Some(super::fit::standard_family(generic))
}

/// The name an embedded font gets in the document for the face `base_font`: the face's name
/// without its subset tag and without a style its slot says, as the export names fonts (`with_font`):
/// one that names itself again, so that the text set in it asks for it. `None` when there is no
/// such name.
fn family(base_font: &str) -> Option<String> {
    let face = without_subset_tag(base_font);
    let face = face.split_once(',').map_or(face, |(f, _)| f);
    let face = match face.rsplit_once('-') {
        Some((family, style)) if crate::clip::slot_style(style) => family,
        _ => face,
    };
    let mut name = face.replace('-', " ");
    for _ in 0..MAX_NAME_STEPS {
        let next = super::word_font(&name)?;
        if next == name {
            return Some(name);
        }
        name = next;
    }
    None
}

/// How many of the distinct characters of `text` the font `bytes` has no glyph for.
fn missing(bytes: &[u8], text: &str) -> usize {
    let distinct: BTreeSet<char> = text.chars().collect();
    distinct.into_iter().filter(|c| !pdfcraft_fonts::embedding::covers(bytes, &c.to_string())).count()
}

/// The characters a font's text needs: every one but white space and controls.
fn needed(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect()
}

impl Plan {
    /// The fonts to embed for `pages`, from the PDF's `programs`: each font their text is set in
    /// that Word lacks, when it may and can be embedded.
    pub(crate) fn new(pages: &[Page], programs: &[FontProgram], descriptors: &[FontDescriptor]) -> Plan {
        let mut plan = Plan::default();
        let mut texts: BTreeMap<&str, String> = BTreeMap::new();
        for b in pages.iter().flat_map(|p| &p.blocks) {
            if !b.font.is_empty() {
                texts.entry(b.font.as_str()).or_default().push_str(&needed(&b.text));
            }
        }
        plan.embed(&texts, programs);
        let descriptor = |base: &str| descriptors.iter().find(|d| d.base_font == base);
        for base in texts.keys() {
            let written = match plan.fonts.get(*base).and_then(|&k| plan.faces.get(k)) {
                Some(face) => {
                    if let Some(entry) = descriptor(base).and_then(FontDescriptor::table_entry) {
                        plan.entries.entry(face.family.clone()).or_insert(entry);
                    }
                    Some(face.family.clone())
                }
                None => match substitute(base, descriptor(base)) {
                    Some(family) => {
                        plan.substitutes.insert(base.to_string(), family);
                        Some(family.to_string())
                    }
                    None => super::word_font(base),
                },
            };
            if let Some((written, face)) = written.zip(descriptor(base).and_then(TableFace::described)) {
                plan.described.entry(written).or_insert(face);
            }
        }
        plan
    }

    /// Embeds the fonts Word lacks that the text `texts` (by `/BaseFont`) is set in, from the PDF's
    /// `programs`, where each may and can be embedded, with a note on each saying why or why not.
    fn embed(&mut self, texts: &BTreeMap<&str, String>, programs: &[FontProgram]) {
        // Without programs each font Word lacks still gets its note: it is set in a substitute.
        let plan = self;
        let mut bytes = 0usize;
        for (&base, text) in texts {
            // A font Word has, or one it sets in its metric twin, is not embedded.
            let Some(word) = super::word_font(base) else { continue };
            if super::fit::word_ships(&word) {
                continue;
            }
            let skip = |notes: &mut Vec<FontNote>, reason: String| notes.push(FontNote { font: base.to_string(), embedded: None, reason });
            let candidates: Vec<&FontProgram> = programs.iter().filter(|p| p.base_font == base).collect();
            if candidates.is_empty() {
                skip(
                    &mut plan.notes,
                    "the PDF holds no TrueType program for it: none at all, or Type 1 or CFF outlines, which Word doesn't embed".into(),
                );
                continue;
            }
            let Some(family) = family(base).filter(|f| !super::fit::word_ships(f)) else {
                skip(&mut plan.notes, "its name can't be a Word font name".into());
                continue;
            };
            let source = without_subset_tag(base);
            let subset = source.len() != base.len();
            // Of the programs the PDF has under the name, the first that has every glyph its text
            // needs; else all of them merged, when each draws part of it (one font a producer split
            // across a simple and a composite font); else the reason of the one that came nearest.
            let mut refusal = None;
            let mut least_missing: Option<usize> = None;
            let mut chosen = None;
            for program in &candidates {
                match word_face(&program.program, &family, subset) {
                    Ok(face) if pdfcraft_fonts::embedding::covers(&face.bytes, text) => {
                        chosen = Some(face);
                        break;
                    }
                    Ok(face) => {
                        let missing = missing(&face.bytes, text);
                        least_missing = Some(least_missing.map_or(missing, |m| m.min(missing)));
                    }
                    Err(r) => refusal = refusal.or(Some(r)),
                }
            }
            let mut unmerged = None;
            if chosen.is_none() && candidates.len() > 1 {
                let parts: Vec<&[u8]> = candidates.iter().map(|p| p.program.as_slice()).collect();
                match merged_word_face(&parts, &family, subset) {
                    Ok(face) if pdfcraft_fonts::embedding::covers(&face.bytes, text) => chosen = Some(face),
                    Ok(face) => {
                        let missing = missing(&face.bytes, text);
                        least_missing = Some(least_missing.map_or(missing, |m| m.min(missing)));
                    }
                    Err(r @ Refusal::Unmergeable(_)) => unmerged = Some(r),
                    Err(_) => {}
                }
            }
            let face = match (chosen, least_missing, refusal) {
                (Some(face), _, _) => face,
                (None, Some(n), _) => {
                    let why = unmerged.map(|r| format!(", and {r}")).unwrap_or_default();
                    skip(&mut plan.notes, format!("its program lacks glyphs for {n} of the characters of its text{why}"));
                    continue;
                }
                (None, None, Some(r)) => {
                    skip(&mut plan.notes, r.to_string());
                    continue;
                }
                (None, None, None) => continue,
            };
            // Another subset of the face already embedded under the name serves when it has the
            // glyphs; another face under the name can't share it.
            if let Some(k) = plan.faces.iter().position(|f| f.family == family && f.bold == face.bold && f.italic == face.italic) {
                let same = plan.faces.get(k).is_some_and(|f| f.source == source && pdfcraft_fonts::embedding::covers(&f.bytes, text));
                if same {
                    plan.fonts.insert(base.to_string(), k);
                    plan.notes.push(FontNote { font: base.to_string(), embedded: Some(family), reason: String::new() });
                } else {
                    skip(&mut plan.notes, format!("another program is embedded as {family}"));
                }
                continue;
            }
            if plan.faces.len() >= MAX_FACES || bytes.saturating_add(face.bytes.len()) > MAX_FACE_BYTES {
                skip(&mut plan.notes, "the document embeds as many fonts as it may".into());
                continue;
            }
            bytes = bytes.saturating_add(face.bytes.len());
            plan.fonts.insert(base.to_string(), plan.faces.len());
            plan.notes.push(FontNote { font: base.to_string(), embedded: Some(family.clone()), reason: String::new() });
            plan.faces.push(Face { family, bold: face.bold, italic: face.italic, source: source.to_string(), subset, bytes: face.bytes });
        }
    }

    /// The face the font table gives the family `name` the text is written in: the one the
    /// descriptor of a PDF font written in it gives ([`TableFace::described`]), else the one its
    /// name tells ([`TableFace::named`]; `roman`, the settings list it as roman).
    fn table_face(&self, name: &str, roman: bool) -> TableFace {
        self.described.get(name).copied().unwrap_or_else(|| TableFace::named(name, roman))
    }

    /// `rtf`, written by craft-rtf from `doc`, with its font table (`\fonttbl`) giving each font
    /// `doc` names its face ([`Self::table_face`]): craft-rtf writes every font `\fswiss` or
    /// `\fmodern` by its name, with no pitch. The RTF embeds no fonts, so the text set in a font
    /// Word lacks is written in its substitute ([`Self::rename`]), and the table gives the
    /// substitute's family and pitch. The default font (`\deff`) is the entry of the body's font,
    /// `doc`'s default, which the body text, naming none, is set in. The table is left as it is
    /// when it isn't as craft-rtf writes it.
    pub(crate) fn rtf_font_table(&self, doc: &Document, rtf: String) -> String {
        let roman = |name: &str| doc.settings.roman_fonts.iter().any(|r| r.eq_ignore_ascii_case(name));
        let body = doc.styles.default_chr.font.as_deref().unwrap_or(craft_wordmodel::styles::BODY_FONT);
        let mut names = used_fonts(doc);
        names.insert(body);
        let faces: HashMap<String, TableFace> = names.into_iter().map(|n| (craft_rtf::esc_font(n), self.table_face(n, roman(n)))).collect();
        rewrite_rtf_fonts(&rtf, &faces, &craft_rtf::esc_font(body)).unwrap_or(rtf)
    }

    /// The names of the embedded fonts.
    pub(crate) fn families(&self) -> Vec<String> {
        let mut out: Vec<String> = self.faces.iter().map(|f| f.family.clone()).collect();
        out.dedup();
        out
    }

    /// `pages` with the text set in an embedded font naming it by its name in the document, and
    /// the text set in a font Word lacks naming its substitute; `None` when no text is either.
    pub(crate) fn rename(&self, pages: &[Page]) -> Option<Vec<Page>> {
        if self.fonts.is_empty() && self.substitutes.is_empty() {
            return None;
        }
        let mut pages = pages.to_vec();
        for b in pages.iter_mut().flat_map(|p| p.blocks.iter_mut()) {
            if let Some(face) = self.fonts.get(&b.font).and_then(|&k| self.faces.get(k)) {
                // Once named by its family, the run is set in the face whose slot its style asks
                // for ([`Self::restyle`]): when that is another face's than the one embedded for
                // its text, it asks for its own face's style, as that face's program is the one
                // that has its glyphs.
                if self.slot(&face.family, b.bold, b.italic) != Some((face.bold, face.italic)) {
                    (b.bold, b.italic) = (face.bold, face.italic);
                }
                b.font.clone_from(&face.family);
            } else if let Some(family) = self.substitutes.get(&b.font) {
                b.font = (*family).to_string();
            }
        }
        Some(pages)
    }

    /// The slot of family `name` that a run asking for `bold` and `italic` is set in: the one it
    /// asks for when embedded, else the one of the same slant, else the first.
    fn slot(&self, name: &str, bold: bool, italic: bool) -> Option<(bool, bool)> {
        let slots: Vec<(bool, bool)> = self.faces.iter().filter(|f| f.family == name).map(|f| (f.bold, f.italic)).collect();
        slots.iter().find(|s| **s == (bold, italic)).or_else(|| slots.iter().find(|s| s.1 == italic)).or_else(|| slots.first()).copied()
    }

    /// A run in an embedded font asks for the style of a face embedded for it: Word would draw
    /// any other style by slanting or thickening that face (`Mukta-SemiBold` reads as bold, yet
    /// its program is the regular slot of `Mukta SemiBold`).
    fn restyle(&self, props: &mut CharProps) {
        let Some(name) = props.font.as_deref() else { return };
        let (bold, italic) = (props.bold == Some(true), props.italic == Some(true));
        let Some((b, i)) = self.slot(name, bold, italic) else { return };
        if b != bold {
            props.bold = Some(b);
        }
        if i != italic {
            props.italic = Some(i);
        }
    }

    /// Embeds the fonts in `doc`: its runs restyled ([`Self::restyle`]), its font table naming
    /// the fonts with their parts, and its settings saying it embeds them.
    pub(crate) fn apply(&self, doc: &mut Document) {
        if self.faces.is_empty() {
            return;
        }
        let restyle = &mut |p: &mut Paragraph| {
            self.restyle(&mut p.mark);
            p.runs.iter_mut().for_each(|r| self.restyle(&mut r.props));
        };
        for b in doc.body.iter_mut() {
            each_para_mut(Arc::make_mut(b), 0, restyle);
        }
        for part in doc.parts.values_mut() {
            for b in part.blocks.iter_mut() {
                each_para_mut(Arc::make_mut(b), 0, restyle);
            }
        }
        let mut manifest = format!("P\t{FONT_TABLE}\t{FONT_TABLE_TYPE}\n");
        let mut rels = String::new();
        let mut embeds: HashMap<&str, Vec<(String, String, bool)>> = HashMap::new();
        for (k, face) in self.faces.iter().enumerate() {
            let part = format!("word/fonts/font{}.odttf", k + 1);
            let id = format!("rId{}", k + 1);
            let key = key(&face.bytes, k);
            manifest.push_str(&format!("P\t{part}\t{OBFUSCATED_TYPE}\n"));
            rels.push_str(&format!("R\t{FONT_TABLE}\t{id}\t{FONT_REL}\t{part}\tI\n"));
            doc.passthrough.insert(part, Arc::new(obfuscate(&face.bytes, &key)));
            let slot = match (face.bold, face.italic) {
                (false, false) => "w:embedRegular",
                (true, false) => "w:embedBold",
                (false, true) => "w:embedItalic",
                (true, true) => "w:embedBoldItalic",
            };
            let subsetted = if face.subset { r#" w:subsetted="1""# } else { "" };
            let element = format!(r#"<{slot} r:id="{id}" w:fontKey="{}"{subsetted}/>"#, guid(&key));
            embeds.entry(face.family.as_str()).or_default().push((slot.to_string(), element, face.bold));
        }
        manifest.push_str(&rels);
        doc.passthrough.insert(FONT_TABLE.into(), Arc::new(font_table(doc, &embeds, &self.entries).into_bytes()));
        doc.passthrough.insert(MANIFEST.into(), Arc::new(manifest.into_bytes()));
        let settings = format!(r#"<w:settings xmlns:w="{W}" xmlns:r="{R}" xmlns:m="{M}"><w:embedTrueTypeFonts/><w:saveSubsetFonts/></w:settings>"#);
        doc.passthrough.insert(SETTINGS.into(), Arc::new(settings.into_bytes()));
    }
}

/// The opening of an RTF font table, and the character set craft-rtf writes every entry in.
const FONTTBL: &str = r"{\fonttbl";
const CHARSET: &str = r"\fcharset0";

/// `rtf` with each entry of its font table as craft-rtf writes it (`{\fN\fswiss\fcharset0
/// Name;}`, the name escaped by [`craft_rtf::esc_font`], so the first `;` ends it) given the
/// face `faces` holds for its escaped name ([`TableFace::rtf`]); an entry of another name is
/// kept. The header's default font (`\deffN`, RTF 1.9.1: the font number a run that names none
/// takes) is the entry named `body`, when there is one. `None` when the table isn't as craft-rtf
/// writes it.
fn rewrite_rtf_fonts(rtf: &str, faces: &HashMap<String, TableFace>, body: &str) -> Option<String> {
    let at = rtf.find(FONTTBL)?;
    let start = at.checked_add(FONTTBL.len())?;
    let mut out = String::with_capacity(rtf.len().saturating_add(faces.len().saturating_mul(8)));
    let mut rest = rtf.get(start..)?;
    let mut deff = None;
    while let Some(entry) = rest.strip_prefix(r"{\f") {
        let digits = entry.find(|c: char| !c.is_ascii_digit())?;
        let (number, after) = entry.split_at(digits);
        let after = after.strip_prefix(r"\fswiss").or_else(|| after.strip_prefix(r"\fmodern"))?;
        let after = after.strip_prefix(CHARSET)?.strip_prefix(' ')?;
        let end = after.find(';')?;
        let name = after.get(..end)?;
        let next = after.get(end..)?.strip_prefix(";}")?;
        if name == body && deff.is_none() {
            deff = Some(number);
        }
        match faces.get(name) {
            Some(face) => out.push_str(&format!(r"{{\f{number}{} {name};}}", face.rtf(CHARSET))),
            None => out.push_str(rest.get(..rest.len().checked_sub(next.len())?)?),
        }
        rest = next;
    }
    if !rest.starts_with('}') {
        return None;
    }
    let mut head = rtf.get(..at)?.to_string();
    if let Some(number) = deff {
        head = with_deff(&head, number);
    }
    head.push_str(FONTTBL);
    out.insert_str(0, &head);
    out.push_str(rest);
    Some(out)
}

/// The RTF header `head` (everything before the font table) with its default font `\deffN` set to
/// `number`: the one it has replaced, else added at its end (RTF 1.9.1 puts `\deff` after the
/// character set, before the font table).
fn with_deff(head: &str, number: &str) -> String {
    const DEFF: &str = r"\deff";
    let found = head.match_indices(DEFF).find_map(|(i, _)| {
        let from = i.checked_add(DEFF.len())?;
        let digits = head.get(from..)?.find(|c: char| !c.is_ascii_digit()).unwrap_or(head.len().saturating_sub(from));
        (digits > 0).then(|| (from, from.saturating_add(digits)))
    });
    match found {
        Some((from, to)) => format!("{}{number}{}", head.get(..from).unwrap_or(head), head.get(to..).unwrap_or_default()),
        None => {
            let trimmed = head.trim_end();
            format!("{trimmed}{DEFF}{number}{}", head.get(trimmed.len()..).unwrap_or_default())
        }
    }
}

/// XML text with `&`, `<`, `>` and `"` escaped.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The fonts `doc` names, sorted, as craft-docx's own font table takes them: the document
/// defaults', its styles' and list levels', and every run's and paragraph mark's in every story.
fn used_fonts(doc: &Document) -> BTreeSet<&str> {
    fn take<'a>(c: &'a CharProps, out: &mut BTreeSet<&'a str>) {
        for f in [&c.font, &c.font_ea, &c.font_cs, &c.sym_font].into_iter().flatten() {
            let f = f.trim();
            if out.len() < MAX_TABLE_FONTS && !f.is_empty() && f.len() <= MAX_NAME {
                out.insert(f);
            }
        }
    }
    let mut out = BTreeSet::new();
    take(&doc.styles.default_chr, &mut out);
    for s in &doc.styles.styles {
        take(&s.chr, &mut out);
    }
    for l in doc.numbering.abstracts.iter().flat_map(|a| &a.levels) {
        take(&l.chr, &mut out);
    }
    for (_, l) in doc.numbering.nums.iter().flat_map(|n| &n.level_overrides) {
        take(&l.chr, &mut out);
    }
    let stories = std::iter::once(&doc.body).chain(doc.parts.values().map(|p| &p.blocks));
    for b in stories.flat_map(|blocks| blocks.iter()) {
        each_para(b, 0, &mut |p: &Paragraph| {
            take(&p.mark, &mut out);
            p.runs.iter().for_each(|r| take(&r.props, &mut out));
        });
    }
    out
}

/// `word/fontTable.xml` (§17.8.3): each font `doc` names with its generic family and pitch, as
/// craft-docx writes it for a document without a table of its own, or as its descriptor gives
/// them (`entries`, by name), and the embedded ones with their parts, `embeds` (slot, element,
/// bold) by name, in the order of CT_Font's slots.
fn font_table(doc: &Document, embeds: &HashMap<&str, Vec<(String, String, bool)>>, entries: &HashMap<String, String>) -> String {
    let mut out = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:fonts xmlns:w="{W}" xmlns:r="{R}">"#);
    let mut names = used_fonts(doc);
    names.extend(embeds.keys().copied());
    for name in names {
        out.push_str(&format!(r#"<w:font w:name="{}">"#, esc(name)));
        if is_symbol_font(name) {
            out.push_str(r#"<w:charset w:val="02"/><w:family w:val="auto"/><w:pitch w:val="variable"/>"#);
        } else if let Some(entry) = entries.get(name) {
            out.push_str(entry);
        } else {
            let face = TableFace::named(name, doc.settings.roman_fonts.iter().any(|r| r.eq_ignore_ascii_case(name)));
            let family = face.family.map_or("auto", GenericFamily::name);
            let pitch = if face.fixed { "fixed" } else { "variable" };
            out.push_str(&format!(r#"<w:family w:val="{family}"/><w:pitch w:val="{pitch}"/>"#));
        }
        if let Some(list) = embeds.get(name) {
            for slot in ["w:embedRegular", "w:embedBold", "w:embedItalic", "w:embedBoldItalic"] {
                list.iter().filter(|(s, _, _)| s == slot).for_each(|(_, element, _)| out.push_str(element));
            }
        }
        out.push_str("</w:font>");
    }
    out.push_str("</w:fonts>");
    out
}

/// A 128-bit key for the `k`th font `bytes`: a hash of them, so the same document is written the
/// same way each time (FNV-1a, 64 bits each half, with different offsets).
fn key(bytes: &[u8], k: usize) -> [u8; 16] {
    let fnv = |seed: u64| {
        let mut h = seed ^ (k as u64);
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        h
    };
    let (a, b) = (fnv(0xCBF2_9CE4_8422_2325), fnv(0x6C62_272E_07BB_0142));
    let mut out = [0u8; 16];
    for (o, v) in out.iter_mut().zip(a.to_be_bytes().into_iter().chain(b.to_be_bytes())) {
        *o = v;
    }
    out
}

/// The `w:fontKey` GUID whose obfuscation key is `key`: the key is the GUID's 16 bytes, its hex
/// digits read from the last pair to the first (§17.8.3.3).
fn guid(key: &[u8; 16]) -> String {
    let hex: String = key.iter().rev().map(|b| format!("{b:02X}")).collect();
    let part = |r: std::ops::Range<usize>| hex.get(r).unwrap_or_default().to_string();
    format!("{{{}-{}-{}-{}-{}}}", part(0..8), part(8..12), part(12..16), part(16..20), part(20..32))
}

/// `font` obfuscated with `key` (§17.8.1): its first 32 bytes each XORed with the key's byte at
/// its index modulo 16.
fn obfuscate(font: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let mut out = font.to_vec();
    for (i, b) in out.iter_mut().take(32).enumerate() {
        *b ^= key.get(i % 16).copied().unwrap_or(0);
    }
    out
}

#[cfg(test)]
mod tests;
