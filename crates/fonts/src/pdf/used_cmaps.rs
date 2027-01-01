//! The CMaps that an embedded CMap uses. The `/UseCMap` entry of its stream dictionary names or
//! holds one (ISO 32000-2 §9.7.5.3), and the `usecmap` operator of its program names one. That CMap
//! has the codes which the one that uses it leaves out, and it can use another one in the same way.

use std::fmt;
use std::sync::Arc;

use craft_pdf::interpret::hayro_cmap::{BfString, CMap, CMapName, load_embedded};
use pdfcraft_cos::{Document, Object, Stream};

use super::{Lexer, Tok};

/// The most CMaps of a chain that are read, the font's own included. The renderer has the same limit.
pub const MAX_CMAP_CHAIN: usize = 16;

/// The codes of a predefined CMap have at most this many bytes.
const MAX_CODE_BYTES: u8 = 4;

/// One CMap of a chain.
#[derive(Clone, Debug, PartialEq)]
pub enum UsedCmap {
    /// The decoded program of an embedded CMap.
    Program(Vec<u8>),
    /// A predefined CMap, which only the last one of a chain can be.
    Named(NamedCmap),
}

/// A predefined CMap (ISO 32000-2 §9.7.5.2), or one of the `Adobe-…-UCS2` CMaps that give the text
/// of the CIDs of a character collection.
#[derive(Clone)]
pub struct NamedCmap {
    name: Vec<u8>,
    map: Arc<CMap>,
    spaces: Vec<Codespace>,
}

/// The lowest and the highest code of a codespace range.
type Codespace = (&'static [u8], &'static [u8]);

/// The codespace ranges of a predefined CMap in the binary form that [`load_embedded`] gives, short
/// codes first. One without ranges has those of the CMap it uses, over at most `remaining` of them.
/// `None` when `data` has another form.
fn bundled_codespaces(data: &'static [u8], remaining: usize) -> Option<Vec<Codespace>> {
    let mut segments = data.strip_prefix(b"bcmap\x01")?.get(4..)?;
    let mut spaces = Vec::new();
    let mut base = None;
    while let Some(&kind) = segments.first() {
        // The big-endian segment size includes the type byte and the size itself.
        let size = u32::from_be_bytes(segments.get(1..5)?.try_into().ok()?) as usize;
        let (segment, rest) = segments.split_at_checked(size)?;
        let payload = segment.get(5..)?;
        segments = rest;
        match kind {
            0x09 => base = Some(payload), // usecmap
            0x0c => {
                let (&count, mut ranges) = payload.split_first()?;
                for _ in 0..count {
                    let (&width, bounds) = ranges.split_first()?;
                    let width = usize::from(width);
                    let (low, bounds) = bounds.split_at_checked(width)?;
                    let (high, rest) = bounds.split_at_checked(width)?;
                    spaces.push((low, high));
                    ranges = rest;
                }
            }
            _ => {}
        }
    }
    if spaces.is_empty()
        && let Some(base) = base
    {
        return bundled_codespaces(load_embedded(CMapName::from_bytes(base))?, remaining.checked_sub(1)?);
    }
    spaces.sort_unstable_by_key(|(low, _)| low.len());
    Some(spaces)
}

impl fmt::Debug for NamedCmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NamedCmap({})", String::from_utf8_lossy(&self.name))
    }
}

impl PartialEq for NamedCmap {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl NamedCmap {
    /// The CMap called `name`, without a `/`; `None` when no such CMap is known.
    pub fn load(name: &[u8]) -> Option<Self> {
        let (map, spaces) = match CMapName::from_bytes(name) {
            CMapName::IdentityH => (CMap::identity_h(), Vec::new()),
            CMapName::IdentityV => (CMap::identity_v(), Vec::new()),
            known => {
                let data = load_embedded(known)?;
                (CMap::parse(data, load_embedded)?, bundled_codespaces(data, MAX_CMAP_CHAIN - 1).unwrap_or_default())
            }
        };
        Some(NamedCmap { name: name.to_vec(), map: Arc::new(map), spaces })
    }

    /// Whether this is Identity-H or Identity-V: every code has two bytes and is its own CID.
    pub(super) fn is_identity(&self) -> bool {
        matches!(self.name.as_slice(), b"Identity-H" | b"Identity-V")
    }

    /// The CID of `code`. No predefined CMap gives one number two meanings at two lengths, so the
    /// shortest length that has the code is the one it was written with.
    pub fn cid(&self, code: u32) -> Option<u32> {
        (1..=MAX_CODE_BYTES).filter(|len| code.checked_shr(u32::from(*len) * 8).unwrap_or(0) == 0).find_map(|len| self.map.lookup_cid_code(code, len))
    }

    /// Whether the CID of `code` comes from a `.notdef` range. The predefined CMaps have such ranges for
    /// the control codes only, and Identity has none.
    pub fn is_notdef(&self, code: u32) -> bool {
        code < 0x20 && !self.is_identity()
    }

    /// How many bytes the first code of `bytes` has. The codespace determines the length of a
    /// valid code. Outside it, also consider mappings from a CMap that uses this one (`in_user`).
    pub fn code_len(&self, bytes: &[u8], in_user: impl Fn(u32, u8) -> bool) -> usize {
        self.try_code_len(bytes, in_user, || Ok::<(), std::convert::Infallible>(())).unwrap_or_else(|never| match never {})
    }

    /// Like [`Self::code_len`], calling `step` before every codespace comparison and stopping on an error.
    pub fn try_code_len<E>(&self, bytes: &[u8], in_user: impl Fn(u32, u8) -> bool, mut step: impl FnMut() -> Result<(), E>) -> Result<usize, E> {
        if self.is_identity() {
            return Ok(2);
        }
        for &(low, high) in &self.spaces {
            step()?;
            if bytes.get(..low.len()).is_some_and(|code| code.iter().zip(low.iter().zip(high)).all(|(b, (lo, hi))| (lo..=hi).contains(&b))) {
                return Ok(low.len());
            }
        }
        let mut code = 0u32;
        for (len, byte) in (1..=MAX_CODE_BYTES).zip(bytes) {
            code = (code << 8) | u32::from(*byte);
            if self.map.lookup_cid_code(code, len).is_some() || in_user(code, len) {
                return Ok(usize::from(len));
            }
        }
        Ok(self.unmapped_len(bytes.first().copied().unwrap_or(0)))
    }

    /// Recovery length for an out-of-range or truncated code starting with `lead`.
    fn unmapped_len(&self, lead: u8) -> usize {
        let form = |name: &[u8]| self.name.windows(name.len()).any(|part| part == name);
        if form(b"UTF16") {
            // A high surrogate starts a pair.
            if matches!(lead, 0xD8..=0xDB) { 4 } else { 2 }
        } else if form(b"RKSJ") {
            if matches!(lead, 0x81..=0x9F | 0xE0..=0xFC) { 2 } else { 1 }
        } else {
            2
        }
    }

    /// The codes up to `last` that have a text, with it. Only the `Adobe-…-UCS2` CMaps have any.
    pub fn texts(&self, last: u16) -> impl Iterator<Item = (u32, String)> + '_ {
        (0..=u32::from(last)).filter_map(move |code| {
            let text = match self.map.lookup_bf_string(code)? {
                BfString::Char(c) => c.to_string(),
                BfString::String(s) => s,
            };
            Some((code, text))
        })
    }
}

/// A CMap and those it uses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CmapChain {
    /// Each CMap, followed by the one that it uses.
    pub cmaps: Vec<UsedCmap>,
    /// Whether the chain has no CMap past [`MAX_CMAP_CHAIN`], which `cmaps` leaves out.
    pub complete: bool,
}

/// The CMap `cmap` and those it uses, each followed by the one that it uses. `decode` gives the
/// program of a stream, or `None` for one that can't be read; an error of it ends the reading.
///
/// A CMap uses the one that its dictionary gives. Where that one is missing, can't be read or has no
/// entry, it uses the one named last by a `usecmap` operator of its program. The chain ends after
/// [`MAX_CMAP_CHAIN`] CMaps and before a stream that is already in it. The result is empty when `cmap`
/// itself can't be read.
pub fn cmap_chain<E>(doc: &Document, cmap: &Object, mut decode: impl FnMut(&Stream) -> Result<Option<Vec<u8>>, E>) -> Result<CmapChain, E> {
    let mut complete = true;
    let mut programs: Vec<Vec<u8>> = Vec::new();
    let mut seen = Vec::new();
    // The chain from its end, and whether it has an entry.
    let mut chain: Vec<UsedCmap> = Vec::new();
    let mut has_entries = false;
    let mut next = Some(cmap.clone());
    while let Some(object) = next.take() {
        if let Some(reference) = object.as_ref() {
            if seen.contains(&reference) {
                break;
            }
            seen.push(reference);
        }
        if programs.len() >= MAX_CMAP_CHAIN {
            complete = !matches!(&*doc.resolve(&object), Object::Name(_) | Object::Stream(_));
            break;
        }
        match &*doc.resolve(&object) {
            Object::Name(name) => {
                chain.extend(NamedCmap::load(name).map(UsedCmap::Named));
                has_entries = !chain.is_empty();
            }
            Object::Stream(stream) => {
                let Some(program) = decode(stream)? else { break };
                programs.push(program);
                next = stream.dict.get(b"UseCMap").cloned();
            }
            _ => {}
        }
    }
    while let Some(program) = programs.pop() {
        let (operator, entries) = scan(&program);
        if !has_entries {
            chain.clear();
            // `programs` holds the CMaps before this one, and the named one comes after it.
            if programs.len() + 1 < MAX_CMAP_CHAIN {
                chain.extend(operator.and_then(NamedCmap::load).map(UsedCmap::Named));
            } else {
                complete &= operator.is_none();
            }
            has_entries = !chain.is_empty();
        }
        has_entries |= entries;
        chain.push(UsedCmap::Program(program));
    }
    chain.reverse();
    Ok(CmapChain { cmaps: chain, complete })
}

/// The name that the last `usecmap` operator of a CMap program has, without its `/`, and whether the
/// program has a codespace range or a mapping.
fn scan(program: &[u8]) -> (Option<&[u8]>, bool) {
    let (mut used, mut entries) = (None, false);
    let mut before: &[u8] = b"";
    for token in Lexer::new(program) {
        let word: &[u8] = match token {
            Tok::Word(word) => word,
            Tok::Hex(code) => {
                entries |= code.is_some()
                    && matches!(
                        before,
                        b"begincodespacerange"
                            | b"begincidrange"
                            | b"begincidchar"
                            | b"beginnotdefrange"
                            | b"beginnotdefchar"
                            | b"beginbfrange"
                            | b"beginbfchar"
                    );
                b""
            }
            Tok::Open | Tok::Close => b"",
        };
        if word == b"usecmap" {
            used = before.strip_prefix(b"/").or(used);
        }
        before = word;
    }
    (used, entries)
}
