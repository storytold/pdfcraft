//! A PDF's TrueType program as a font a Word document can embed (ECMA-376 Part 1 §17.8.1):
//! a standalone sfnt with the tables a word processor needs to install it for the document.
//!
//! A PDF's font program is whatever its producer kept, often a subset without the tables a
//! system font has (ISO 32000-2 §9.9): no `cmap` but the PDF's own map from codes to glyphs, no
//! `name`, no `post`. The text a document writes is Unicode, and the reader finds the font by the
//! family its font table names. So the program is rebuilt: its outlines, metrics and hinting kept
//! as they are, a Unicode `cmap` (format 4, and format 12 past the Basic Multilingual Plane), a
//! `name` that names it as the document does, and a version 3 `post` (OpenType, "post" table).
//!
//! Only TrueType outlines (`glyf`) are taken: word processors embed TrueType outlines, and the
//! obfuscated part (`.odttf`) is defined for them. A font is taken only where its own `OS/2`
//! `fsType` lets it be embedded in a document that can be edited (OpenType, "OS/2" table): every
//! other font is refused with the reason, and the document is set in a substitute as before.
//!
//! The rebuilt font keeps no `GSUB` or `GPOS`: a subset's are often gone, and a merge renumbers
//! the glyphs they name. A word processor shapes the text it sets with the font's own tables, so
//! a letter whose glyph depends on its neighbours (an Arabic letter's joining form, a Devanagari
//! conjunct) would show in one form wherever it stands. Such characters are left out of the
//! `cmap`: text in them is not covered by the font, and is set in a substitute that shapes it.

use std::collections::BTreeMap;

use skrifa::raw::{TableProvider, types::Tag};
use skrifa::{FontRef, MetadataProvider};

mod merge;
pub use merge::{MAX_GLYPHS, MAX_PARTS, Mismatch, merged_word_face};

/// The largest program rebuilt (the editor reads no larger one either).
pub const MAX_PROGRAM: usize = 16 << 20;
/// Most Unicode mappings a rebuilt `cmap` holds.
const MAX_MAPPINGS: usize = 65_535;
/// Longest family name written: a Windows face name is at most 31 characters (`LF_FACESIZE`).
pub const MAX_FAMILY: usize = 31;

/// `fsType` bits (OpenType, "OS/2" table).
const RESTRICTED: u16 = 0x0002;
const PREVIEW_PRINT: u16 = 0x0004;
const EDITABLE: u16 = 0x0008;
const NO_SUBSETTING: u16 = 0x0100;
const BITMAP_ONLY: u16 = 0x0200;

/// Whether `c` is of a script whose letters take their glyph from their context through `GSUB`:
/// cursive joining (Arabic, Syriac, N'Ko, Mandaic, Mongolian), or conjuncts and reordering (the
/// Indic scripts, Tibetan, Myanmar, Khmer). A rebuilt font has no `GSUB` to do it with.
fn contextual(c: char) -> bool {
    matches!(u32::from(c), 0x0600..=0x08FF | 0x0900..=0x0DFF | 0x0F00..=0x109F | 0x1780..=0x18AF)
}

/// `fsSelection` bits (OpenType, "OS/2" table).
const SEL_ITALIC: u16 = 0x0001;
const SEL_BOLD: u16 = 0x0020;

/// The tables a rebuilt font keeps from the program, as they are: outlines, metrics, the
/// embedding permissions and hinting (a glyph's instructions call into `fpgm` and read `cvt `).
const KEPT: [&[u8; 4]; 11] = [b"OS/2", b"cvt ", b"fpgm", b"gasp", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp", b"prep"];
/// Of [`KEPT`], those a font cannot do without.
const REQUIRED: [&[u8; 4]; 7] = [b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp", b"OS/2"];

/// A font ready to embed in a Word document.
#[derive(Clone, Debug, PartialEq)]
pub struct WordFace {
    /// The standalone program (not yet obfuscated).
    pub bytes: Vec<u8>,
    /// The face's style, from its `OS/2` `fsSelection`: the slot of the font table it fills
    /// (`w:embedBold`…) and what its runs ask for.
    pub bold: bool,
    pub italic: bool,
}

/// Why a program is not embedded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Larger than [`MAX_PROGRAM`].
    TooLarge,
    /// Not an sfnt that can be read.
    Unreadable,
    /// PostScript (CFF) outlines, not TrueType ones.
    NotTrueType,
    /// No `OS/2` table that can be read: its permissions are unknown.
    NoPermissions,
    /// `fsType` Restricted License embedding.
    Restricted,
    /// `fsType` Preview & Print embedding: not for a document that can be edited.
    PreviewAndPrint,
    /// `fsType` No subsetting, and the program is a subset or would be made one (a merge).
    NoSubsetting,
    /// `fsType` Bitmap embedding only.
    BitmapOnly,
    /// Metrics, glyph locations or glyph counts that disagree.
    Inconsistent,
    /// No Unicode mapping, or more than a `cmap` holds.
    NoUnicode,
    /// The family name is empty or longer than [`MAX_FAMILY`].
    BadName,
    /// The programs of one font are not one face ([`merged_word_face`]).
    Unmergeable(Mismatch),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Refusal::Unmergeable(why) = self {
            return write!(f, "its programs can't be merged: {why}");
        }
        f.write_str(match self {
            Refusal::TooLarge => "its program is too large",
            Refusal::Unreadable => "its program can't be read",
            Refusal::NotTrueType => "its outlines are CFF, and Word embeds TrueType outlines only",
            Refusal::NoPermissions => "it has no readable OS/2 table, so its embedding permissions are unknown",
            Refusal::Restricted => "its licence restricts embedding (fsType Restricted License)",
            Refusal::PreviewAndPrint => "its licence allows embedding for preview and print only, not in an editable document",
            Refusal::NoSubsetting => "its licence forbids subsetting, and only a subset of it can be embedded",
            Refusal::BitmapOnly => "its licence allows embedding bitmaps only",
            Refusal::Inconsistent => "its tables disagree",
            Refusal::NoUnicode => "it maps no Unicode text to its glyphs",
            Refusal::BadName => "its name can't be a Word font name",
            Refusal::Unmergeable(_) => "its programs can't be merged",
        })
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at.checked_add(1)?)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([*s.first()?, *s.get(1)?, *s.get(2)?, *s.get(3)?]))
}

/// The embedding permissions `fs_type` of an `OS/2` table of `version` gives a document that can
/// be edited (OpenType, "OS/2" table, fsType). Versions 0 to 2 may set several usage bits, and the
/// least restrictive counts. From version 3 the usage bits are exclusive: a font that sets several
/// has no one licence, and the most restrictive it names counts. The reserved bit 0 alone grants
/// nothing.
fn permitted(version: u16, fs_type: u16, subset: bool) -> Result<(), Refusal> {
    let usage = fs_type & 0x000F;
    if version >= 3 && (usage & (RESTRICTED | PREVIEW_PRINT | EDITABLE)).count_ones() > 1 {
        return Err(if usage & RESTRICTED != 0 { Refusal::Restricted } else { Refusal::PreviewAndPrint });
    }
    if usage & EDITABLE == 0 && usage != 0 {
        return Err(if usage & PREVIEW_PRINT != 0 {
            Refusal::PreviewAndPrint
        } else if usage & RESTRICTED != 0 {
            Refusal::Restricted
        } else {
            Refusal::NoPermissions
        });
    }
    if fs_type & BITMAP_ONLY != 0 {
        return Err(Refusal::BitmapOnly);
    }
    if fs_type & NO_SUBSETTING != 0 && subset {
        return Err(Refusal::NoSubsetting);
    }
    Ok(())
}

/// Whether the `loca`, `hmtx` and `glyf` of a font with `glyphs` glyphs agree: every glyph's
/// location within `glyf` and in order, and a metric for every glyph.
fn consistent(tables: &BTreeMap<[u8; 4], &[u8]>, glyphs: usize) -> Option<()> {
    let head = tables.get(b"head")?;
    let loca = tables.get(b"loca")?;
    let glyf = tables.get(b"glyf")?;
    let hhea = tables.get(b"hhea")?;
    let hmtx = tables.get(b"hmtx")?;
    if glyphs == 0 || u32_at(head, 12)? != 0x5F0F_3CF5 || u16_at(head, 18)? == 0 {
        return None;
    }
    let long = match u16_at(head, 50)? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let mut last = 0usize;
    for g in 0..=glyphs {
        let at = if long { u32_at(loca, g.checked_mul(4)?)? as usize } else { usize::from(u16_at(loca, g.checked_mul(2)?)?) * 2 };
        if at < last || at > glyf.len() {
            return None;
        }
        last = at;
    }
    let metrics = usize::from(u16_at(hhea, 34)?);
    if metrics == 0 || metrics > glyphs || hmtx.len() < metrics * 4 + (glyphs - metrics) * 2 {
        return None;
    }
    Some(())
}

/// Whether glyph `gid` of a font [`consistent`] found sound has an outline: its `loca` entry
/// ends after it starts (OpenType, "loca" table: an empty glyph has a zero length).
fn drawn(tables: &BTreeMap<[u8; 4], &[u8]>, gid: u16) -> Option<bool> {
    let long = u16_at(tables.get(b"head")?, 50)? == 1;
    let loca = tables.get(b"loca")?;
    let at = |g: usize| {
        if long { u32_at(loca, g.checked_mul(4)?).map(|v| v as usize) } else { u16_at(loca, g.checked_mul(2)?).map(|v| usize::from(v) * 2) }
    };
    let g = usize::from(gid);
    Some(at(g.checked_add(1)?)? > at(g)?)
}

/// `table` padded to four bytes, and its checksum (OpenType, "Calculating checksums").
fn checksum(table: &[u8]) -> u32 {
    table.chunks(4).fold(0u32, |sum, c| {
        let mut word = [0u8; 4];
        for (w, b) in word.iter_mut().zip(c) {
            *w = *b;
        }
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// A format 4 `cmap` segment: its first and last character, and its glyphs, through `delta` or,
/// when they don't follow the characters, listed.
struct Segment {
    start: u16,
    end: u16,
    delta: u16,
    glyphs: Vec<u16>,
}

/// The format 4 segments of the BMP mappings `bmp`, in order: when `by_delta`, one per run of
/// characters whose glyphs are as consecutive (idDelta alone maps it); else one per run of
/// consecutive characters, its glyphs listed (in the glyphIdArray) unless they are consecutive.
fn runs(bmp: &[(u16, u16)], by_delta: bool) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for &(cp, gid) in bmp {
        let delta = gid.wrapping_sub(cp);
        match out.last_mut() {
            Some(s) if s.end.checked_add(1) == Some(cp) && (!by_delta || s.delta == delta) => {
                s.end = cp;
                s.glyphs.push(gid);
            }
            _ => out.push(Segment { start: cp, end: cp, delta, glyphs: vec![gid] }),
        }
    }
    for s in &mut out {
        if s.glyphs.iter().zip(s.start..=s.end).all(|(&g, c)| g.wrapping_sub(c) == s.delta) {
            s.glyphs.clear();
        }
    }
    out
}

/// A `cmap` with a Windows Unicode BMP subtable (format 4) and, when a mapping lies past the
/// BMP, a Windows Unicode full repertoire one (format 12) (OpenType, "cmap" table). `None` when
/// the format 4 subtable would not fit its 16-bit length.
fn cmap(mappings: &BTreeMap<u32, u16>) -> Option<Vec<u8>> {
    // Format 4: segments mapped through idDelta alone, the most compact while glyphs follow their
    // characters; where so many segments would not fit, the glyphs of a run of characters listed.
    let bmp: Vec<(u16, u16)> = mappings.range(..0xFFFF).map(|(&cp, &gid)| u16::try_from(cp).ok().map(|cp| (cp, gid))).collect::<Option<_>>()?;
    let mut segments = runs(&bmp, true);
    if segments.len() >= (0xFFFF - 16) / 8 {
        segments = runs(&bmp, false);
    }
    segments.push(Segment { start: 0xFFFF, end: 0xFFFF, delta: 1, glyphs: Vec::new() });
    let count = segments.len();
    let listed = segments.iter().map(|s| s.glyphs.len()).sum::<usize>();
    let length = u16::try_from(16usize.checked_add(count.checked_mul(8)?)?.checked_add(listed.checked_mul(2)?)?).ok()?;
    let seg_x2 = u16::try_from(count * 2).ok()?;
    let mut search = 1u16;
    let mut selector = 0u16;
    while usize::from(search) * 2 <= count {
        search *= 2;
        selector += 1;
    }
    let mut f4 = Vec::with_capacity(usize::from(length));
    for v in [4, length, 0, seg_x2, search * 2, selector, seg_x2 - search * 2] {
        f4.extend_from_slice(&v.to_be_bytes());
    }
    segments.iter().for_each(|s| f4.extend_from_slice(&s.end.to_be_bytes()));
    f4.extend_from_slice(&0u16.to_be_bytes());
    segments.iter().for_each(|s| f4.extend_from_slice(&s.start.to_be_bytes()));
    // A listed glyph is the glyph (idDelta is added to it, so it is zero).
    segments.iter().for_each(|s| f4.extend_from_slice(&(if s.glyphs.is_empty() { s.delta } else { 0 }).to_be_bytes()));
    // idRangeOffset: from itself to the segment's first glyph in the glyphIdArray that follows.
    let mut before = 0usize;
    for (i, s) in segments.iter().enumerate() {
        let offset = if s.glyphs.is_empty() {
            0
        } else {
            let at = count.checked_sub(i)?.checked_add(before)?.checked_mul(2)?;
            before = before.checked_add(s.glyphs.len())?;
            u16::try_from(at).ok()?
        };
        f4.extend_from_slice(&offset.to_be_bytes());
    }
    segments.iter().flat_map(|s| &s.glyphs).for_each(|g| f4.extend_from_slice(&g.to_be_bytes()));
    // Format 12, for the whole repertoire, when any of it is past the BMP.
    let f12 = mappings.range(0x1_0000..).next().is_some().then(|| {
        let mut groups: Vec<(u32, u32, u32)> = Vec::new();
        for (&cp, &gid) in mappings {
            let gid = u32::from(gid);
            match groups.last_mut() {
                Some((start, end, first)) if end.checked_add(1) == Some(cp) && first.checked_add(cp - *start) == Some(gid) => *end = cp,
                _ => groups.push((cp, cp, gid)),
            }
        }
        let mut f12 = Vec::with_capacity(16 + groups.len() * 12);
        f12.extend_from_slice(&[0, 12, 0, 0]);
        f12.extend_from_slice(&((16 + groups.len() * 12) as u32).to_be_bytes());
        f12.extend_from_slice(&0u32.to_be_bytes());
        f12.extend_from_slice(&(groups.len() as u32).to_be_bytes());
        for (start, end, gid) in groups {
            for v in [start, end, gid] {
                f12.extend_from_slice(&v.to_be_bytes());
            }
        }
        f12
    });
    let records: u16 = if f12.is_some() { 2 } else { 1 };
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&records.to_be_bytes());
    let first = 4 + 8 * u32::from(records);
    out.extend_from_slice(&[0, 3, 0, 1]);
    out.extend_from_slice(&first.to_be_bytes());
    if f12.is_some() {
        out.extend_from_slice(&[0, 3, 0, 10]);
        out.extend_from_slice(&(first + u32::from(length)).to_be_bytes());
    }
    out.extend_from_slice(&f4);
    if let Some(f12) = f12 {
        out.extend_from_slice(&f12);
    }
    Some(out)
}

/// A `name` table (format 0, Windows Unicode English) naming the face `family` in `style`
/// (OpenType, "name" table: IDs 1, 2, 3, 4 and 6).
fn name(family: &str, style: &str) -> Vec<u8> {
    let full = if style == "Regular" { family.to_string() } else { format!("{family} {style}") };
    let postscript: String = format!("{family}-{style}").chars().filter(|c| c.is_ascii_graphic() && !"[](){}<>/%".contains(*c)).take(63).collect();
    let records: [(u16, &str); 5] = [(1, family), (2, style), (3, &full), (4, &full), (6, &postscript)];
    let strings: Vec<Vec<u8>> = records.iter().map(|(_, s)| s.encode_utf16().flat_map(u16::to_be_bytes).collect()).collect();
    let header = 6 + 12 * records.len();
    let mut out = Vec::new();
    for v in [0u16, records.len() as u16, header as u16] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 0usize;
    for ((id, _), s) in records.iter().zip(&strings) {
        for v in [3u16, 1, 0x0409, *id, s.len() as u16, offset as u16] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        offset += s.len();
    }
    strings.iter().for_each(|s| out.extend_from_slice(s));
    out
}

/// A version 3 `post` (no glyph names), with the program's italic angle, underline and pitch
/// when it has a `post` to read them from.
fn post(source: Option<&[u8]>) -> Vec<u8> {
    let mut out = vec![0u8; 32];
    if let Some(fields) = source.and_then(|p| p.get(4..16))
        && let Some(dst) = out.get_mut(4..16)
    {
        dst.copy_from_slice(fields);
    }
    if let Some(dst) = out.get_mut(0..4) {
        dst.copy_from_slice(&0x0003_0000u32.to_be_bytes());
    }
    out
}

/// An sfnt of `tables`, its directory sorted by tag and `head`'s checkSumAdjustment set.
fn assemble(tables: &BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
    let count = tables.len();
    let mut search = 1usize;
    let mut selector = 0u16;
    while search * 2 <= count {
        search *= 2;
        selector += 1;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    for v in [count as u16, (search * 16) as u16, selector, (count * 16 - search * 16) as u16] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + 16 * count;
    let mut head_at = None;
    for (tag, data) in tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum(data).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        if tag == b"head" {
            head_at = Some(offset);
        }
        offset += data.len().div_ceil(4) * 4;
    }
    for data in tables.values() {
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    if let Some(at) = head_at.and_then(|h| h.checked_add(8)) {
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
        if let Some(dst) = out.get_mut(at..at + 4) {
            dst.copy_from_slice(&adjustment.to_be_bytes());
        }
    }
    out
}

/// `program`, the PDF's font program (with the Unicode `cmap` the PDF's maps give it, as
/// [`crate::pdf::embedded_sfnt`] reads it), as a standalone font named `family` that a Word
/// document can embed, when its outlines are TrueType and its `fsType` permits editable
/// embedding. `subset`: the PDF says the program is a subset (its `/BaseFont` has a subset tag,
/// ISO 32000-2 §9.6.4).
pub fn word_face(program: &[u8], family: &str, subset: bool) -> Result<WordFace, Refusal> {
    let family = named(family)?;
    let source = Source::read(program, subset)?;
    let tables = source.tables.iter().map(|(t, d)| (*t, d.to_vec())).collect();
    face(tables, source.post, source.selection, &source.mappings, family)
}

/// `family` trimmed, when a Word font may be named so.
fn named(family: &str) -> Result<&str, Refusal> {
    let family = family.trim();
    if family.is_empty() || family.chars().count() > MAX_FAMILY || family.chars().any(char::is_control) {
        return Err(Refusal::BadName);
    }
    Ok(family)
}

/// What a font program gives a face: its [`KEPT`] tables, found sound, its `post`, `OS/2`
/// `fsType` and `fsSelection`, and its Unicode text mapped to the glyphs that draw it.
struct Source<'a> {
    tables: BTreeMap<[u8; 4], &'a [u8]>,
    post: Option<&'a [u8]>,
    glyphs: u16,
    fs_type: u16,
    selection: u16,
    mappings: BTreeMap<u32, u16>,
}

impl<'a> Source<'a> {
    /// `program`, read when its outlines are TrueType and its `fsType` permits editable embedding
    /// (of a subset, when `subset`).
    fn read(program: &'a [u8], subset: bool) -> Result<Source<'a>, Refusal> {
        if program.len() > MAX_PROGRAM {
            return Err(Refusal::TooLarge);
        }
        let font = FontRef::new(program).map_err(|_| Refusal::Unreadable)?;
        let raw = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).map(|d| d.as_bytes());
        if raw(b"glyf").is_none() && (raw(b"CFF ").is_some() || raw(b"CFF2").is_some()) {
            return Err(Refusal::NotTrueType);
        }
        // The permissions come first: a font that may not be embedded is not looked at further.
        let os2 = raw(b"OS/2").filter(|t| t.len() >= 78).ok_or(Refusal::NoPermissions)?;
        let version = u16_at(os2, 0).ok_or(Refusal::NoPermissions)?;
        let fs_type = u16_at(os2, 8).ok_or(Refusal::NoPermissions)?;
        permitted(version, fs_type, subset)?;
        let selection = u16_at(os2, 62).ok_or(Refusal::NoPermissions)?;
        let mut tables: BTreeMap<[u8; 4], &[u8]> = BTreeMap::new();
        for tag in KEPT {
            if let Some(data) = raw(tag) {
                tables.insert(*tag, data);
            }
        }
        if REQUIRED.iter().any(|t| !tables.contains_key(*t)) {
            return Err(if raw(b"glyf").is_none() { Refusal::NotTrueType } else { Refusal::Inconsistent });
        }
        let glyphs = tables.get(b"maxp").and_then(|m| u16_at(m, 4)).ok_or(Refusal::Inconsistent)?;
        consistent(&tables, usize::from(glyphs)).ok_or(Refusal::Inconsistent)?;
        let mut mappings: BTreeMap<u32, u16> = BTreeMap::new();
        for (cp, gid) in font.charmap().mappings() {
            let Ok(gid) = u16::try_from(gid.to_u32()) else { continue };
            let Some(c) = char::from_u32(cp) else { continue };
            if gid == 0 || gid >= glyphs || contextual(c) {
                continue;
            }
            // A subset keeps every glyph id but empties the glyphs its text does not use, while the
            // program's own `cmap` still maps their characters: such a character would show as
            // nothing. Only a space may be drawn by an empty glyph.
            if !c.is_whitespace() && !drawn(&tables, gid).ok_or(Refusal::Inconsistent)? {
                continue;
            }
            if mappings.len() >= MAX_MAPPINGS {
                return Err(Refusal::NoUnicode);
            }
            mappings.entry(cp).or_insert(gid);
        }
        // A soft hyphen is drawn, where a line breaks at it, as a hyphen (The Unicode Standard,
        // §23.2, "Hyphenation"): a subset that drew only the hyphen keeps no glyph of its own for
        // it, yet a document's optional hyphens (`w:softHyphen`) are set in the font.
        if let Some(&hyphen) = mappings.get(&u32::from('-')) {
            mappings.entry(0xAD).or_insert(hyphen);
        }
        Ok(Source { tables, post: raw(b"post"), glyphs, fs_type, selection, mappings })
    }
}

/// The standalone font named `family` of a program's tables `out`, `post` and `fsSelection`, its
/// text `mappings` written as its `cmap`.
fn face(
    mut out: BTreeMap<[u8; 4], Vec<u8>>,
    post_table: Option<&[u8]>,
    selection: u16,
    mappings: &BTreeMap<u32, u16>,
    family: &str,
) -> Result<WordFace, Refusal> {
    if mappings.is_empty() {
        return Err(Refusal::NoUnicode);
    }
    let cmap = cmap(mappings).ok_or(Refusal::NoUnicode)?;
    let (bold, italic) = (selection & SEL_BOLD != 0, selection & SEL_ITALIC != 0);
    let style = match (bold, italic) {
        (false, false) => "Regular",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (true, true) => "Bold Italic",
    };
    // checkSumAdjustment is computed over the whole font with it zero.
    if let Some(adjustment) = out.get_mut(b"head").and_then(|h| h.get_mut(8..12)) {
        adjustment.fill(0);
    }
    out.insert(*b"cmap", cmap);
    out.insert(*b"name", name(family, style));
    out.insert(*b"post", post(post_table.filter(|p| p.len() >= 32)));
    let bytes = assemble(&out);
    // What is written must read back as a font that maps the same text to the same glyphs.
    let check = FontRef::new(&bytes).map_err(|_| Refusal::Inconsistent)?;
    if check.head().is_err() || check.hhea().is_err() || check.maxp().is_err() || check.os2().is_err() || check.loca(None).is_err() {
        return Err(Refusal::Inconsistent);
    }
    let charmap = check.charmap();
    if mappings.iter().any(|(&cp, &gid)| charmap.map(cp).map(|g| g.to_u32()) != Some(u32::from(gid))) {
        return Err(Refusal::Inconsistent);
    }
    Ok(WordFace { bytes, bold, italic })
}

#[cfg(test)]
mod tests;
