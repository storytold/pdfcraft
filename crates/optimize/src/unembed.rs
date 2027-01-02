// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Adapted from pdfcer (MIT, same author) at commit f7b2cac55732a8424506b1eb8cf546827e45978d,
//! `crates/pdfcer-core/src/font_unembed.rs` and `crates/pdfcer-fonts/src/fontinfo.rs`.
//!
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
//! - a font whose `/Differences` is not an array of codes and glyph names can't be read;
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
//! program is decoded once per plan, all of them within [`MAX_DECODED`] together, and only for
//! a font that no cheaper check refuses. PDF/A, PDF/UA and PDF/X require embedded fonts.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, MAX_DECODED, ObjRef, Object, Stream};

use crate::OptimizeError;

/// The keys of a descriptor that hold a font program (§9.9.1); a well-formed one has at most one.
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
    MalformedDifferences,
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
            Self::MalformedDifferences => "malformed-differences",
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
            Self::MalformedDifferences => "its /Differences is not an array of character codes (0-255) with glyph names after them",
            Self::NoWidths => "without /Widths the text would take the substitute's widths",
            Self::ProgramUnreadable => "its font program or descriptor can't be decoded in full within the decoding limit",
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
    if tagged(name.as_bytes()) { name.get(7..).unwrap_or(name) } else { name }
}

/// Whether `name` starts with a subset tag. The tag is ASCII, so a name that isn't UTF-8 has one
/// too.
fn tagged(name: &[u8]) -> bool {
    name.len() > 7 && name.get(6) == Some(&b'+') && name.get(..6).is_some_and(|t| t.iter().all(u8::is_ascii_uppercase))
}

/// `name` without a subset tag, byte for byte: the rest of the name is not read as text.
fn untagged(name: &[u8]) -> &[u8] {
    if tagged(name) { name.get(7..).unwrap_or(name) } else { name }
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
                let bare = untagged(&name);
                if bare.len() != name.len() {
                    d.set(b"FontName".to_vec(), Object::Name(bare.to_vec()));
                }
            }
        })?;
    }
    Ok(plan)
}

/// A font that can be unembedded: where its programs are.
struct Candidate {
    descriptor: ObjRef,
    /// Every program the descriptor holds, each once: unembedding removes every program key.
    programs: Vec<ObjRef>,
    /// Their stored sizes together.
    bytes: u64,
}

/// Program checks for one plan: each program is decoded once, and all of them together decode at
/// most `budget` bytes.
struct Reader {
    checked: HashMap<ObjRef, bool>,
    budget: usize,
}

impl Reader {
    fn new(budget: usize) -> Self {
        Self { checked: HashMap::new(), budget }
    }

    /// Whether `program` is a stream that decodes without damage within what is left.
    fn readable(&mut self, doc: &Document, program: ObjRef) -> bool {
        if let Some(ok) = self.checked.get(&program) {
            return *ok;
        }
        let ok = match &*doc.get(program) {
            Object::Stream(s) => self.read(s),
            _ => false,
        };
        self.checked.insert(program, ok);
        ok
    }

    fn read(&mut self, s: &Stream) -> bool {
        // A filter nothing here decodes is turned away before any decoding, so it spends nothing.
        if !decodable(s) {
            return false;
        }
        match s.decoded_strict_within(self.budget) {
            Ok(d) => {
                self.budget = self.budget.saturating_sub(d.len());
                true
            }
            // Damage ends the data where it is, and what came before it was decoded. Without
            // damage the limit stopped the decoding, which may have inflated up to the whole
            // remainder before it did, so a later program could decode as much again.
            Err(_) => {
                self.budget = s.decoded_within(self.budget).map_or(0, |d| self.budget.saturating_sub(d.len()));
                false
            }
        }
    }
}

/// Whether the filters of `s` are ones that are decoded here (and so are read, or fail on damage
/// or the limit, not as unsupported).
fn decodable(s: &Stream) -> bool {
    let named = match s.dict.get(b"Filter") {
        None | Some(Object::Null | Object::Name(_)) => true,
        Some(Object::Array(a)) => a.iter().all(|f| f.as_name().is_some()),
        Some(_) => false,
    };
    let chain = s.filters();
    named && chain.len() <= pdfcraft_filters::MAX_CHAIN && chain.iter().all(|(f, _)| f.is_decodable())
}

/// The stored size of `program`, when it is a stream.
fn stored_len(doc: &Document, program: ObjRef) -> Option<u64> {
    match &*doc.get(program) {
        Object::Stream(s) => Some(s.raw.len() as u64),
        _ => None,
    }
}

/// The programs a descriptor holds, each once with its stored size, and whether a program key
/// holds something that is not a stream.
fn programs_in(doc: &Document, fd: &Dict) -> (Vec<(ObjRef, u64)>, bool) {
    let mut programs: Vec<(ObjRef, u64)> = Vec::new();
    let mut broken = false;
    for value in PROGRAM_KEYS.iter().filter_map(|k| fd.get(k)) {
        match value.as_ref().and_then(|r| stored_len(doc, r).map(|n| (r, n))) {
            Some((r, n)) if !programs.iter().any(|(p, _)| *p == r) => programs.push((r, n)),
            Some(_) => {}
            None => broken = true,
        }
    }
    (programs, broken)
}

fn total(programs: &[(ObjRef, u64)]) -> u64 {
    programs.iter().fold(0, |sum, (_, n)| sum.saturating_add(*n))
}

/// The stored size of the programs a font descriptor (written directly or by reference) holds;
/// 0 when there is none.
fn descriptor_program_bytes(doc: &Document, descriptor: Option<&Object>) -> u64 {
    let fd = descriptor.map(|d| doc.resolve(d));
    fd.as_deref().and_then(Object::as_dict).map_or(0, |d| total(&programs_in(doc, d).0))
}

/// A change [`unembed`] makes.
struct Change {
    font: ObjRef,
    descriptor: ObjRef,
    /// The new `/BaseFont`, as the bytes of the old one without its tag.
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

/// Whether `font` can be unembedded, and where its programs are. A refusal carries the stored
/// size of the programs the font keeps (0 only when it has none).
fn classify(doc: &Document, reader: &mut Reader, font: &Dict) -> Result<Candidate, (Outcome, u64)> {
    let own = || descriptor_program_bytes(doc, font.get(b"FontDescriptor"));
    match font.name(b"Subtype") {
        Some(b"Type3") => return Err((Outcome::Refused(Refusal::Type3), own())),
        Some(b"Type0" | b"CIDFontType0" | b"CIDFontType2") => {
            return Err((Outcome::Refused(Refusal::Composite), composite_program_bytes(doc, font)));
        }
        Some(b"Type1" | b"MMType1" | b"TrueType") => {}
        _ => return Err((Outcome::Refused(Refusal::UnknownSubtype), own())),
    }
    let descriptor = match font.get(b"FontDescriptor") {
        None => return Err((Outcome::NotEmbedded, 0)),
        Some(Object::Ref(r)) => *r,
        Some(Object::Dict(d)) if PROGRAM_KEYS.iter().any(|k| d.contains(k)) => {
            return Err((Outcome::Refused(Refusal::DescriptorNotIndirect), total(&programs_in(doc, d).0)));
        }
        Some(Object::Dict(_)) => return Err((Outcome::NotEmbedded, 0)),
        Some(_) => return Err((Outcome::Refused(Refusal::ProgramUnreadable), 0)),
    };
    let fd = doc.get(descriptor);
    let Some(fd) = fd.as_dict() else { return Err((Outcome::Refused(Refusal::ProgramUnreadable), 0)) };
    if !PROGRAM_KEYS.iter().any(|k| fd.contains(k)) {
        return Err((Outcome::NotEmbedded, 0));
    }
    // Unembedding removes every program key, so every program is looked at.
    let (programs, broken) = programs_in(doc, fd);
    let bytes = total(&programs);
    // Refusals report the size of the programs the font keeps.
    let refused = |r| Err((Outcome::Refused(r), bytes));
    if broken {
        return refused(Refusal::ProgramUnreadable);
    }
    if doc.resolve(font.get(b"Widths").unwrap_or(&Object::Null)).as_array().is_none() {
        return refused(Refusal::NoWidths);
    }
    if let Some(why) = bad_differences(doc, font.get(b"Encoding")) {
        return refused(why);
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
    // Last, since it decodes: a program that doesn't decode can't be shown to be one a substitute
    // replaces, and a font refused above spends none of the decoding limit.
    if !programs.iter().all(|(p, _)| reader.readable(doc, *p)) {
        return refused(Refusal::ProgramUnreadable);
    }
    Ok(Candidate { descriptor, programs: programs.into_iter().map(|(p, _)| p).collect(), bytes })
}

/// The stored size of a composite font's programs: a `Type0` font keeps them in its descendant
/// font's descriptor (§9.7.6), a CIDFont in its own. 0 when there is none.
fn composite_program_bytes(doc: &Document, font: &Dict) -> u64 {
    let descendant = font.get(b"DescendantFonts").map(|k| doc.resolve(k));
    let first = descendant.as_deref().and_then(Object::as_array).and_then(|a| a.first()).map(|f| doc.resolve(f));
    let cid = match &first {
        Some(f) => f.as_dict(),
        None if font.name(b"Subtype") != Some(&b"Type0"[..]) => Some(font),
        None => None,
    };
    descriptor_program_bytes(doc, cid.and_then(|c| c.get(b"FontDescriptor")))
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

/// Why an encoding dictionary's `/Differences` keeps the program, if it does: it is not an array
/// of codes and glyph names, or it names a glyph a substitute font doesn't know (§9.6.6.1,
/// Annex D). A name encoding, or a dictionary without `/Differences`, has none.
fn bad_differences(doc: &Document, encoding: Option<&Object>) -> Option<Refusal> {
    let e = encoding.map(|e| doc.resolve(e))?;
    let differences = doc.resolve(e.as_dict()?.get(b"Differences")?);
    let Some(items) = differences.as_array() else { return Some(Refusal::MalformedDifferences) };
    let mut nonstandard = false;
    // The code the next name takes (§9.6.5.1): an integer sets it, each name moves it on by one.
    let mut code: Option<u8> = None;
    for item in items {
        match &*doc.resolve(item) {
            Object::Int(n) => match u8::try_from(*n) {
                Ok(n) => code = Some(n),
                Err(_) => return Some(Refusal::MalformedDifferences),
            },
            Object::Name(n) => {
                let Some(c) = code else { return Some(Refusal::MalformedDifferences) };
                code = c.checked_add(1);
                nonstandard |= !pdfcraft_model::encodings::is_standard_latin_glyph(n);
            }
            _ => return Some(Refusal::MalformedDifferences),
        }
    }
    nonstandard.then_some(Refusal::NonstandardGlyphNames)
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
        let ids: HashSet<&[u8]> = raws.iter().filter(|raw| fits(raw, n)).map(|raw| untagged(raw)).collect();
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
                fonts.push(entry(Outcome::Unembed, cand.bytes));
                targets.insert(r, cand);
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
        // Each program counts once, when nothing but the changed descriptors refer to it.
        let mut every = true;
        for &program in &t.programs {
            let gone = freed(doc, c.referrers.get(&program.num), &descriptors, program);
            every &= gone;
            if gone && counted.insert(program.num) {
                bytes_freed = bytes_freed.saturating_add(stored_len(doc, program).unwrap_or(0));
            }
        }
        f.freed = every;
        // The tag comes off the name as it is stored, not as the lossy text shows it.
        let raw = doc.get(r);
        let stored = raw.as_dict().and_then(|d| d.name(b"BaseFont")).unwrap_or_default();
        let rename = (!request.keep_subset_tag && tagged(stored)).then(|| untagged(stored).to_vec());
        if rename.is_some() {
            f.renamed_to = Some(strip_subset_tag(&f.name).to_string());
        }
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

    /// Make `fonts` the document's fonts, in the root's resources.
    fn install(doc: &mut Document, fonts: &[ObjRef]) {
        let mut entries = Dict::new();
        for (i, f) in fonts.iter().enumerate() {
            entries.set(format!("F{i}").into_bytes(), Object::Ref(*f));
        }
        let resources = Dict::from_iter([(b"Font".to_vec(), Object::Dict(entries))]);
        let root = doc.root().unwrap();
        doc.update_dict(root, |d| d.set(b"Resources".to_vec(), Object::Dict(resources))).unwrap();
    }

    /// One WinAnsi TrueType font per entry of `programs`, drawing with the program of that index.
    fn document(programs: &[usize]) -> Document {
        let mut doc = Document::new_empty();
        let count = programs.iter().max().map_or(0, |m| m + 1);
        let streams: Vec<ObjRef> = (0..count).map(|_| doc.add(Object::Stream(Stream::flate(Dict::new(), &[7u8; DECODED])))).collect();
        let fonts: Vec<ObjRef> = programs.iter().enumerate().map(|(i, p)| font(&mut doc, &format!("Font{i}"), streams[*p])).collect();
        install(&mut doc, &fonts);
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

    /// A program of `DECODED` bytes behind `filter`, which nothing decodes.
    fn undecodable(doc: &mut Document) -> ObjRef {
        let mut dict = Dict::new();
        dict.set(b"Filter".to_vec(), Object::name("NoSuchDecode"));
        doc.add(Object::Stream(Stream::from_raw(dict, vec![7u8; DECODED])))
    }

    /// A Flate program that stops short, of `DECODED` bytes of data that doesn't compress.
    fn truncated(doc: &mut Document) -> ObjRef {
        let noise: Vec<u8> = (0..DECODED).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let whole = Stream::flate(Dict::new(), &noise);
        let cut = whole.raw.len() / 2;
        doc.add(Object::Stream(Stream::from_raw(whole.dict.clone(), whole.raw[..cut].to_vec())))
    }

    #[test]
    fn a_failed_decode_uses_up_the_budget() {
        let mut doc = Document::new_empty();
        let big = doc.add(Object::Stream(Stream::flate(Dict::new(), &[7u8; DECODED])));
        let mut reader = Reader::new(DECODED / 2);
        assert!(!reader.readable(&doc, big));
        assert_eq!(reader.budget, 0, "a later program could decode as much again");
    }

    #[test]
    fn a_program_with_a_filter_nothing_decodes_spends_nothing() {
        let mut doc = Document::new_empty();
        let odd = undecodable(&mut doc);
        let mut reader = Reader::new(DECODED * 2);
        assert!(!reader.readable(&doc, odd));
        assert_eq!(reader.budget, DECODED * 2, "nothing was decoded");
    }

    #[test]
    fn a_damaged_program_is_unreadable_and_spends_only_what_it_made() {
        let mut doc = Document::new_empty();
        let cut = truncated(&mut doc);
        let mut reader = Reader::new(DECODED * 2);
        assert!(!reader.readable(&doc, cut), "a program that stops short passed as readable");
        assert!(reader.budget > 0, "damage is not the limit, so the budget is not used up");
        assert!(reader.budget <= DECODED * 2);
    }

    #[test]
    fn a_font_with_an_unreadable_program_leaves_the_budget_to_the_fonts_after_it() {
        for bad in [undecodable, truncated] {
            let mut doc = Document::new_empty();
            let programs = [bad(&mut doc), bad(&mut doc), doc.add(Object::Stream(Stream::flate(Dict::new(), &[7u8; DECODED])))];
            let fonts: Vec<ObjRef> = programs.iter().enumerate().map(|(i, p)| font(&mut doc, &format!("Font{i}"), *p)).collect();
            install(&mut doc, &fonts);
            // Room for the last program and what the damaged one made, not for the limit's worth.
            let got = outcomes(&doc, DECODED * 2);
            assert_eq!(got.last(), Some(&Outcome::Unembed), "a program that was only unreadable used up the budget: {got:?}");
        }
    }

    #[test]
    fn a_font_a_cheaper_check_refuses_does_not_decode_its_program() {
        let mut doc = Document::new_empty();
        let program = doc.add(Object::Stream(Stream::flate(Dict::new(), &[7u8; DECODED])));
        let f = font(&mut doc, "Plain", program);
        doc.update_dict(f, |d| {
            d.remove(b"Widths");
        })
        .unwrap();
        install(&mut doc, &[f]);
        // Refused for its missing widths without reading the program: a budget too small for it
        // doesn't turn the reason into an unreadable program.
        assert_eq!(outcomes(&doc, DECODED / 2), [Outcome::Refused(Refusal::NoWidths)]);
    }

    #[test]
    fn distinct_programs_decode_within_one_budget() {
        let doc = document(&[0, 1]);
        let got = outcomes(&doc, DECODED + DECODED / 2);
        assert!(got.contains(&Outcome::Unembed), "{got:?}");
        assert!(got.contains(&Outcome::Refused(Refusal::ProgramUnreadable)), "the second program decoded past the budget: {got:?}");
    }
}
