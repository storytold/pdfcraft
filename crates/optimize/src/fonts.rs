//! Slim embedded TrueType fonts ([`Settings::slim_fonts`](crate::Settings::slim_fonts)): each
//! `/FontFile2` loses the tables no PDF reader uses, and its `cmap` and `post` the entries of the
//! glyphs its subset left empty ([`sfnt::slim`]).
//!
//! The `cmap` and `post` are trimmed only when every font that uses the program has a `/ToUnicode`
//! map: without one, a reader may take a character's meaning, for copying and searching, from the
//! font's own `cmap` or glyph names. A program no font is found using keeps them as well.

mod sfnt;

use std::collections::HashMap;

use pdfcraft_cos::{Document, ObjRef, Object, Stream};

use crate::{OptimizeError, Report, Settings, Stage};

/// The largest font program read: well past any real font (a full CJK face is about 20 MB).
const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;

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
    // For each font program (by number), whether every font found using it has a `/ToUnicode`.
    let mut programs: HashMap<u32, (ObjRef, bool)> = HashMap::new();
    // A CID font's `/ToUnicode` is on the Type 0 font above it.
    let mut parent_maps: HashMap<u32, bool> = HashMap::new();
    for num in doc.object_numbers() {
        let r = ObjRef { num, generation: doc.generation(num) };
        let obj = doc.get(r);
        let Some(d) = obj.as_dict() else { continue };
        if d.name(b"Subtype") == Some(b"Type0") {
            let maps = d.contains(b"ToUnicode");
            let kids = d.get(b"DescendantFonts").map(|k| doc.resolve(k));
            for kid in kids.as_deref().and_then(Object::as_array).into_iter().flatten() {
                if let Object::Ref(k) = kid {
                    let e = parent_maps.entry(k.num).or_insert(true);
                    *e &= maps;
                }
            }
        }
    }
    for num in doc.object_numbers() {
        let r = ObjRef { num, generation: doc.generation(num) };
        let obj = doc.get(r);
        let Some(d) = obj.as_dict() else { continue };
        let maps = match d.name(b"Subtype") {
            Some(b"TrueType") => d.contains(b"ToUnicode"),
            Some(b"CIDFontType2") => parent_maps.get(&num).copied().unwrap_or(false),
            _ => continue,
        };
        let Some(fd) = d.get(b"FontDescriptor").map(|f| doc.resolve(f)) else { continue };
        let Some(Object::Ref(file)) = fd.as_dict().and_then(|fd| fd.get(b"FontFile2")).cloned() else { continue };
        let e = programs.entry(file.num).or_insert((file, true));
        e.1 &= maps;
    }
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
