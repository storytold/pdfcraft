//! pdfcraft-preflight — Standards: PDF/A (L4).
//!
//! [`verify`] checks a document against the parts of ISO 19005-2/-3 (PDF/A-2b, PDF/A-3b) that can
//! be decided from the object graph:
//!
//! - identification: XMP metadata with `pdfaid:part` and `pdfaid:conformance`, consistent with
//!   the document information dictionary;
//! - no encryption; no LZW; no external streams;
//! - an output intent (`GTS_PDFA1`) with an ICC profile when device colour is used;
//! - every font embedded;
//! - annotations: allowed types, printable, not hidden, with appearance streams;
//! - actions: none of the forbidden kinds (JavaScript, Launch, Sound, Movie, ResetForm,
//!   ImportData, Hide, SetOCGState, Rendition, Trans, GoTo3DView, and the PDF 1.2 SetState and
//!   NOP that ISO 32000-1 no longer defines); Named actions only for NextPage, PrevPage,
//!   FirstPage and LastPage (ISO 32000-1 12.6.4.11, Table 212); no additional actions on the
//!   catalog, pages, fields or widgets; `NeedAppearances` not true;
//! - images: no `Interpolate`, no `Alternates`, no OPI; no PostScript XObjects;
//! - embedded files: PDF/A-2 only allows embedded PDF/A files; PDF/A-3 needs `AFRelationship`.
//!
//! [`convert`] fixes what can be fixed without changing how pages look (the sRGB output
//! intent, forbidden actions, annotation flags, Interpolate, NeedAppearances, encryption) and
//! returns what remains. It identifies the file as PDF/A in its XMP only when nothing remains;
//! otherwise the catalog keeps the metadata it had. Fonts that aren't embedded can't be fixed
//! here.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod gstate;
mod header;
pub mod icc;
mod inks;
mod intents;
mod limits;
mod spot;
mod trailer;
mod transparency;
mod xmp;
mod xmp_extension;
mod xmp_types;

pub use inks::{Ink, InkList, MAX_INKS, inks};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream};

/// The PDF/A part and conformance level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    A2b,
    A3b,
}

impl Level {
    pub fn part(self) -> u8 {
        match self {
            Level::A2b => 2,
            Level::A3b => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::A2b => "PDF/A-2b",
            Level::A3b => "PDF/A-3b",
        }
    }

    pub fn from_id(id: &str) -> Option<Level> {
        match id.to_ascii_lowercase().replace(['/', '-', ' '], "").as_str() {
            "pdfa2b" | "a2b" | "2b" => Some(Level::A2b),
            "pdfa3b" | "a3b" | "3b" => Some(Level::A3b),
            _ => None,
        }
    }
}

/// A rule a document breaks.
///
/// [`message`](Issue::message) is the problem in English, ready to read. An interface that reads in
/// another language says it from [`pattern`](Issue::pattern) and [`value`](Issue::value) instead:
/// the pattern is wording of ours, listed in [`WORDINGS`], and the value — when there is one — is
/// the document's own name for something, a PDF keyword that reads the same in every language.
/// A wording that names more than one thing has a named hole, such as `{object}`, for each, so a
/// language can put them in its own order; [`values`](Issue::values) fills those.
/// [`Issue::said`] does that.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    /// The ISO 19005-2 clause.
    pub clause: &'static str,
    pub message: String,
    /// The problem as it is worded here, with `{}` or a named hole where the document's own name goes.
    pub pattern: &'static str,
    /// What goes in the pattern's `{}`: an annotation subtype, an action, a font, a page number.
    pub value: Option<String>,
    /// What goes in each of the pattern's named holes, by the hole's name (`"{object}"`, braces
    /// included).
    pub values: Vec<(&'static str, String)>,
    /// 0-based page, when the problem is on a page.
    pub page: Option<usize>,
    /// The indirect object the problem is in, when that is what locates it: a metadata stream.
    pub object: Option<ObjRef>,
    /// Whether [`convert`] can fix it.
    pub fixable: bool,
}

impl Issue {
    /// The problem as one sentence, said in the language `words` translates into.
    ///
    /// The wording is translated and the document's own name goes in afterwards, in one pass, so a
    /// font called `{}` cannot turn into anything else. With [`in_english`] this is
    /// [`message`](Issue::message).
    pub fn said(&self, words: Words) -> String {
        fill(&words(self.pattern), self.value.as_deref(), &self.values)
    }
}

/// `wording` with its holes filled: the first `{}` with `value`, and each named hole, such as
/// `{object}`, with its entry in `values`. A hole with nothing for it stays as it is written.
///
/// The values go in during one pass over the wording, so a value with braces in it is never read
/// as a hole.
fn fill(wording: &str, value: Option<&str>, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(wording.len().saturating_add(16));
    let mut value = value;
    let mut rest = wording;
    while let Some(open) = rest.find('{') {
        let (before, from_brace) = rest.split_at(open);
        out.push_str(before);
        // A brace with nothing closing it is just text. `}` is one byte, so the end of the hole is a
        // char boundary; `get` rather than slicing all the same.
        let Some(hole) = from_brace.find('}').and_then(|close| from_brace.get(..=close)) else {
            out.push_str(from_brace);
            return out;
        };
        if hole == "{}"
            && let Some(v) = value.take()
        {
            out.push_str(v);
        } else if let Some((_, v)) = values.iter().find(|(name, _)| *name == hole) {
            out.push_str(v);
        } else {
            out.push_str(hole);
        }
        rest = from_brace.get(hole.len()..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// How an interface says one of our wordings in its own language: given the English in [`WORDINGS`],
/// the same wording in that language. [`in_english`] keeps the English.
pub type Words<'a> = &'a dyn Fn(&str) -> String;

/// The [`Words`] that translate nothing: the wording as it is written here.
pub fn in_english(wording: &str) -> String {
    wording.to_owned()
}

/// Every problem [`verify`] can report, in English, with `{}` or a named hole, such as `{object}`,
/// where the document's own name goes.
///
/// An interface that shows them in another language translates these, which is the whole reason they
/// are gathered here; `wordings_are_complete` fails if a rule says something that is not on the
/// list. What [`convert`] reports as fixed is not here: that is read by scripts, in English.
pub const WORDINGS: &[&str] = &[
    // Identification and metadata.
    "The document has no XMP metadata",
    "The metadata doesn't identify the file as {}",
    "The title in the metadata and the document information differ",
    "The XMP property {property} in metadata stream {object} should have the value type {type}",
    "The XMP property {property} in metadata stream {object}, written {written}, should have the value type {type}",
    "The XMP extension schema {schema} in metadata stream {object} has no {entry} entry",
    "The XMP extension schema {schema} in metadata stream {object} describes {item} without a {entry} entry",
    "The XMP extension schema {schema} in metadata stream {object} has an empty {entry} entry",
    "The XMP extension schema {schema} in metadata stream {object} describes {item} with an empty {entry} entry",
    "The XMP extension schema container in metadata stream {object} holds no rdf:Bag",
    "The XMP extension schema container in metadata stream {object} holds {found}, not one rdf:Bag",
    "Metadata stream {object} writes the namespace {namespace} without a prefix, not with {prefix}",
    "Metadata stream {object} writes the namespace {namespace} with the prefix {written}, not {prefix}",
    // The document as a whole.
    "The file doesn't start with a %PDF-1.0 to %PDF-1.7 header line",
    "The file header isn't followed by a comment of four bytes above 127",
    "The trailer has no file identifier (ID)",
    "The file identifier (ID) in the trailer isn't two non-empty strings",
    "The document is encrypted",
    "An integer is outside the 32-bit range",
    "Content nests graphics states (q) more than 28 deep",
    "A real number is outside ±3.403 × 10³⁸, or nonzero but within ±1.175 × 10⁻³⁸",
    "A CMap maps a character code to a CID above 65535",
    "A string is longer than 32767 bytes",
    "A name is longer than 127 bytes",
    "Page {} has a boundary smaller than 3 or larger than 14400 units",
    "Device colour is used, but there is no PDF/A output intent",
    "Page {} has transparency but no device-independent blending colour space or PDF/A output intent",
    "A graphics state uses the blend mode {}, which ISO 32000-1 doesn't define",
    "DeviceCMYK is used: it needs a CMYK output intent (not added automatically)",
    "DeviceCMYK is used, but the PDF/A output intent isn't a CMYK profile",
    "DeviceRGB is used, but the PDF/A output intent isn't an RGB profile",
    "Separation colour spaces named {} differ in their alternate space or tint transform",
    "The spot colour {} of a DeviceN colour space isn't in its Colorants dictionary",
    "The document has additional actions (/AA)",
    "The document has document-level JavaScript",
    "A graphics state has a transfer function (TR)",
    "A graphics state has a transfer function (TR2) other than Default",
    "A graphics state has a halftone phase (HTP)",
    "A halftone has type {}: only types 1 and 5 are allowed",
    "A halftone's HalftoneType is missing or isn't an integer",
    "A halftone has a HalftoneName",
    "A halftone has a transfer function, which only a non-primary colorant's halftone may have",
    "The halftone for the colorant {} has no transfer function",
    "A graphics state has the rendering intent {}, which isn't a standard one",
    "A graphics state has a rendering intent that isn't a name",
    "An image has the rendering intent {}, which isn't a standard one",
    "An image has a rendering intent that isn't a name",
    "Content sets the rendering intent {}, which isn't a standard one",
    "Content sets a rendering intent that isn't a name",
    "The form asks viewers to make appearances (NeedAppearances)",
    "Some content could not be read for device colour",
    // Pages, actions, annotations and fields.
    "Page {} has additional actions",
    "A {} action isn't allowed",
    "{} annotations aren't allowed",
    "A {} annotation isn't set to print, or is hidden",
    "A {} annotation has no appearance stream",
    "A {} annotation has additional actions",
    "A form field has additional actions",
    // Fonts, streams, images and embedded files.
    "The font {} isn't embedded",
    "A font isn't embedded",
    "A stream uses LZW compression",
    "A stream refers to an external file",
    "An image asks to be interpolated",
    "An image has alternates or OPI information",
    "PostScript XObjects aren't allowed",
    "Embedded files must be PDF/A files themselves (use PDF/A-3 for others)",
    "An embedded file has no AFRelationship",
];

/// What a document declares (the Standards panel).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Declared {
    /// `pdfaid:part` and `pdfaid:conformance`, e.g. (2, "B").
    pub pdfa: Option<(u8, String)>,
    pub pdfua: Option<u8>,
    /// Output intents' condition identifiers: every intent the document lists (each object
    /// once), each identifier cut to [`MAX_IDENTIFIER_BYTES`].
    pub output_intents: Vec<String>,
}

const FORBIDDEN_ACTIONS: &[&[u8]] = &[
    b"JavaScript",
    b"Launch",
    b"Sound",
    b"Movie",
    b"ResetForm",
    b"ImportData",
    b"Hide",
    b"SetOCGState",
    b"Rendition",
    b"Trans",
    b"GoTo3DView",
    b"SetState",
    b"NOP",
];
/// The named actions of ISO 32000-1 Table 212, the only ones a Named action may name.
const NAMED_ACTIONS: &[&[u8]] = &[b"NextPage", b"PrevPage", b"FirstPage", b"LastPage"];
const FORBIDDEN_ANNOTS: &[&[u8]] = &[b"Sound", b"Movie", b"Screen", b"3D", b"RichMedia"];

fn catalog(doc: &Document) -> Dict {
    doc.root().and_then(|r| doc.get(r).as_dict().cloned()).unwrap_or_default()
}

/// The XMP metadata stream of the catalog, as text.
fn metadata(doc: &Document) -> Option<String> {
    let cat = catalog(doc);
    let m = doc.resolve(cat.get(b"Metadata")?);
    match &*m {
        Object::Stream(s) => s.decoded_within(xmp::MAX_XMP_BYTES).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
        _ => None,
    }
}

/// What the document declares about its standards.
pub fn declared(doc: &Document) -> Declared {
    let mut d = Declared::default();
    if let Some(x) = metadata(doc) {
        let part = xmp::identifier(&x, xmp::PDFA_ID, "part").and_then(|p| p.parse().ok());
        let conf = xmp::identifier(&x, xmp::PDFA_ID, "conformance").unwrap_or_default();
        d.pdfa = part.map(|p| (p, conf.to_uppercase()));
        d.pdfua = xmp::identifier(&x, xmp::PDFUA_ID, "part").and_then(|p| p.parse().ok());
    }
    let cat = catalog(doc);
    let list = cat.get(b"OutputIntents").map(|o| doc.resolve(o));
    if let Some(list) = list.as_deref().and_then(Object::as_array) {
        // One intent object listed again is one declaration: its identifier is not copied once
        // per listing. Every distinct one is kept (verification reads them all too), and only
        // the start of an identifier longer than any real one.
        let mut seen = std::collections::HashSet::new();
        for oi in list.iter().filter(|oi| oi.as_ref().is_none_or(|r| seen.insert(r))) {
            if let Some(od) = doc.resolve(oi).as_dict() {
                let id = od
                    .get(b"OutputConditionIdentifier")
                    .and_then(|v| {
                        doc.resolve(v).as_string().map(|s| {
                            if s.bytes.len() <= MAX_IDENTIFIER_BYTES {
                                s.to_text()
                            } else {
                                // An even cut keeps UTF-16 text whole code units.
                                pdfcraft_cos::PdfString { bytes: s.bytes[..MAX_IDENTIFIER_BYTES & !1].to_vec(), hex: s.hex }.to_text()
                            }
                        })
                    })
                    .unwrap_or_default();
                d.output_intents.push(id);
            }
        }
    }
    d
}

/// The most bytes of an output condition identifier [`declared`] keeps (a real one is a few
/// dozen).
const MAX_IDENTIFIER_BYTES: usize = 1024;

/// Decoded bytes one verification reads looking for device colour, all content streams
/// together. Past it, content is not inspected, and the report says so.
const MAX_COLOUR_DECODED: usize = 1 << 30;

/// Every indirect object, with its reference.
fn objects(doc: &Document) -> Vec<(ObjRef, std::sync::Arc<Object>)> {
    doc.object_numbers()
        .into_iter()
        .map(|n| {
            let r = ObjRef::new(n, doc.generation(n));
            (r, doc.get(r))
        })
        .collect()
}

fn dict_of(o: &Object) -> Option<&Dict> {
    match o {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Whether the document has a PDF/A output intent whose `/DestOutputProfile` is a stream: one with
/// a null or missing profile describes no colour, so it doesn't stand in for a blending colour
/// space (6.2.10).
fn pdfa_intent_has_profile(doc: &Document) -> bool {
    let cat = catalog(doc);
    let list = cat.get(b"OutputIntents").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
    list.iter().any(|oi| {
        let oi = doc.resolve(oi);
        let Some(d) = oi.as_dict() else { return false };
        d.name(b"S") == Some(b"GTS_PDFA1") && d.get(b"DestOutputProfile").is_some_and(|p| matches!(&*doc.resolve(p), Object::Stream(_)))
    })
}

fn has_pdfa_intent(doc: &Document) -> bool {
    pdfa_intent_profile(doc).is_some()
}

/// Largest output-intent profile decoded to read its header; real ICC profiles stay well under it.
const MAX_ICC_PROFILE: usize = 16 << 20;

/// The PDF/A output intent's destination profile: `Some(n)` with the profile's number of colour
/// components (`/N`, else the ICC header's data colour space; `None` when neither says), or
/// `None` when the document has no PDF/A output intent.
fn pdfa_intent_profile(doc: &Document) -> Option<Option<i64>> {
    let cat = catalog(doc);
    let list = cat.get(b"OutputIntents").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
    list.iter().find_map(|oi| {
        let d = doc.resolve(oi).as_dict().cloned()?;
        if d.name(b"S") != Some(b"GTS_PDFA1") {
            return None;
        }
        let profile = doc.resolve(d.get(b"DestOutputProfile")?);
        let Object::Stream(s) = &*profile else { return Some(None) };
        Some(s.dict.int(b"N").or_else(|| {
            // ICC.1 header: the data colour space is bytes 16–19.
            match s.decoded_within(MAX_ICC_PROFILE).ok()?.get(16..20)? {
                b"GRAY" => Some(1),
                b"RGB " => Some(3),
                b"CMYK" => Some(4),
                _ => None,
            }
        }))
    })
}

/// Which device colour spaces the document uses.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DeviceColour {
    gray: bool,
    rgb: bool,
    cmyk: bool,
    /// Resources that define `DefaultRGB` / `DefaultCMYK`: device colour there is drawn in that
    /// space, which PDF/A accepts whatever the output intent (ISO 19005-2 6.2.4.3).
    default_rgb: bool,
    default_cmyk: bool,
    /// Content that could not be read (undecodable, or past [`MAX_COLOUR_DECODED`]) may use
    /// device colour that was not seen.
    incomplete: bool,
}

impl DeviceColour {
    fn any(self) -> bool {
        self.gray || self.rgb || self.cmyk
    }

    /// Note the device colour space `name`, if it is one. Inline images may also use the
    /// abbreviations (`G`, `RGB`, `CMYK`); anywhere else those are resource names.
    fn mark(&mut self, name: &[u8], inline: bool) {
        match name {
            b"DeviceGray" => self.gray = true,
            b"DeviceRGB" => self.rgb = true,
            b"DeviceCMYK" => self.cmyk = true,
            b"G" if inline => self.gray = true,
            b"RGB" if inline => self.rgb = true,
            b"CMYK" if inline => self.cmyk = true,
            _ => {}
        }
    }
}

/// How deep [`type3_procs`] looks into an object's direct dictionaries and arrays.
const MAX_DIRECT_DEPTH: u8 = 8;

/// The glyph procedures of every Type 3 font in `d`: `d` itself, or a font held directly inside
/// it (a font can sit inline in a resource dictionary).
fn type3_procs(doc: &Document, d: &Dict, depth: u8, read: &mut std::collections::HashSet<ObjRef>, out: &mut std::collections::HashSet<ObjRef>) {
    if d.name(b"Subtype") == Some(b"Type3")
        && let Some(c) = d.get(b"CharProcs")
        // One glyph dictionary shared by many fonts is read once: its entries are the same.
        && c.as_ref().is_none_or(|r| read.insert(r))
        && let Some(procs) = doc.resolve(c).as_dict()
    {
        out.extend(procs.iter().filter_map(|(_, p)| p.as_ref()));
    }
    for (_, v) in d.iter() {
        type3_procs_within(doc, v, depth.saturating_add(1), read, out);
    }
}

fn type3_procs_within(
    doc: &Document,
    o: &Object,
    depth: u8,
    read: &mut std::collections::HashSet<ObjRef>,
    out: &mut std::collections::HashSet<ObjRef>,
) {
    if depth > MAX_DIRECT_DEPTH {
        return;
    }
    match o {
        Object::Dict(d) => type3_procs(doc, d, depth, read, out),
        Object::Array(a) => {
            for v in a {
                type3_procs_within(doc, v, depth.saturating_add(1), read, out);
            }
        }
        _ => {}
    }
}

/// The content streams that only a reference identifies, their dictionaries saying nothing: the
/// pages' `/Contents` and Type 3 glyph procedures.
fn referenced_content(doc: &Document, objs: &[(ObjRef, std::sync::Arc<Object>)]) -> std::collections::HashSet<ObjRef> {
    let mut out = std::collections::HashSet::new();
    for p in pdfcraft_model::pages(doc) {
        let contents = match p.dict.get(b"Contents") {
            Some(Object::Ref(r)) => match &*doc.get(*r) {
                Object::Array(a) => a.clone(),
                _ => vec![Object::Ref(*r)],
            },
            Some(Object::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        out.extend(contents.iter().filter_map(Object::as_ref));
    }
    let mut read = std::collections::HashSet::new();
    for (_, o) in objs {
        if let Some(d) = dict_of(o) {
            type3_procs(doc, d, 0, &mut read, &mut out);
        }
    }
    out
}

/// The fonts the document draws with: those a resource dictionary names (`/Resources`, of a page or
/// a page tree node, a form XObject or an annotation's appearance stream, a pattern or a Type 3
/// font). PDF/A asks that every font "used for rendering" be embedded (ISO 19005-2, 6.2.11.4.1). A
/// font that only the interactive form's default resources hold (`/AcroForm /DR`, ISO 32000-1
/// 12.7.2) draws nothing, so it needn't be: an appearance stream that does draw with it names it in
/// its own `/Resources`.
fn drawing_fonts(doc: &Document, objs: &[(ObjRef, std::sync::Arc<Object>)]) -> std::collections::HashSet<ObjRef> {
    let mut out = std::collections::HashSet::new();
    for (_, o) in objs {
        let Some(resources) = dict_of(o).and_then(|d| d.get(b"Resources")).map(|r| doc.resolve(r)) else { continue };
        let Some(fonts) = resources.as_dict().and_then(|r| r.get(b"Font")).map(|f| doc.resolve(f)) else { continue };
        if let Some(fonts) = fonts.as_dict() {
            out.extend(fonts.iter().filter_map(|(_, f)| f.as_ref()).map(|r| font_object(doc, r)));
        }
    }
    out
}

/// How many references [`font_object`] follows, as the document's own `resolve` does.
const MAX_REFERENCE_HOPS: usize = 32;

/// The object `o` resolves to at the end of a reference chain, if `o` is a reference.
fn terminal_ref(doc: &Document, o: &Object) -> Option<ObjRef> {
    o.as_ref().map(|r| font_object(doc, r))
}

/// The object a font entry's reference `r` ends at: an object can be nothing but a reference to
/// another (ISO 32000-1 7.3.10), and the font dictionary is the last one in that chain.
fn font_object(doc: &Document, mut r: ObjRef) -> ObjRef {
    for _ in 0..MAX_REFERENCE_HOPS {
        let Object::Ref(next) = &*doc.get(r) else { break };
        r = *next;
    }
    r
}

/// Whether a stream's own dictionary says it holds content: a form XObject, or a stream with a
/// `/BBox` and no `/Subtype` (a tiling pattern, or an appearance stream that leaves out
/// `/Subtype /Form`). Mesh shadings may carry a `/BBox` too, but their data isn't content.
fn is_content(d: &Dict) -> bool {
    match d.name(b"Subtype") {
        Some(t) => t == b"Form",
        None => d.get(b"BBox").is_some() && d.get(b"ShadingType").is_none(),
    }
}

/// The device colour a content stream sets. It is read operator by operator, so the bytes of a
/// string, a comment or an inline image are never taken for an operator, and an operator right
/// before a delimiter (`1 k/GS0 gs`) is still found.
///
/// Operators are read one at a time and dropped, so a stream of millions of tiny operators never
/// becomes millions of parsed ones in memory, and reading stops once all three spaces are set.
/// Returns how many operators it read.
fn content_colour(data: &[u8], used: &mut DeviceColour) -> usize {
    let mut read = 0;
    for op in pdfcraft_content::ops(data) {
        if used.gray && used.rgb && used.cmyk {
            break;
        }
        read += 1;
        match op.op.as_slice() {
            b"g" | b"G" => used.gray = true,
            b"rg" | b"RG" => used.rgb = true,
            b"k" | b"K" => used.cmyk = true,
            b"cs" | b"CS" => {
                if let Some(name) = op.name(0) {
                    used.mark(name, false);
                }
            }
            b"BI" => {
                let Some((image, _)) = &op.inline else { continue };
                match image.get(b"CS").or_else(|| image.get(b"ColorSpace")) {
                    Some(Object::Name(n)) => used.mark(n, true),
                    // An indexed space draws in its base: `[/I /DeviceRGB 1 <…>]`.
                    Some(Object::Array(a)) if a.first().and_then(Object::as_name).is_some_and(|n| n == b"I" || n == b"Indexed") => {
                        if let Some(base) = a.get(1).and_then(Object::as_name) {
                            used.mark(base, true);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    read
}

/// Records any device colour space named directly or used as the base or alternate space of a
/// colour-space object (`Name` or `Array` such as `[/Indexed base …]`, `[/Separation _ alt …]`,
/// or `[/DeviceN _ alt …]`).
fn mark_cs_object(doc: &Document, cs: &Object, used: &mut DeviceColour, depth: u8) {
    if depth > MAX_DIRECT_DEPTH {
        return;
    }
    match cs {
        Object::Ref(r) => mark_cs_object(doc, &doc.get(*r), used, depth + 1),
        Object::Name(n) => used.mark(n, false),
        Object::Array(a) => {
            let mut kind = a.first().map(|o| doc.resolve(o));
            for _ in 0..MAX_DIRECT_DEPTH {
                let Some(&Object::Ref(r)) = kind.as_deref() else { break };
                kind = Some(doc.get(r));
            }
            match kind.as_deref().and_then(Object::as_name) {
                Some(n) if a.len() == 1 => used.mark(n, false),
                Some(b"I" | b"Indexed" | b"Pattern") => {
                    if let Some(base) = a.get(1) {
                        mark_cs_object(doc, base, used, depth + 1);
                    }
                }
                Some(b"Separation" | b"DeviceN") => {
                    if let Some(alt) = a.get(2) {
                        mark_cs_object(doc, alt, used, depth + 1);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Whether any content or object uses a device colour space.
fn uses_device_colour(doc: &Document, objs: &[(ObjRef, std::sync::Arc<Object>)]) -> DeviceColour {
    let mut used = DeviceColour::default();
    let referenced = referenced_content(doc, objs);
    let mut budget = pdfcraft_cos::DecodeBudget::new(MAX_COLOUR_DECODED, usize::MAX);
    for (r, o) in objs {
        let Some(d) = dict_of(o) else { continue };
        // A resource dictionary's /ColorSpace, whether it is this object or the page's inline
        // /Resources.
        let resources = d.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned());
        for holder in [Some(d), resources.as_ref()].into_iter().flatten() {
            if let Some(spaces) = holder.get(b"ColorSpace").map(|c| doc.resolve(c))
                && let Some(spaces) = spaces.as_dict()
            {
                used.default_rgb |= spaces.get(b"DefaultRGB").is_some();
                used.default_cmyk |= spaces.get(b"DefaultCMYK").is_some();
                for (k, entry) in spaces.iter() {
                    if !matches!(k.as_slice(), b"DefaultGray" | b"DefaultRGB" | b"DefaultCMYK") {
                        mark_cs_object(doc, entry, &mut used, 0);
                    }
                }
            }
        }
        if let Some(cs) = d.get(b"ColorSpace") {
            mark_cs_object(doc, cs, &mut used, 0);
        }
        // Content streams only: a font program or an ICC profile is data, whatever bytes it holds.
        // Parsing is the expensive part, so once content has used all three spaces no more is read.
        if !(used.gray && used.rgb && used.cmyk)
            && let Object::Stream(s) = &**o
            && (referenced.contains(r) || is_content(&s.dict))
        {
            match budget.decode(s) {
                Ok(data) => {
                    let _ = content_colour(&data, &mut used);
                }
                // Not read: it may draw in a device space nothing above saw.
                Err(_) => used.incomplete = true,
            }
        }
    }
    used
}

#[cfg(test)]
thread_local! {
    /// Page `/Annots` entries read while matching annotations to their pages.
    static ANNOT_ENTRIES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Check `doc` against `level`.
pub fn verify(doc: &Document, level: Level) -> Vec<Issue> {
    // Shared by `issue` and `located_issue`, each of which takes the list out, adds one issue and
    // puts it back.
    let out = std::cell::Cell::new(Vec::new());
    let push = |i: Issue| {
        let mut list = out.take();
        list.push(i);
        out.set(list);
    };
    // Each problem is worded here and named by the document there: the wording goes on the list in
    // `WORDINGS` for an interface to translate, and the name goes in its `{}` as it stands.
    let mut issue = |clause: &'static str, pattern: &'static str, value: Option<String>, page: Option<usize>, fixable: bool| {
        let message = fill(pattern, value.as_deref(), &[]);
        push(Issue { clause, message, pattern, value, values: Vec::new(), page, object: None, fixable });
    };
    // A problem in one indirect object, worded with named holes.
    let located_issue = |clause: &'static str, pattern: &'static str, values: Vec<(&'static str, String)>, object: ObjRef, fixable: bool| {
        let message = fill(pattern, None, &values);
        push(Issue { clause, message, pattern, value: None, values, page: None, object: Some(object), fixable });
    };
    check_identification(doc, level, &mut issue);
    let objs = objects(doc);
    check_xmp_packets(&objs, &located_issue);
    check_output_intent(doc, &objs, &mut issue);
    check_catalog_actions(doc, &mut issue);
    // Pages: annotations and page actions.
    let pages = pdfcraft_model::pages(doc);
    // Each annotation's page: the first page that lists it.
    let mut annot_pages: std::collections::HashMap<ObjRef, usize> = std::collections::HashMap::new();
    for (i, p) in pages.iter().enumerate() {
        if let Some(a) = p.dict.get(b"Annots").map(|a| doc.resolve(a))
            && let Some(a) = a.as_array()
        {
            #[cfg(test)]
            ANNOT_ENTRIES_READ.with(|n| n.set(n.get() + a.len()));
            for r in a.iter().filter_map(Object::as_ref) {
                annot_pages.entry(r).or_insert(i);
            }
        }
    }
    let page_of = |r: ObjRef| annot_pages.get(&r).copied();
    for (i, p) in pages.iter().enumerate() {
        if p.dict.get(b"AA").is_some() {
            issue("6.5.2", "Page {} has additional actions", Some((i + 1).to_string()), Some(i), true);
        }
    }
    check_transparency(doc, &pages, &mut issue);
    let drawing = drawing_fonts(doc, &objs);
    check_objects(doc, level, &objs, &drawing, &page_of, &mut issue);
    check_direct_resource_fonts(doc, &pages, &mut issue);
    check_limits(doc, &objs, &pages, &mut issue);
    check_spots(doc, &objs, &mut issue);
    check_graphics_states(doc, &mut issue);
    check_intents(doc, &objs, &mut issue);
    // One message per kind of problem is enough for repeated ones (as preflight summaries do).
    let mut out = out.into_inner();
    let mut seen = std::collections::HashSet::new();
    out.retain(|i| seen.insert((i.clause, i.message.clone(), i.page)));
    out
}

/// 6.1.2, 6.1.3 and 6.6: identification and metadata, the file header, the file identifier and
/// encryption.
fn check_identification(doc: &Document, level: Level, issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool)) {
    // 6.1.3 / 6.6: identification and metadata.
    match metadata(doc) {
        None => issue("6.6.2.1", "The document has no XMP metadata", None, None, true),
        Some(x) => {
            let part = xmp::identifier(&x, xmp::PDFA_ID, "part");
            let conf = xmp::identifier(&x, xmp::PDFA_ID, "conformance");
            // 6.6.4: the conformance is one of the capital letters A, B and U, and a level A or U
            // file meets every level B requirement too, so any of the three is identified at level b.
            if part.as_deref() != Some(&level.part().to_string()) || !matches!(conf.as_deref(), Some("A" | "B" | "U")) {
                issue("6.6.4", "The metadata doesn't identify the file as {}", Some(level.label().to_owned()), None, true);
            }
            if let Some(title) = info(doc, "Title")
                && xmp::value(&x, "dc:title").is_some_and(|t| t != title)
            {
                issue("6.6.3", "The title in the metadata and the document information differ", None, None, true);
            }
        }
    }
    // 6.1.2: the file header.
    let header = header::check(doc);
    if header.version {
        issue("6.1.2", "The file doesn't start with a %PDF-1.0 to %PDF-1.7 header line", None, None, true);
    }
    if header.comment {
        issue("6.1.2", "The file header isn't followed by a comment of four bytes above 127", None, None, true);
    }
    // 6.1.3: the file identifier and encryption.
    match trailer::check(doc) {
        Some(trailer::IdProblem::Missing) => issue("6.1.3", "The trailer has no file identifier (ID)", None, None, true),
        Some(trailer::IdProblem::Malformed) => {
            issue("6.1.3", "The file identifier (ID) in the trailer isn't two non-empty strings", None, None, true)
        }
        None => {}
    }
    if doc.trailer().get(b"Encrypt").is_some() {
        issue("6.1.3", "The document is encrypted", None, None, true);
    }
}

/// 6.6.2.3.1 and 6.6.2.3.3: predefined XMP value types and extension schema descriptions, in
/// every metadata stream.
fn check_xmp_packets(
    objs: &[(ObjRef, std::sync::Arc<Object>)],
    located_issue: &impl Fn(&'static str, &'static str, Vec<(&'static str, String)>, ObjRef, bool),
) {
    let (mut mistyped, mut extension) = (Vec::new(), xmp_extension::Findings::default());
    xmp_types::for_each_packet(objs, |object, packet| {
        mistyped.extend(xmp_types::mistyped(packet).into_iter().map(|((name, written), ty)| (object, name, written, ty)));
        extension.add(object, packet);
    });
    for (object, name, written, ty) in mistyped {
        let mut values = vec![("{property}", name.clone()), ("{object}", object.to_string()), ("{type}", ty)];
        if written == name {
            located_issue(
                "6.6.2.3.1",
                "The XMP property {property} in metadata stream {object} should have the value type {type}",
                values,
                object,
                false,
            );
        } else {
            values.push(("{written}", written));
            located_issue(
                "6.6.2.3.1",
                "The XMP property {property} in metadata stream {object}, written {written}, should have the value type {type}",
                values,
                object,
                false,
            );
        }
    }
    report_xmp_extension(extension, located_issue);
}

/// 6.6.2.3.3: what the extension schema descriptions of the metadata streams lack.
fn report_xmp_extension(
    extension: xmp_extension::Findings,
    located_issue: &impl Fn(&'static str, &'static str, Vec<(&'static str, String)>, ObjRef, bool),
) {
    for m in extension.missing {
        let mut values = vec![("{schema}", m.schema), ("{object}", m.object.to_string()), ("{entry}", m.entry)];
        match (m.item, m.empty) {
            (None, false) => located_issue(
                "6.6.2.3.3",
                "The XMP extension schema {schema} in metadata stream {object} has no {entry} entry",
                values,
                m.object,
                false,
            ),
            (None, true) => located_issue(
                "6.6.2.3.3",
                "The XMP extension schema {schema} in metadata stream {object} has an empty {entry} entry",
                values,
                m.object,
                false,
            ),
            (Some(item), false) => {
                values.push(("{item}", item));
                located_issue(
                    "6.6.2.3.3",
                    "The XMP extension schema {schema} in metadata stream {object} describes {item} without a {entry} entry",
                    values,
                    m.object,
                    false,
                );
            }
            (Some(item), true) => {
                values.push(("{item}", item));
                located_issue(
                    "6.6.2.3.3",
                    "The XMP extension schema {schema} in metadata stream {object} describes {item} with an empty {entry} entry",
                    values,
                    m.object,
                    false,
                );
            }
        }
    }
    for c in extension.not_bag {
        let object = c.object;
        if c.found.is_empty() {
            located_issue(
                "6.6.2.3.3",
                "The XMP extension schema container in metadata stream {object} holds no rdf:Bag",
                vec![("{object}", object.to_string())],
                object,
                false,
            );
        } else {
            let values = vec![("{object}", object.to_string()), ("{found}", c.found)];
            located_issue(
                "6.6.2.3.3",
                "The XMP extension schema container in metadata stream {object} holds {found}, not one rdf:Bag",
                values,
                object,
                false,
            );
        }
    }
    for p in extension.prefixes {
        let mut values = vec![("{object}", p.object.to_string()), ("{namespace}", p.namespace.to_owned()), ("{prefix}", p.own.to_owned())];
        if p.written.is_empty() {
            located_issue(
                "6.6.2.3.3",
                "Metadata stream {object} writes the namespace {namespace} without a prefix, not with {prefix}",
                values,
                p.object,
                false,
            );
        } else {
            values.push(("{written}", p.written));
            located_issue(
                "6.6.2.3.3",
                "Metadata stream {object} writes the namespace {namespace} with the prefix {written}, not {prefix}",
                values,
                p.object,
                false,
            );
        }
    }
}

/// 6.2.3 and 6.2.4.3: the output intent device colour needs.
fn check_output_intent(
    doc: &Document,
    objs: &[(ObjRef, std::sync::Arc<Object>)],
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    let used = uses_device_colour(doc, objs);
    if used.incomplete {
        issue("6.2.3", "Some content could not be read for device colour", None, None, false);
    }
    match pdfa_intent_profile(doc) {
        None if used.any() => {
            issue("6.2.3", "Device colour is used, but there is no PDF/A output intent", None, None, !used.cmyk);
            if used.cmyk {
                issue("6.2.4.3", "DeviceCMYK is used: it needs a CMYK output intent (not added automatically)", None, None, false);
            }
        }
        // 6.2.4.3: DeviceRGB needs an RGB output intent and DeviceCMYK a CMYK one (#667).
        Some(n) => {
            if used.cmyk && !used.default_cmyk && n != Some(4) {
                issue("6.2.4.3", "DeviceCMYK is used, but the PDF/A output intent isn't a CMYK profile", None, None, false);
            }
            if used.rgb && !used.default_rgb && n != Some(3) {
                issue("6.2.4.3", "DeviceRGB is used, but the PDF/A output intent isn't an RGB profile", None, None, false);
            }
        }
        None => {}
    }
}

fn check_catalog_actions(doc: &Document, issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool)) {
    // 6.1.3 / 6.6.1: catalog actions.
    let cat = catalog(doc);
    if cat.get(b"AA").is_some() {
        issue("6.5.2", "The document has additional actions (/AA)", None, None, true);
    }
    if let Some(names) = cat.get(b"Names").map(|n| doc.resolve(n))
        && names.as_dict().is_some_and(|n| n.get(b"JavaScript").is_some())
    {
        issue("6.5.1", "The document has document-level JavaScript", None, None, true);
    }
    if let Some(af) = cat.get(b"AcroForm").map(|a| doc.resolve(a))
        && af.as_dict().is_some_and(|a| matches!(a.get(b"NeedAppearances"), Some(Object::Bool(true))))
    {
        issue("6.4.1", "The form asks viewers to make appearances (NeedAppearances)", None, None, true);
    }
}

/// Whether something the page `page` paints with can paint transparently: a graphics state with
/// a soft mask, a constant alpha (`/CA`, `/ca`) below 1 or a blend mode other than `Normal` or
/// `Compatible`, or an image with a soft mask. `page` is a page dictionary with its inherited
/// attributes filled in, as [`pdfcraft_model::pages`] lists it.
///
/// The search is the one PDF/A verification makes (ISO 32000-1 11.6.4.4 to 11.6.6): through the
/// page's resources, the form XObjects, tiling patterns and Type 3 fonts they hold, and its
/// annotations' appearance streams, within the same budgets, so a page that nests deeper than
/// those reports what was found within them. A resource the page holds counts whether or not its
/// content uses it. Unlike PDF/A, a transparency group on its own doesn't count: opaque content
/// with normal blending looks the same inside one as without it, and many producers (Microsoft
/// Word among them) give every page a group.
pub fn page_uses_transparency(doc: &Document, page: &Dict) -> bool {
    transparency::page_painting(doc, page, &mut transparency::Shared::default()).paints_transparently
}

fn check_transparency(
    doc: &Document,
    pages: &[pdfcraft_model::Page],
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    // 6.2.10: blend modes are those ISO 32000-1 defines, and without a PDF/A output intent (one with
    // a profile) a page with transparency names a blending colour space.
    let intent = pdfa_intent_has_profile(doc);
    // Pages share resources, forms and fonts: what one page found under them, the next takes as is.
    let mut shared = transparency::Shared::default();
    for (i, p) in pages.iter().enumerate() {
        let painting = transparency::page_painting(doc, &p.dict, &mut shared);
        for name in painting.unknown_blend_modes {
            issue("6.2.10", "A graphics state uses the blend mode {}, which ISO 32000-1 doesn't define", Some(name), Some(i), false);
        }
        if painting.transparency && !intent && !transparency::page_names_blending_space(doc, &p.dict) {
            let n = Some((i + 1).to_string());
            issue("6.2.10", "Page {} has transparency but no device-independent blending colour space or PDF/A output intent", n, Some(i), false);
        }
    }
}

fn check_limits(
    doc: &Document,
    objs: &[(ObjRef, std::sync::Arc<Object>)],
    pages: &[pdfcraft_model::Page],
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    // 6.1.13: the implementation limits of ISO 32000-1 Annex C.
    let over = limits::exceeded(doc, objs, &referenced_content(doc, objs));
    if over.int {
        issue("6.1.13", "An integer is outside the 32-bit range", None, None, false);
    }
    if over.real {
        issue("6.1.13", "A real number is outside ±3.403 × 10³⁸, or nonzero but within ±1.175 × 10⁻³⁸", None, None, false);
    }
    if over.string {
        issue("6.1.13", "A string is longer than 32767 bytes", None, None, false);
    }
    if limits::cid_over_limit(doc, objs) {
        issue("6.1.13", "A CMap maps a character code to a CID above 65535", None, None, false);
    }
    if over.name {
        issue("6.1.13", "A name is longer than 127 bytes", None, None, false);
    }
    if over.q_depth {
        issue("6.1.13", "Content nests graphics states (q) more than 28 deep", None, None, false);
    }
    for (i, p) in pages.iter().enumerate() {
        if limits::page_box_out_of_range(doc, &p.dict) {
            issue("6.1.13", "Page {} has a boundary smaller than 3 or larger than 14400 units", Some((i + 1).to_string()), Some(i), false);
        }
    }
}

fn check_spots(
    doc: &Document,
    objs: &[(ObjRef, std::sync::Arc<Object>)],
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    // 6.2.4.4: Separation and DeviceN colour spaces.
    let spots = spot::check(doc, objs);
    for name in spots.differing {
        issue("6.2.4.4", "Separation colour spaces named {} differ in their alternate space or tint transform", Some(name), None, false);
    }
    for name in spots.undefined {
        issue("6.2.4.4", "The spot colour {} of a DeviceN colour space isn't in its Colorants dictionary", Some(name), None, false);
    }
}

fn check_graphics_states(doc: &Document, issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool)) {
    // 6.2.5: the extended graphics state.
    let gs = gstate::check(doc);
    if gs.transfer {
        issue("6.2.5", "A graphics state has a transfer function (TR)", None, None, false);
    }
    if gs.transfer2 {
        issue("6.2.5", "A graphics state has a transfer function (TR2) other than Default", None, None, false);
    }
    if gs.phase {
        issue("6.2.5", "A graphics state has a halftone phase (HTP)", None, None, false);
    }
    for kind in gs.halftone_types {
        issue("6.2.5", "A halftone has type {}: only types 1 and 5 are allowed", Some(kind.to_string()), None, false);
    }
    if gs.untyped {
        issue("6.2.5", "A halftone's HalftoneType is missing or isn't an integer", None, None, false);
    }
    if gs.halftone_name {
        issue("6.2.5", "A halftone has a HalftoneName", None, None, false);
    }
    if gs.halftone_transfer {
        issue("6.2.5", "A halftone has a transfer function, which only a non-primary colorant's halftone may have", None, None, false);
    }
    for colorant in gs.missing_transfer {
        issue("6.2.5", "The halftone for the colorant {} has no transfer function", Some(colorant), None, false);
    }
    // 6.2.6: rendering intents, in graphics states and everywhere else.
    for intent in gs.intents {
        issue("6.2.6", "A graphics state has the rendering intent {}, which isn't a standard one", Some(intent), None, false);
    }
    if gs.intent_not_name {
        issue("6.2.6", "A graphics state has a rendering intent that isn't a name", None, None, false);
    }
}

/// 6.2.6: the rendering intents images and content give. Neither can be fixed without rewriting
/// the image or the content.
fn check_intents(
    doc: &Document,
    objs: &[(ObjRef, std::sync::Arc<Object>)],
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    let found = intents::check(doc, objs, &referenced_content(doc, objs));
    for intent in found.image {
        issue("6.2.6", "An image has the rendering intent {}, which isn't a standard one", Some(intent), None, false);
    }
    if found.image_not_name {
        issue("6.2.6", "An image has a rendering intent that isn't a name", None, None, false);
    }
    for intent in found.content {
        issue("6.2.6", "Content sets the rendering intent {}, which isn't a standard one", Some(intent), None, false);
    }
    if found.content_not_name {
        issue("6.2.6", "Content sets a rendering intent that isn't a name", None, None, false);
    }
}

fn check_objects(
    doc: &Document,
    level: Level,
    objects: &[(ObjRef, std::sync::Arc<Object>)],
    drawing: &std::collections::HashSet<ObjRef>,
    page_of: &impl Fn(ObjRef) -> Option<usize>,
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    for (r, o) in objects {
        let Some(d) = dict_of(o) else { continue };
        check_one_object(doc, level, d, o, drawing.contains(r), page_of(*r), issue);
    }
    for (i, p) in pdfcraft_model::pages(doc).into_iter().enumerate() {
        if let Some(a) = p.dict.get(b"Annots").map(|a| doc.resolve(a))
            && let Some(a) = a.as_array()
        {
            for entry in a {
                if let Object::Dict(d) = entry {
                    check_one_object(doc, level, d, entry, false, Some(i), issue);
                }
            }
        }
    }
}

/// Checks a single object against the PDF/A rules for `level`.
fn check_one_object(
    doc: &Document,
    level: Level,
    dict: &Dict,
    object: &Object,
    draws: bool,
    page: Option<usize>,
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    let ty = dict.name(b"Type");
    let subtype = dict.name(b"Subtype");
    check_actions(doc, dict, issue);
    let is_annot = matches!(object, Object::Dict(_)) && is_annotation(doc, dict, ty, subtype, page.is_some());
    if is_annot && check_annotation(doc, dict, subtype, page, issue) {
        // A forbidden annotation stops every later check for its object, as the scan did before
        // it was split into helpers: the rest of its own checks and the form field, font, stream
        // and embedded file below all came after that `continue`.
        return;
    }
    if dict.get(b"FT").is_some() && dict.get(b"AA").is_some() && !is_annot {
        issue("6.5.2", "A form field has additional actions", None, None, true);
    }
    // A Type 0 font's descendant is checked through it.
    if draws && (ty == Some(b"Font") || dict.get(b"BaseFont").is_some() && subtype.is_some()) {
        check_font(doc, dict, issue);
    }
    if let Object::Stream(stream) = object {
        check_stream(doc, stream, subtype, issue);
    }
    if ty == Some(b"Filespec") && dict.get(b"EF").is_some() {
        check_embedded_file(level, dict, issue);
    }
}

fn check_actions(doc: &Document, dict: &Dict, issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool)) {
    let own = (dict.get(b"S").is_some() && is_action(dict)).then_some(dict);
    let direct = [b"A".as_slice(), b"OpenAction"].map(|key| dict.get(key).and_then(|action| action.as_dict()));
    for action in [own].into_iter().chain(direct).flatten() {
        if let Some(name) = chain_forbidden(doc, action) {
            issue("6.5.1", "A {} action isn't allowed", Some(name), None, true);
        }
    }
}

/// Whether `dict` is an annotation dictionary (`/Type /Annot`, or a dictionary with the required
/// `/Subtype` and `/Rect` array entries that either sits in a page's `/Annots` list or carries `/P`).
fn is_annotation(doc: &Document, dict: &Dict, ty: Option<&[u8]>, subtype: Option<&[u8]>, on_page: bool) -> bool {
    ty == Some(b"Annot")
        || (subtype.is_some() && dict.get(b"Rect").is_some_and(|r| doc.resolve(r).as_array().is_some()) && (on_page || dict.get(b"P").is_some()))
}

/// An annotation's flags, `/F` given directly or by reference: 0 without them.
fn annotation_flags(doc: &Document, d: &Dict) -> i64 {
    d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0)
}

fn check_annotation(
    doc: &Document,
    dict: &Dict,
    subtype: Option<&[u8]>,
    page: Option<usize>,
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) -> bool {
    let name = subtype.map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default();
    if subtype.is_some_and(|value| FORBIDDEN_ANNOTS.contains(&value)) {
        issue("6.3.1", "{} annotations aren't allowed", Some(name), page, true);
        return true;
    }
    let flags = annotation_flags(doc, dict);
    if subtype != Some(b"Popup") && (flags & 4 == 0 || flags & (1 | 2 | 32) != 0) {
        issue("6.3.2", "A {} annotation isn't set to print, or is hidden", Some(name.clone()), page, true);
    }
    check_annotation_appearance(doc, dict, subtype, &name, page, issue);
    if dict.get(b"AA").is_some() {
        issue("6.5.2", "A {} annotation has additional actions", Some(name), page, true);
    }
    false
}

fn check_annotation_appearance(
    doc: &Document,
    dict: &Dict,
    subtype: Option<&[u8]>,
    name: &str,
    page: Option<usize>,
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    let has_appearance = dict
        .get(b"AP")
        .map(|appearance| doc.resolve(appearance))
        .and_then(|appearance| appearance.as_dict().cloned())
        .is_some_and(|appearance| appearance.get(b"N").is_some());
    if has_appearance || matches!(subtype, Some(b"Popup") | Some(b"Link")) {
        return;
    }
    let zero_area = dict.get(b"Rect").map(|rect| doc.resolve(rect)).and_then(|rect| rect.as_array().cloned()).is_some_and(|values| {
        let values: Vec<f64> = values.iter().filter_map(|value| doc.resolve(value).as_f64()).collect();
        values.len() == 4 && (values[2] - values[0]).abs() < 1e-6 && (values[3] - values[1]).abs() < 1e-6
    });
    if !zero_area {
        issue("6.3.3", "A {} annotation has no appearance stream", Some(name.to_owned()), page, false);
    }
}

/// Checks a stream's compression filters, external file keys, and image/PostScript subtype rules.
fn check_stream(
    doc: &Document,
    stream: &pdfcraft_cos::Stream,
    subtype: Option<&[u8]>,
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    let filters: Vec<Vec<u8>> = match stream.dict.get(b"Filter").map(|filter| doc.resolve(filter)) {
        Some(filter) => match &*filter {
            Object::Name(name) => vec![name.clone()],
            Object::Array(filters) => filters.iter().filter_map(|filter| doc.resolve(filter).as_name().map(<[u8]>::to_vec)).collect(),
            _ => Vec::new(),
        },
        None => Vec::new(),
    };
    if filters.iter().any(|filter| filter == b"LZWDecode" || filter == b"LZW") {
        issue("6.1.7.2", "A stream uses LZW compression", None, None, false);
    }
    if stream.dict.get(b"F").is_some() || stream.dict.get(b"FFilter").is_some() {
        issue("6.1.7.1", "A stream refers to an external file", None, None, false);
    }
    if subtype == Some(b"Image") {
        if matches!(stream.dict.get(b"Interpolate"), Some(Object::Bool(true))) {
            issue("6.2.8", "An image asks to be interpolated", None, None, true);
        }
        if stream.dict.get(b"Alternates").is_some() || stream.dict.get(b"OPI").is_some() {
            issue("6.2.8", "An image has alternates or OPI information", None, None, true);
        }
    }
    if subtype == Some(b"PS") {
        issue("6.2.9", "PostScript XObjects aren't allowed", None, None, false);
    }
}

fn check_embedded_file(level: Level, dict: &Dict, issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool)) {
    match level {
        Level::A2b => issue("6.8", "Embedded files must be PDF/A files themselves (use PDF/A-3 for others)", None, None, false),
        Level::A3b if dict.get(b"AFRelationship").is_none() => {
            issue("6.8", "An embedded file has no AFRelationship", None, None, true);
        }
        Level::A3b => {}
    }
}

/// Bound on nested Form XObject, Pattern, and Type 3 glyph traversal when finding drawn direct fonts.
const MAX_DIRECT_FONT_DEPTH: usize = 32;
/// Bound on content streams scanned when finding drawn direct fonts.
const MAX_DIRECT_FONT_VISITS: usize = 4096;

/// A resolved `/Resources` dictionary paired with its terminal object reference, if indirect.
#[derive(Clone)]
struct ResourceScope {
    dict: std::sync::Arc<Object>,
    id: Option<ObjRef>,
}

/// Identifies a direct or indirect `/Font` resource table to avoid re-checking shared fonts.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum FontTableKey {
    Resources(ObjRef),
    FontDict(ObjRef),
}

/// Walks reachable page, Form XObject, Pattern, Type 3, and annotation `/AP` streams to check only
/// direct resource font dictionaries selected by `Tf`.
struct DirectFontWalk<'a, F> {
    doc: &'a Document,
    issue: &'a mut F,
    stack: Vec<ObjRef>,
    seen_self: std::collections::HashSet<ObjRef>,
    seen_inherited: std::collections::HashSet<(ObjRef, ObjRef)>,
    seen_type3: std::collections::HashSet<ObjRef>,
    checked_fonts: std::collections::HashSet<(FontTableKey, Vec<u8>)>,
    visits: usize,
}

impl<'a, F> DirectFontWalk<'a, F>
where
    F: FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
{
    fn scope_of(&self, o: &Object) -> Option<ResourceScope> {
        let id = terminal_ref(self.doc, o);
        let dict = self.doc.resolve(o);
        dict.as_dict()?;
        Some(ResourceScope { dict, id })
    }

    fn scan_ref_object(&mut self, obj: &Object, inherited: Option<&ResourceScope>, depth: usize) {
        let stream_ref = terminal_ref(self.doc, obj);
        if let Object::Stream(stream) = &*self.doc.resolve(obj) {
            self.scan_stream(stream_ref, stream, inherited, depth);
        }
    }

    fn scan_stream(&mut self, stream_ref: Option<ObjRef>, stream: &pdfcraft_cos::Stream, inherited: Option<&ResourceScope>, depth: usize) {
        if depth > MAX_DIRECT_FONT_DEPTH || self.visits >= MAX_DIRECT_FONT_VISITS {
            return;
        }
        let own_scope = stream.dict.get(b"Resources").and_then(|r| self.scope_of(r));
        let has_own = own_scope.is_some();
        let active_scope = own_scope.or_else(|| inherited.cloned());
        if let Some(r) = stream_ref {
            if self.stack.contains(&r) {
                return;
            }
            if has_own {
                if !self.seen_self.insert(r) {
                    return;
                }
            } else if let Some(scope_id) = active_scope.as_ref().and_then(|s| s.id)
                && !self.seen_inherited.insert((r, scope_id))
            {
                return;
            }
            self.stack.push(r);
        }
        self.visits += 1;

        if let Some(scope) = active_scope
            && let Ok(data) = stream.decoded()
        {
            self.scan_stream_ops(&data, &scope, depth);
        }

        if stream_ref.is_some() {
            self.stack.pop();
        }
    }

    fn scan_stream_ops(&mut self, data: &[u8], scope: &ResourceScope, depth: usize) {
        let mut used_fonts: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
        let mut used_xobjects: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
        let mut used_patterns: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
        let mut used_gstates: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();

        for op in pdfcraft_content::ops(data) {
            match op.op.as_slice() {
                b"Tf" => {
                    if let Some(name) = op.operands.len().checked_sub(2).and_then(|i| op.name(i)) {
                        used_fonts.insert(name.to_vec());
                    }
                }
                b"Do" => {
                    if let Some(name) = op.last_name() {
                        used_xobjects.insert(name.to_vec());
                    }
                }
                b"scn" | b"SCN" => {
                    if let Some(name) = op.last_name() {
                        used_patterns.insert(name.to_vec());
                    }
                }
                b"gs" => {
                    if let Some(name) = op.last_name() {
                        used_gstates.insert(name.to_vec());
                    }
                }
                _ => {}
            }
        }

        let Some(res_dict) = scope.dict.as_dict() else { return };
        self.check_used_fonts(res_dict, scope, &used_fonts, depth);
        self.follow_used_xobjects(res_dict, scope, &used_xobjects, depth);
        self.follow_used_patterns(res_dict, scope, &used_patterns, depth);
        self.follow_used_gstates(res_dict, scope, &used_gstates, depth);
    }

    fn check_used_fonts(&mut self, res_dict: &Dict, scope: &ResourceScope, used_fonts: &std::collections::BTreeSet<Vec<u8>>, depth: usize) {
        if used_fonts.is_empty() {
            return;
        }
        let Some(fonts_raw) = res_dict.get(b"Font") else { return };
        let font_table_key = terminal_ref(self.doc, fonts_raw).map(FontTableKey::FontDict).or_else(|| scope.id.map(FontTableKey::Resources));
        let fonts_obj = self.doc.resolve(fonts_raw);
        let Some(fonts) = fonts_obj.as_dict() else { return };

        for name in used_fonts {
            let Some(entry) = fonts.get(name) else { continue };
            let entry_ref = terminal_ref(self.doc, entry);
            if let Object::Dict(fd) = entry {
                let first_check = font_table_key.is_none_or(|k| self.checked_fonts.insert((k, name.clone())));
                if first_check && is_font_dict(self.doc, fd) {
                    check_font(self.doc, fd, self.issue);
                }
            }
            if entry_ref.is_none_or(|r| self.seen_type3.insert(r)) {
                let resolved = self.doc.resolve(entry);
                if let Some(fd) = resolved.as_dict()
                    && fd.get(b"Subtype").and_then(|s| self.doc.resolve(s).as_name().map(<[u8]>::to_vec)).as_deref() == Some(b"Type3")
                    && let Some(procs) = fd.get(b"CharProcs").map(|c| self.doc.resolve(c))
                    && let Some(procs) = procs.as_dict()
                {
                    let child_scope = fd.get(b"Resources").and_then(|r| self.scope_of(r)).unwrap_or_else(|| scope.clone());
                    for (_, proc_obj) in procs.iter() {
                        self.scan_ref_object(proc_obj, Some(&child_scope), depth + 1);
                    }
                }
            }
        }
    }

    fn follow_used_xobjects(&mut self, res_dict: &Dict, scope: &ResourceScope, used_xobjects: &std::collections::BTreeSet<Vec<u8>>, depth: usize) {
        if used_xobjects.is_empty() {
            return;
        }
        let Some(xobjs) = res_dict.get(b"XObject").map(|x| self.doc.resolve(x)) else { return };
        let Some(xobjs) = xobjs.as_dict() else { return };
        for name in used_xobjects {
            let Some(entry) = xobjs.get(name) else { continue };
            let r = terminal_ref(self.doc, entry);
            if let Object::Stream(stream) = &*self.doc.resolve(entry)
                && is_content(&stream.dict)
            {
                self.scan_stream(r, stream, Some(scope), depth + 1);
            }
        }
    }

    fn follow_used_patterns(&mut self, res_dict: &Dict, scope: &ResourceScope, used_patterns: &std::collections::BTreeSet<Vec<u8>>, depth: usize) {
        if used_patterns.is_empty() {
            return;
        }
        let Some(pats) = res_dict.get(b"Pattern").map(|p| self.doc.resolve(p)) else { return };
        let Some(pats) = pats.as_dict() else { return };
        for name in used_patterns {
            let Some(entry) = pats.get(name) else { continue };
            let r = terminal_ref(self.doc, entry);
            if let Object::Stream(stream) = &*self.doc.resolve(entry)
                && stream.dict.get(b"PatternType").and_then(|v| self.doc.resolve(v).as_int()) == Some(1)
            {
                self.scan_stream(r, stream, Some(scope), depth + 1);
            }
        }
    }

    fn follow_used_gstates(&mut self, res_dict: &Dict, scope: &ResourceScope, used_gstates: &std::collections::BTreeSet<Vec<u8>>, depth: usize) {
        if used_gstates.is_empty() {
            return;
        }
        let Some(gstates) = res_dict.get(b"ExtGState").map(|g| self.doc.resolve(g)) else { return };
        let Some(gstates) = gstates.as_dict() else { return };
        for name in used_gstates {
            let Some(gs_obj) = gstates.get(name).map(|g| self.doc.resolve(g)) else { continue };
            let Some(smask) = gs_obj.as_dict().and_then(|d| d.get(b"SMask")).map(|m| self.doc.resolve(m)) else { continue };
            let Some(group) = smask.as_dict().and_then(|m| m.get(b"G")) else { continue };
            self.scan_ref_object(group, Some(scope), depth + 1);
        }
    }
}

/// Whether `fd` is a PDF font dictionary.
fn is_font_dict(doc: &Document, fd: &Dict) -> bool {
    fd.get(b"Type").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Font")) || fd.get(b"Subtype").is_some() || fd.get(b"BaseFont").is_some()
}

/// Checks direct font dictionaries in `/Resources /Font` tables only when selected by `Tf` in a
/// reachable page content stream, Form XObject, Pattern, Type 3 glyph stream, or annotation `/AP`.
fn check_direct_resource_fonts(
    doc: &Document,
    pages: &[pdfcraft_model::Page],
    issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool),
) {
    let mut walk = DirectFontWalk {
        doc,
        issue,
        stack: Vec::new(),
        seen_self: std::collections::HashSet::new(),
        seen_inherited: std::collections::HashSet::new(),
        seen_type3: std::collections::HashSet::new(),
        checked_fonts: std::collections::HashSet::new(),
        visits: 0,
    };
    for page in pages {
        let page_scope = page.dict.get(b"Resources").and_then(|r| walk.scope_of(r));
        if let Some(contents) = page.dict.get(b"Contents") {
            let resolved = doc.resolve(contents);
            match &*resolved {
                Object::Stream(stream) => walk.scan_stream(terminal_ref(doc, contents), stream, page_scope.as_ref(), 0),
                Object::Array(items) => {
                    for item in items {
                        walk.scan_ref_object(item, page_scope.as_ref(), 0);
                    }
                }
                _ => {}
            }
        }
        if let Some(annots) = page.dict.get(b"Annots").map(|a| doc.resolve(a))
            && let Some(annots) = annots.as_array()
        {
            for entry in annots {
                let resolved_annot = doc.resolve(entry);
                let Some(ap) = resolved_annot.as_dict().and_then(|d| d.get(b"AP")).map(|ap| doc.resolve(ap)) else { continue };
                let Some(ap) = ap.as_dict() else { continue };
                for (_, appearance) in ap.iter() {
                    let app_ref = terminal_ref(doc, appearance);
                    match &*doc.resolve(appearance) {
                        Object::Stream(stream) => walk.scan_stream(app_ref, stream, None, 0),
                        Object::Dict(states) => {
                            for (_, state) in states.iter() {
                                walk.scan_ref_object(state, None, 0);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn check_font(doc: &Document, d: &Dict, issue: &mut impl FnMut(&'static str, &'static str, Option<String>, Option<usize>, bool)) {
    let sub = d.get(b"Subtype").and_then(|s| doc.resolve(s).as_name().map(<[u8]>::to_vec));
    if sub.as_deref() == Some(b"Type3") {
        return;
    }
    let name = d.get(b"BaseFont").and_then(|n| doc.resolve(n).as_name().map(|n| String::from_utf8_lossy(n).into_owned()));
    let descriptor = if sub.as_deref() == Some(b"Type0") {
        d.get(b"DescendantFonts")
            .map(|x| doc.resolve(x))
            .and_then(|a| a.as_array().and_then(|a| a.first().cloned()))
            .map(|f| doc.resolve(&f))
            .and_then(|f| f.as_dict().and_then(|fd| fd.get(b"FontDescriptor").cloned()))
    } else {
        d.get(b"FontDescriptor").cloned()
    };
    let embedded = descriptor
        .map(|fd| doc.resolve(&fd))
        .and_then(|fd| fd.as_dict().cloned())
        .is_some_and(|fd| fd.get(b"FontFile").is_some() || fd.get(b"FontFile2").is_some() || fd.get(b"FontFile3").is_some());
    if !embedded {
        // A font the document doesn't name gets a sentence of its own, rather than the word for
        // "a font" put where a name goes, which read badly even in English.
        match name {
            Some(n) => issue("6.2.11.4", "The font {} isn't embedded", Some(n), None, false),
            None => issue("6.2.11.4", "A font isn't embedded", None, None, false),
        }
    }
}

fn info(doc: &Document, key: &str) -> Option<String> {
    let i = doc.trailer().get(b"Info").map(|i| doc.resolve(i))?;
    i.as_dict()?.get(key.as_bytes()).and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text()))
}

/// What [`convert`] did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub fixed: Vec<String>,
    /// Problems left (the document isn't conforming while any remain).
    pub remaining: Vec<Issue>,
}

/// Whether a dictionary with an `/S` entry is an action (not a structure element or the like).
fn is_action(d: &Dict) -> bool {
    match d.name(b"Type") {
        Some(t) => t == b"Action",
        None => !(d.get(b"P").is_some() && d.get(b"K").is_some()),
    }
}

/// How many actions one action and the `/Next` actions written inside it may hold before the
/// whole chain counts as forbidden, since it can't be checked.
const MAX_ACTION_CHAIN: usize = 1024;

/// The first forbidden action type in the action `a` or in the actions written directly in its
/// `/Next` (ISO 32000-2 12.6.2: a dictionary or an array of them, which may be an object of its
/// own). An action `/Next` refers to is an object of its own, checked and removed as one.
fn chain_forbidden(doc: &Document, a: &Dict) -> Option<String> {
    let mut read = 0;
    let mut seen = std::collections::HashSet::new();
    // Objects `/Next` refers to (an action, or an array of them), each read once and borrowed:
    // one array shared by many chains is not copied per chain.
    let mut held: Vec<std::sync::Arc<Object>> = Vec::new();
    if let Some(s) = walk_chain(doc, a, &mut read, &mut seen, &mut held) {
        return Some(s);
    }
    while let Some(o) = held.pop() {
        let dicts: Vec<&Dict> = match &*o {
            Object::Dict(d) => vec![d],
            Object::Array(list) => {
                // An array read is work too, with its entries: a chain of arrays alone must
                // still reach the limit.
                read = read.saturating_add(1 + list.len().min(MAX_ACTION_CHAIN));
                if read > MAX_ACTION_CHAIN {
                    return Some("too deeply chained".into());
                }
                // More than the chain limit can't be read anyway.
                hold_referenced(doc, list, &mut seen, &mut held);
                list.iter().filter_map(Object::as_dict).take(MAX_ACTION_CHAIN).collect()
            }
            _ => continue,
        };
        for d in dicts {
            if let Some(s) = walk_chain(doc, d, &mut read, &mut seen, &mut held) {
                return Some(s);
            }
        }
    }
    None
}

/// Queue the objects the references in a `/Next` array name, each once.
fn hold_referenced(doc: &Document, list: &[Object], seen: &mut std::collections::HashSet<ObjRef>, held: &mut Vec<std::sync::Arc<Object>>) {
    for r in list.iter().filter_map(Object::as_ref).take(MAX_ACTION_CHAIN) {
        if seen.insert(r) {
            // Resolved through any alias: a reference to a reference names its object's value.
            held.push(doc.resolve(&Object::Ref(r)));
        }
    }
}

/// [`chain_forbidden`] for the actions reachable from `a` through direct `/Next` entries. What
/// an indirect `/Next`, or a reference inside a `/Next` array, names goes to `held`.
fn walk_chain(
    doc: &Document,
    a: &Dict,
    read: &mut usize,
    seen: &mut std::collections::HashSet<ObjRef>,
    held: &mut Vec<std::sync::Arc<Object>>,
) -> Option<String> {
    let mut stack = vec![a];
    while let Some(d) = stack.pop() {
        *read += 1;
        if *read > MAX_ACTION_CHAIN {
            return Some("too deeply chained".into());
        }
        if let Some(s) = action_forbidden(doc, d) {
            return Some(s);
        }
        match d.get(b"Next") {
            Some(Object::Dict(next)) => stack.push(next),
            Some(Object::Array(list)) => {
                *read = read.saturating_add(list.len().min(MAX_ACTION_CHAIN));
                // A wide array is refused before any of it is queued.
                if *read > MAX_ACTION_CHAIN {
                    return Some("too deeply chained".into());
                }
                hold_referenced(doc, list, seen, held);
                stack.extend(list.iter().filter_map(Object::as_dict));
            }
            Some(Object::Ref(r)) if seen.insert(*r) => held.push(doc.resolve(&Object::Ref(*r))),
            _ => {}
        }
    }
    None
}

/// The forbidden kind of the action `d` itself, if it is one: a forbidden type, or a Named
/// action for anything but the four of [`NAMED_ACTIONS`]. The type and the name may each be given
/// directly or by reference.
fn action_forbidden(doc: &Document, d: &Dict) -> Option<String> {
    let s = doc.resolve(d.get(b"S")?);
    let s = s.as_name()?;
    if FORBIDDEN_ACTIONS.contains(&s) {
        return Some(String::from_utf8_lossy(s).into_owned());
    }
    let n = d.get(b"N").map(|n| doc.resolve(n));
    match n.as_deref().and_then(Object::as_name) {
        _ if s != b"Named" => None,
        Some(n) if NAMED_ACTIONS.contains(&n) => None,
        Some(n) => Some(format!("Named {}", String::from_utf8_lossy(n))),
        None => Some("Named".into()),
    }
}

/// Whether `o` is (or refers to) a forbidden action or one chaining to it, or to nothing.
fn forbidden(doc: &Document, o: &Object) -> bool {
    match &*doc.resolve(o) {
        Object::Dict(a) => chain_forbidden(doc, a).is_some(),
        Object::Null => true,
        _ => false,
    }
}

fn strip_actions(doc: &Document, d: &mut Dict) -> bool {
    let mut changed = d.remove(b"AA").is_some();
    if d.get(b"A").is_some_and(|a| forbidden(doc, a)) {
        d.remove(b"A");
        changed = true;
    }
    changed
}

/// Take the annotations `gone` off every page that lists them, each page's list rewritten once, and
/// replace their indirect objects with `Null`.
fn remove_from_pages(doc: &mut Document, gone: &std::collections::HashSet<ObjRef>) -> Result<(), pdfcraft_cos::CosError> {
    if gone.is_empty() {
        return Ok(());
    }
    for p in pdfcraft_model::pages(doc) {
        let annots = p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        let listed = |a: &Object| a.as_ref().is_some_and(|r| gone.contains(&r));
        if annots.iter().any(listed) {
            let kept: Vec<Object> = annots.into_iter().filter(|a| !listed(a)).collect();
            doc.update_dict(p.obj, |pd| pd.set(b"Annots".to_vec(), Object::Array(kept)))?;
        }
    }
    for r in gone {
        doc.set(*r, Object::Null);
    }
    Ok(())
}

/// Collects every indirect annotation reference listed in any page's `/Annots` array.
fn page_annot_refs(doc: &Document) -> std::collections::HashSet<ObjRef> {
    let mut refs = std::collections::HashSet::new();
    for p in pdfcraft_model::pages(doc) {
        if let Some(a) = p.dict.get(b"Annots").map(|a| doc.resolve(a))
            && let Some(a) = a.as_array()
        {
            refs.extend(a.iter().filter_map(Object::as_ref));
        }
    }
    refs
}

fn fix_annot_or_field(doc: &Document, nd: &mut Dict, is_annot: bool, sub: Option<&[u8]>, actions: &mut usize, flags: &mut usize) -> bool {
    let mut changed = strip_actions(doc, nd);
    *actions += changed as usize;
    if is_annot && sub != Some(b"Popup") {
        let f = annotation_flags(doc, nd);
        let want = (f | 4) & !(1 | 2 | 32);
        if want != f {
            nd.set(b"F".to_vec(), Object::Int(want));
            *flags += 1;
            changed = true;
        }
    }
    changed
}

fn convert_direct_page_annots(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    actions: &mut usize,
    flags: &mut usize,
    removed: &mut usize,
) -> Result<(), pdfcraft_cos::CosError> {
    let Some(annots) = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()) else {
        return Ok(());
    };
    if !annots.iter().any(|a| a.as_dict().is_some()) {
        return Ok(());
    }
    let mut kept = Vec::with_capacity(annots.len());
    let mut changed = false;
    for entry in annots {
        let Object::Dict(mut nd) = entry else {
            kept.push(entry);
            continue;
        };
        let ty = nd.name(b"Type").map(<[u8]>::to_vec);
        let sub = nd.name(b"Subtype").map(<[u8]>::to_vec);
        let is_annot = is_annotation(doc, &nd, ty.as_deref(), sub.as_deref(), true);
        if is_annot && sub.as_deref().is_some_and(|s| FORBIDDEN_ANNOTS.contains(&s)) {
            *removed += 1;
            changed = true;
            continue;
        }
        if is_annot || nd.get(b"FT").is_some() {
            changed |= fix_annot_or_field(doc, &mut nd, is_annot, sub.as_deref(), actions, flags);
        }
        kept.push(Object::Dict(nd));
    }
    if changed {
        doc.update_dict(page.obj, |pd| pd.set(b"Annots".to_vec(), Object::Array(kept)))?;
    }
    Ok(())
}

/// Make `doc` conform to `level` as far as possible, then re-check it. The XMP identification
/// is kept only when that check finds nothing; otherwise the earlier metadata is put back and
/// the problems returned are those of the document as left.
pub fn convert(doc: &mut Document, level: Level) -> Result<Report, pdfcraft_cos::CosError> {
    let mut fixed = Vec::new();
    if doc.trailer().get(b"Encrypt").is_some() {
        doc.remove_encryption();
        fixed.push("Removed encryption".into());
    }
    // A full save writes the header afresh, with the version it keeps and a binary comment.
    fixed.extend(header::rewrite(doc));
    fixed.extend(trailer::fix(doc));
    let root = doc.root().ok_or(pdfcraft_cos::CosError::Syntax { offset: 0, detail: "no catalog".into() })?;
    // Catalog: actions, JavaScript, NeedAppearances, output intent, metadata.
    let mut cat = catalog(doc);
    if cat.remove(b"AA").is_some() {
        fixed.push("Removed the document's additional actions".into());
    }
    if let Some(oa) = cat.get(b"OpenAction").cloned()
        && matches!(&*doc.resolve(&oa), Object::Dict(_))
        && forbidden(doc, &oa)
    {
        cat.remove(b"OpenAction");
        fixed.push("Removed the open action".into());
    }
    if let Some(mut names) = cat.get(b"Names").map(|n| doc.resolve(n)).and_then(|n| n.as_dict().cloned())
        && names.remove(b"JavaScript").is_some()
    {
        cat.set(b"Names".to_vec(), Object::Dict(names));
        fixed.push("Removed document-level JavaScript".into());
    }
    if let Some(Object::Ref(af)) = cat.get(b"AcroForm").cloned() {
        let mut changed = false;
        doc.update_dict(af, |a| changed = a.remove(b"NeedAppearances").is_some())?;
        if changed {
            fixed.push("Cleared NeedAppearances".into());
        }
    } else if let Some(Object::Dict(mut af)) = cat.get(b"AcroForm").cloned()
        && af.remove(b"NeedAppearances").is_some()
    {
        cat.set(b"AcroForm".to_vec(), Object::Dict(af));
        fixed.push("Cleared NeedAppearances".into());
    }
    // An sRGB output intent describes RGB and gray content only: a document with CMYK content
    // needs a CMYK output condition, which only the user can choose (#667). Content that could
    // not all be read may hold CMYK too, so it gets none either.
    let colour = uses_device_colour(doc, &objects(doc));
    if !has_pdfa_intent(doc) && !colour.cmyk && !colour.incomplete {
        let mut icc = Dict::new();
        icc.set(b"N".to_vec(), Object::Int(3));
        let profile = doc.add(Object::Stream(Stream::flate(icc, &icc::srgb())));
        let mut oi = Dict::new();
        oi.set(b"Type".to_vec(), Object::name("OutputIntent"));
        oi.set(b"S".to_vec(), Object::name("GTS_PDFA1"));
        oi.set(b"OutputConditionIdentifier".to_vec(), PdfString::text("sRGB IEC61966-2.1"));
        oi.set(b"Info".to_vec(), PdfString::text("sRGB IEC61966-2.1"));
        oi.set(b"DestOutputProfile".to_vec(), Object::Ref(profile));
        let mut list = cat.get(b"OutputIntents").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
        list.push(Object::Dict(oi));
        cat.set(b"OutputIntents".to_vec(), Object::Array(list));
        fixed.push("Added an sRGB output intent".into());
    }
    // The catalog's metadata as it was, put back if problems remain: the claim is written only
    // for a file that then passes the checks (#6845).
    let earlier_metadata = cat.get(b"Metadata").cloned();
    let x = xmp::packet(doc, level);
    let mut md = Dict::new();
    md.set(b"Type".to_vec(), Object::name("Metadata"));
    md.set(b"Subtype".to_vec(), Object::name("XML"));
    // Metadata stays uncompressed so other tools can find it.
    let m = doc.add(Object::Stream(Stream::from_raw(md, x.into_bytes())));
    cat.set(b"Metadata".to_vec(), Object::Ref(m));
    fixed.push(format!("Identified the file as {} in its XMP metadata", level.label()));
    doc.update_dict(root, |c| *c = cat)?;

    // Pages, annotations, fields, images, embedded files.
    let (mut actions, mut flags, mut images, mut removed, mut files) = (0, 0, 0, 0, 0);
    let page_annots = page_annot_refs(doc);
    for p in pdfcraft_model::pages(doc) {
        let mut changed = false;
        doc.update_dict(p.obj, |d| changed = d.remove(b"AA").is_some())?;
        actions += changed as usize;
        convert_direct_page_annots(doc, &p, &mut actions, &mut flags, &mut removed)?;
    }
    let mut forbidden_annots = std::collections::HashSet::new();
    for (r, o) in objects(doc) {
        let Some(d) = dict_of(&o).cloned() else { continue };
        let ty = d.name(b"Type").map(<[u8]>::to_vec);
        let sub = d.name(b"Subtype").map(<[u8]>::to_vec);
        let is_annot = matches!(&*o, Object::Dict(_))
            // A widget is an annotation whether or not it says `/Type /Annot` (the form reader
            // finds it by its field), so its actions go the same way.
            && (is_annotation(doc, &d, ty.as_deref(), sub.as_deref(), page_annots.contains(&r)) || sub.as_deref() == Some(b"Widget"));
        if is_annot && sub.as_deref().is_some_and(|s| FORBIDDEN_ANNOTS.contains(&s)) {
            // Taken off its page below, all of them in one pass over the pages.
            forbidden_annots.insert(r);
            removed += 1;
            continue;
        }
        if matches!(&*o, Object::Dict(_)) && (is_annot || d.get(b"FT").is_some()) {
            let mut nd = d.clone();
            if fix_annot_or_field(doc, &mut nd, is_annot, sub.as_deref(), &mut actions, &mut flags) {
                doc.set_existing(r, Object::Dict(nd))?;
            }
            continue;
        }
        if let Object::Stream(s) = &*o
            && sub.as_deref() == Some(b"Image")
        {
            let mut ns = s.clone();
            let mut changed = false;
            if matches!(ns.dict.get(b"Interpolate"), Some(Object::Bool(true))) {
                ns.dict.set(b"Interpolate".to_vec(), Object::Bool(false));
                changed = true;
            }
            changed |= ns.dict.remove(b"Alternates").is_some();
            changed |= ns.dict.remove(b"OPI").is_some();
            if changed {
                doc.set_existing(r, Object::Stream(ns))?;
                images += 1;
            }
            continue;
        }
        if level == Level::A3b && ty.as_deref() == Some(b"Filespec") && d.get(b"EF").is_some() && d.get(b"AFRelationship").is_none() {
            let mut nd = d.clone();
            nd.set(b"AFRelationship".to_vec(), Object::name("Unspecified"));
            doc.set_existing(r, Object::Dict(nd))?;
            files += 1;
        }
    }
    remove_from_pages(doc, &forbidden_annots)?;
    // Forbidden actions left as objects of their own, or chained to by one, and those written
    // directly in an /A elsewhere (an outline item's, say).
    for (r, o) in objects(doc) {
        let Object::Dict(d) = &*o else { continue };
        if d.get(b"S").is_some() && is_action(d) && chain_forbidden(doc, d).is_some() {
            doc.set_existing(r, Object::Null)?;
            actions += 1;
        } else if let Some(Object::Dict(a)) = d.get(b"A")
            && chain_forbidden(doc, a).is_some()
        {
            let mut nd = d.clone();
            nd.remove(b"A");
            doc.set_existing(r, Object::Dict(nd))?;
            actions += 1;
        }
    }
    for (n, what) in [
        (actions, "removed forbidden or additional actions"),
        (flags, "set annotations to print and show"),
        (images, "cleared image interpolation and alternates"),
        (removed, "removed multimedia annotations"),
        (files, "marked embedded files' relationship"),
    ] {
        if n > 0 {
            fixed.push(format!("{n}: {what}"));
        }
    }
    // Checked with the identification in place, to learn whether the file can carry it.
    let mut remaining = verify(doc, level);
    if !remaining.is_empty() {
        // Archives trust the identification, so a file that doesn't conform must not carry one
        // this run wrote (#6845): the catalog keeps the metadata it had before.
        doc.update_dict(root, |c| match earlier_metadata {
            Some(earlier) => c.set(b"Metadata".to_vec(), earlier),
            None => {
                c.remove(b"Metadata");
            }
        })?;
        doc.free(m);
        let claim = format!("Identified the file as {} in its XMP metadata", level.label());
        fixed.retain(|f| *f != claim);
        // The list is taken from the document as it now is, without the identification a failed
        // conversion takes back, so it names every problem the saved file has. When nothing
        // remained the document is unchanged and the first check stands.
        remaining = verify(doc, level);
    }
    Ok(Report { fixed, remaining })
}

#[cfg(test)]
mod tests;
