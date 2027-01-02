//! A minimal text extractor, independent of the interpreter's font metrics and hit test.

use std::collections::HashMap;

use pdfcraft_content::{Matrix, parse};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};
use pdfcraft_fonts::pdf::{CmapLexer, CmapToken as Tok, NamedCmap, UsedCmap, cmap_chain};

use super::util::{Ctx, latin1, resolve_strict};
use crate::annots_of;
use crate::verify::limits::{MAX_CMAP, MAX_CMAP_ENTRIES, MAX_CMAP_WORK, MAX_CODESPACES, MAX_DEPTH};

/// Is this one of the glyph-carrying text-showing operators (`Tj`, `'`, `"`, and `TJ` with at
/// least one non-empty string)? A `TJ` of numbers only (the gap redaction leaves for a removed
/// string) moves the cursor but shows nothing, so it does not count.
pub(super) fn carries_glyphs(op: &pdfcraft_content::Op) -> bool {
    let nonempty = |o: &Object| o.as_string().is_some_and(|s| !s.bytes.is_empty());
    match op.op.as_slice() {
        b"Tj" | b"'" | b"\"" => op.operands.last().is_some_and(nonempty),
        b"TJ" => op.back(0).and_then(Object::as_array).is_some_and(|a| a.iter().any(nonempty)),
        _ => false,
    }
}

/// A page's text as two whitespace-free views: decoded text, and the character codes as Latin-1
/// (what fonts without a usable mapping show).
#[derive(Default)]
pub(super) struct Extracted {
    pub(super) text: String,
    pub(super) raw: String,
    pub(super) glyph_ops: usize,
    /// Glyph-carrying operators whose text could not be decoded.
    pub(super) undecodable_ops: usize,
    /// Those of them whose every code is known to be white space.
    pub(super) blank_ops: usize,
    /// Per region asked about: glyphs whose centre this extractor places inside it.
    pub(super) shown_in: Vec<usize>,
    /// Glyph-carrying operators drawn where this extractor can't place them (tiling patterns,
    /// or an annotation appearance without a usable `/Rect`).
    pub(super) unplaced: usize,
}

/// How one font turns codes into text.
#[derive(Clone, Default)]
pub(super) struct Decoder {
    pub(super) map: HashMap<u32, String>,
    /// The embedded `/Encoding` of a composite font.
    encoding: Option<Encoding>,
    /// Bytes per code of a font without `encoding`.
    pub(super) width: usize,
    /// No way to read these codes as text (composite font without a mapping).
    pub(super) opaque: bool,
}

/// The code lengths and the CIDs that an embedded `/Encoding` and the CMaps it uses give.
#[derive(Clone, Default)]
struct Encoding {
    /// The codespace ranges of the nearest CMap that has any, as `(low, high)`, short codes first.
    spaces: Vec<(Vec<u8>, Vec<u8>)>,
    /// The CID of each code, by the length of the code and its number.
    cids: HashMap<(usize, u32), u32>,
    /// The same for `.notdef` ranges.
    notdefs: HashMap<(usize, u32), u32>,
    /// The predefined CMap at the end of the chain.
    named: Option<NamedCmap>,
}

impl Encoding {
    /// `Err` when one of the CMaps can't be read in full.
    fn new(doc: &Document, encoding: &Object, ctx: &Ctx) -> Result<Self, ()> {
        let mut out = Encoding::default();
        let mut work = 0usize;
        for used in chain_of(doc, encoding, ctx)? {
            match used {
                UsedCmap::Named(named) => out.named = Some(named),
                UsedCmap::Program(program) => out.add(&program, |n| {
                    work = work.saturating_add(n);
                    if work <= MAX_CMAP_WORK && ctx.charge(n) { Ok(()) } else { Err(()) }
                })?,
            }
        }
        Ok(out)
    }

    /// Adds what the CMaps before `program` leave out. `step` pays for the codes that an entry covers.
    fn add(&mut self, program: &[u8], mut step: impl FnMut(usize) -> Result<(), ()>) -> Result<(), ()> {
        let toks: Vec<_> = CmapLexer::new(program).collect();
        let nearest = self.spaces.is_empty();
        let mut i = 0;
        while let Some(t) = toks.get(i) {
            i += 1;
            let Tok::Word(w) = t else { continue };
            let (range, map) = match *w {
                b"begincodespacerange" => {
                    while let Some(range) = next_entry::<2>(&toks, &mut i) {
                        step(1)?;
                        if let [Tok::Hex(Some(lo)), Tok::Hex(Some(hi))] = range
                            && nearest
                            && lo.len() == hi.len()
                            && lo.len() <= 4
                        {
                            self.spaces.push((lo.clone(), hi.clone()));
                        }
                    }
                    continue;
                }
                b"begincidrange" => (true, &mut self.cids),
                b"begincidchar" => (false, &mut self.cids),
                b"beginnotdefrange" => (true, &mut self.notdefs),
                b"beginnotdefchar" => (false, &mut self.notdefs),
                _ => continue,
            };
            // Every code of a `.notdef` range has the same CID.
            let counts = *w == b"begincidrange";
            loop {
                let entry = if range {
                    next_entry::<3>(&toks, &mut i).map(|[lo, hi, cid]| (lo, hi, cid))
                } else {
                    next_entry::<2>(&toks, &mut i).map(|[code, cid]| (code, code, cid))
                };
                let Some((lo, hi, cid)) = entry else { break };
                let (Tok::Hex(Some(lo)), Tok::Hex(Some(hi)), Some(cid)) = (lo, hi, unsigned_number(cid)) else { continue };
                let (first, last) = (code_of(lo), code_of(hi));
                if first <= last {
                    step(usize::try_from(last - first).map_err(|_| ())?.saturating_add(1))?;
                    for code in first..=last {
                        let cid = if counts { cid.saturating_add(code - first) } else { cid };
                        map.entry((lo.len(), code)).or_insert(cid);
                    }
                    if map.len() > MAX_CMAP_ENTRIES {
                        return Err(());
                    }
                }
            }
        }
        if nearest {
            self.spaces.sort_unstable_by(|a, b| (a.0.len(), a).cmp(&(b.0.len(), b)));
            self.spaces.dedup();
            if self.spaces.len() > MAX_CODESPACES {
                return Err(());
            }
        }
        Ok(())
    }

    /// How many bytes the first code of `bytes` has: two when no CMap says it.
    fn code_len(&self, bytes: &[u8], ctx: &Ctx) -> Result<usize, ()> {
        if let Some((shortest, _)) = self.spaces.first() {
            for (lo, hi) in &self.spaces {
                if !ctx.charge(1) {
                    return Err(());
                }
                if bytes.get(..lo.len()).is_some_and(|code| code.iter().zip(lo.iter().zip(hi)).all(|(b, (lo, hi))| (lo..=hi).contains(&b))) {
                    return Ok(lo.len());
                }
            }
            return Ok(shortest.len());
        }
        let mapped = |code: u32, len: u8| [&self.cids, &self.notdefs].into_iter().any(|map| map.contains_key(&(usize::from(len), code)));
        let Some(named) = &self.named else { return Ok(2) };
        named.try_code_len(bytes, mapped, || ctx.charge(1).then_some(()).ok_or(()))
    }

    /// The CID of the code `code` of `len` bytes: the code itself when no CMap has CIDs, and otherwise 0
    /// for a code that the CMaps leave out.
    fn cid(&self, code: u32, len: usize) -> u32 {
        if self.cids.is_empty() && self.notdefs.is_empty() && self.named.is_none() {
            return code;
        }
        let named = self.named.as_ref();
        let key = (len, code);
        let mapped = self.cids.get(&key).copied().or_else(|| named.filter(|n| !n.is_notdef(code))?.cid(code));
        mapped.or_else(|| self.notdefs.get(&key).copied()).or_else(|| named?.cid(code)).unwrap_or(0)
    }
}

/// One code of a shown string.
pub(super) struct Shown {
    /// What the widths of the font are listed by: the CID in a composite font, and otherwise the code.
    pub(super) cid: u32,
    /// Its text; `None` when there is no way to read it as text.
    pub(super) text: Option<String>,
}

impl Decoder {
    fn latin1() -> Self {
        Decoder { width: 1, ..Decoder::default() }
    }

    /// `Err` when the font's own data can't be read in full (a damaged or oversized CMap).
    fn new(doc: &Document, font: &Dict, ctx: &Ctx) -> Result<Self, ()> {
        let composite = font.name(b"Subtype") == Some(b"Type0");
        let mut d = Decoder { width: if composite { 2 } else { 1 }, ..Decoder::default() };
        if composite
            && let Some(encoding) = font.get(b"Encoding")
            && matches!(&*doc.resolve(encoding), Object::Stream(_))
        {
            d.encoding = Some(Encoding::new(doc, encoding, ctx)?);
        }
        if let Some(tu) = font.get(b"ToUnicode")
            && matches!(&*doc.resolve(tu), Object::Stream(_))
        {
            let (map, width) = to_unicode(doc, tu, composite, ctx)?;
            if !map.is_empty() {
                d.map = map;
                // A simple font's codes have one byte, whatever the codespace of the CMap says.
                if let Some(w) = width.filter(|_| composite) {
                    d.width = w;
                }
                return Ok(d);
            }
        }
        if composite {
            d.opaque = true;
            return Ok(d);
        }
        // Simple font: Latin-1, with the /Differences of the encoding.
        if let Some(enc) = font.get(b"Encoding").map(|e| doc.resolve(e))
            && let Some(diff) = enc.as_dict().and_then(|e| e.get(b"Differences")).map(|x| doc.resolve(x))
            && let Some(items) = diff.as_array()
        {
            let mut code = 0u32;
            for it in items {
                match &*doc.resolve(it) {
                    Object::Int(i) => code = u32::try_from(*i).unwrap_or(0),
                    Object::Name(n) => {
                        if let Some(c) = std::str::from_utf8(n).ok().and_then(pdfcraft_fonts::pdf::glyph_unicode) {
                            d.map.insert(code, c.to_string());
                        }
                        code = code.saturating_add(1);
                    }
                    _ => {}
                }
            }
        }
        Ok(d)
    }

    /// Each code of a shown string.
    fn split(&self, s: &[u8], ctx: &Ctx) -> Result<Vec<Shown>, ()> {
        let mut out = Vec::new();
        let mut rest = s;
        while !rest.is_empty() {
            let own = match &self.encoding {
                Some(encoding) => Some(encoding.code_len(rest, ctx)?),
                None => None,
            };
            let w = own.unwrap_or(self.width).max(1);
            let Some((c, after)) = rest.split_at_checked(w.min(rest.len())) else { break };
            rest = after;
            let code = code_of(c);
            let text = if self.opaque {
                None
            } else {
                match self.map.get(&code) {
                    Some(t) => Some(t.clone()),
                    // A code of an embedded encoding says nothing about its text.
                    None if self.map.is_empty() || own.is_none() && w == 1 && code < 256 => {
                        Some(char::from(u8::try_from(code).unwrap_or(b'?')).to_string())
                    }
                    None => None,
                }
            };
            out.push(Shown { cid: self.encoding.as_ref().map_or(code, |e| e.cid(code, c.len())), text });
        }
        Ok(out)
    }
}

/// A font as the geometric check sees it: its decoder and its own simple width model.
#[derive(Clone)]
pub(super) struct Font {
    pub(super) dec: Decoder,
    /// Advance per code of a simple font and per CID of a composite one, in text space units per 1 em
    /// of font size (0.5 = half an em).
    pub(super) widths: HashMap<u32, f64>,
    /// Advance of a code `widths` doesn't list.
    pub(super) default_width: f64,
    pub(super) vertical: bool,
}

/// The width a font without usable `/Widths` is assumed to have (half an em).
pub(super) const FLAT_WIDTH: f64 = 0.5;

impl Font {
    fn flat() -> Self {
        Font { dec: Decoder::latin1(), widths: HashMap::new(), default_width: FLAT_WIDTH, vertical: false }
    }

    fn new(doc: &Document, font: &Dict, ctx: &Ctx) -> Result<Self, ()> {
        let dec = Decoder::new(doc, font, ctx)?;
        let mut f = Font { dec, widths: HashMap::new(), default_width: FLAT_WIDTH, vertical: false };
        let num = |o: &Object| doc.resolve(o).as_f64();
        if font.name(b"Subtype") == Some(b"Type0") {
            f.vertical = crate::interp::is_vertical(doc, font);
            let desc = font.get(b"DescendantFonts").map(|d| doc.resolve(d)).and_then(|d| d.as_array().and_then(|a| a.first().cloned()));
            let desc = desc.and_then(|d| doc.resolve(&d).as_dict().cloned());
            if let Some(d) = desc {
                f.default_width = d.get(b"DW").and_then(num).map_or(1.0, |w| w / 1000.0);
                // The array is charged to the shared work budget as it is taken (a form
                // invoked again rebuilds its fonts, so a per-font counter alone would let the
                // same work be paid for many times), and every entry is paid for there too,
                // whether or not it grows the map (a range may rewrite the same codes again
                // and again, and the array is bounded only by the file).
                let items: Vec<Object> = match d.get(b"W").map(|w| doc.resolve(w)).and_then(|w| w.as_array().cloned()) {
                    Some(a) => {
                        if !ctx.charge(a.len()) {
                            return Err(());
                        }
                        a
                    }
                    None => Vec::new(),
                };
                let mut work = 0usize;
                let mut step = |n: usize| -> Result<(), ()> {
                    work = work.saturating_add(n);
                    if work <= MAX_CMAP_WORK && ctx.charge(n) { Ok(()) } else { Err(()) }
                };
                let mut i = 0;
                while let Some(first) = items.get(i).and_then(num) {
                    let first = first.max(0.0) as u32;
                    match items.get(i + 1).map(|o| doc.resolve(o)) {
                        Some(a) if a.as_array().is_some() => {
                            step(a.as_array().map_or(0, Vec::len))?;
                            for (k, w) in a.as_array().into_iter().flatten().enumerate() {
                                if f.widths.len() >= MAX_CMAP_ENTRIES {
                                    return Err(());
                                }
                                if let (Some(w), Ok(k)) = (num(w), u32::try_from(k)) {
                                    f.widths.insert(first.saturating_add(k), w / 1000.0);
                                }
                            }
                            i += 2;
                        }
                        Some(last) => {
                            let (Some(last), Some(w)) = (last.as_f64(), items.get(i + 2).and_then(num)) else { break };
                            let last = (last.max(0.0) as u32).min(first.saturating_add(0xFFFF));
                            // Each code the range covers is paid for, grown or not (a span is at
                            // most 0x10000 codes, so the count always fits).
                            step(last.saturating_sub(first) as usize + 1)?;
                            for c in first..=last {
                                if f.widths.len() >= MAX_CMAP_ENTRIES {
                                    return Err(());
                                }
                                f.widths.insert(c, w / 1000.0);
                            }
                            i += 3;
                        }
                        None => break,
                    }
                }
            }
        } else {
            // Glyph space units per em: 1000, or what a Type3 font's matrix says.
            let scale = if font.name(b"Subtype") == Some(b"Type3") {
                font.get(b"FontMatrix").map(|m| doc.resolve(m)).and_then(|m| m.as_array().and_then(|a| a.first().and_then(num))).unwrap_or(0.001)
            } else {
                0.001
            };
            let first = font.get(b"FirstChar").and_then(num).map_or(0, |v| v.max(0.0) as u32);
            let missing = font
                .get(b"FontDescriptor")
                .map(|d| doc.resolve(d))
                .and_then(|d| d.as_dict().and_then(|d| d.get(b"MissingWidth").and_then(num)))
                .map(|w| w * scale);
            if let Some(ws) = font.get(b"Widths").map(|w| doc.resolve(w)).and_then(|w| w.as_array().cloned()) {
                if ws.len() > MAX_CMAP_ENTRIES {
                    return Err(());
                }
                for (k, w) in ws.iter().enumerate() {
                    if let (Some(w), Ok(k)) = (num(w), u32::try_from(k)) {
                        f.widths.insert(first.saturating_add(k), w * scale);
                    }
                }
                f.default_width = missing.unwrap_or(0.0);
            } else if let Some(std) = pdfcraft_fonts::Std14::from_base_font(&String::from_utf8_lossy(font.name(b"BaseFont").unwrap_or(b""))) {
                // No /Widths: a standard font has exact published widths, by WinAnsi code (Symbol,
                // ZapfDingbats and other encodings are refused before the proof is reached).
                for code in 0..=255u8 {
                    f.widths.insert(u32::from(code), std.width(code) / 1000.0);
                }
                f.default_width = if std.is_fixed_pitch() { 0.6 } else { 0.0 };
            }
        }
        Ok(f)
    }

    fn width(&self, cid: u32) -> f64 {
        self.widths.get(&cid).copied().unwrap_or(self.default_width)
    }
}

pub(super) fn utf16_text(b: &[u8]) -> String {
    if let [c] = b {
        return char::from(*c).to_string();
    }
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
    String::from_utf16_lossy(&units)
}

pub(super) fn code_of(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, x| a.wrapping_shl(8) | u32::from(*x))
}

/// An unsigned decimal CMap operand; `None` for any other token and for a number that a `u32` can't hold.
fn unsigned_number(token: &Tok<'_>) -> Option<u32> {
    let Tok::Word(word) = token else { return None };
    std::str::from_utf8(word).ok()?.parse().ok()
}

/// The `N` tokens of the next entry of a CMap section, usable or not, with `at` moved past them. `None`
/// where the section ends: at an operator that starts or ends a section, which `at` doesn't pass, or at
/// the end of the program.
fn next_entry<'t, 'a, const N: usize>(toks: &'t [Tok<'a>], at: &mut usize) -> Option<&'t [Tok<'a>; N]> {
    let entry = toks.get(*at..)?.first_chunk::<N>()?;
    if entry.iter().any(Tok::is_section_boundary) {
        return None;
    }
    *at += N;
    Some(entry)
}

/// [`next_entry`] of a ToUnicode CMap, after any numbers before it: they belong to no entry.
fn next_text_entry<'t, 'a, const N: usize>(toks: &'t [Tok<'a>], at: &mut usize) -> Option<&'t [Tok<'a>; N]> {
    while toks.get(*at).is_some_and(|t| unsigned_number(t).is_some()) {
        *at += 1;
    }
    next_entry(toks, at)
}

/// The embedded CMap `cmap` and those it uses, nearest first. `Err` when one of the streams can't be
/// decoded, when together they are bigger than [`MAX_CMAP`], or when there are more of them than are
/// read.
fn chain_of(doc: &Document, cmap: &Object, ctx: &Ctx) -> Result<Vec<UsedCmap>, ()> {
    let mut left = MAX_CMAP;
    let chain = cmap_chain(doc, cmap, |stream| {
        let program = ctx.decode(doc, stream)?;
        left = left.checked_sub(program.len()).ok_or(())?;
        Ok::<_, ()>(Some(program))
    })?;
    if chain.complete { Ok(chain.cmaps) } else { Err(()) }
}

/// The text of each code in the embedded ToUnicode CMap `cmap` and the CMaps it uses, and the code
/// length of the nearest codespace among them. The nearest CMap that has a code gives its text. `Err`
/// when [`chain_of`] fails or the CMaps pass a limit of [`parse_cmap`].
fn to_unicode(doc: &Document, cmap: &Object, composite: bool, ctx: &Ctx) -> Result<(HashMap<u32, String>, Option<usize>), ()> {
    let chain = chain_of(doc, cmap, ctx)?;
    let mut work = 0;
    let mut map = HashMap::new();
    let mut width = None;
    // From the end of the chain, so that a nearer CMap replaces what it gives again.
    for used in chain.iter().rev() {
        let (texts, own_width) = match used {
            UsedCmap::Program(program) => parse_cmap(program, &mut work).ok_or(())?,
            UsedCmap::Named(named) => {
                let last = if composite { u16::MAX } else { u16::from(u8::MAX) };
                if !ctx.charge(usize::from(last)) {
                    return Err(());
                }
                // Identity and the CMaps that give text have codes of two bytes.
                (named.texts(last).collect(), Some(2))
            }
        };
        map.extend(texts);
        if map.len() > MAX_CMAP_ENTRIES {
            return Err(());
        }
        width = own_width.or(width);
    }
    Ok((map, width))
}

/// `bfchar` / `bfrange` entries of a ToUnicode CMap, and the code length of its codespace.
/// `None` when the CMap is bigger than [`MAX_CMAP_ENTRIES`] entries or its steps bring `work`, which
/// the CMaps of a font share, past [`MAX_CMAP_WORK`]: a map that is cut short would read as "no such
/// code". An entry with a string that isn't whole bytes of hex digits, or with another token in the
/// place of a string, is left out. An unclosed array can end at `endbfrange`; if that boundary is also
/// missing, return `None`.
pub(super) fn parse_cmap(data: &[u8], work: &mut usize) -> Option<(HashMap<u32, String>, Option<usize>)> {
    let toks: Vec<_> = CmapLexer::new(data).collect();
    let mut map: HashMap<u32, String> = HashMap::new();
    let mut width = None;
    // Every step is paid for, whether or not it grows the map (a range may rewrite the same
    // codes again and again).
    let mut step = |n: usize| -> Option<()> {
        *work = work.saturating_add(n);
        (*work <= MAX_CMAP_WORK).then_some(())
    };
    let mut i = 0;
    while let Some(t) = toks.get(i) {
        i += 1;
        let Tok::Word(w) = t else { continue };
        match *w {
            b"begincodespacerange" => {
                // The first range that can be read gives the length.
                while let Some(range) = next_text_entry::<2>(&toks, &mut i) {
                    if let [Tok::Hex(Some(lo)), Tok::Hex(Some(_))] = range {
                        width = Some(lo.len());
                        break;
                    }
                }
            }
            b"beginbfchar" => {
                while let Some(entry) = next_text_entry::<2>(&toks, &mut i) {
                    step(1)?;
                    if let [Tok::Hex(Some(src)), Tok::Hex(Some(dst))] = entry {
                        map.insert(code_of(src), utf16_text(dst));
                    }
                    if map.len() > MAX_CMAP_ENTRIES {
                        return None;
                    }
                }
            }
            b"beginbfrange" => {
                while let Some([lo, hi, dst]) = next_text_entry::<3>(&toks, &mut i) {
                    let bounds = match (lo, hi) {
                        (Tok::Hex(Some(lo)), Tok::Hex(Some(hi))) => Some((code_of(lo), code_of(hi))),
                        _ => None,
                    };
                    match dst {
                        Tok::Open => {
                            let mut k = 0u32;
                            loop {
                                let t = toks.get(i)?;
                                match t {
                                    Tok::Close => {
                                        i += 1;
                                        break;
                                    }
                                    Tok::Word(b"endbfrange") => break,
                                    t if t.is_section_boundary() => return None,
                                    _ => {}
                                }
                                step(1)?;
                                // Skip entries without usable endpoints, and count bad destinations in place.
                                if let (Some((lo, hi)), Tok::Hex(Some(d))) = (bounds, t)
                                    && let Some(code) = lo.checked_add(k).filter(|code| *code <= hi)
                                {
                                    map.insert(code, utf16_text(d));
                                    if map.len() > MAX_CMAP_ENTRIES {
                                        return None;
                                    }
                                }
                                k = k.saturating_add(1);
                                i += 1;
                            }
                        }
                        Tok::Hex(Some(dst)) => {
                            let Some((lo, hi)) = bounds else { continue };
                            let span = hi.saturating_sub(lo).min(0xFFFF);
                            let base = utf16_text(dst);
                            step(usize::try_from(span).ok()?.saturating_add(1))?;
                            for k in 0..=span {
                                let mut chars: Vec<char> = base.chars().collect();
                                if let Some(last) = chars.last_mut() {
                                    *last = char::from_u32(u32::from(*last).saturating_add(k)).unwrap_or('\u{fffd}');
                                }
                                map.insert(lo.saturating_add(k), chars.into_iter().collect());
                            }
                            if map.len() > MAX_CMAP_ENTRIES {
                                return None;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Some((map, width))
}

pub(super) fn res_dict(doc: &Document, res: &Dict, key: &[u8]) -> Dict {
    res.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default()
}

pub(super) fn push_squashed(into: &mut String, s: &str) {
    into.extend(s.chars().filter(|c| !c.is_whitespace() && *c != '\u{feff}'));
}

/// A form's or an annotation appearance's `/Matrix`, the array and each entry direct or by reference: absent or null
/// is the identity, present but malformed is an error (guessing the identity would put its content in the
/// wrong place). A reference to a reference is malformed here: readers disagree on following it
/// (Poppler doesn't, the app's renderer does), so where the content draws can't be told. The
/// redaction walk reads a form's with it too.
pub(crate) fn matrix_of(doc: &Document, dict: &Dict) -> Result<Matrix, ()> {
    let Some(m) = dict.get(b"Matrix") else { return Ok(Matrix::IDENTITY) };
    // Each reference is followed one hop. The array is read in place when written directly, and
    // its length checked before any entry is read: the walk reads it at every `Do`, and an array of
    // any length would be copied each time.
    let held;
    let m = match m {
        Object::Ref(r) => {
            held = doc.get(*r);
            &*held
        }
        direct => direct,
    };
    // A null value is no entry (ISO 32000-2 §7.3.9), whether given directly or by reference.
    if matches!(m, Object::Null) {
        return Ok(Matrix::IDENTITY);
    }
    let items = m.as_array().filter(|a| a.len() == 6).ok_or(())?;
    let mut values = [0.0; 6];
    for (value, item) in values.iter_mut().zip(items) {
        let n = match item {
            Object::Ref(r) => doc.get(*r).as_f64(),
            direct => direct.as_f64(),
        };
        *value = n.filter(|n| n.is_finite()).ok_or(())?;
    }
    Ok(Matrix(values))
}

/// A form's `/BBox` as `[x0 y0 x1 y1]`: absent is `None`, present but malformed is an error.
pub(crate) fn bbox_of(doc: &Document, dict: &Dict) -> Result<Option<[f64; 4]>, ()> {
    let Some(b) = dict.get(b"BBox") else { return Ok(None) };
    // Only a reference is resolved; a direct value is read in place, since `resolve` copies it.
    // The walk reads the box at every `Do`, and a direct array of any length (or an entry that is
    // itself a large array) would be copied each time.
    let held;
    let b = match b {
        Object::Ref(_) => {
            held = doc.resolve(b);
            &*held
        }
        direct => direct,
    };
    // A null value is no entry (ISO 32000-2 §7.3.9), whether given directly or by reference.
    if matches!(b, Object::Null) {
        return Ok(None);
    }
    // The length is checked before any entry is read.
    let items = b.as_array().filter(|a| a.len() == 4).ok_or(())?;
    let mut v = [0.0; 4];
    for (value, item) in v.iter_mut().zip(items) {
        let n = match item {
            Object::Ref(_) => doc.resolve(item).as_f64(),
            direct => direct.as_f64(),
        };
        *value = n.filter(|n| n.is_finite()).ok_or(())?;
    }
    let [a, b, c, d] = v;
    Ok(Some([a.min(c), b.min(d), a.max(c), b.max(d)]))
}

/// The content streams of a page as `(raw object, decoded)`, a missing or unreadable entry an
/// error. `skip_overlay` leaves out the streams this run drew the boxes and labels with.
pub(super) fn page_content(doc: &Document, page: &Dict, ctx: &Ctx, skip_overlay: bool) -> Result<Vec<u8>, ()> {
    let list: Vec<Object> = match page.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*resolve_strict(doc, c)? {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    let mut data: Vec<u8> = Vec::new();
    for o in &list {
        match &*resolve_strict(doc, o)? {
            Object::Stream(s) => {
                let d = ctx.decode(doc, s)?;
                if skip_overlay && ctx.is_overlay(&d) {
                    continue;
                }
                data.extend(d);
                data.push(b'\n');
            }
            // A null entry is an empty piece, as for the redaction itself (ISO 32000-2 7.3.9).
            Object::Null => {}
            _ => return Err(()),
        }
    }
    Ok(data)
}

/// The text of a page: its content, the forms and patterns it reaches (visible or not), and the
/// appearance streams of its annotations; and which of `regions` still hold glyphs.
pub(super) fn extract_page(doc: &Document, page: &Dict, ctx: &Ctx, regions: &[[f64; 4]]) -> Result<Extracted, ()> {
    let data = page_content(doc, page, ctx, true)?;
    let res = page.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
    let mut ex = Extractor { doc, ctx, regions, out: Extracted { shown_in: vec![0; regions.len()], ..Extracted::default() }, stack: Vec::new() };
    ex.scope(&data, &res, Matrix::IDENTITY, 0, true)?;
    for a in annots_of(doc, page) {
        let Some(d) = doc.resolve(&a).as_dict().cloned() else { continue };
        let Some(ap) = d.get(b"AP").and_then(|x| doc.resolve(x).as_dict().cloned()) else { continue };
        let rect =
            d.get(b"Rect").and_then(|r| doc.resolve(r).as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f64()).collect::<Vec<_>>()));
        for (_, state) in ap.iter() {
            let s = doc.resolve(state);
            let streams: Vec<(Option<ObjRef>, Object)> = match &*s {
                Object::Stream(_) => vec![(state.as_ref(), (*s).clone())],
                Object::Dict(sub) => sub.iter().map(|(_, v)| (v.as_ref(), (*doc.resolve(v)).clone())).collect(),
                _ => Vec::new(),
            };
            for (r, o) in streams {
                if let Object::Stream(st) = o {
                    // Where the appearance lands on the page (ISO 32000-2 §12.5.5), if it can be told.
                    let ctm = rect.as_deref().and_then(|r| appearance_matrix(doc, &st, r));
                    // A font of the appearance is looked up in the appearance's own resources
                    // first (what the redaction itself does), then in the page's.
                    let own = st.dict.get(b"Resources").and_then(|x| doc.resolve(x).as_dict().cloned());
                    let parent = own.as_ref().unwrap_or(&res);
                    ex.stream(&st, r, parent, ctm.unwrap_or_default(), 1, ctm.is_some())?;
                }
            }
        }
    }
    Ok(ex.out)
}

/// The matrix that maps an appearance stream's form space onto an annotation's `/Rect`
/// (ISO 32000-2 §12.5.5): the appearance's `/Matrix`, then the scale that fits the mapped
/// `/BBox` into the rectangle. `None` when that can't be told (no usable `/Rect`, `/BBox` or
/// `/Matrix`, or a mapped box that degenerates).
pub(crate) fn appearance_matrix(doc: &Document, ap: &Stream, rect: &[f64]) -> Option<Matrix> {
    let [rx0, ry0, rx1, ry1] = rect[..] else { return None };
    let bbox = bbox_of(doc, &ap.dict).ok()??;
    let m = matrix_of(doc, &ap.dict).ok()?;
    let t = m.bbox(bbox);
    let (tw, th) = (t[2] - t[0], t[3] - t[1]);
    if tw <= 0.0 || th <= 0.0 {
        return None;
    }
    let (rx0, rx1, ry0, ry1) = (rx0.min(rx1), rx0.max(rx1), ry0.min(ry1), ry0.max(ry1));
    let (sx, sy) = ((rx1 - rx0) / tw, (ry1 - ry0) / th);
    let a = Matrix([sx, 0.0, 0.0, sy, rx0 - t[0] * sx, ry0 - t[1] * sy]);
    Some(m.then(&a))
}

/// Text-state parameters that `q`/`Q` save and restore.
#[derive(Clone)]
pub(super) struct TextGs {
    pub(super) ctm: Matrix,
    pub(super) tc: f64,
    pub(super) tw: f64,
    pub(super) th: f64,
    pub(super) tl: f64,
    pub(super) rise: f64,
    pub(super) size: f64,
    pub(super) font: Vec<u8>,
}

pub(super) struct Extractor<'a> {
    pub(super) doc: &'a Document,
    pub(super) ctx: &'a Ctx,
    pub(super) regions: &'a [[f64; 4]],
    pub(super) out: Extracted,
    pub(super) stack: Vec<ObjRef>,
}

impl Extractor<'_> {
    /// A form or pattern stream. `ctm` maps its space onto the page's; `placed` is false where
    /// that mapping is not known.
    fn stream(&mut self, s: &Stream, id: Option<ObjRef>, parent: &Dict, ctm: Matrix, depth: usize, placed: bool) -> Result<(), ()> {
        if let Some(r) = id {
            if self.stack.contains(&r) {
                return Ok(());
            }
            self.stack.push(r);
        }
        let result = (|| {
            let data = self.ctx.decode(self.doc, s)?;
            let own = s.dict.get(b"Resources").and_then(|r| self.doc.resolve(r).as_dict().cloned());
            self.scope(&data, own.as_ref().unwrap_or(parent), ctm, depth, placed)
        })();
        if id.is_some() {
            self.stack.pop();
        }
        result
    }

    /// Show the strings of one text-showing operator: extract their text, and place each glyph
    /// to count the ones inside a region. `tm` moves along with the pen.
    fn show_text(&mut self, font: &Font, op: &pdfcraft_content::Op, gs: &TextGs, tm: &mut Matrix, placed: bool) -> Result<(), ()> {
        let o = op.op.as_slice();
        // Strings and TJ adjustments, in order.
        let items: Vec<&Object> = match o {
            b"TJ" => op.back(0).and_then(Object::as_array).map(|a| a.iter().collect()).unwrap_or_default(),
            _ => op.operands.last().into_iter().collect(),
        };
        let mut any_text = false;
        // Whether every code shown is known, so that text without a letter is white space.
        let (mut codes_shown, mut all_known) = (false, true);
        for it in items {
            if let Some(n) = it.as_f64() {
                let d = -n / 1000.0 * gs.size;
                let m = if font.vertical { Matrix::translate(0.0, d) } else { Matrix::translate(d * gs.th, 0.0) };
                *tm = m.then(tm);
                continue;
            }
            let Some(s) = it.as_string() else { continue };
            let codes = font.dec.split(&s.bytes, self.ctx)?;
            push_squashed(&mut self.out.raw, &latin1(&s.bytes));
            codes_shown |= !codes.is_empty();
            for Shown { cid, text } in codes {
                let w = font.width(cid);
                let space = text.as_deref().is_some_and(|t| t == " ");
                // The glyph's centre, in text space (the box runs from 0.2 em below the
                // baseline to 0.8 em above), and where the pen moves to.
                let (centre, advance) = if font.vertical {
                    let adv = -gs.size + gs.tc + if space { gs.tw } else { 0.0 };
                    ((0.0, gs.rise - 0.5 * gs.size), Matrix::translate(0.0, adv))
                } else {
                    let adv = (w * gs.size + gs.tc + if space { gs.tw } else { 0.0 }) * gs.th;
                    ((0.5 * w * gs.size * gs.th, gs.rise + 0.3 * gs.size), Matrix::translate(adv, 0.0))
                };
                let visible = text.as_deref().is_none_or(|text| {
                    let start = self.out.text.len();
                    push_squashed(&mut self.out.text, text);
                    self.out.text.len() > start
                });
                all_known &= text.is_some();
                any_text |= text.is_some() && visible;
                if placed && visible && !self.regions.is_empty() {
                    let (x, y) = tm.then(&gs.ctm).apply(centre.0, centre.1);
                    for (r, n) in self.regions.iter().zip(self.out.shown_in.iter_mut()) {
                        if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                            *n += 1;
                        }
                    }
                }
                *tm = advance.then(tm);
            }
        }
        if carries_glyphs(op) {
            self.out.glyph_ops += 1;
            if !any_text {
                self.out.undecodable_ops += 1;
                self.out.blank_ops += usize::from(codes_shown && all_known);
            }
            if !placed {
                self.out.unplaced += 1;
            }
        }
        Ok(())
    }

    fn scope(&mut self, data: &[u8], res: &Dict, ctm: Matrix, depth: usize, placed: bool) -> Result<(), ()> {
        if depth > MAX_DEPTH {
            return Err(());
        }
        let doc = self.doc;
        let fonts = res_dict(doc, res, b"Font");
        let xobjects = res_dict(doc, res, b"XObject");
        let mut cache: HashMap<Vec<u8>, Font> = HashMap::new();
        let mut gs = TextGs { ctm, tc: 0.0, tw: 0.0, th: 1.0, tl: 0.0, rise: 0.0, size: 0.0, font: Vec::new() };
        let mut saved: Vec<TextGs> = Vec::new();
        let (mut tm, mut tlm) = (Matrix::IDENTITY, Matrix::IDENTITY);
        for op in parse(data).ops {
            let o = op.op.as_slice();
            match o {
                b"q" => {
                    if saved.len() >= 4096 {
                        return Err(());
                    }
                    saved.push(gs.clone());
                }
                b"Q" => {
                    if let Some(g) = saved.pop() {
                        gs = g;
                    }
                }
                b"cm" => {
                    if let Some(m) = op.nums::<6>() {
                        gs.ctm = Matrix(m).then(&gs.ctm);
                    }
                }
                b"BT" => {
                    tm = Matrix::IDENTITY;
                    tlm = Matrix::IDENTITY;
                }
                // Operands are read from the end, as the renderer reads them.
                b"Tc" => gs.tc = op.num_back(0).unwrap_or(0.0),
                b"Tw" => gs.tw = op.num_back(0).unwrap_or(0.0),
                b"Tz" => gs.th = op.num_back(0).unwrap_or(100.0) / 100.0,
                b"TL" => gs.tl = op.num_back(0).unwrap_or(0.0),
                b"Ts" => gs.rise = op.num_back(0).unwrap_or(0.0),
                b"Tf" => {
                    gs.font = op.name_back(1).map(<[u8]>::to_vec).unwrap_or_default();
                    gs.size = op.num_back(0).unwrap_or(0.0);
                }
                b"Td" | b"TD" => {
                    if let Some([x, y]) = op.nums::<2>() {
                        if o == b"TD" {
                            gs.tl = -y;
                        }
                        tlm = Matrix::translate(x, y).then(&tlm);
                        tm = tlm;
                    }
                }
                b"Tm" => {
                    if let Some(m) = op.nums::<6>() {
                        tm = Matrix(m);
                        tlm = tm;
                    }
                }
                b"T*" => {
                    tlm = Matrix::translate(0.0, -gs.tl).then(&tlm);
                    tm = tlm;
                }
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    if matches!(o, b"'" | b"\"") {
                        tlm = Matrix::translate(0.0, -gs.tl).then(&tlm);
                        tm = tlm;
                    }
                    if o == b"\""
                        && let (Some(aw), Some(ac)) = (op.num_back(2), op.num_back(1))
                    {
                        (gs.tw, gs.tc) = (aw, ac);
                    }
                    if !cache.contains_key(&gs.font) {
                        let f = match fonts.get(&gs.font).map(|f| doc.resolve(f)) {
                            Some(f) => f.as_dict().map_or_else(|| Ok(Font::flat()), |d| Font::new(doc, d, self.ctx))?,
                            None => Font::flat(),
                        };
                        cache.insert(gs.font.clone(), f);
                    }
                    let Some(font) = cache.get(&gs.font) else { continue };
                    self.show_text(font, &op, &gs, &mut tm, placed)?;
                }
                b"Do" => {
                    let Some(name) = op.last_name() else { continue };
                    let Some(entry) = xobjects.get(name) else { continue };
                    if let Object::Stream(s) = &*doc.resolve(entry)
                        && s.dict.name(b"Subtype") == Some(b"Form")
                    {
                        let m = matrix_of(doc, &s.dict)?;
                        bbox_of(doc, &s.dict)?;
                        self.stream(s, entry.as_ref(), res, m.then(&gs.ctm), depth + 1, placed)?;
                    }
                }
                _ => {}
            }
        }
        // Tiling patterns draw content of their own, repeated where the pattern is used: its
        // glyphs can't be placed.
        for (_, p) in res_dict(doc, res, b"Pattern").iter() {
            if let Object::Stream(s) = &*doc.resolve(p) {
                self.stream(s, p.as_ref(), res, Matrix::IDENTITY, depth + 1, false)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_fonts::pdf::MAX_CMAP_CHAIN;

    /// The text that the proof reads from `shown` in a font with the `/Subtype` `subtype`, whose
    /// `/ToUnicode` has the program `own` and uses the CMap `base`.
    fn read(subtype: &str, own: &str, base: Object, shown: &[u8]) -> Result<String, ()> {
        let mut doc = Document::new_empty();
        let mut cmap = Dict::new();
        let base = if matches!(base, Object::Stream(_)) { Object::Ref(doc.add(base)) } else { base };
        cmap.set(b"UseCMap".to_vec(), base);
        let mut font = Dict::new();
        font.set(b"Subtype".to_vec(), Object::name(subtype));
        font.set(b"ToUnicode".to_vec(), Object::Ref(doc.add(Object::Stream(Stream::flate(cmap, own.as_bytes())))));
        let ctx = Ctx::new(Default::default());
        Ok(Decoder::new(&doc, &font, &ctx)?.split(shown, &ctx)?.into_iter().filter_map(|shown| shown.text).collect())
    }

    fn program(data: &str) -> Object {
        Object::Stream(Stream::flate(Dict::new(), data.as_bytes()))
    }

    /// An entry with a bad string is left out, and those after it are read.
    #[test]
    fn a_bad_entry_of_a_cmap_leaves_out_only_itself() {
        let shown = [0, 1, 0, 2, 0, 3, 0, 4];
        for (own, text) in [
            ("beginbfchar <000> <0041> <0002> <0042> endbfchar", "B"),
            ("beginbfchar <0001> <004> <0002> <0042> endbfchar", "B"),
            ("beginbfrange <000> <0001> <0041> <0002> <0003> <0042> endbfrange", "BC"),
            ("beginbfrange <0001> <0001> <004> <0002> <0003> <0042> endbfrange", "BC"),
            ("beginbfrange <000> <0001> [<0041>] <0002> <0003> <0042> endbfrange", "BC"),
            ("beginbfrange <0001> <0003> [<0041> <004> <0043>] <0004> <0004> <0044> endbfrange", "ACD"),
            // A name or a number in the place of a string.
            ("beginbfchar <0001> /A <0002> <0042> endbfchar", "B"),
            ("beginbfchar <0001> 65 <0002> <0042> endbfchar", "B"),
            ("beginbfrange <0001> <0001> /A <0002> <0003> <0042> endbfrange", "BC"),
            ("beginbfrange <0001> <0001> 65 <0002> <0003> <0042> endbfrange", "BC"),
            ("beginbfrange <0001> /A <0041> <0002> <0003> <0042> endbfrange", "BC"),
            // Numbers between the entries.
            ("beginbfchar 7 <0001> <0041> 7 +7 <0002> <0042> endbfchar", "AB"),
            // A section without its end, or that ends within an entry.
            ("beginbfchar <0001> <0041> 1 beginbfrange <0002> <0003> <0042> endbfrange", "ABC"),
            ("beginbfchar <0001> endbfchar beginbfchar <0002> <0042> endbfchar", "B"),
        ] {
            assert_eq!(read("Type0", own, Object::Null, &shown).as_deref(), Ok(text), "{own}");
        }
        for bad in ["<0> <FF>", "<0000> /A"] {
            let own = format!("begincodespacerange {bad} <00> <FF> endcodespacerange beginbfchar <22> <0058> endbfchar");
            assert_eq!(read("Type0", &own, Object::Null, &[0x22, 0x22]).as_deref(), Ok("XX"), "{own}");
        }
        let mut encoding = Encoding::default();
        let cids = b"begincidchar <000> 1 <0002> 2 endcidchar begincidrange <000> <0003> 1 <0004> <0004> 4 endcidrange";
        assert_eq!(encoding.add(cids, |_| Ok(())), Ok(()));
        assert_eq!([2, 3, 4].map(|code| encoding.cid(code, 2)), [2, 0, 4]);
    }

    /// An entry of an encoding with a bad CID or code leaves its code with CID 0 and the entries after it
    /// in place, so the proof and the editor give each code the same width.
    #[test]
    fn a_bad_entry_of_an_encoding_moves_no_width_to_another_code() {
        let shown = [0, 0x41, 0, 0x42, 0, 0x43];
        for own in [
            "begincidchar <0041> 65 <0042> -1 <0043> 67 endcidchar",
            "begincidchar <0041> 65 <0042> /A <0043> 67 endcidchar",
            "begincidchar <0041> 65 <0042> 4294967296 <0043> 67 endcidchar",
            "begincidchar <0041> 65 /A 66 <0043> 67 endcidchar",
            "begincidrange <0041> <0041> 65 <0042> <0042> -1 <0043> <0043> 67 endcidrange",
            "begincidrange <0041> <0041> 65 <0042> /A 66 <0043> <0043> 67 endcidrange",
            "beginnotdefchar <0041> 65 <0042> -1 <0043> 67 endnotdefchar",
            "beginnotdefrange <0041> <0041> 65 <0042> <0042> -1 <0043> <0043> 67 endnotdefrange",
            "begincodespacerange <00> /A <0000> <FFFF> endcodespacerange begincidchar <0041> 65 <0043> 67 endcidchar",
        ] {
            let doc = Document::new_empty();
            let widths = |list: &[i64]| Object::Array(list.iter().map(|w| Object::Int(*w)).collect());
            let mut descendant = Dict::new();
            descendant.set(b"W".to_vec(), Object::Array(vec![Object::Int(0), widths(&[100]), Object::Int(65), widths(&[650, 660, 670])]));
            let mut font = Dict::new();
            font.set(b"Subtype".to_vec(), Object::name("Type0"));
            font.set(b"Encoding".to_vec(), program(own));
            font.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(descendant)]));
            let ctx = Ctx::new(Default::default());
            let proof = Font::new(&doc, &font, &ctx)
                .and_then(|f| Ok(f.dec.split(&shown, &ctx)?.iter().map(|s| (f.width(s.cid) * 1000.0).round()).collect::<Vec<_>>()));
            assert_eq!(proof, Ok(vec![650.0, 100.0, 670.0]), "{own}");
            let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(&doc, &font);
            let editor: Vec<_> = metrics.codes(&shown).into_iter().map(|(code, _)| (metrics.width(code) * 1000.0).round()).collect();
            assert_eq!(editor, [650.0, 100.0, 670.0], "{own}");
        }
    }

    #[test]
    fn cmap_cids_accept_a_leading_plus() {
        let mut encoding = Encoding::default();
        let cids = b"2 begincidchar <0001> +7 <0002> 8 endcidchar
            1 begincidrange <0003> <0004> +9 endcidrange
            1 beginnotdefchar <0005> +11 endnotdefchar
            1 beginnotdefrange <0006> <0007> +12 endnotdefrange";
        assert_eq!(encoding.add(cids, |_| Ok(())), Ok(()));
        assert_eq!([1, 2, 3, 4, 5, 6, 7].map(|code| encoding.cid(code, 2)), [7, 8, 9, 10, 11, 12, 12]);
    }

    /// The proof and the editor read the same text from a range with a bad string, a stray number or
    /// more destinations than codes, and from the section after a range that isn't closed.
    #[test]
    fn a_bad_range_moves_no_text_to_another_code() {
        let shown = [0, 1, 0, 2, 0, 3];
        for (own, text) in [
            ("beginbfrange <0001> <0003> [<0041> +7 <0043>] endbfrange", "AC"),
            ("beginbfrange <0001> <0003> [<0041> 7 <0043>] endbfrange", "AC"),
            ("beginbfchar <0003> <0058> endbfchar beginbfrange <0001> <0001> [<0041> null <0043>] endbfrange", "AX"),
            ("beginbfrange <ZZ> <0001> <0041> 1 beginbfchar <0002> <0042> endbfchar", "B"),
            ("beginbfrange <ZZ> <0001> <0041> <0003> <0003> <0043> endbfrange", "C"),
        ] {
            assert_eq!(read("Type0", own, Object::Null, &shown).as_deref(), Ok(text), "{own}");
            let mut font = Dict::new();
            font.set(b"Subtype".to_vec(), Object::name("Type0"));
            font.set(b"ToUnicode".to_vec(), program(own));
            let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(&Document::new_empty(), &font);
            assert_eq!(metrics.decode(&shown), text, "{own}");
        }
    }

    #[test]
    fn unclosed_cmap_arrays_stop_at_the_section_boundary() {
        let doc = Document::new_empty();
        let mut font = Dict::new();
        font.set(b"Subtype".to_vec(), Object::name("Type0"));
        let shown = [0, 1, 0, 2];
        for (lo, expected) in [("000", "B"), ("0001", "AB")] {
            let own = format!("1 beginbfrange <{lo}> <0001> [<0041> endbfrange 1 beginbfchar <0002> <0042> endbfchar");
            assert_eq!(read("Type0", &own, Object::Null, &shown).as_deref(), Ok(expected), "{own}");
            font.set(b"ToUnicode".to_vec(), program(&own));
            let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(&doc, &font);
            assert_eq!(metrics.text_of(2).as_deref(), Some("B"), "{own}");
        }
        for own in ["1 beginbfrange <000> <0001> [<0041>", "1 beginbfrange <0001> <0001> [<0041> 1 beginbfchar <0002> <0042> endbfchar ]"] {
            assert_eq!(read("Type0", own, Object::Null, &shown), Err(()), "{own}");
        }
    }

    #[test]
    fn literal_strings_inside_cmap_dictionaries_do_not_define_mappings() {
        let doc = Document::new_empty();
        let ctx = Ctx::new(Default::default());
        let mut font = Dict::new();
        font.set(b"Subtype".to_vec(), Object::name("Type0"));
        font.set(b"Encoding".to_vec(), program("<< /Note (> 1 begincidchar <0041> 7 endcidchar) >> pop 1 begincidchar <0041> 9 endcidchar"));
        font.set(b"ToUnicode".to_vec(), program("1 beginbfchar <0041> <0041> endbfchar << /Note (> 1 beginbfchar <0041> <0058> endbfchar) >> pop"));
        let codes = Decoder::new(&doc, &font, &ctx)
            .and_then(|d| d.split(&[0, b'A'], &ctx))
            .map(|codes| codes.into_iter().map(|s| (s.cid, s.text)).collect::<Vec<_>>());
        assert_eq!(codes, Ok(vec![(9, Some("A".to_owned()))]));
    }

    #[test]
    fn codespace_comparisons_spend_the_shared_proof_budget() {
        use crate::verify::limits::MAX_WORK;

        let ranges: String = (0..MAX_CODESPACES).map(|code| format!("<{code:04X}> <{code:04X}> ")).collect();
        let encoding = format!("begincodespacerange {ranges} endcodespacerange");
        let mut font = Dict::new();
        font.set(b"Subtype".to_vec(), Object::name("Type0"));
        font.set(b"Encoding".to_vec(), program(&encoding));
        let mut fonts = Dict::new();
        fonts.set(b"F".to_vec(), Object::Dict(font));
        let mut resources = Dict::new();
        resources.set(b"Font".to_vec(), Object::Dict(fonts));
        let last = MAX_CODESPACES - 1;
        let content = format!("BT /F 12 Tf <{last:04X}> Tj <{last:04X}> Tj ET");
        let doc = Document::new_empty();
        let check = |remaining| {
            let ctx = Ctx::new(Default::default());
            ctx.work.set(MAX_WORK - remaining);
            let mut ex = Extractor { doc: &doc, ctx: &ctx, regions: &[], out: Extracted::default(), stack: Vec::new() };
            ex.scope(content.as_bytes(), &resources, Matrix::IDENTITY, 0, true).map(|()| ex.out.glyph_ops)
        };
        // One pass reads the ranges, and each of the two glyphs searches through them.
        let work = 3 * MAX_CODESPACES as u64;
        assert_eq!(check(work), Ok(2));
        assert_eq!(check(work - 1), Err(()));
    }

    #[test]
    fn inherited_codespace_comparisons_spend_the_shared_proof_budget() {
        use crate::verify::limits::MAX_WORK;

        let doc = Document::new_empty();
        let mut font = Dict::new();
        font.set(b"Subtype".to_vec(), Object::name("Type0"));
        font.set(b"Encoding".to_vec(), program("/CNS-EUC-H usecmap"));
        let mut fonts = Dict::new();
        fonts.set(b"F".to_vec(), Object::Dict(font));
        let mut resources = Dict::new();
        resources.set(b"Font".to_vec(), Object::Dict(fonts));
        let check = |content: &[u8], remaining| {
            let ctx = Ctx::new(Default::default());
            ctx.work.set(MAX_WORK - remaining);
            let mut ex = Extractor { doc: &doc, ctx: &ctx, regions: &[], out: Extracted::default(), stack: Vec::new() };
            ex.scope(content, &resources, Matrix::IDENTITY, 0, true).map(|()| ex.out.glyph_ops)
        };
        // The four-byte code matches after the one- and two-byte ranges have been tried.
        assert_eq!(check(b"BT /F 12 Tf <8EA3FEFE> Tj ET", 1), Err(()));
        assert_eq!(check(b"BT /F 12 Tf <8EA3FEFE> Tj <8EA3FEFE> Tj ET", 2 * MAX_CODESPACES as u64), Ok(2));
    }

    /// The nearest CMap that has a code gives its text. CID 35 of Adobe-Japan1 is B.
    #[test]
    fn the_text_of_a_used_cmap_is_read() {
        const OWN: &str = "1 beginbfchar <0022> <0058> endbfchar";
        let chars = || program("2 beginbfchar <0022> <0059> <0023> <005A> endbfchar");
        let two = [0, 0x22, 0, 0x23];
        assert_eq!(read("Type0", OWN, chars(), &two).as_deref(), Ok("XZ"));
        assert_eq!(read("Type0", OWN, Object::name("Adobe-Japan1-UCS2"), &two).as_deref(), Ok("XB"));
        assert_eq!(read("Type0", &format!("/Adobe-Japan1-UCS2 usecmap {OWN}"), Object::Null, &two).as_deref(), Ok("XB"));
        assert_eq!(read("Type0", OWN, Object::Null, &two).as_deref(), Ok("X"));
        assert_eq!(read("TrueType", OWN, chars(), &[0x22, 0x23]).as_deref(), Ok("XZ"));
        // The code length is that of the used CMap when the user gives none.
        let one_byte = || program("1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <23> <005A> endbfchar");
        assert_eq!(read("Type0", OWN, one_byte(), &[0x22, 0x23]).as_deref(), Ok("XZ"));
    }

    /// A simple font has codes of one byte also where its CMap has a codespace of two.
    #[test]
    fn a_simple_font_has_one_byte_codes() {
        let own = "1 begincodespacerange <0000> <FFFF> endcodespacerange 2 beginbfchar <0022> <0058> <0023> <005A> endbfchar";
        assert_eq!(read("TrueType", own, Object::Null, &[0x22, 0x23]).as_deref(), Ok("XZ"));
        assert_eq!(read("Type0", own, Object::Null, &[0, 0x22, 0, 0x23]).as_deref(), Ok("XZ"));
    }

    /// A used CMap that can't be read in full leaves codes unread, so it fails the font as the font's
    /// own CMap does. The size limit is for the CMaps of a font together.
    #[test]
    fn a_used_cmap_that_cannot_be_read_in_full_fails() {
        const OWN: &str = "1 beginbfchar <0022> <0058> endbfchar";
        let shown = [0, 0x22];
        let mut filter = Dict::new();
        filter.set(b"Filter".to_vec(), Object::name("FlateDecode"));
        assert_eq!(read("Type0", OWN, Object::Stream(Stream::from_raw(filter, b"?".to_vec())), &shown), Err(()));
        let left = MAX_CMAP - OWN.len();
        assert_eq!(read("Type0", OWN, program(&" ".repeat(left)), &shown).as_deref(), Ok("X"));
        assert_eq!(read("Type0", OWN, program(&" ".repeat(left + 1)), &shown), Err(()));
        // A chain with more CMaps than are read.
        for (used, expected) in [(MAX_CMAP_CHAIN - 1, Ok("X")), (MAX_CMAP_CHAIN, Err(()))] {
            let chain = (1..used).fold(program(""), |next, _| {
                let mut dict = Dict::new();
                dict.set(b"UseCMap".to_vec(), next);
                Object::Stream(Stream::flate(dict, b""))
            });
            assert_eq!(read("Type0", OWN, chain, &shown).as_deref(), expected.as_ref().copied(), "{used} used");
        }
    }

    /// A one-byte code that the `/ToUnicode` of a font with an embedded encoding leaves out has no text.
    /// An encoding with more codespace ranges than are compared fails the font.
    #[test]
    fn a_code_of_an_encoding_has_no_text_of_its_own() {
        let read = |encoding: &str| {
            let doc = Document::new_empty();
            let mut font = Dict::new();
            font.set(b"Subtype".to_vec(), Object::name("Type0"));
            font.set(b"Encoding".to_vec(), program(encoding));
            font.set(b"ToUnicode".to_vec(), program("1 beginbfchar <82A0> <0058> endbfchar"));
            let ctx = Ctx::new(Default::default());
            let d = Decoder::new(&doc, &font, &ctx)?;
            Ok(d.split(&[0xA0, 0x82, 0xA0], &ctx)?.into_iter().map(|s| s.text).collect::<Vec<_>>())
        };
        let text = Some("X".to_owned());
        assert_eq!(read("2 begincodespacerange <A0> <A0> <8000> <9FFF> endcodespacerange"), Ok(vec![None, text.clone()]));
        let many = |count: usize| {
            let ranges: String = (0..count).map(|k| format!("<{k:08X}> <{k:08X}> ")).collect();
            format!("begincodespacerange <A0> <A0> <8000> <9FFF> {ranges} endcodespacerange")
        };
        assert_eq!(read(&many(MAX_CODESPACES - 2)), Ok(vec![None, text]));
        assert_eq!(read(&many(MAX_CODESPACES - 1)), Err(()));
    }

    /// The codespace of a `/ToUnicode` map doesn't count where the font embeds an encoding. One without
    /// a codespace has codes of two bytes.
    #[test]
    fn an_encoding_without_a_codespace_has_two_byte_codes() {
        let ctx = Ctx::new(Default::default());
        let mut font = Dict::new();
        font.set(b"Subtype".to_vec(), Object::name("Type0"));
        font.set(b"Encoding".to_vec(), program("1 begincidchar <0041> 7 endcidchar"));
        font.set(b"ToUnicode".to_vec(), program("1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <0041> <0041> endbfchar"));
        let codes = Decoder::new(&Document::new_empty(), &font, &ctx).and_then(|d| d.split(&[0, 0x41], &ctx));
        let codes = codes.map(|codes| codes.into_iter().map(|s| (s.cid, s.text)).collect::<Vec<_>>());
        assert_eq!(codes, Ok(vec![(7, Some("A".to_owned()))]));
    }

    /// The `/Encoding` gives the length of the codes and the CIDs that the widths are listed by, also
    /// where the CMap it uses has them. Adobe-Japan1 has B as CID 265 and the hiragana A as CID 843.
    #[test]
    fn the_encoding_gives_the_lengths_and_the_cids_of_codes() {
        let ranges = "2 begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange 2 begincidrange <41> <42> 264 <82A0> <82A0> 843 endcidrange";
        let notdef = "1 begincidchar <41> 264 endcidchar 1 beginnotdefrange <00> <1F> 3 endnotdefrange";
        let shown = [0x41, 0x82, 0xA0, 0x42];
        for (uses, own, shown, expected) in [
            (None, ranges, &shown[..], vec![264, 843, 265]),
            (Some("90ms-RKSJ-H"), "", &shown, vec![264, 843, 265]),
            (Some("90ms-RKSJ-H"), "1 begincidchar <41> 7 endcidchar", &shown, vec![7, 843, 265]),
            (Some("90ms-RKSJ-H"), notdef, &[1, 2, 0x42], vec![3, 3, 265]),
            (Some("Identity-H"), "1 begincidchar <0041> 7 endcidchar", &[0, 0x41, 0, 0x42], vec![7, 0x42]),
            (Some("CNS-EUC-H"), "1 begincidchar <42> 7 endcidchar", &[0x8E, 0xA3, 0xFE, 0xFE, 0x42], vec![0, 7]),
            (None, "", &[0, 0x41], vec![0x41]),
            // Strings and names are no operators.
            (None, r"(1 \) (begincidchar) <0041> 7 endcidchar) pop /begincidchar <0041> 8 1 begincidchar <0041> 9 endcidchar", &[0, 0x41], vec![9]),
        ] {
            let mut doc = Document::new_empty();
            let mut cmap = Dict::new();
            if let Some(name) = uses {
                cmap.set(b"UseCMap".to_vec(), Object::name(name));
            }
            let mut font = Dict::new();
            font.set(b"Subtype".to_vec(), Object::name("Type0"));
            font.set(b"Encoding".to_vec(), Object::Ref(doc.add(Object::Stream(Stream::flate(cmap, own.as_bytes())))));
            let ctx = Ctx::new(Default::default());
            let cids =
                Decoder::new(&doc, &font, &ctx).and_then(|d| d.split(shown, &ctx)).map(|codes| codes.into_iter().map(|s| s.cid).collect::<Vec<_>>());
            assert_eq!(cids, Ok(expected), "{uses:?} {own}");
        }
    }
}
