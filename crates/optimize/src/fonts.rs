//! Slim embedded TrueType fonts ([`Settings::slim_fonts`](crate::Settings::slim_fonts)): each
//! `/FontFile2` loses the tables no PDF reader uses, and its `cmap` and `post` the entries of the
//! glyphs its subset left empty ([`sfnt::slim`]).
//!
//! The `cmap` and `post` are trimmed only when every font that uses the program has a `/ToUnicode`
//! map a reader can use: without one, a reader may take a character's meaning, for copying and
//! searching, from the font's own `cmap` or glyph names. A simple font needs
//! `/Widths` too, or readers take its widths through the `cmap`. A program no font is found using, or one
//! something other than a TrueType or CID font names, keeps them as well.

mod sfnt;

use std::collections::HashMap;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::{OptimizeError, Report, Settings, Stage};

/// The largest font program read: well past any real font (a full CJK face is about 20 MB).
const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;

/// The largest `/ToUnicode` map read, as `pdfcraft_fonts` reads them.
const MAX_MAP_BYTES: usize = 16 * 1024 * 1024;

/// Slim the embedded TrueType fonts of `doc` when `settings` ask for it, counting them in `report`.
pub(crate) fn run(
    doc: &mut Document,
    settings: &Settings,
    report: &mut Report,
    progress: &mut dyn FnMut(Stage) -> bool,
) -> Result<(), OptimizeError> {
    if !settings.slim_fonts {
        return Ok(());
    }
    let mut programs = programs_in_use(doc, progress)?;
    // Font programs no font is found using are slimmed too, keeping their maps.
    for num in doc.object_numbers() {
        let r = ObjRef { num, generation: doc.generation(num) };
        let obj = doc.get(r);
        if let Some(Object::Ref(file)) = obj.as_dict().filter(|d| d.name(b"Type") == Some(b"FontDescriptor")).and_then(|d| d.get(b"FontFile2")) {
            programs.entry(file.num).or_insert((*file, false));
        }
    }
    let mut programs: Vec<(ObjRef, bool)> = programs.into_values().collect();
    programs.sort_by_key(|(r, _)| (r.num, r.generation));
    for (r, trim_maps) in programs {
        if !progress(Stage::CleanUp) {
            return Err(OptimizeError::Cancelled);
        }
        let obj = doc.get(r);
        let Object::Stream(s) = &*obj else { continue };
        let Some(new) = slimmed(doc, s, trim_maps) else { continue };
        report.fonts_slimmed += 1;
        report.font_bytes_before += s.raw.len();
        report.font_bytes_after += new.raw.len();
        doc.set(r, Object::Stream(new));
    }
    Ok(())
}

/// The font programs the fonts of `doc` use, by number, each with whether every one of those fonts
/// has a `/ToUnicode` map. Fonts written directly in a resource dictionary count too.
fn programs_in_use(doc: &Document, progress: &mut dyn FnMut(Stage) -> bool) -> Result<HashMap<u32, (ObjRef, bool)>, OptimizeError> {
    let mut read = Maps::default();
    let mut programs: HashMap<u32, (ObjRef, bool)> = HashMap::new();
    let mut note = |font: &Dict, maps: bool| {
        let Some(fd) = font.get(b"FontDescriptor").map(|f| doc.resolve(f)) else { return };
        if let Some(Object::Ref(file)) = fd.as_dict().and_then(|fd| fd.get(b"FontFile2")) {
            programs.entry(file.num).or_insert((*file, true)).1 &= maps;
        }
    };
    // A CID font's `/ToUnicode` is on the Type 0 font above it.
    let mut parent_maps: HashMap<u32, bool> = HashMap::new();
    for num in doc.object_numbers() {
        if !progress(Stage::CleanUp) {
            return Err(OptimizeError::Cancelled);
        }
        let obj = doc.get(ObjRef { num, generation: doc.generation(num) });
        each_dict(&obj, &mut |d, _| {
            if d.name(b"Subtype") != Some(b"Type0") {
                return;
            }
            let maps = read.of(doc, d, true);
            let kids = d.get(b"DescendantFonts").map(|k| doc.resolve(k));
            for kid in kids.as_deref().and_then(Object::as_array).into_iter().flatten() {
                match kid {
                    Object::Ref(k) => *parent_maps.entry(k.num).or_insert(true) &= maps,
                    Object::Dict(kid) => note(kid, maps && kid.name(b"Subtype") == Some(b"CIDFontType2")),
                    _ => {}
                }
            }
        });
    }
    for num in doc.object_numbers() {
        if !progress(Stage::CleanUp) {
            return Err(OptimizeError::Cancelled);
        }
        let obj = doc.get(ObjRef { num, generation: doc.generation(num) });
        each_dict(&obj, &mut |d, whole| {
            let maps = match d.name(b"Subtype") {
                Some(b"TrueType") => read.of(doc, d, false) && matches!(d.get(b"Widths").map(|w| doc.resolve(w)).as_deref(), Some(Object::Array(_))),
                Some(b"CIDFontType2") if whole => parent_maps.get(&num).copied().unwrap_or(false),
                _ => false,
            };
            note(d, maps);
        });
    }
    Ok(programs)
}

/// Calls `f` with each dictionary of the object `obj`, and whether it is the whole object rather than
/// one written inside it. A Type 0 font's descendants are left to its caller.
fn each_dict(obj: &Object, f: &mut impl FnMut(&Dict, bool)) {
    let mut stack = vec![obj];
    while let Some(o) = stack.pop() {
        let d = match o {
            Object::Dict(d) => d,
            Object::Stream(s) => &s.dict,
            Object::Array(a) => {
                stack.extend(a);
                continue;
            }
            _ => continue,
        };
        f(d, std::ptr::eq(o, obj));
        let type0 = d.name(b"Subtype") == Some(b"Type0");
        stack.extend(d.iter().filter(|(k, _)| !(type0 && k.as_slice() == b"DescendantFonts")).map(|(_, v)| v));
    }
}

/// Which `/ToUnicode` streams (by number) map something, each read once however many fonts name it.
#[derive(Default)]
struct Maps(HashMap<u32, bool>);

impl Maps {
    /// Whether `font` has a `/ToUnicode` readers use: a stream that maps something, or, for a
    /// composite font, one of the identity names (as `pdfcraft_fonts` reads them).
    fn of(&mut self, doc: &Document, font: &Dict, composite: bool) -> bool {
        let Some(entry) = font.get(b"ToUnicode") else { return false };
        match &*doc.resolve(entry) {
            Object::Stream(s) => {
                let read = || doc.with_direct_parms(s).decoded_strict_within(MAX_MAP_BYTES).is_ok_and(|map| maps_something(&map));
                match entry {
                    Object::Ref(r) => *self.0.entry(r.num).or_insert_with(read),
                    _ => read(),
                }
            }
            Object::Name(n) => composite && matches!(n.as_slice(), b"Identity-H" | b"Identity-V"),
            _ => false,
        }
    }
}

/// Whether `cmap` (a ToUnicode CMap) has a `bfchar` or `bfrange` entry with a destination, outside
/// comments and strings.
fn maps_something(cmap: &[u8]) -> bool {
    // The hex strings an entry of the open section takes, and how many have come.
    let mut section: Option<(usize, usize)> = None;
    let mut rest = cmap;
    while let Some((&b, after)) = rest.split_first() {
        let until = |end: &dyn Fn(u8) -> bool| after.iter().position(|&c| end(c)).unwrap_or(after.len());
        let mut skip = 0;
        match b {
            b'%' => skip = until(&|c| matches!(c, b'\r' | b'\n')),
            b'(' => {
                let (mut depth, mut escaped) = (1usize, false);
                for &c in after {
                    skip += 1;
                    match c {
                        _ if escaped => escaped = false,
                        b'\\' => escaped = true,
                        b'(' => depth += 1,
                        b')' if depth == 1 => break,
                        b')' => depth -= 1,
                        _ => {}
                    }
                }
            }
            b'<' if after.first() == Some(&b'<') => skip = 1,
            b'<' => {
                skip = until(&|c| c == b'>');
                let digits = after.get(..skip).is_some_and(|hex| hex.iter().any(u8::is_ascii_hexdigit));
                if let Some((takes, come)) = section.as_mut().filter(|_| digits) {
                    *come += 1;
                    if come == takes {
                        return true;
                    }
                }
            }
            b if b.is_ascii_alphabetic() => {
                skip = until(&|c| !c.is_ascii_alphanumeric());
                match rest.get(..=skip) {
                    Some(b"beginbfchar") => section = Some((2, 0)),
                    Some(b"beginbfrange") => section = Some((3, 0)),
                    Some(b"endbfchar" | b"endbfrange") => section = None,
                    _ => {}
                }
            }
            _ => {}
        }
        rest = after.get(skip..).unwrap_or_default();
    }
    false
}

/// Font program `s` slimmed and stored with Flate, when that is smaller than it is.
fn slimmed(doc: &Document, s: &Stream, trim_maps: bool) -> Option<Stream> {
    // Damaged data is left as it is, not cut short.
    let data = doc.with_direct_parms(s).decoded_strict_within(MAX_FONT_BYTES).ok()?;
    let font = sfnt::slim(&data, trim_maps)?;
    let mut d = s.dict.clone();
    for k in [&b"Length"[..], b"DL"] {
        d.remove(k);
    }
    d.set(b"Length1".to_vec(), Object::Int(i64::try_from(font.len()).ok()?));
    let new = Stream::flate(d, &font);
    (new.raw.len() < s.raw.len()).then_some(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_to_unicode_map_needs_an_entry() {
        for map in [
            &b"1 beginbfchar <41> <0041> endbfchar"[..],
            b"1 beginbfrange <41><42><0041> endbfrange",
            b"1 beginbfrange <41> <42> [<0041> <0042>] endbfrange",
            b"/CIDSystemInfo << /Ordering (a \\) %) >> def 1 beginbfchar % note\n<41> <0041> endbfchar",
        ] {
            assert!(maps_something(map), "{}", String::from_utf8_lossy(map));
        }
        for map in [
            &b""[..],
            b"begincmap 0 beginbfchar endbfchar endcmap",
            b"1 beginbfchar <41> <> endbfchar",
            b"1 beginbfchar <41> endbfchar <0041>",
            b"1 beginbfrange <41> <42> endbfrange",
            b"% 1 beginbfchar <41> <0041> endbfchar\n",
            b"(1 beginbfchar <41> <0041> endbfchar)",
            b"beginbfchar <41",
            b"(",
        ] {
            assert!(!maps_something(map), "{}", String::from_utf8_lossy(map));
        }
    }

    #[test]
    fn a_shared_to_unicode_stream_is_read_once() {
        let mut doc = Document::new_empty();
        let map = doc.add(Object::Stream(Stream::flate(Dict::new(), b"1 beginbfchar <41> <0041> endbfchar")));
        let mut font = Dict::new();
        font.set(b"ToUnicode".to_vec(), Object::Ref(map));
        let mut maps = Maps::default();
        assert!(maps.of(&doc, &font, false));
        // Emptied behind its back: the answer kept is the first.
        doc.set(map, Object::Stream(Stream::flate(Dict::new(), b"")));
        assert!(maps.of(&doc, &font, false));
        assert!(!Maps::default().of(&doc, &font, false));
    }

    #[test]
    fn finding_the_fonts_can_be_cancelled() {
        let mut doc = Document::new_empty();
        doc.add(Object::Dict(Dict::new()));
        assert!(programs_in_use(&doc, &mut |_| true).is_ok());
        assert!(matches!(programs_in_use(&doc, &mut |_| false), Err(OptimizeError::Cancelled)));
    }
}
