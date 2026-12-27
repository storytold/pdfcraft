// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Unembed fonts: take the embedded program out of simple fonts a reader can substitute from the
//! font dictionary alone (ISO 32000-2 §9.5, §9.8.1), to make the file smaller.
//!
//! Only a Type 1, multiple master or TrueType font whose codes reach glyphs through a standard
//! encoding is unembedded. Every other font is listed with the reason it stays:
//! - Type 3 fonts draw with content streams, and composite fonts reach glyphs by CID, which no
//!   installed font is guaranteed to share;
//! - a symbolic font without a standard encoding, and any font without one, use the
//!   program's own built-in encoding, which leaves with the program;
//! - a TrueType font not marked non-symbolic, or marked symbolic, reaches glyphs through the program's `cmap` whatever its
//!   `/Encoding` says (§9.6.6.4);
//! - a font whose `/Differences` names a glyph outside the standard Latin character set
//!   (Annex D) has codes only its program can resolve;
//! - a font without `/Widths` would be laid out with the substitute's widths;
//! - a font written directly in a resource dictionary, or whose descriptor is written directly in
//!   the font, or is also used by a font that stays, can't be changed alone.
//!
//! An unembedded font keeps its widths, descriptor metrics, `/Encoding` and `/ToUnicode`, so text
//! keeps its place and stays searchable; content streams are not touched. The program key, and
//! `/CIDSet` and `/CharSet` (which describe the program's glyphs), are removed. The subset tag
//! (§9.9.2) is taken off `/BaseFont` and the descriptor's `/FontName` (which must match, §9.8.1)
//! unless asked to keep it, since a tagged name matches no installed font.
//!
//! The program itself goes on the next full save, once nothing refers to it; one shared with a
//! font that stays, or referred to by any other entry, is kept, and not counted as freed. Each
//! program is decoded once per plan, all of them within [`MAX_DECODED`] together. PDF/A,
//! PDF/UA and PDF/X require embedded fonts.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, MAX_DECODED, ObjRef, Object};

use crate::OptimizeError;

/// The keys of a descriptor that hold a font program (§9.9.1); at most one is present.
const PROGRAM_KEYS: [&[u8]; 3] = [b"FontFile", b"FontFile2", b"FontFile3"];

/// Encodings a substitute font maps codes through without the program (Annex D).
const STANDARD_ENCODINGS: [&[u8]; 3] = [b"WinAnsiEncoding", b"MacRomanEncoding", b"StandardEncoding"];

/// The descriptor flag for a font whose glyphs are outside the standard Latin set (§9.8.2).
const SYMBOLIC: i64 = 1 << 2;

/// The descriptor flag for a font whose glyphs are all in the standard Latin set (§9.8.2).
const NONSYMBOLIC: i64 = 1 << 5;

/// Which fonts to unembed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// The fonts by `/BaseFont`, with or without its subset tag (case-sensitive); `None` for every
    /// font that can be unembedded. A name that fits fonts whose names differ in bytes that are not
    /// text is refused (see [`Plan::ambiguous`]).
    pub fonts: Option<Vec<String>>,
    /// Leave subset tags on the names.
    pub keep_subset_tag: bool,
}

/// Why a font keeps its program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Type3,
    Composite,
    SymbolicEncoding,
    SymbolicTrueType,
    ImplicitBaseEncoding,
    NonstandardGlyphNames,
    NoWidths,
    ProgramUnreadable,
    UnknownSubtype,
    FontNotIndirect,
    DescriptorNotIndirect,
    DescriptorShared,
}

impl Refusal {
    /// A stable token for scripts.
    pub fn token(self) -> &'static str {
        match self {
            Self::Type3 => "type3",
            Self::Composite => "composite",
            Self::SymbolicEncoding => "symbolic-encoding",
            Self::SymbolicTrueType => "symbolic-truetype",
            Self::ImplicitBaseEncoding => "implicit-base-encoding",
            Self::NonstandardGlyphNames => "nonstandard-glyph-names",
            Self::NoWidths => "no-widths",
            Self::ProgramUnreadable => "program-unreadable",
            Self::UnknownSubtype => "unknown-subtype",
            Self::FontNotIndirect => "font-not-indirect",
            Self::DescriptorNotIndirect => "descriptor-not-indirect",
            Self::DescriptorShared => "descriptor-shared",
        }
    }

    /// The reason in words.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Type3 => "a Type 3 font draws its glyphs with content in the file",
            Self::Composite => "a composite font reaches its glyphs by CID, which a substitute need not share",
            Self::SymbolicEncoding => "a symbolic font without a standard encoding uses the program's own encoding",
            Self::SymbolicTrueType => {
                "a TrueType font not marked non-symbolic, or marked symbolic, draws through its program's own character map, whatever its /Encoding"
            }
            Self::ImplicitBaseEncoding => {
                "it names no standard encoding, as /Encoding or its /BaseEncoding, so its codes start from the program's own"
            }
            Self::NonstandardGlyphNames => "its /Differences names glyphs outside the standard Latin set, which only its program can resolve",
            Self::NoWidths => "without /Widths the text would take the substitute's widths",
            Self::ProgramUnreadable => "its font program or descriptor can't be read within the decoding limit",
            Self::UnknownSubtype => "its font type isn't one that can be substituted",
            Self::FontNotIndirect => "the font is written directly in a resource dictionary",
            Self::DescriptorNotIndirect => "its descriptor is written directly in the font",
            Self::DescriptorShared => "its descriptor is also used by a font that keeps its program",
        }
    }
}

/// What happens to one font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Unembed,
    NotEmbedded,
    /// A list of names was given without this font's.
    NotSelected,
    Refused(Refusal),
}

/// One font the document uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontPlan {
    /// The font dictionary; `None` when it is written directly in a resource dictionary.
    pub font: Option<ObjRef>,
    /// `/BaseFont` as it is now.
    pub name: String,
    /// `/Subtype`.
    pub subtype: String,
    pub outcome: Outcome,
    /// The name without its subset tag, when unembedding takes the tag off.
    pub renamed_to: Option<String>,
    /// The stored size of the embedded program, a composite font's included (0 when there is none).
    pub program_bytes: u64,
    /// Nothing else refers to the program once unembedded, so a full save drops it.
    pub freed: bool,
}

/// What [`unembed`] does, or did, to each font.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Every font the document uses, indirect ones by object number, then direct ones.
    pub fonts: Vec<FontPlan>,
    /// Requested names no font has.
    pub unmatched: Vec<String>,
    /// Requested names that, read as text, fit fonts whose names are different bytes (a name that
    /// is not UTF-8 reads as `U+FFFD` in its place). [`unembed`] refuses them before it changes anything.
    pub ambiguous: Vec<String>,
    /// The stored size of the programs a full save drops, each counted once; 0 when the selection
    /// is refused ([`Plan::applicable`]), since nothing is dropped then.
    pub bytes_freed: u64,
    /// What `bytes_freed` would be if the selection were not refused.
    pub candidate_bytes_freed: u64,
}

impl Plan {
    /// Whether [`unembed`] can run on this selection: false when a requested name is ambiguous,
    /// which refuses the whole selection.
    pub fn applicable(&self) -> bool {
        self.ambiguous.is_empty()
    }

    /// How many fonts are unembedded: 0 when the selection is refused.
    pub fn unembedded(&self) -> usize {
        if self.applicable() { self.candidates() } else { 0 }
    }

    /// How many fonts are marked [`Outcome::Unembed`], whether or not the selection is refused.
    pub fn candidates(&self) -> usize {
        self.fonts.iter().filter(|f| f.outcome == Outcome::Unembed).count()
    }
}

/// `name` without a subset tag: six uppercase letters and `+` (§9.9.2).
pub fn strip_subset_tag(name: &str) -> &str {
    let b = name.as_bytes();
    let tagged = b.len() > 7 && b.get(6) == Some(&b'+') && b.get(..6).is_some_and(|t| t.iter().all(u8::is_ascii_uppercase));
    if tagged { name.get(7..).unwrap_or(name) } else { name }
}

/// [`strip_subset_tag`] on the raw bytes of a name, which need not be UTF-8.
fn strip_subset_tag_bytes(name: &[u8]) -> &[u8] {
    let tagged = name.len() > 7 && name.get(6) == Some(&b'+') && name.get(..6).is_some_and(|t| t.iter().all(u8::is_ascii_uppercase));
    if tagged { name.get(7..).unwrap_or(name) } else { name }
}

/// What [`unembed`] would do, without changing the document.
pub fn plan(doc: &Document, request: &Request) -> Plan {
    build(doc, request).0
}

/// Unembed the fonts `request` selects, and report on every font. Fonts that can't be unembedded
/// are reported, not an error.
pub fn unembed(doc: &mut Document, request: &Request) -> Result<Plan, OptimizeError> {
    let (plan, edits) = build(doc, request);
    if let Some(name) = plan.ambiguous.first() {
        return Err(OptimizeError::AmbiguousFontName(name.clone()));
    }
    for e in &edits {
        if let Some(name) = &e.rename {
            doc.update_dict(e.font, |d| d.set(b"BaseFont".to_vec(), Object::Name(name.clone())))?;
        }
        let keep = request.keep_subset_tag;
        doc.update_dict(e.descriptor, |d| {
            for key in PROGRAM_KEYS.iter().chain([&b"CIDSet"[..], b"CharSet"].iter()) {
                d.remove(key);
            }
            let name = d.name(b"FontName").map(<[u8]>::to_vec);
            if let (false, Some(name)) = (keep, name) {
                let bare = strip_subset_tag_bytes(&name);
                if bare.len() != name.len() {
                    d.set(b"FontName".to_vec(), Object::Name(bare.to_vec()));
                }
            }
        })?;
    }
    Ok(plan)
}

/// A font that can be unembedded: where its program is.
#[derive(Clone, Copy)]
struct Candidate {
    descriptor: ObjRef,
    program: ObjRef,
    bytes: u64,
}

/// Program checks for one plan: each program is decoded once, and all of them together decode at
/// most `budget` bytes.
struct Reader {
    checked: HashMap<ObjRef, Option<u64>>,
    budget: usize,
}

impl Reader {
    fn new(budget: usize) -> Self {
        Self { checked: HashMap::new(), budget }
    }

    /// The stored size of `program`, when it is a stream that decodes within what is left.
    fn stored_size(&mut self, doc: &Document, program: ObjRef) -> Option<u64> {
        if let Some(size) = self.checked.get(&program) {
            return *size;
        }
        let size = match &*doc.get(program) {
            Object::Stream(s) => match s.decoded_within(self.budget) {
                Ok(d) => {
                    self.budget = self.budget.saturating_sub(d.len());
                    Some(s.raw.len() as u64)
                }
                // A failed decode may have inflated up to the whole remainder before stopping.
                Err(_) => {
                    self.budget = 0;
                    None
                }
            },
            _ => None,
        };
        self.checked.insert(program, size);
        size
    }
}

/// A change [`unembed`] makes.
struct Change {
    font: ObjRef,
    descriptor: ObjRef,
    rename: Option<Vec<u8>>,
}

/// The objects that refer to one object, and how many times each does.
type Referrers = HashMap<Option<u32>, u32>;

/// The fonts the document uses, and which objects refer to each object.
#[derive(Default)]
struct Census {
    /// For each object the trailer reaches, the objects whose values refer to it (`None` for
    /// the trailer), with how many references each holds.
    referrers: HashMap<u32, Referrers>,
    fonts: BTreeSet<ObjRef>,
    /// Fonts written directly in a resource dictionary.
    direct: Vec<Dict>,
}

/// How a value is used where it appears.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// A `/Font` resource dictionary: its values are fonts.
    FontEntries,
    Font,
    Other,
}

fn census(doc: &Document) -> Census {
    let child = |key: &[u8], parent: Use| match (parent, key) {
        (Use::FontEntries, _) => Use::Font,
        (_, b"Font") => Use::FontEntries,
        _ => Use::Other,
    };
    let mut c = Census::default();
    let mut seen = HashSet::new();
    let mut stack: Vec<(Object, Option<u32>, Use)> = doc.trailer().iter().map(|(k, v)| (v.clone(), None, child(k, Use::Other))).collect();
    while let Some((obj, holder, how)) = stack.pop() {
        match obj {
            Object::Ref(r) => {
                let count = c.referrers.entry(r.num).or_default().entry(holder).or_default();
                *count = count.saturating_add(1);
                let target = doc.get(r);
                let dict = match &*target {
                    Object::Dict(d) => Some(d),
                    Object::Stream(s) => Some(&s.dict),
                    _ => None,
                };
                if dict.is_some_and(|d| (how == Use::Font && d.contains(b"Subtype")) || is_font(d)) {
                    c.fonts.insert(r);
                }
                if !seen.insert(r.num) {
                    continue;
                }
                match &*target {
                    Object::Dict(d) => stack.extend(d.iter().map(|(k, v)| (v.clone(), Some(r.num), child(k, how)))),
                    Object::Stream(s) => stack.extend(s.dict.iter().map(|(k, v)| (v.clone(), Some(r.num), child(k, how)))),
                    Object::Array(a) => stack.extend(a.iter().map(|v| (v.clone(), Some(r.num), how))),
                    _ => {}
                }
            }
            Object::Dict(d) => {
                if how == Use::Font && d.contains(b"Subtype") {
                    c.direct.push(d.clone());
                }
                stack.extend(d.iter().map(|(k, v)| (v.clone(), holder, child(k, how))));
            }
            Object::Array(a) => stack.extend(a.into_iter().map(|v| (v, holder, how))),
            _ => {}
        }
    }
    c
}

/// A top-level font dictionary (descendant CIDFonts belong to their Type 0 font).
fn is_font(d: &Dict) -> bool {
    d.name(b"Type") == Some(b"Font") && !matches!(d.name(b"Subtype"), Some(b"CIDFontType0" | b"CIDFontType2"))
}

fn text(d: &Dict, key: &[u8]) -> String {
    d.name(key).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default()
}

/// Whether `font` can be unembedded, and where its program is.
fn classify(doc: &Document, reader: &mut Reader, font: &Dict) -> Result<Candidate, (Outcome, u64)> {
    let refused = |r| Err((Outcome::Refused(r), 0));
    match font.name(b"Subtype") {
        Some(b"Type3") => return refused(Refusal::Type3),
        Some(b"Type0" | b"CIDFontType0" | b"CIDFontType2") => {
            return Err((Outcome::Refused(Refusal::Composite), composite_program_bytes(doc, reader, font)));
        }
        Some(b"Type1" | b"MMType1" | b"TrueType") => {}
        _ => return refused(Refusal::UnknownSubtype),
    }
    let descriptor = match font.get(b"FontDescriptor") {
        None => return Err((Outcome::NotEmbedded, 0)),
        Some(Object::Ref(r)) => *r,
        Some(Object::Dict(d)) if PROGRAM_KEYS.iter().any(|k| d.contains(k)) => return refused(Refusal::DescriptorNotIndirect),
        Some(Object::Dict(_)) => return Err((Outcome::NotEmbedded, 0)),
        Some(_) => return refused(Refusal::ProgramUnreadable),
    };
    let fd = doc.get(descriptor);
    let Some(fd) = fd.as_dict() else { return refused(Refusal::ProgramUnreadable) };
    let Some(value) = PROGRAM_KEYS.iter().find_map(|k| fd.get(k)) else { return Err((Outcome::NotEmbedded, 0)) };
    let Some(program) = value.as_ref() else { return refused(Refusal::ProgramUnreadable) };
    // A program that doesn't decode can't be shown to be one a substitute replaces.
    let Some(bytes) = reader.stored_size(doc, program) else { return refused(Refusal::ProgramUnreadable) };
    // Refusals from here on still report the size of the program the font keeps.
    let refused = |r| Err((Outcome::Refused(r), bytes));
    if doc.resolve(font.get(b"Widths").unwrap_or(&Object::Null)).as_array().is_none() {
        return refused(Refusal::NoWidths);
    }
    if !standard_differences(doc, font.get(b"Encoding")) {
        return refused(Refusal::NonstandardGlyphNames);
    }
    let symbolic = fd.get(b"Flags").map(|f| doc.resolve(f)).and_then(|f| f.as_int()).is_some_and(|f| f & SYMBOLIC != 0);
    let nonsymbolic = fd.get(b"Flags").map(|f| doc.resolve(f)).and_then(|f| f.as_int()).is_some_and(|f| f & NONSYMBOLIC != 0);
    // Without a standard base, an /Encoding dictionary's codes start from the program's own
    // encoding while it is embedded and from the standard one once it is gone (§9.6.6.1).
    // A font without one uses its program's built-in encoding (§9.6.6.2).
    let encoding = font.get(b"Encoding");
    let truetype = font.name(b"Subtype") == Some(&b"TrueType"[..]);
    if !standard_encoding(doc, encoding) {
        if symbolic {
            return refused(Refusal::SymbolicEncoding);
        }
        return refused(Refusal::ImplicitBaseEncoding);
    }
    // A TrueType font draws through its program's cmap unless it declares itself non-symbolic.
    if truetype && (symbolic || !nonsymbolic) {
        return refused(Refusal::SymbolicTrueType);
    }
    Ok(Candidate { descriptor, program, bytes })
}

/// The stored size of a composite font's program: a `Type0` font keeps it in its descendant
/// font's descriptor (§9.7.6), a CIDFont in its own. 0 when there is none or it can't be read.
fn composite_program_bytes(doc: &Document, reader: &mut Reader, font: &Dict) -> u64 {
    let descendant = font.get(b"DescendantFonts").map(|k| doc.resolve(k));
    let first = descendant.as_deref().and_then(Object::as_array).and_then(|a| a.first()).map(|f| doc.resolve(f));
    let cid = match &first {
        Some(f) => f.as_dict(),
        None if font.name(b"Subtype") != Some(&b"Type0"[..]) => Some(font),
        None => None,
    };
    let fd = cid.and_then(|c| c.get(b"FontDescriptor")).map(|d| doc.resolve(d));
    let program = fd.as_deref().and_then(Object::as_dict).and_then(|d| PROGRAM_KEYS.iter().find_map(|k| d.get(k)));
    program.and_then(Object::as_ref).and_then(|p| reader.stored_size(doc, p)).unwrap_or(0)
}

/// A standard encoding, by name or as an encoding dictionary's `/BaseEncoding` (§9.6.6).
fn standard_encoding(doc: &Document, encoding: Option<&Object>) -> bool {
    let Some(e) = encoding.map(|e| doc.resolve(e)) else { return false };
    let base = match &*e {
        Object::Name(n) => Some(n.as_slice()),
        Object::Dict(d) => d.name(b"BaseEncoding"),
        _ => None,
    };
    base.is_some_and(|b| STANDARD_ENCODINGS.contains(&b))
}

/// Whether every glyph name an encoding dictionary's `/Differences` gives is one a substitute
/// font knows (§9.6.6.1, Annex D). A name encoding, or a dictionary without `/Differences`, has none.
fn standard_differences(doc: &Document, encoding: Option<&Object>) -> bool {
    let Some(e) = encoding.map(|e| doc.resolve(e)) else { return true };
    let Some(d) = e.as_dict() else { return true };
    let Some(differences) = d.get(b"Differences") else { return true };
    let differences = doc.resolve(differences);
    let Some(items) = differences.as_array() else { return false };
    items.iter().all(|item| match &*doc.resolve(item) {
        Object::Int(_) => true,
        Object::Name(n) => pdfcraft_model::encodings::is_standard_latin_glyph(n),
        _ => false,
    })
}

fn selected(name: &str, request: &Request) -> bool {
    request.fonts.as_ref().is_none_or(|names| names.iter().any(|n| n == name || n == strip_subset_tag(name)))
}

/// Drop targets whose descriptor something other than a target refers to, until none is left.
fn settle(targets: &mut BTreeMap<ObjRef, Candidate>, referrers: &HashMap<u32, Referrers>) -> Vec<ObjRef> {
    let mut dropped = Vec::new();
    loop {
        let nums: HashSet<u32> = targets.keys().map(|r| r.num).collect();
        let shared: Vec<ObjRef> = targets
            .iter()
            .filter(|(_, c)| referrers.get(&c.descriptor.num).is_none_or(|from| from.keys().any(|h| !h.is_some_and(|h| nums.contains(&h)))))
            .map(|(f, _)| *f)
            .collect();
        if shared.is_empty() {
            return dropped;
        }
        for f in shared {
            targets.remove(&f);
            dropped.push(f);
        }
    }
}

/// How many of `descriptor`'s program keys refer to `program`: the references unembedding removes.
fn program_edges(doc: &Document, descriptor: ObjRef, program: ObjRef) -> u32 {
    let fd = doc.get(descriptor);
    let keys = fd.as_dict().map_or(0, |d| PROGRAM_KEYS.iter().filter(|k| d.get(k).and_then(Object::as_ref) == Some(program)).count());
    u32::try_from(keys).unwrap_or(u32::MAX)
}

/// Whether unembedding the target descriptors removes every reference to `program`.
fn freed(doc: &Document, from: Option<&Referrers>, descriptors: &HashMap<u32, ObjRef>, program: ObjRef) -> bool {
    from.is_some_and(|from| from.iter().all(|(h, n)| h.and_then(|h| descriptors.get(&h)).is_some_and(|d| program_edges(doc, *d, program) == *n)))
}

/// The requested names that fit fonts whose `/BaseFont` bytes differ once the subset tag is off:
/// a name selects fonts by its text, and different bytes that are not UTF-8 read as the same text.
fn ambiguous_names(doc: &Document, c: &Census, request: &Request) -> Vec<String> {
    let mut raws: Vec<Vec<u8>> = c.fonts.iter().filter_map(|r| doc.get(*r).as_dict().and_then(|d| d.name(b"BaseFont").map(<[u8]>::to_vec))).collect();
    raws.extend(c.direct.iter().filter_map(|d| d.name(b"BaseFont").map(<[u8]>::to_vec)));
    let fits = |raw: &[u8], n: &str| selected(&String::from_utf8_lossy(raw), &Request { fonts: Some(vec![n.to_string()]), keep_subset_tag: false });
    let mut out: Vec<String> = Vec::new();
    for n in request.fonts.iter().flatten() {
        let ids: HashSet<&[u8]> = raws.iter().filter(|raw| fits(raw, n)).map(|raw| strip_subset_tag_bytes(raw)).collect();
        if ids.len() > 1 && !out.contains(n) {
            out.push(n.clone());
        }
    }
    out
}

fn build(doc: &Document, request: &Request) -> (Plan, Vec<Change>) {
    build_within(doc, request, MAX_DECODED)
}

/// [`build`], decoding at most `budget` bytes of font programs in all.
fn build_within(doc: &Document, request: &Request, budget: usize) -> (Plan, Vec<Change>) {
    let c = census(doc);
    let mut reader = Reader::new(budget);
    let mut fonts = Vec::new();
    let mut targets = BTreeMap::new();
    for &r in &c.fonts {
        let obj = doc.get(r);
        let Some(d) = obj.as_dict() else { continue };
        let entry = |outcome, bytes| FontPlan {
            font: Some(r),
            name: text(d, b"BaseFont"),
            subtype: text(d, b"Subtype"),
            outcome,
            renamed_to: None,
            program_bytes: bytes,
            freed: false,
        };
        match classify(doc, &mut reader, d) {
            Ok(cand) if selected(&text(d, b"BaseFont"), request) => {
                targets.insert(r, cand);
                fonts.push(entry(Outcome::Unembed, cand.bytes));
            }
            Ok(cand) => fonts.push(entry(Outcome::NotSelected, cand.bytes)),
            Err((outcome, bytes)) => fonts.push(entry(outcome, bytes)),
        }
    }
    let dropped = settle(&mut targets, &c.referrers);
    let descriptors: HashMap<u32, ObjRef> = targets.values().map(|t| (t.descriptor.num, t.descriptor)).collect();
    let mut counted = HashSet::new();
    let mut bytes_freed = 0u64;
    let mut changes = Vec::new();
    for f in &mut fonts {
        let Some(r) = f.font else { continue };
        if dropped.contains(&r) {
            f.outcome = Outcome::Refused(Refusal::DescriptorShared);
            continue;
        }
        let Some(t) = targets.get(&r) else { continue };
        f.freed = freed(doc, c.referrers.get(&t.program.num), &descriptors, t.program);
        if f.freed && counted.insert(t.program.num) {
            bytes_freed = bytes_freed.saturating_add(t.bytes);
        }
        let raw = doc.get(r).as_dict().and_then(|d| d.name(b"BaseFont").map(<[u8]>::to_vec)).unwrap_or_default();
        let bare = strip_subset_tag_bytes(&raw);
        let rename = (!request.keep_subset_tag && bare.len() != raw.len()).then(|| bare.to_vec());
        f.renamed_to = rename.as_ref().map(|b| String::from_utf8_lossy(b).into_owned());
        changes.push(Change { font: r, descriptor: t.descriptor, rename });
    }
    fonts.extend(c.direct.iter().map(|d| {
        let (outcome, program_bytes) = match classify(doc, &mut reader, d) {
            Ok(cand) => (Outcome::Refused(Refusal::FontNotIndirect), cand.bytes),
            Err(refused) => refused,
        };
        FontPlan { font: None, name: text(d, b"BaseFont"), subtype: text(d, b"Subtype"), outcome, renamed_to: None, program_bytes, freed: false }
    }));
    let all: Vec<&str> = fonts.iter().map(|f| f.name.as_str()).collect();
    let unmatched = request.fonts.iter().flatten().filter(|n| !all.iter().any(|a| a == n || strip_subset_tag(a) == n.as_str())).cloned().collect();
    let ambiguous = ambiguous_names(doc, &c, request);
    let candidate_bytes_freed = bytes_freed;
    let bytes_freed = if ambiguous.is_empty() { bytes_freed } else { 0 };
    (Plan { fonts, unmatched, ambiguous, bytes_freed, candidate_bytes_freed }, changes)
}

#[cfg(test)]
mod tests {
    use pdfcraft_cos::Stream;

    use super::*;

    /// What each test program decodes to.
    const DECODED: usize = 1000;

    fn font(doc: &mut Document, name: &str, program: ObjRef) -> ObjRef {
        let fd = doc.add(Object::Dict(Dict::from_iter([
            (b"Type".to_vec(), Object::name("FontDescriptor")),
            (b"FontName".to_vec(), Object::name(name)),
            (b"Flags".to_vec(), Object::Int(32)),
            (b"FontFile2".to_vec(), Object::Ref(program)),
        ])));
        doc.add(Object::Dict(Dict::from_iter([
            (b"Type".to_vec(), Object::name("Font")),
            (b"Subtype".to_vec(), Object::name("TrueType")),
            (b"BaseFont".to_vec(), Object::name(name)),
            (b"Widths".to_vec(), Object::Array(vec![500.into()])),
            (b"Encoding".to_vec(), Object::name("WinAnsiEncoding")),
            (b"FontDescriptor".to_vec(), Object::Ref(fd)),
        ])))
    }

    /// One WinAnsi TrueType font per entry of `programs`, drawing with the program of that index.
    fn document(programs: &[usize]) -> Document {
        let mut doc = Document::new_empty();
        let count = programs.iter().max().map_or(0, |m| m + 1);
        let streams: Vec<ObjRef> = (0..count).map(|_| doc.add(Object::Stream(Stream::flate(Dict::new(), &[7u8; DECODED])))).collect();
        let mut fonts = Dict::new();
        for (i, p) in programs.iter().enumerate() {
            let f = font(&mut doc, &format!("Font{i}"), streams[*p]);
            fonts.set(format!("F{i}").into_bytes(), Object::Ref(f));
        }
        let resources = Dict::from_iter([(b"Font".to_vec(), Object::Dict(fonts))]);
        let root = doc.root().unwrap();
        doc.update_dict(root, |d| d.set(b"Resources".to_vec(), Object::Dict(resources))).unwrap();
        doc
    }

    fn outcomes(doc: &Document, budget: usize) -> Vec<Outcome> {
        build_within(doc, &Request::default(), budget).0.fonts.iter().map(|f| f.outcome).collect()
    }

    #[test]
    fn a_program_many_fonts_share_is_decoded_once() {
        let doc = document(&[0, 0, 0]);
        assert_eq!(outcomes(&doc, DECODED + DECODED / 2), [Outcome::Unembed; 3]);
    }

    #[test]
    fn a_failed_decode_uses_up_the_budget() {
        let mut doc = Document::new_empty();
        let big = doc.add(Object::Stream(Stream::flate(Dict::new(), &[7u8; DECODED])));
        let mut reader = Reader::new(DECODED / 2);
        assert_eq!(reader.stored_size(&doc, big), None);
        assert_eq!(reader.budget, 0, "a later program could decode as much again");
    }

    #[test]
    fn distinct_programs_decode_within_one_budget() {
        let doc = document(&[0, 1]);
        let got = outcomes(&doc, DECODED + DECODED / 2);
        assert!(got.contains(&Outcome::Unembed), "{got:?}");
        assert!(got.contains(&Outcome::Refused(Refusal::ProgramUnreadable)), "the second program decoded past the budget: {got:?}");
    }
}
