//! PDF/X (ISO 15930): verify PDF/X-1a:2001, PDF/X-1a:2003, PDF/X-3:2002, PDF/X-3:2003 and
//! PDF/X-4 from the object graph. [`convert_x4`] exports a separate copy and checks it after writing.
//!
//! The ISO text is not public. The rules come from the CGATS *Application Notes for PDF/X
//! Standards* (version 4, September 2006), the free companion to ISO 15930-1, -3, -4 and -6, and
//! from ISO 32000 for the keys themselves; the PDF/X-4 metadata rules come from public
//! descriptions of ISO 15930-7. Each [`Finding`] names the section of the notes its rule rests on
//! (its [`clause`](Finding::clause)), not an ISO clause number.
//!
//! What [`verify`] checks:
//! - identification: `GTS_PDFXVersion` (and `GTS_PDFXConformance` for PDF/X-1a:2001) in the
//!   document information, or for PDF/X-4 `pdfxid:GTS_PDFXVersion` and the rest of the XMP
//!   metadata; the trailer's document ID; `Trapped` set to `/True` or `/False`;
//! - one `GTS_PDFX` output intent, with an output (printer) ICC profile of a colour space the
//!   level allows, or (PDF/X-1a and -3) a characterization in the ICC registry;
//! - page boxes: a TrimBox or an ArtBox but not both, inside the BleedBox, the CropBox and the
//!   MediaBox, and the BleedBox inside the MediaBox;
//! - annotations outside the BleedBox, and printer marks outside the TrimBox or ArtBox;
//! - every font embedded; no encryption; no LZW (nor JBIG2 before PDF/X-4); no external streams,
//!   reference XObjects, OPI or PostScript XObjects; no JavaScript or additional actions;
//! - transparency (soft masks, opacity below 1, blend modes other than Normal) only in PDF/X-4;
//! - colour: CMYK, gray and spot colour only in PDF/X-1a; in PDF/X-3 and -4, device colour that
//!   matches the output intent (or is mapped by a `Default` space) and device-independent colour
//!   only under an embedded output profile.
//!
//! Device colour that content sets with operators is found by the PDF/A walk
//! ([`uses_device_colour`](super::uses_device_colour)); the colour spaces that images, shadings
//! and resource dictionaries define, with the bases and alternates under them, are read here.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::{Words, xmp};

/// A PDF/X conformance level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    /// ISO 15930-1:2001.
    X1a2001,
    /// ISO 15930-4:2003.
    X1a2003,
    /// ISO 15930-3:2002.
    X3_2002,
    /// ISO 15930-6:2003.
    X3_2003,
    /// ISO 15930-7.
    X4,
}

impl Level {
    pub const ALL: [Level; 5] = [Level::X1a2001, Level::X1a2003, Level::X3_2002, Level::X3_2003, Level::X4];

    pub fn label(self) -> &'static str {
        match self {
            Level::X1a2001 => "PDF/X-1a:2001",
            Level::X1a2003 => "PDF/X-1a:2003",
            Level::X3_2002 => "PDF/X-3:2002",
            Level::X3_2003 => "PDF/X-3:2003",
            Level::X4 => "PDF/X-4",
        }
    }

    /// The part of ISO 15930 that defines the level.
    pub fn standard(self) -> &'static str {
        match self {
            Level::X1a2001 => "ISO 15930-1:2001",
            Level::X1a2003 => "ISO 15930-4:2003",
            Level::X3_2002 => "ISO 15930-3:2002",
            Level::X3_2003 => "ISO 15930-6:2003",
            Level::X4 => "ISO 15930-7",
        }
    }

    /// A level from a short id (`x1a2001`, `x1a` for 2003, `x3`, `x4`) or its label.
    pub fn from_id(id: &str) -> Option<Level> {
        match id.to_ascii_lowercase().replace(['/', '-', ':', ' '], "").trim_start_matches("pdf") {
            "x1a2001" => Some(Level::X1a2001),
            "x1a2003" | "x1a" => Some(Level::X1a2003),
            "x32002" => Some(Level::X3_2002),
            "x32003" | "x3" => Some(Level::X3_2003),
            "x4" => Some(Level::X4),
            _ => None,
        }
    }

    /// The level a `GTS_PDFXVersion` value names.
    pub fn from_version(version: &str) -> Option<Level> {
        Level::ALL.into_iter().find(|l| l.version_key() == version)
    }

    /// What `GTS_PDFXVersion` says for this level (CGATS notes 2.3; PDF/X-1a:2001 is a
    /// conformance level of PDF/X-1:2001).
    fn version_key(self) -> &'static str {
        match self {
            Level::X1a2001 => "PDF/X-1:2001",
            Level::X1a2003 => "PDF/X-1a:2003",
            Level::X3_2002 => "PDF/X-3:2002",
            Level::X3_2003 => "PDF/X-3:2003",
            Level::X4 => "PDF/X-4",
        }
    }

    /// PDF/X-1a carries CMYK and spot colour only (CGATS notes table 1, 3.3).
    fn cmyk_only(self) -> bool {
        matches!(self, Level::X1a2001 | Level::X1a2003)
    }

    /// PDF/X-4 is the first level that allows transparency and JBIG2 (CGATS notes 2.8, 2.25).
    fn is_x4(self) -> bool {
        self == Level::X4
    }
}

/// A rule a document breaks.
///
/// As with PDF/A's [`Issue`](crate::Issue), [`message`](Finding::message) is the English sentence,
/// and an interface in another language says it from [`pattern`](Finding::pattern), listed in
/// [`WORDINGS`], with [`value`](Finding::value) — the document's own name for something — put in.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// A stable id for the rule, such as `pdfx.page-boxes`.
    pub rule: &'static str,
    /// Where the rule is described: a section of the CGATS PDF/X application notes, or the part
    /// of ISO 15930 when the notes don't cover it.
    pub clause: &'static str,
    pub message: String,
    pub pattern: &'static str,
    pub value: Option<String>,
    /// 0-based page, when the problem is on a page.
    pub page: Option<usize>,
    /// The object the problem was found in. Repeated problems are reported once, with the first
    /// object that has them.
    pub object: Option<u32>,
}

impl Finding {
    /// The problem as one sentence, said in the language `words` translates into.
    pub fn said(&self, words: Words) -> String {
        let said = words(self.pattern);
        match &self.value {
            Some(v) => said.replacen("{}", v, 1),
            None => said,
        }
    }
}

/// Every problem [`verify`] can report, in English, with `{}` where the document's own name goes.
/// Some are PDF/A's wording for the same problem, and are translated already.
pub const WORDINGS: &[&str] = &[
    // Identification, metadata and trapping.
    "The document information doesn't identify the file as {}",
    "The metadata doesn't identify the file as {}",
    "The document has no XMP metadata",
    "The metadata has no {}",
    "The document information and the metadata name different PDF/X versions",
    "The file trailer has no document ID",
    "The document doesn't say whether it is trapped (Trapped)",
    "Trapped is {}, but it must be /True or /False",
    "The Trapped key and the metadata's pdf:Trapped disagree",
    "The document is encrypted",
    // The output intent.
    "There is no PDF/X output intent (GTS_PDFX)",
    "There is more than one PDF/X output intent",
    "The PDF/X output intent has no OutputConditionIdentifier",
    "The PDF/X output intent has no embedded profile (DestOutputProfile)",
    "The PDF/X output intent has neither an embedded profile nor a characterization in the ICC registry",
    "The output intent's profile isn't a valid ICC profile",
    "The output intent's profile isn't an output (printer) profile",
    "The output intent's profile describes {} colour, but PDF/X-1a needs a CMYK printing condition",
    "The output intent's profile describes {} colour; it must be gray, RGB or CMYK",
    "The output intent's profile has /N {}, which doesn't match its colour space",
    "The output intent's profile has no device-to-PCS transform (AToB1 or grayTRC)",
    // Pages and annotations.
    "The page has no valid MediaBox",
    "The page's {} isn't a valid rectangle",
    "The page has neither a TrimBox nor an ArtBox",
    "The page has both a TrimBox and an ArtBox",
    "The {} extends beyond the BleedBox",
    "The {} extends beyond the CropBox",
    "The {} extends beyond the MediaBox",
    "A {} annotation lies within the BleedBox",
    "A PrinterMark annotation overlaps the TrimBox or ArtBox",
    // Fonts, streams and actions.
    "The font {} isn't embedded",
    "A font isn't embedded",
    "A stream uses LZW compression",
    "A stream uses JBIG2 compression",
    "A stream refers to an external file",
    "A form XObject refers to a page of another file (reference XObject)",
    "An image or form has OPI information",
    "PostScript XObjects aren't allowed",
    "The document has document-level JavaScript",
    "A {} action isn't allowed",
    "The document has additional actions (/AA)",
    "Page {} has additional actions",
    "A {} annotation has additional actions",
    "A form field has additional actions",
    // Transparency and colour.
    "A graphics state uses a soft mask",
    "A graphics state sets an opacity below 1",
    "A graphics state uses the {} blend mode",
    "An image has a soft mask",
    "The {} colour space isn't allowed: PDF/X-1a allows only CMYK, gray and spot colour",
    "A colour space is nested too deeply for the spaces under it to be checked",
    "Content uses DeviceRGB colour: PDF/X-1a allows only CMYK, gray and spot colour",
    "{} colour doesn't match the output intent's colour space",
    "Content uses {} colour, which doesn't match the output intent's colour space",
    "Device-independent colour is used, so the output intent needs an embedded profile",
    "Some content could not be read for device colour",
];

/// A rule and where it is described.
#[derive(Clone, Copy)]
struct Rule {
    id: &'static str,
    clause: &'static str,
}

const IDENTIFICATION: Rule = Rule { id: "pdfx.identification", clause: "CGATS notes 2.3" };
const METADATA: Rule = Rule { id: "pdfx.metadata", clause: "ISO 15930-7 (metadata)" };
const TRAILER_ID: Rule = Rule { id: "pdfx.trailer-id", clause: "CGATS notes 2.22" };
const TRAPPED: Rule = Rule { id: "pdfx.trapped", clause: "CGATS notes 2.17" };
const ENCRYPTION: Rule = Rule { id: "pdfx.encryption", clause: "CGATS notes 2.11" };
const OUTPUT_INTENT: Rule = Rule { id: "pdfx.output-intent", clause: "CGATS notes 2.16, 3.3, 5.1" };
const OUTPUT_PROFILE: Rule = Rule { id: "pdfx.output-profile", clause: "CGATS notes 3.3, 5.1" };
const PAGE_BOXES: Rule = Rule { id: "pdfx.page-boxes", clause: "CGATS notes 2.10" };
const ANNOTATIONS: Rule = Rule { id: "pdfx.annotations", clause: "CGATS notes 2.28" };
const FONTS: Rule = Rule { id: "pdfx.fonts", clause: "CGATS notes 2.18" };
const COMPRESSION: Rule = Rule { id: "pdfx.compression", clause: "CGATS notes 2.8" };
const EXTERNAL: Rule = Rule { id: "pdfx.external-content", clause: "CGATS notes 1, 3.1.3, 3.2" };
const POSTSCRIPT: Rule = Rule { id: "pdfx.postscript", clause: "CGATS notes 2.26" };
const JAVASCRIPT: Rule = Rule { id: "pdfx.javascript", clause: "CGATS notes 1 (complete exchange)" };
const ACTIONS: Rule = Rule { id: "pdfx.actions", clause: "CGATS notes 1 (complete exchange)" };
const TRANSPARENCY: Rule = Rule { id: "pdfx.transparency", clause: "CGATS notes 2.25" };
const COLOUR: Rule = Rule { id: "pdfx.colour", clause: "CGATS notes 3.3, 5.1" };

/// What [`verify`] has found so far.
#[derive(Default)]
struct Findings(Vec<Finding>);

impl Findings {
    /// Each problem is worded here and named by the document there: the wording goes on the list
    /// in `WORDINGS` for an interface to translate, and the name goes in its `{}` as it stands.
    fn add(&mut self, rule: Rule, pattern: &'static str, value: Option<String>, page: Option<usize>, object: Option<ObjRef>) {
        let message = match &value {
            Some(v) => pattern.replacen("{}", v, 1),
            None => pattern.to_owned(),
        };
        self.0.push(Finding { rule: rule.id, clause: rule.clause, message, pattern, value, page, object: object.map(|r| r.num) });
    }

    /// One finding per kind of problem and page is enough for repeated ones, as PDF/A's are.
    fn done(mut self) -> Vec<Finding> {
        let mut seen = HashSet::new();
        self.0.retain(|f| seen.insert((f.rule, f.message.clone(), f.page)));
        self.0
    }
}

/// Check `doc` against `level`.
pub fn verify(doc: &Document, level: Level) -> Vec<Finding> {
    let mut f = Findings::default();
    let objs = super::objects(doc);
    let pages = pdfcraft_model::pages(doc);
    identification(doc, level, &mut f);
    trailer_id(doc, &mut f);
    trapped(doc, level, &mut f);
    encryption(doc, &mut f);
    let intent = output_intent(doc, level, &mut f);
    page_boxes(doc, &pages, &mut f);
    annotations(doc, &pages, &mut f);
    let drawn = Drawn::of(doc, &pages);
    fonts(doc, &objs, &drawn, &mut f);
    streams(doc, level, &objs, &mut f);
    actions(doc, &pages, &objs, &mut f);
    if !level.is_x4() {
        transparency(doc, &objs, &mut f);
    }
    colour(doc, level, &objs, &pages, &drawn, intent, &mut f);
    f.done()
}

/// The PDF/X level a document declares, if it is one of these.
pub fn declared(doc: &Document) -> Option<Level> {
    let version = declared_version(doc)?;
    // PDF/X-1:2001 has two conformance levels, and only PDF/X-1a is checked here.
    if version == Level::X1a2001.label() {
        return Some(Level::X1a2001);
    }
    Level::from_version(&version).filter(|l| *l != Level::X1a2001)
}

/// The PDF/X version a document declares, as it writes it (for the Standards panel):
/// `GTS_PDFXVersion` from the document information, else from the XMP metadata, and for
/// PDF/X-1:2001 its conformance level.
pub(crate) fn declared_version(doc: &Document) -> Option<String> {
    let said = |v: String| (!v.trim().is_empty()).then_some(v);
    // A blank entry in the document information declares nothing, so the metadata is read then.
    let version = super::info(doc, "GTS_PDFXVersion").and_then(said).or_else(|| xmp_version(doc).and_then(said))?;
    // Only a conformance level of PDF/X-1:2001 refines it: another version written there names
    // no level of PDF/X-1:2001, and must not stand in for the version the file declares.
    if version == Level::X1a2001.version_key()
        && let Some(conformance) = super::info(doc, "GTS_PDFXConformance").and_then(said).filter(|c| is_x1_2001_conformance(c))
    {
        return Some(conformance);
    }
    Some(version)
}

/// Whether `conformance` is one of PDF/X-1:2001's conformance levels ("PDF/X-1a:2001",
/// "PDF/X-1:2001").
fn is_x1_2001_conformance(conformance: &str) -> bool {
    matches!(conformance, "PDF/X-1a:2001" | "PDF/X-1:2001")
}

/// `GTS_PDFXVersion` in the XMP metadata, found by its namespace whatever prefix the packet binds
/// to it.
fn xmp_version(doc: &Document) -> Option<String> {
    super::metadata(doc).and_then(|x| xmp::identifier(&x, xmp::PDFX_ID, "GTS_PDFXVersion"))
}

fn info_object(doc: &Document, key: &[u8]) -> Option<Arc<Object>> {
    let info = doc.trailer().get(b"Info").map(|i| doc.resolve(i))?;
    info.as_dict()?.get(key).map(|v| doc.resolve(v))
}

fn identification(doc: &Document, level: Level, f: &mut Findings) {
    // A blank entry declares nothing, as `declared_version` reads it.
    let version = super::info(doc, "GTS_PDFXVersion").filter(|v| !v.trim().is_empty());
    if !level.is_x4() {
        let conforms = version.as_deref() == Some(level.version_key())
            && (level != Level::X1a2001 || super::info(doc, "GTS_PDFXConformance").as_deref() == Some(Level::X1a2001.label()));
        if !conforms {
            f.add(IDENTIFICATION, "The document information doesn't identify the file as {}", Some(level.label().to_owned()), None, None);
        }
        return;
    }
    // PDF/X-4 identifies itself in its XMP metadata, which it must have.
    let Some(x) = super::metadata(doc) else {
        f.add(IDENTIFICATION, "The document has no XMP metadata", None, None, None);
        return;
    };
    if xmp::identifier(&x, xmp::PDFX_ID, "GTS_PDFXVersion").as_deref() != Some(level.version_key()) {
        f.add(IDENTIFICATION, "The metadata doesn't identify the file as {}", Some(level.label().to_owned()), None, None);
    }
    if version.is_some_and(|v| v != level.version_key()) {
        f.add(IDENTIFICATION, "The document information and the metadata name different PDF/X versions", None, None, None);
    }
    // The title, the dates and the document's identity, found by namespace whatever prefix the
    // packet binds to it (older packets use `xap` and `xapMM`; a packet that can't be parsed is
    // read by those conventional prefixes).
    for (namespace, local, prefixes) in [
        (xmp::DC, "title", &["dc"][..]),
        (xmp::XMP_BASIC, "CreateDate", &["xmp", "xap"]),
        (xmp::XMP_BASIC, "ModifyDate", &["xmp", "xap"]),
        (xmp::XMP_MM, "DocumentID", &["xmpMM", "xapMM"]),
        (xmp::XMP_MM, "VersionID", &["xmpMM", "xapMM"]),
        (xmp::XMP_MM, "RenditionClass", &["xmpMM", "xapMM"]),
    ] {
        if xmp::property(&x, namespace, local, prefixes).is_none_or(|v| v.trim().is_empty()) {
            f.add(METADATA, "The metadata has no {}", Some(format!("{}:{local}", prefixes[0])), None, None);
        }
    }
}

fn trailer_id(doc: &Document, f: &mut Findings) {
    let id = doc.trailer().get(b"ID").map(|o| doc.resolve(o));
    let ok = id.as_deref().and_then(Object::as_array).is_some_and(|a| a.len() == 2 && a.iter().all(|s| doc.resolve(s).as_string().is_some()));
    if !ok {
        f.add(TRAILER_ID, "The file trailer has no document ID", None, None, None);
    }
}

/// How a value the document gives is shown in a message: as PDF writes it, which reads the same
/// in every language.
fn shown(o: &Object) -> String {
    match o {
        Object::Name(n) => format!("/{}", String::from_utf8_lossy(n)),
        Object::Bool(b) => b.to_string(),
        Object::Int(i) => i.to_string(),
        Object::Real(r) => r.to_string(),
        Object::String(s) => format!("({})", s.to_text()),
        Object::Null => "null".into(),
        _ => "…".into(),
    }
}

/// `Trapped` is the name `/True` or `/False`: not `/Unknown`, and not a boolean (CGATS notes
/// 2.17). PDF/X-4 may say it in its metadata instead, and where both say it they agree.
fn trapped(doc: &Document, level: Level, f: &mut Findings) {
    let info = info_object(doc, b"Trapped").map(|o| match &*o {
        Object::Name(n) if n == b"True" => Ok(true),
        Object::Name(n) if n == b"False" => Ok(false),
        other => Err(shown(other)),
    });
    let meta = if level.is_x4() {
        super::metadata(doc).and_then(|x| xmp::property(&x, "http://ns.adobe.com/pdf/1.3/", "Trapped", &[])).map(|t| match t.trim() {
            "True" => Ok(true),
            "False" => Ok(false),
            other => Err(other.to_owned()),
        })
    } else {
        None
    };
    for said in [&info, &meta] {
        if let Some(Err(value)) = said {
            f.add(TRAPPED, "Trapped is {}, but it must be /True or /False", Some(value.clone()), None, None);
        }
    }
    if let (Some(Ok(a)), Some(Ok(b))) = (&info, &meta)
        && a != b
    {
        f.add(TRAPPED, "The Trapped key and the metadata's pdf:Trapped disagree", None, None, None);
    }
    if info.is_none() && meta.is_none() {
        f.add(TRAPPED, "The document doesn't say whether it is trapped (Trapped)", None, None, None);
    }
}

fn encryption(doc: &Document, f: &mut Findings) {
    if doc.trailer().get(b"Encrypt").is_some() {
        f.add(ENCRYPTION, "The document is encrypted", None, None, None);
    }
}

/// The colour space of a printing condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Gray,
    Rgb,
    Cmyk,
}

/// The output intent as far as colour is concerned.
#[derive(Clone, Copy, Debug)]
struct Intent {
    /// The profile's colour space; `None` when no profile says it.
    family: Option<Family>,
    /// Whether it embeds a profile.
    embedded: bool,
}

/// What an ICC profile's header and tag table say.
struct Profile {
    class: [u8; 4],
    space: [u8; 4],
    /// An AToB1 table (device to PCS, colorimetric), or for a gray profile a grayTRC.
    to_pcs: bool,
}

/// Read an ICC profile (ICC.1 header: size at 0, class at 12, colour space at 16, `acsp` at 36;
/// the tag count at 128 and 12-byte tag entries after it). `None` when it isn't one.
fn read_profile(data: &[u8]) -> Option<Profile> {
    let word = |at: usize| -> Option<[u8; 4]> { data.get(at..at.checked_add(4)?)?.try_into().ok() };
    let size = usize::try_from(u32::from_be_bytes(word(0)?)).ok()?;
    if size < 128 || size > data.len() || word(36)? != *b"acsp" {
        return None;
    }
    let (class, space) = (word(12)?, word(16)?);
    let count = usize::try_from(u32::from_be_bytes(word(128)?)).ok()?;
    let table = data.get(132..size)?;
    // A count the profile can't hold is a damaged profile, not a long loop.
    if count > table.len() / 12 {
        return None;
    }
    let (tags, _) = table.as_chunks::<12>();
    // A tag entry is only a pointer: the transform is there when the data it points at lies inside
    // the profile and is of a type that holds one (ICC.1 §7.3, §10).
    let holds = |tag: &[u8; 12], types: &[&[u8; 4]]| {
        let (Some(offset), Some(len)) = (be32(tag, 4), be32(tag, 8)) else { return false };
        offset
            .checked_add(len)
            .filter(|end| *end <= size)
            .and_then(|end| data.get(offset..end))
            .is_some_and(|t| types.iter().any(|ty| t.starts_with(ty.as_slice())) && holds_transform(t).unwrap_or(false))
    };
    let to_pcs = tags.iter().take(count).any(|tag| match tag.get(..4) {
        Some(b"A2B1") => holds(tag, &[b"mft1", b"mft2", b"mAB "]),
        Some(b"kTRC") => space == *b"GRAY" && holds(tag, &[b"curv", b"para"]),
        _ => false,
    });
    Some(Profile { class, space, to_pcs })
}

fn be16(data: &[u8], at: usize) -> Option<usize> {
    data.get(at..)?.first_chunk().map(|b| usize::from(u16::from_be_bytes(*b)))
}

fn be32(data: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_be_bytes(*data.get(at..)?.first_chunk()?)).ok()
}

/// Whether a transform tag's data is long enough for the tables or curves its own header declares
/// (ICC.1 §10: lut8Type, lut16Type, lutAToBType, curveType and parametricCurveType). `None` when
/// the header itself is cut short or declares more than can be.
fn holds_transform(tag: &[u8]) -> Option<bool> {
    let byte = |at: usize| tag.get(at).copied().map(usize::from);
    let needed = match tag.get(..4)? {
        lut @ (b"mft1" | b"mft2") => {
            let (inputs, outputs, grid) = (byte(8)?, byte(9)?, byte(10)?);
            if inputs == 0 || outputs == 0 || grid == 0 {
                return None;
            }
            let (header, entry, input, output) = if lut == b"mft1" { (48, 1, 256, 256) } else { (52, 2, be16(tag, 48)?, be16(tag, 50)?) };
            let cells = grid.checked_pow(u32::try_from(inputs).ok()?)?.checked_mul(outputs)?;
            cells.checked_add(input * inputs + output * outputs)?.checked_mul(entry)?.checked_add(header)?
        }
        b"mAB " => return holds_mab(tag),
        b"curv" | b"para" => curve_bytes(tag)?,
        _ => return None,
    };
    Some(tag.len() >= needed)
}

fn curve_bytes(data: &[u8]) -> Option<usize> {
    match data.get(..4)? {
        b"curv" => be32(data, 8)?.checked_mul(2)?.checked_add(12),
        b"para" => Some(12 + 4 * [1, 3, 4, 5, 7].get(be16(data, 8)?)?),
        _ => None,
    }
}

// Bound each mAB part by the next distinct offset, regardless of storage order.
// Inspect sizes without allocating a CLUT or decoding the curves.
fn holds_mab(tag: &[u8]) -> Option<bool> {
    let (input, output) = (usize::from(*tag.get(8)?), usize::from(*tag.get(9)?));
    let offsets = [be32(tag, 12)?, be32(tag, 16)?, be32(tag, 20)?, be32(tag, 24)?, be32(tag, 28)?];
    let [b, matrix, m, table, a] = offsets;
    if !(1..=15).contains(&input)
        || !(1..=15).contains(&output)
        || b == 0
        || (matrix == 0) != (m == 0)
        || (table == 0) != (a == 0)
        || (input != output && table == 0)
    {
        return Some(false);
    }
    let part = |start: usize| {
        let end = offsets.iter().copied().filter(|v| *v > start).min().unwrap_or(tag.len());
        (start >= 32 && start.is_multiple_of(4)).then(|| tag.get(start..end)).flatten()
    };
    if matrix != 0 && (output != 3 || part(matrix)?.len() < 48) {
        return Some(false);
    }
    for (offset, count) in [(b, output), (m, output), (a, input)] {
        if offset == 0 {
            continue;
        }
        let data = part(offset)?;
        let mut pos = 0usize;
        for _ in 0..count {
            let at = pos.checked_next_multiple_of(4)?;
            pos = at.checked_add(curve_bytes(data.get(at..)?)?)?;
            if pos > data.len() {
                return Some(false);
            }
        }
    }
    if table == 0 {
        return Some(true);
    }
    let data = part(table)?;
    let width = usize::from(*data.get(16)?);
    if !matches!(width, 1 | 2) {
        return Some(false);
    }
    let mut size = width * output;
    for &points in data.get(..input)? {
        if points < 2 {
            return Some(false);
        }
        size = size.checked_mul(usize::from(points))?;
    }
    Some(data.len() >= size.checked_add(20)?)
}

/// Whether an output intent points at a characterization in the ICC registry: its
/// `RegistryName` is a URL (or bare host) on `color.org` or one of its subdomains.
fn registered(doc: &Document, oi: &Dict) -> bool {
    oi.get(b"RegistryName").and_then(|r| doc.resolve(r).as_string().map(|s| s.to_text())).is_some_and(|r| is_icc_registry(&r))
}

fn is_icc_registry(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let rest = name.strip_prefix("https://").or_else(|| name.strip_prefix("http://")).unwrap_or(&name);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Past any user information, and without a port or the root's trailing dot.
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().trim_end_matches('.');
    host == "color.org" || host.ends_with(".color.org")
}

fn output_intent(doc: &Document, level: Level, f: &mut Findings) -> Option<Intent> {
    let cat = super::catalog(doc);
    let list = cat.get(b"OutputIntents").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
    let pdfx: Vec<(Option<ObjRef>, Dict)> = list
        .iter()
        .filter_map(|oi| Some((oi.as_ref(), doc.resolve(oi).as_dict().cloned()?)))
        .filter(|(_, d)| d.get(b"S").map(|s| doc.resolve(s)).as_deref().and_then(Object::as_name) == Some(b"GTS_PDFX".as_slice()))
        .collect();
    let Some((at, oi)) = pdfx.first() else {
        f.add(OUTPUT_INTENT, "There is no PDF/X output intent (GTS_PDFX)", None, None, None);
        return None;
    };
    let at = *at;
    if pdfx.len() > 1 {
        f.add(OUTPUT_INTENT, "There is more than one PDF/X output intent", None, None, at);
    }
    // An empty identifier names no printing condition, any more than a missing one does.
    if oi.get(b"OutputConditionIdentifier").and_then(|i| doc.resolve(i).as_string().map(|s| s.to_text())).is_none_or(|s| s.trim().is_empty()) {
        f.add(OUTPUT_INTENT, "The PDF/X output intent has no OutputConditionIdentifier", None, None, at);
    }
    let Some(profile_at) = oi.get(b"DestOutputProfile") else {
        // PDF/X-1a and -3 may name a characterization in the ICC registry instead (CGATS notes
        // 3.3, 5.1); PDF/X-4 embeds its profile.
        if level.is_x4() {
            f.add(OUTPUT_INTENT, "The PDF/X output intent has no embedded profile (DestOutputProfile)", None, None, at);
        } else if !registered(doc, oi) {
            f.add(
                OUTPUT_INTENT,
                "The PDF/X output intent has neither an embedded profile nor a characterization in the ICC registry",
                None,
                None,
                at,
            );
        }
        return Some(Intent { family: level.cmyk_only().then_some(Family::Cmyk), embedded: false });
    };
    let at = profile_at.as_ref().or(at);
    let stream = match &*doc.resolve(profile_at) {
        Object::Stream(s) => Some(s.clone()),
        _ => None,
    };
    // Decoded within the cap PDF/A verification uses: a profile that inflates past it is no real
    // one, and decoding it whole could exhaust memory.
    let Some(profile) = stream.as_ref().and_then(|s| read_profile(&s.decoded_within(crate::MAX_ICC_PROFILE).ok()?)) else {
        f.add(OUTPUT_PROFILE, "The output intent's profile isn't a valid ICC profile", None, None, at);
        return Some(Intent { family: None, embedded: true });
    };
    if profile.class != *b"prtr" {
        f.add(OUTPUT_PROFILE, "The output intent's profile isn't an output (printer) profile", None, None, at);
    }
    let (family, components) = match &profile.space {
        b"GRAY" => (Some(Family::Gray), 1),
        b"RGB " => (Some(Family::Rgb), 3),
        b"CMYK" => (Some(Family::Cmyk), 4),
        _ => (None, 0),
    };
    let space = String::from_utf8_lossy(&profile.space).trim().to_owned();
    if level.cmyk_only() && family != Some(Family::Cmyk) {
        f.add(OUTPUT_PROFILE, "The output intent's profile describes {} colour, but PDF/X-1a needs a CMYK printing condition", Some(space), None, at);
    } else if family.is_none() {
        f.add(OUTPUT_PROFILE, "The output intent's profile describes {} colour; it must be gray, RGB or CMYK", Some(space), None, at);
    }
    if let Some(n) = stream.as_ref().and_then(|s| s.dict.int(b"N"))
        && family.is_some()
        && n != components
    {
        f.add(OUTPUT_PROFILE, "The output intent's profile has /N {}, which doesn't match its colour space", Some(n.to_string()), None, at);
    }
    if !profile.to_pcs {
        f.add(OUTPUT_PROFILE, "The output intent's profile has no device-to-PCS transform (AToB1 or grayTRC)", None, None, at);
    }
    Some(Intent { family, embedded: true })
}

/// A rectangle, normalized so its corners are lower-left then upper-right.
/// Exactly four numbers: an entry that isn't one makes the box malformed, not a shorter list.
fn rect(doc: &Document, o: Option<&Object>) -> Option<[f64; 4]> {
    let o = doc.resolve(o?);
    let [a, b, c, d] = o.as_array()?.as_slice() else { return None };
    let [Some(a), Some(b), Some(c), Some(d)] = [a, b, c, d].map(|x| doc.resolve(x).as_f64()) else { return None };
    [a, b, c, d].iter().all(|x| x.is_finite()).then(|| [a.min(c), b.min(d), a.max(c), b.max(d)])
}

/// How far a box may stray past another before it counts: writers round to a few decimals.
const EPS: f64 = 0.01;

fn inside(inner: [f64; 4], outer: [f64; 4]) -> bool {
    inner[0] >= outer[0] - EPS && inner[1] >= outer[1] - EPS && inner[2] <= outer[2] + EPS && inner[3] <= outer[3] + EPS
}

fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] - EPS && a[2] > b[0] + EPS && a[1] < b[3] - EPS && a[3] > b[1] + EPS
}

/// A TrimBox or an ArtBox but not both, nested inside the BleedBox, the CropBox and the
/// MediaBox (CGATS notes 2.10), and the BleedBox inside the MediaBox (ISO 32000 14.11.2).
fn page_boxes(doc: &Document, pages: &[pdfcraft_model::Page], f: &mut Findings) {
    for (i, p) in pages.iter().enumerate() {
        let (page, at) = (Some(i), Some(p.obj));
        let boxed = |key: &[u8]| rect(doc, p.dict.get(key)).filter(|[x, y, r, t]| x < r && y < t);
        let Some(media) = boxed(b"MediaBox") else {
            f.add(PAGE_BOXES, "The page has no valid MediaBox", None, page, at);
            continue;
        };
        let (crop, bleed, trim, art) = (boxed(b"CropBox"), boxed(b"BleedBox"), boxed(b"TrimBox"), boxed(b"ArtBox"));
        // A box that is there but isn't a rectangle can't be checked against the others.
        for (name, valid) in [("CropBox", crop.is_some()), ("BleedBox", bleed.is_some()), ("TrimBox", trim.is_some()), ("ArtBox", art.is_some())] {
            if !valid && p.dict.get(name.as_bytes()).is_some_and(|b| !matches!(&*doc.resolve(b), Object::Null)) {
                f.add(PAGE_BOXES, "The page's {} isn't a valid rectangle", Some(name.into()), page, at);
            }
        }
        match (trim, art) {
            (None, None) => f.add(PAGE_BOXES, "The page has neither a TrimBox nor an ArtBox", None, page, at),
            (Some(_), Some(_)) => f.add(PAGE_BOXES, "The page has both a TrimBox and an ArtBox", None, page, at),
            _ => {}
        }
        if let Some(b) = bleed
            && !inside(b, media)
        {
            f.add(PAGE_BOXES, "The {} extends beyond the MediaBox", Some("BleedBox".into()), page, at);
        }
        for (name, finished) in [("TrimBox", trim), ("ArtBox", art)] {
            let Some(r) = finished else { continue };
            if let Some(b) = bleed
                && !inside(r, b)
            {
                f.add(PAGE_BOXES, "The {} extends beyond the BleedBox", Some(name.into()), page, at);
            }
            if let Some(c) = crop
                && !inside(r, c)
            {
                f.add(PAGE_BOXES, "The {} extends beyond the CropBox", Some(name.into()), page, at);
            }
            if !inside(r, media) {
                f.add(PAGE_BOXES, "The {} extends beyond the MediaBox", Some(name.into()), page, at);
            }
        }
    }
}

/// Annotations lie entirely outside the BleedBox; printer marks may lie inside it but outside
/// the TrimBox or ArtBox (CGATS notes 2.28). The boxes default as ISO 32000 14.11.2 says: the
/// BleedBox, TrimBox and ArtBox to the CropBox, and that to the MediaBox.
fn annotations(doc: &Document, pages: &[pdfcraft_model::Page], f: &mut Findings) {
    for (i, p) in pages.iter().enumerate() {
        let boxed = |key: &[u8]| rect(doc, p.dict.get(key)).filter(|[x, y, r, t]| x < r && y < t);
        let Some(media) = boxed(b"MediaBox") else { continue };
        let crop = boxed(b"CropBox").unwrap_or(media);
        let bleed = boxed(b"BleedBox").unwrap_or(crop);
        let finished = boxed(b"TrimBox").or_else(|| boxed(b"ArtBox")).unwrap_or(crop);
        let annots = p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        for a in &annots {
            let d = doc.resolve(a);
            let Some(d) = d.as_dict() else { continue };
            // A pop-up belongs to the annotation that opens it, and trap networks are print data.
            let Some(sub) = d.name(b"Subtype").filter(|s| !matches!(*s, b"Popup" | b"TrapNet")) else { continue };
            // A rectangle with no area draws nothing.
            let Some(r) = rect(doc, d.get(b"Rect")).filter(|r| r[2] - r[0] > EPS && r[3] - r[1] > EPS) else { continue };
            if sub == b"PrinterMark" {
                if overlaps(r, finished) {
                    f.add(ANNOTATIONS, "A PrinterMark annotation overlaps the TrimBox or ArtBox", None, Some(i), a.as_ref());
                }
            } else if overlaps(r, bleed) {
                f.add(ANNOTATIONS, "A {} annotation lies within the BleedBox", Some(String::from_utf8_lossy(sub).into_owned()), Some(i), a.as_ref());
            }
        }
    }
}

/// Every font the document draws with embedded (CGATS notes 2.18), as PDF/A's check decides
/// it: the fonts the resources of pages, forms, patterns, Type3 fonts and appearances list, and
/// those their graphics states select. The
/// interactive form's default resources (`/DR`) are a palette for filling fields in, and a font
/// nothing lists is never drawn, so neither is checked. A page or something it draws may name the
/// same dictionary as its own `/Resources`, and then it is no palette only.
fn fonts(doc: &Document, objs: &[(ObjRef, Arc<Object>)], drawn: &Drawn, f: &mut Findings) {
    let form = super::catalog(doc).get(b"AcroForm").map(|a| doc.resolve(a));
    let palette = form.as_deref().and_then(Object::as_dict).and_then(|a| a.get(b"DR")).and_then(Object::as_ref);
    let palette = palette.filter(|dr| !drawn.resources.contains(dr));
    let mut checked = HashSet::new();
    let mut lists = HashSet::new();
    let mut states = HashSet::new();
    let mut pending = Vec::new();
    for (r, o) in objs {
        if Some(*r) == palette {
            continue;
        }
        let Some(d) = super::dict_of(o) else { continue };
        let mut enqueue = |holder: &Dict, pending: &mut Vec<Object>| {
            if let Some(list) = holder.get(b"Font").filter(|l| l.as_ref().is_none_or(|id| lists.insert(id)))
                && let Some(fonts) = doc.resolve(list).as_dict()
            {
                pending.extend(fonts.iter().map(|(_, entry)| entry.clone()));
            }
            if holder.get(b"ExtGState").is_some_and(|l| l.as_ref().is_none_or(|id| states.insert(id))) {
                pending.extend(graphics_states(doc, holder).into_iter().filter_map(|state| state_font(doc, &state)));
            }
        };
        for holder in resource_holders(d).into_iter().flatten() {
            enqueue(holder, &mut pending);
        }
        while let Some(entry) = pending.pop() {
            let at = match entry.as_ref() {
                Some(font) if !checked.insert(font) => continue,
                Some(font) => font,
                None => *r,
            };
            let obj = doc.resolve(&entry);
            let Some(font) = obj.as_dict() else { continue };
            super::check_font(doc, font, &mut |_clause, pattern, value, _page, _fixable| f.add(FONTS, pattern, value, None, Some(at)));
            // Indirect fonts and resource dictionaries already have their own iteration.
            if entry.as_ref().is_none()
                && font.name(b"Subtype") == Some(b"Type3")
                && let Some(Object::Dict(resources)) = font.get(b"Resources")
            {
                enqueue(resources, &mut pending);
            }
        }
    }
}

/// Compression, external data, OPI and PostScript: what a stream's dictionary says.
fn streams(doc: &Document, level: Level, objs: &[(ObjRef, Arc<Object>)], f: &mut Findings) {
    for (r, o) in objs {
        let Object::Stream(s) = &**o else { continue };
        let at = Some(*r);
        let filter = s.dict.get(b"Filter").map(|x| doc.resolve(x));
        let filters: Vec<&[u8]> = match filter.as_deref() {
            Some(Object::Name(n)) => vec![n.as_slice()],
            Some(Object::Array(a)) => a.iter().filter_map(Object::as_name).collect(),
            _ => Vec::new(),
        };
        if filters.contains(&b"LZWDecode".as_slice()) {
            f.add(COMPRESSION, "A stream uses LZW compression", None, None, at);
        }
        if !level.is_x4() && filters.contains(&b"JBIG2Decode".as_slice()) {
            f.add(COMPRESSION, "A stream uses JBIG2 compression", None, None, at);
        }
        if s.dict.get(b"F").is_some() || s.dict.get(b"FFilter").is_some() {
            f.add(EXTERNAL, "A stream refers to an external file", None, None, at);
        }
        let sub = s.dict.name(b"Subtype");
        if sub == Some(b"Form") && s.dict.get(b"Ref").is_some() {
            f.add(EXTERNAL, "A form XObject refers to a page of another file (reference XObject)", None, None, at);
        }
        if matches!(sub, Some(b"Image" | b"Form")) && s.dict.get(b"OPI").is_some() {
            f.add(EXTERNAL, "An image or form has OPI information", None, None, at);
        }
        if sub == Some(b"PS") || sub == Some(b"Form") && s.dict.name(b"Subtype2") == Some(b"PS") {
            f.add(POSTSCRIPT, "PostScript XObjects aren't allowed", None, None, at);
        }
    }
}

fn script(doc: &Document, d: &Dict) -> Option<String> {
    (doc.resolve(d.get(b"S")?).as_name() == Some(b"JavaScript")).then(|| "JavaScript".into())
}

fn script_in_chain(doc: &Document, o: &Object) -> Option<String> {
    let a = doc.resolve(o);
    let a = a.as_dict()?;
    super::is_action(a).then(|| super::check_chain(doc, a, script)).flatten()
}

/// No JavaScript, and nothing that runs by itself (additional actions): what a file does when it
/// is opened or printed must not change what it prints.
fn actions(doc: &Document, pages: &[pdfcraft_model::Page], objs: &[(ObjRef, Arc<Object>)], f: &mut Findings) {
    let cat = super::catalog(doc);
    if cat.get(b"AA").is_some() {
        f.add(ACTIONS, "The document has additional actions (/AA)", None, None, doc.root());
    }
    if let Some(names) = cat.get(b"Names").map(|n| doc.resolve(n))
        && names.as_dict().is_some_and(|n| n.get(b"JavaScript").is_some())
    {
        f.add(JAVASCRIPT, "The document has document-level JavaScript", None, None, doc.root());
    }
    if let Some(kind) = cat.get(b"OpenAction").and_then(|a| script_in_chain(doc, a)) {
        f.add(JAVASCRIPT, "A {} action isn't allowed", Some(kind), None, doc.root());
    }
    let mut annot_page = HashMap::new();
    for (i, p) in pages.iter().enumerate() {
        if p.dict.get(b"AA").is_some() {
            f.add(ACTIONS, "Page {} has additional actions", Some((i + 1).to_string()), Some(i), Some(p.obj));
        }
        let annots = p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        annot_page.extend(annots.iter().filter_map(Object::as_ref).map(|r| (r, i)));
    }
    for (r, o) in objs {
        let Some(d) = super::dict_of(o) else { continue };
        let page = annot_page.get(r).copied();
        if super::is_action(d)
            && let Some(kind) = script(doc, d)
        {
            f.add(JAVASCRIPT, "A {} action isn't allowed", Some(kind), None, Some(*r));
        }
        let is_annot = d.name(b"Type") == Some(b"Annot") || page.is_some();
        // An action written into the annotation, field or outline item rather than as an object
        // of its own. An outline item has no type of its own to go by: it has a title and a parent.
        let is_outline_item = d.get(b"Title").is_some() && d.get(b"Parent").is_some();
        if (is_annot || is_outline_item || d.get(b"FT").is_some())
            && let Some(kind) = d.get(b"A").and_then(|a| script_in_chain(doc, a))
        {
            f.add(JAVASCRIPT, "A {} action isn't allowed", Some(kind), page, Some(*r));
        }
        if d.get(b"AA").is_some() {
            if is_annot {
                let sub = d.name(b"Subtype").map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
                f.add(ACTIONS, "A {} annotation has additional actions", Some(sub), page, Some(*r));
            } else if d.get(b"FT").is_some() {
                f.add(ACTIONS, "A form field has additional actions", None, None, Some(*r));
            }
        }
    }
}

/// Check one graphics state for transparency.
fn graphics_state(doc: &Document, g: &Dict, at: ObjRef, f: &mut Findings) {
    // Each entry may be held by reference.
    let entry = |key: &[u8]| g.get(key).map(|v| doc.resolve(v));
    if entry(b"SMask").is_some_and(|m| m.as_name() != Some(b"None")) {
        f.add(TRANSPARENCY, "A graphics state uses a soft mask", None, None, Some(at));
    }
    if [b"CA".as_slice(), b"ca".as_slice()].iter().any(|k| entry(k).and_then(|a| a.as_f64()).is_some_and(|a| a < 1.0)) {
        f.add(TRANSPARENCY, "A graphics state sets an opacity below 1", None, None, Some(at));
    }
    let modes: Vec<Vec<u8>> = match entry(b"BM").as_deref() {
        Some(Object::Name(n)) => vec![n.clone()],
        Some(Object::Array(a)) => a.iter().filter_map(|m| doc.resolve(m).as_name().map(<[u8]>::to_vec)).collect(),
        _ => Vec::new(),
    };
    if let Some(mode) = modes.into_iter().find(|m| !matches!(m.as_slice(), b"Normal" | b"Compatible")) {
        f.add(TRANSPARENCY, "A graphics state uses the {} blend mode", Some(String::from_utf8_lossy(&mode).into_owned()), None, Some(at));
    }
}

/// The resource dictionaries `d` holds: itself, when it is one, and its inline `/Resources`.
/// Resources held by reference are objects of their own, reached when those are.
fn resource_holders(d: &Dict) -> [Option<&Dict>; 2] {
    let inline = match d.get(b"Resources") {
        Some(Object::Dict(r)) => Some(r),
        _ => None,
    };
    [Some(d), inline]
}

/// The graphics states `resources` lists.
fn graphics_states(doc: &Document, resources: &Dict) -> Vec<Dict> {
    let list = resources.get(b"ExtGState").map(|l| doc.resolve(l));
    let list = list.as_deref().and_then(Object::as_dict);
    list.into_iter().flat_map(Dict::iter).filter_map(|(_, state)| doc.resolve(state).as_dict().cloned()).collect()
}

/// The font a graphics state selects: its `/Font` is `[font size]`.
fn state_font(doc: &Document, state: &Dict) -> Option<Object> {
    doc.resolve(state.get(b"Font")?).as_array()?.first().cloned()
}

/// The group a graphics state's soft mask draws.
fn state_mask(doc: &Document, state: &Dict) -> Option<Object> {
    doc.resolve(state.get(b"SMask")?).as_dict()?.get(b"G").cloned()
}

/// Partial transparency (CGATS notes 2.25): soft masks, opacity, blend modes other than Normal,
/// and images with soft masks.
fn transparency(doc: &Document, objs: &[(ObjRef, Arc<Object>)], f: &mut Findings) {
    for (r, o) in objs {
        let Some(d) = super::dict_of(o) else { continue };
        for holder in resource_holders(d).into_iter().flatten() {
            let Some(states) = holder.get(b"ExtGState").map(|s| doc.resolve(s)) else { continue };
            for (_, g) in states.as_dict().into_iter().flat_map(Dict::iter) {
                if let Some(state) = doc.resolve(g).as_dict() {
                    graphics_state(doc, state, g.as_ref().unwrap_or(*r), f);
                }
            }
        }
        if let Object::Stream(s) = &**o
            && s.dict.name(b"Subtype") == Some(b"Image")
            && (s.dict.get(b"SMask").is_some_and(|m| !matches!(&*doc.resolve(m), Object::Null)) || s.dict.int(b"SMaskInData").is_some_and(|n| n > 0))
        {
            f.add(TRANSPARENCY, "An image has a soft mask", None, None, Some(*r));
        }
    }
}

/// How deep [`families`] follows a colour space to the ones under it: an indexed space over a
/// Separation under a pattern is three steps, and a deeper or cyclic chain is malformed.
const MAX_SPACE_DEPTH: u8 = 4;

/// What [`families`] reports for a chain deeper than [`MAX_SPACE_DEPTH`]: the spaces under the
/// cut aren't known, so [`colour`] reports the space instead of passing it unchecked.
const TOO_DEEP: &str = "(nested too deeply)";

const DEVICE: [&str; 3] = ["DeviceGray", "DeviceRGB", "DeviceCMYK"];
const INDEPENDENT: [&str; 4] = ["ICCBased", "CalGray", "CalRGB", "Lab"];

fn family(name: &[u8]) -> Option<&'static str> {
    Some(match name {
        b"DeviceGray" => "DeviceGray",
        b"DeviceRGB" => "DeviceRGB",
        b"DeviceCMYK" => "DeviceCMYK",
        b"ICCBased" => "ICCBased",
        b"CalGray" => "CalGray",
        b"CalRGB" => "CalRGB",
        b"Lab" => "Lab",
        b"Indexed" => "Indexed",
        b"Pattern" => "Pattern",
        b"Separation" => "Separation",
        b"DeviceN" => "DeviceN",
        _ => return None,
    })
}

/// The colour space families `cs` uses: its own, and those of the base of an Indexed or Pattern
/// space and the alternate of a Separation or DeviceN space, which draw it on any device without
/// its colorants (CGATS notes 5.1 applies the colour rules to them too).
fn families(doc: &Document, cs: &Object, depth: u8, out: &mut Vec<&'static str>) {
    if depth > MAX_SPACE_DEPTH {
        out.push(TOO_DEEP);
        return;
    }
    let cs = doc.resolve(cs);
    let (name, under) = match &*cs {
        Object::Name(n) => (n.as_slice(), None),
        Object::Array(a) => {
            let Some(first) = a.first().and_then(Object::as_name) else { return };
            let under = match first {
                b"Indexed" | b"Pattern" => a.get(1),
                b"Separation" | b"DeviceN" => a.get(2),
                _ => None,
            };
            (first, under)
        }
        _ => return,
    };
    if let Some(fam) = family(name) {
        out.push(fam);
    }
    if let Some(under) = under {
        families(doc, under, depth.saturating_add(1), out);
    }
}

/// A colour space family an object uses, and where.
struct SpaceUse {
    family: &'static str,
    at: ObjRef,
    page: Option<usize>,
    /// The `Default` spaces that apply where it is drawn: those of the resource dictionary that
    /// lists it, or for an image's or a shading's own space, those of every resource dictionary
    /// that draws the image or shading ([`drawn_under`]).
    local: Defaults,
}

/// Which device spaces a `Default` space maps (ISO 32000 8.6.5.6). A `Default` space maps device
/// colour only in the resource dictionary that defines it.
#[derive(Clone, Copy, Default)]
struct Defaults {
    gray: bool,
    rgb: bool,
    cmyk: bool,
}

impl Defaults {
    /// The `Default` spaces `resources` defines in its `/ColorSpace` list.
    /// A `Default` space counts only when it is a CIE-based colour space (ISO 32000 8.6.5.6): one
    /// that is missing, malformed or itself a device space maps nothing.
    fn of(doc: &Document, resources: &Dict) -> Defaults {
        let list = resources.get(b"ColorSpace").map(|c| doc.resolve(c));
        let has = |key: &[u8], components| {
            let Some(space) = list.as_deref().and_then(Object::as_dict).and_then(|l| l.get(key)) else { return false };
            let space = doc.resolve(space);
            let Some([family, params]) = space.as_array().map(Vec::as_slice) else { return false };
            let params = doc.resolve(params);
            match (doc.resolve(family).as_name(), components, &*params) {
                (Some(b"ICCBased"), n, Object::Stream(s)) => s.dict.get(b"N").is_some_and(|v| doc.resolve(v).as_int() == Some(n)),
                (Some(b"CalGray"), 1, Object::Dict(d)) | (Some(b"CalRGB" | b"Lab"), 3, Object::Dict(d)) => {
                    let Some(white) = d.get(b"WhitePoint").map(|v| doc.resolve(v)) else { return false };
                    let Some([x, y, z]) = white.as_array().map(Vec::as_slice) else { return false };
                    doc.resolve(y).as_f64() == Some(1.0) && [x, z].iter().all(|v| doc.resolve(v).as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
                }
                _ => false,
            }
        };
        Defaults { gray: has(b"DefaultGray", 1), rgb: has(b"DefaultRGB", 3), cmyk: has(b"DefaultCMYK", 4) }
    }

    fn or(self, other: Defaults) -> Defaults {
        Defaults { gray: self.gray || other.gray, rgb: self.rgb || other.rgb, cmyk: self.cmyk || other.cmyk }
    }

    fn and(self, other: Defaults) -> Defaults {
        Defaults { gray: self.gray && other.gray, rgb: self.rgb && other.rgb, cmyk: self.cmyk && other.cmyk }
    }

    fn maps(self, family: &str) -> bool {
        match family {
            "DeviceGray" => self.gray,
            "DeviceRGB" => self.rgb,
            "DeviceCMYK" => self.cmyk,
            _ => false,
        }
    }
}

/// The `Default` spaces that apply where each object is drawn: those every resource dictionary
/// that names it (in its `/XObject`, `/Pattern`, `/Shading` or `/Font` list, or through a graphics
/// state's font or soft mask) defines. Only resource dictionaries the pages can draw with count. An
/// object none of them names is drawn where no `Default` space reaches it.
fn drawn_under(doc: &Document, objs: &[(ObjRef, Arc<Object>)], drawn: &Drawn) -> HashMap<ObjRef, Defaults> {
    let mut out: HashMap<ObjRef, Defaults> = HashMap::new();
    for (r, o) in objs {
        let Some(d) = drawn.effective(*r, o) else { continue };
        for holder in resource_holders(d).into_iter().flatten() {
            let defaults = Defaults::of(doc, holder);
            let mut name = |r: ObjRef| {
                out.entry(r).and_modify(|seen| *seen = seen.and(defaults)).or_insert(defaults);
            };
            for state in graphics_states(doc, holder) {
                for entry in [state_font(doc, &state), state_mask(doc, &state)].into_iter().flatten() {
                    entry.as_ref().into_iter().for_each(&mut name);
                }
            }
            for key in [&b"XObject"[..], b"Pattern", b"Shading", b"Font"] {
                let Some(list) = holder.get(key).map(|l| doc.resolve(l)) else { continue };
                // A shading or pattern written in place is not a list of them.
                let Some(list) = list.as_dict().filter(|l| l.get(b"ShadingType").is_none() && l.get(b"PatternType").is_none()) else {
                    continue;
                };
                for (_, entry) in list.iter() {
                    entry.as_ref().into_iter().for_each(&mut name);
                    if key == b"Pattern"
                        && let Some(pattern) = doc.resolve(entry).as_dict()
                        && pattern.int(b"PatternType") == Some(2)
                        && let Some(shading) = pattern.get(b"Shading").and_then(Object::as_ref)
                    {
                        name(shading);
                    }
                }
            }
        }
    }
    out
}

/// The device colour one place's content operators set, and the `Default` spaces that apply there.
struct ContentScope {
    at: ObjRef,
    page: Option<usize>,
    used: super::DeviceColour,
    defaults: Defaults,
}

/// What the pages can draw with.
#[derive(Default)]
struct Drawn<'a> {
    /// The page walker has already resolved each leaf's inherited resources.
    pages: HashMap<ObjRef, &'a Dict>,
    /// The pages, every object their resources and their annotations' appearances list, and the
    /// resources of those in turn (forms, patterns and their shadings, Type3 fonts, and graphics
    /// states' fonts and soft masks).
    objects: HashSet<ObjRef>,
    /// The resource dictionaries, held by reference, that those and the pages name.
    resources: HashSet<ObjRef>,
}

impl<'a> Drawn<'a> {
    fn of(doc: &Document, pages: &'a [pdfcraft_model::Page]) -> Self {
        let mut drawn = Drawn::default();
        let mut open: Vec<Arc<Object>> = Vec::new();
        for page in pages {
            drawn.pages.insert(page.obj, &page.dict);
            drawn.objects.insert(page.obj);
            open.push(Arc::new(Object::Dict(page.dict.clone())));
            let annots = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
            for annot in &annots {
                let Some(ap) = doc.resolve(annot).as_dict().and_then(|d| d.get(b"AP")).map(|ap| doc.resolve(ap)) else { continue };
                for (_, look) in ap.as_dict().into_iter().flat_map(Dict::iter) {
                    drawn.reach(doc, look, &mut open);
                    // An appearance per state is a dictionary of them.
                    if let Object::Dict(states) = &*doc.resolve(look) {
                        states.iter().for_each(|(_, state)| drawn.reach(doc, state, &mut open));
                    }
                }
            }
        }
        // Every reference is followed once in each role, so resources that lead back to themselves end.
        let mut lists = HashSet::new();
        while let Some(o) = open.pop() {
            let Some(d) = super::dict_of(&o) else { continue };
            // A shading pattern's shading.
            if let Some(shading) = d.get(b"Shading").filter(|_| d.int(b"PatternType") == Some(2)) {
                drawn.reach(doc, shading, &mut open);
            }
            let Some(named) = d.get(b"Resources") else { continue };
            if named.as_ref().is_some_and(|r| !drawn.resources.insert(r)) {
                continue;
            }
            let resources = doc.resolve(named);
            let Some(resources) = resources.as_dict() else { continue };
            for key in [&b"XObject"[..], b"Pattern", b"Shading", b"Font", b"ExtGState"] {
                let Some(list) = resources.get(key).filter(|l| l.as_ref().is_none_or(|r| lists.insert((key, r)))) else { continue };
                for (_, entry) in doc.resolve(list).as_dict().into_iter().flat_map(Dict::iter) {
                    // Only a font can be written in place and have resources; the rest are streams.
                    if key == b"Font" && entry.as_ref().is_none() {
                        open.push(Arc::new(entry.clone()));
                    }
                    drawn.reach(doc, entry, &mut open);
                    if key != b"ExtGState" {
                        continue;
                    }
                    let state = doc.resolve(entry);
                    let Some(state) = state.as_dict() else { continue };
                    for entry in [state_font(doc, state), state_mask(doc, state)].into_iter().flatten() {
                        drawn.reach(doc, &entry, &mut open);
                    }
                }
            }
        }
        drawn
    }

    /// Use the leaf's effective resources in place of its raw dictionary.
    /// A page-tree ancestor overridden by every leaf contributes nothing.
    fn effective<'d>(&'d self, r: ObjRef, o: &'d Object) -> Option<&'d Dict> {
        self.pages.get(&r).copied().or_else(|| super::dict_of(o).filter(|_| self.objects.contains(&r) || self.resources.contains(&r)))
    }

    /// Note the object `entry` refers to as drawn, to be looked into once.
    fn reach(&mut self, doc: &Document, entry: &Object, open: &mut Vec<Arc<Object>>) {
        if entry.as_ref().is_some_and(|r| self.objects.insert(r)) {
            open.push(doc.resolve(entry));
        }
    }
}

/// Device colour content operators set where it is drawn: on each page, and in each form, tiling
/// pattern and Type3 font the pages can draw with ([`Drawn`]), with the `Default` spaces that
/// apply there (its own resources', or for one without, those of the resource dictionaries that
/// draw it). Also whether some of that content couldn't be read.
fn content_scopes(
    doc: &Document,
    objs: &[(ObjRef, Arc<Object>)],
    pages: &[pdfcraft_model::Page],
    drawn: &Drawn,
    under: &HashMap<ObjRef, Defaults>,
) -> (Vec<ContentScope>, bool) {
    let mut budget = pdfcraft_cos::DecodeBudget::new(super::MAX_COLOUR_DECODED, usize::MAX);
    let mut incomplete = false;
    let mut read = |refs: &[ObjRef], used: &mut super::DeviceColour| {
        for r in refs {
            if let Object::Stream(s) = &*doc.get(*r) {
                match budget.decode(s) {
                    Ok(data) => {
                        let _ = super::content_colour(&data, used);
                    }
                    Err(_) => incomplete = true,
                }
            }
        }
    };
    let own = |d: &Dict| d.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().map(|r| Defaults::of(doc, r)));
    let mut out = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        let contents: Vec<ObjRef> = match page.dict.get(b"Contents").map(|c| doc.resolve(c)).as_deref() {
            Some(Object::Array(a)) => a.iter().filter_map(Object::as_ref).collect(),
            Some(Object::Stream(_)) => page.dict.get(b"Contents").and_then(Object::as_ref).into_iter().collect(),
            _ => Vec::new(),
        };
        let mut used = super::DeviceColour::default();
        read(&contents, &mut used);
        out.push(ContentScope { at: page.obj, page: Some(i), used, defaults: own(&page.dict).unwrap_or_default() });
    }
    // The colour each set of glyph procedures uses, so ones many resource dictionaries name are read once.
    let mut glyphs: HashMap<Vec<ObjRef>, super::DeviceColour> = HashMap::new();
    let mut glyph_colour = |font: &Dict, read: &mut dyn FnMut(&[ObjRef], &mut super::DeviceColour)| {
        let procs = font.get(b"CharProcs").filter(|_| font.name(b"Subtype") == Some(b"Type3")).map(|p| doc.resolve(p))?;
        let procs: Vec<ObjRef> = procs.as_dict()?.iter().filter_map(|(_, p)| p.as_ref()).collect();
        Some(*glyphs.entry(procs).or_insert_with_key(|procs| {
            let mut used = super::DeviceColour::default();
            read(procs, &mut used);
            used
        }))
    };
    for (r, o) in objs {
        let Some(d) = drawn.effective(*r, o) else { continue };
        // Type3 fonts written into a resource dictionary's /Font list, which are no objects of their own.
        for holder in resource_holders(d).into_iter().flatten() {
            let list = holder.get(b"Font").map(|l| doc.resolve(l));
            for (_, font) in list.as_deref().and_then(Object::as_dict).into_iter().flat_map(Dict::iter) {
                if let Object::Dict(font) = font
                    && let Some(used) = glyph_colour(font, &mut read)
                {
                    let defaults = own(font).unwrap_or_else(|| Defaults::of(doc, holder));
                    out.push(ContentScope { at: *r, page: None, used, defaults });
                }
            }
        }
        if !drawn.objects.contains(r) {
            continue;
        }
        let defaults = || own(d).or_else(|| under.get(r).copied()).unwrap_or_default();
        let mut used = super::DeviceColour::default();
        if matches!(&**o, Object::Stream(_)) && (d.name(b"Subtype") == Some(b"Form") || d.int(b"PatternType") == Some(1)) {
            read(&[*r], &mut used);
        } else if let Some(glyphs) = glyph_colour(d, &mut read) {
            used = glyphs;
        } else {
            continue;
        }
        out.push(ContentScope { at: *r, page: None, used, defaults: defaults() });
    }
    (out, incomplete)
}

/// The colour spaces the document defines: images' and shadings' own, and every space a resource
/// dictionary lists (listed counts as used, whether or not content selects it). With `drawn`, only
/// those of what the pages can draw with.
fn defined_spaces(
    doc: &Document,
    objs: &[(ObjRef, Arc<Object>)],
    pages: &[pdfcraft_model::Page],
    drawn: Option<&Drawn>,
    under: &HashMap<ObjRef, Defaults>,
) -> Vec<SpaceUse> {
    let page_of: HashMap<ObjRef, usize> = pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let mut uses = Vec::new();
    for (r, o) in objs {
        let Some(d) = drawn.map_or_else(|| super::dict_of(o), |drawn| drawn.effective(*r, o)) else { continue };
        // An image's or a shading's own space (a resource dictionary's /ColorSpace is a list), and
        // a pattern's shading written into it: drawn where the image, shading or pattern is.
        let mut own = Vec::new();
        if let Some(cs) = d.get(b"ColorSpace")
            && doc.resolve(cs).as_dict().is_none()
        {
            families(doc, cs, 0, &mut own);
        }
        if let Some(Object::Dict(shading)) = d.get(b"Shading")
            && shading.get(b"ShadingType").is_some()
            && let Some(cs) = shading.get(b"ColorSpace")
        {
            families(doc, cs, 0, &mut own);
        }
        own.sort_unstable();
        own.dedup();
        let page = page_of.get(r).copied();
        let where_drawn = under.get(r).copied().unwrap_or_default();
        uses.extend(own.into_iter().map(|family| SpaceUse { family, at: *r, page, local: where_drawn }));
        // The spaces a resource dictionary lists, under its own `Default` spaces.
        let mut found = Vec::new();
        let mut local = Defaults::default();
        // Resources written into a Type3 font that is itself written into a /Font list: neither
        // is an object of its own, so their lists are read here, each under its own `Default` spaces.
        let mut inline = Vec::new();
        let mut lists = HashSet::new();
        for holder in resource_holders(d).into_iter().flatten() {
            local = local.or(Defaults::of(doc, holder));
            listed_spaces(doc, holder, &mut found);
            inline_font_resources(doc, holder, &mut lists, &mut inline);
        }
        found.sort_unstable();
        found.dedup();
        uses.extend(found.into_iter().map(|family| SpaceUse { family, at: *r, page, local }));
        while let Some(resources) = inline.pop() {
            let mut found = Vec::new();
            listed_spaces(doc, &resources, &mut found);
            found.sort_unstable();
            found.dedup();
            let local = Defaults::of(doc, &resources);
            uses.extend(found.into_iter().map(|family| SpaceUse { family, at: *r, page, local }));
            inline_font_resources(doc, &resources, &mut lists, &mut inline);
        }
    }
    uses
}

/// The families of the spaces `holder` lists in /ColorSpace, and of the shadings written into its
/// /Shading list.
fn listed_spaces(doc: &Document, holder: &Dict, found: &mut Vec<&'static str>) {
    if let Some(list) = holder.get(b"ColorSpace").map(|c| doc.resolve(c))
        && let Some(list) = list.as_dict()
    {
        for (_, cs) in list.iter() {
            families(doc, cs, 0, found);
        }
    }
    if let Some(list) = holder.get(b"Shading").map(|c| doc.resolve(c))
        && let Some(list) = list.as_dict().filter(|l| l.get(b"ShadingType").is_none())
    {
        for (_, shading) in list.iter() {
            if let Object::Dict(shading) = shading
                && let Some(cs) = shading.get(b"ColorSpace")
            {
                families(doc, cs, 0, found);
            }
        }
    }
}

/// Adds to `open` the resources written into the Type3 fonts that are written into `holder`'s
/// /Font list. A list held by reference is read once (`lists`), so fonts that name each other's
/// list end.
fn inline_font_resources(doc: &Document, holder: &Dict, lists: &mut HashSet<ObjRef>, open: &mut Vec<Dict>) {
    let Some(list) = holder.get(b"Font").filter(|l| l.as_ref().is_none_or(|id| lists.insert(id))) else { return };
    let list = doc.resolve(list);
    for (_, font) in list.as_dict().into_iter().flat_map(Dict::iter) {
        if let Object::Dict(font) = font
            && font.name(b"Subtype") == Some(b"Type3")
            && let Some(Object::Dict(resources)) = font.get(b"Resources")
        {
            open.push(resources.clone());
        }
    }
}

/// PDF/X-1a: CMYK, gray and spot colour only (CGATS notes 3.1.1, 3.3). PDF/X-3 and -4: device
/// colour in the output intent's colour space, or DeviceGray under a CMYK one, unless a `Default`
/// space maps it; device-independent colour needs the output intent to embed its profile (5.1).
fn colour(
    doc: &Document,
    level: Level,
    objs: &[(ObjRef, Arc<Object>)],
    pages: &[pdfcraft_model::Page],
    drawn: &Drawn,
    intent: Option<Intent>,
    f: &mut Findings,
) {
    // PDF/X-1a forbids RGB wherever it is; the later levels check each place content draws.
    let under = drawn_under(doc, objs, drawn);
    let uses = defined_spaces(doc, objs, pages, (!level.cmyk_only()).then_some(drawn), &under);
    let (content, scopes) = if level.cmyk_only() {
        (super::uses_device_colour(doc, objs), Vec::new())
    } else {
        let (scopes, incomplete) = content_scopes(doc, objs, pages, drawn, &under);
        (super::DeviceColour { incomplete, ..Default::default() }, scopes)
    };
    // Content that couldn't be read may use colour nothing below saw.
    if content.incomplete {
        f.add(COLOUR, "Some content could not be read for device colour", None, None, None);
    }
    let defined = |family: &str| uses.iter().any(|u| u.family == family);
    // At every level: what such a space draws in can't be checked against any rule below.
    for u in uses.iter().filter(|u| u.family == TOO_DEEP) {
        f.add(COLOUR, "A colour space is nested too deeply for the spaces under it to be checked", None, u.page, Some(u.at));
    }
    if level.cmyk_only() {
        for u in uses.iter().filter(|u| u.family == "DeviceRGB" || INDEPENDENT.contains(&u.family)) {
            f.add(
                COLOUR,
                "The {} colour space isn't allowed: PDF/X-1a allows only CMYK, gray and spot colour",
                Some(u.family.into()),
                u.page,
                Some(u.at),
            );
        }
        if content.rgb && !defined("DeviceRGB") {
            f.add(COLOUR, "Content uses DeviceRGB colour: PDF/X-1a allows only CMYK, gray and spot colour", None, None, None);
        }
        return;
    }
    let Some(intent) = intent else { return };
    if !level.is_x4() && !intent.embedded && uses.iter().any(|u| INDEPENDENT.contains(&u.family)) {
        f.add(OUTPUT_INTENT, "Device-independent colour is used, so the output intent needs an embedded profile", None, None, None);
    }
    // Without a profile there is no colour space to match device colour against.
    let Some(target) = intent.family else { return };
    // Device colour fits the output intent's space, or a `Default` space maps it where it is drawn.
    let fits = |family: &str, defaults: Defaults| {
        defaults.maps(family)
            || match family {
                "DeviceGray" => matches!(target, Family::Gray | Family::Cmyk),
                "DeviceRGB" => target == Family::Rgb,
                "DeviceCMYK" => target == Family::Cmyk,
                _ => true,
            }
    };
    for u in uses.iter().filter(|u| DEVICE.contains(&u.family) && !fits(u.family, u.local)) {
        f.add(COLOUR, "{} colour doesn't match the output intent's colour space", Some(u.family.into()), u.page, Some(u.at));
    }
    // Content operators' colour, checked where it is drawn.
    for s in &scopes {
        for (family, set) in [("DeviceGray", s.used.gray), ("DeviceRGB", s.used.rgb), ("DeviceCMYK", s.used.cmyk)] {
            if set && !fits(family, s.defaults) {
                f.add(
                    COLOUR,
                    "Content uses {} colour, which doesn't match the output intent's colour space",
                    Some(family.into()),
                    s.page,
                    Some(s.at),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;

mod convert;
pub use convert::{MAX_PROFILE_BYTES, convert_x4};
