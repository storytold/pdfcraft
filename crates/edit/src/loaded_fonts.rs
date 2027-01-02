//! Fonts loaded into a document ("Load font…") are embedded whole while it is edited, so any
//! character can be typed. In a saved file that is megabytes of glyphs nobody sees: [`trim`] takes
//! out the loaded fonts no text uses and reduces the others to the characters in use, and
//! [`restore`] completes a reduced font again, from the same font file, before text is edited.
//!
//! Only programs PdfCraft embedded itself (marked `/PCFullFont`) are touched. A font whose use
//! can't be told for certain stays whole.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfcraft_content::{Op, Pieces};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream};
use pdfcraft_fonts::{embedding, glyph_trim};
use sha2::{Digest, Sha256};

use crate::EditError;

/// Smaller programs stay whole: they cost little, and stay complete wherever the file is opened.
const MIN_PROGRAM: usize = 1 << 20;
/// The largest program that can be loaded (`embedding::validate`).
const MAX_PROGRAM: usize = 16 << 20;
/// Whole programs handed back to the session at most, in bytes.
const MAX_PROGRAMS: usize = 256 << 20;
/// Content one census reads at most; past either limit every font stays whole.
const MAX_CONTENT: usize = 256 << 20;
const MAX_OPERATORS: usize = 20_000_000;
const MAX_DEPTH: usize = 64;

/// In the CIDFont of a reduced font: the program it came from.
const SOURCE: &[u8] = b"PCFontSource";
const FULL: &[u8] = b"PCFullFont";

/// The font file a reduced font came from, so exactly that one completes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontSource {
    pub length: usize,
    pub sha256: [u8; 32],
}

impl FontSource {
    pub fn of(bytes: &[u8]) -> Self {
        Self { length: bytes.len(), sha256: Sha256::digest(bytes).into() }
    }

    fn read(doc: &Document, cid: &Dict) -> Option<(Self, bool)> {
        let d = doc.dict(cid.get(SOURCE)?)?;
        let length = usize::try_from(d.int(b"Length")?).ok().filter(|l| *l <= MAX_PROGRAM)?;
        let Some(Object::String(hash)) = d.get(b"SHA256") else { return None };
        let sha256 = <[u8; 32]>::try_from(hash.bytes.as_slice()).ok()?;
        Some((Self { length, sha256 }, d.get(b"Unicode") == Some(&Object::Bool(true))))
    }

    /// `unicode`: the CIDs are the ones [`embedding::unicode_maps`] numbers.
    fn write(&self, unicode: bool) -> Object {
        let mut d = Dict::new();
        d.set(b"Length".to_vec(), Object::Int(i64::try_from(self.length).unwrap_or(i64::MAX)));
        d.set(b"SHA256".to_vec(), Object::String(PdfString::literal(self.sha256.to_vec())));
        d.set(b"Unicode".to_vec(), Object::Bool(unicode));
        Object::Dict(d)
    }
}

/// The objects of one loaded font.
#[derive(Clone, Copy)]
struct Parts {
    cid: ObjRef,
    descriptor: ObjRef,
    program: ObjRef,
}

fn parts(doc: &Document, top: &Dict) -> Option<Parts> {
    let cid = doc.resolve(top.get(b"DescendantFonts")?).as_array()?.first()?.as_ref()?;
    let descriptor = doc.get(cid).as_dict()?.reference(b"FontDescriptor")?;
    let d = doc.get(descriptor);
    let d = d.as_dict()?;
    let program = d.reference(b"FontFile2").or_else(|| d.reference(b"FontFile3"))?;
    Some(Parts { cid, descriptor, program })
}

/// The whole program a font holds, by its size; `None` for any other font.
fn full_program(doc: &Document, parts: Parts) -> Option<usize> {
    match &*doc.get(parts.program) {
        Object::Stream(s) if s.dict.contains(FULL) => s.dict.int(b"Length1").and_then(|l| usize::try_from(l).ok()),
        _ => None,
    }
}

fn fonts_of(doc: &Document, resources: Option<&Object>) -> Option<Dict> {
    doc.dict(doc.dict(resources?)?.get(b"Font")?)
}

/// What [`trim`] did.
#[derive(Debug, Default)]
pub struct Trimmed {
    /// The whole programs it reduced or took out, for [`restore`] later in the session.
    pub programs: Vec<(FontSource, Vec<u8>)>,
    /// Fonts taken out.
    pub removed: usize,
    /// Fonts reduced to the characters in use.
    pub reduced: usize,
}

struct Loaded {
    parts: Parts,
    /// The two-byte codes text shows with it.
    codes: BTreeSet<u16>,
    /// An added item names it, though it may draw with another font (shaped text): it stays on the page.
    named: bool,
    /// Something this module doesn't follow uses it.
    keep: bool,
}

/// Whether a page has a font [`trim`] could reduce.
pub fn present(doc: &Document) -> bool {
    // Loading puts a font in a page's resources: without one there, there is nothing to look for.
    pdfcraft_model::pages(doc)
        .iter()
        .filter_map(|p| fonts_of(doc, p.dict.get(b"Resources")))
        .any(|fonts| fonts.iter().any(|(_, f)| large_program(doc, f).is_some()))
}

/// Take the loaded fonts no text uses out of `doc`, a copy about to be written, and reduce the
/// others to the characters in use. `signed`: objects already in the file stay as they are.
pub fn trim(doc: &mut Document, signed: bool) -> Result<Trimmed, EditError> {
    if !present(doc) {
        return Ok(Trimmed::default());
    }
    let mut loaded = HashMap::new();
    for (r, o) in doc.scan_objects() {
        if let Some(parts) = o.as_dict().filter(|d| d.name(b"Subtype") == Some(b"Type0")).and_then(|_| large_program(doc, &Object::Ref(r)))
            && (!signed || doc.is_edited(parts.program.num))
        {
            loaded.insert(r, Loaded { parts, codes: BTreeSet::new(), named: false, keep: false });
        }
    }
    let mut census = Census { doc, loaded, complete: true, content: MAX_CONTENT, operators: MAX_OPERATORS };
    census.run();
    if !census.complete {
        return Ok(Trimmed::default());
    }
    let loaded = census.loaded;
    let mut result = Trimmed::default();

    let unused: HashSet<ObjRef> = loaded.iter().filter(|(_, f)| !f.keep && !f.named && f.codes.is_empty()).map(|(r, _)| *r).collect();
    let mut programs: BTreeMap<(u32, u16), Vec<ObjRef>> = BTreeMap::new();
    for (top, f) in &loaded {
        programs.entry((f.parts.program.num, f.parts.program.generation)).or_default().push(*top);
    }
    let mut held = 0usize;
    for tops in programs.values_mut() {
        tops.sort_by_key(|r| (r.num, r.generation));
        if tops.iter().any(|r| loaded.get(r).is_some_and(|f| f.keep)) {
            continue;
        }
        let used: Vec<(ObjRef, &Loaded)> = tops.iter().filter(|r| !unused.contains(r)).filter_map(|r| Some((*r, loaded.get(r)?))).collect();
        let Some(program) = tops.first().and_then(|r| loaded.get(r)).map(|f| f.parts.program) else { continue };
        // The file already holds the whole program: only writing it anew leaves that out.
        let in_file = !doc.is_edited(program.num);
        let Some(bytes) = program_bytes(doc, program) else { continue };
        if !used.is_empty() && !reduce(doc, &used, program, &bytes)? {
            continue;
        }
        result.reduced += used.len();
        held = held.saturating_add(bytes.len());
        if held <= MAX_PROGRAMS {
            result.programs.push((FontSource::of(&bytes), bytes));
        }
        if in_file {
            doc.require_full_save();
        }
    }
    if !unused.is_empty() {
        result.removed = unused.len();
        remove_fonts(doc, &unused);
    }
    Ok(result)
}

fn large_program(doc: &Document, font: &Object) -> Option<Parts> {
    let top = doc.dict(font)?;
    let parts = parts(doc, &top)?;
    full_program(doc, parts).filter(|l| (MIN_PROGRAM..=MAX_PROGRAM).contains(l)).map(|_| parts)
}

fn program_bytes(doc: &Document, program: ObjRef) -> Option<Vec<u8>> {
    match &*doc.get(program) {
        Object::Stream(s) => s.decoded_within(MAX_PROGRAM).ok(),
        _ => None,
    }
}

/// Which characters the document shows with each loaded font.
struct Census<'a> {
    doc: &'a Document,
    loaded: HashMap<ObjRef, Loaded>,
    complete: bool,
    content: usize,
    operators: usize,
}

impl Census<'_> {
    fn run(&mut self) {
        let mut seen = HashSet::new();
        for page in pdfcraft_model::pages(self.doc) {
            seen.insert(page.obj);
            self.page(&page.dict);
        }
        // Resource names of loaded fonts, for the forms that rely on the page's resources.
        let mut names = HashSet::new();
        let mut font_dicts = HashSet::new();
        let objects: Vec<_> = self.doc.scan_objects_checked().collect();
        for (_, o) in &objects {
            let Ok(o) = o else {
                self.complete = false;
                return;
            };
            self.font_dicts(o, &mut font_dicts, &mut names, 0);
        }
        for (r, o) in &objects {
            let Ok(o) = o else { continue };
            match &**o {
                // A page outside the page tree (a template).
                Object::Dict(d) if d.name(b"Type") == Some(b"Page") && !seen.contains(r) => self.page(d),
                Object::Stream(s) if s.dict.contains(b"Resources") || s.dict.name(b"Subtype") == Some(b"Form") => self.form(s, &names),
                _ => {}
            }
            self.other_uses(o, font_dicts.contains(r), 0);
            if !self.complete {
                return;
            }
        }
    }

    /// The loaded fonts in a font resource dictionary, by name.
    fn targets(&self, fonts: Option<Dict>) -> HashMap<Vec<u8>, ObjRef> {
        fonts.iter().flat_map(Dict::iter).filter_map(|(name, f)| Some((name.to_vec(), f.as_ref().filter(|r| self.loaded.contains_key(r))?))).collect()
    }

    fn decode(&mut self, s: &Stream) -> Option<Vec<u8>> {
        let data = self.doc.with_direct_parms(s).decoded_strict_within(self.content).ok();
        match &data {
            Some(d) => self.content = self.content.saturating_sub(d.len()),
            None => self.complete = false,
        }
        data
    }

    fn page(&mut self, page: &Dict) {
        let targets = self.targets(fonts_of(self.doc, page.get(b"Resources")));
        if targets.is_empty() {
            return;
        }
        let Some(contents) = page.get(b"Contents").map(|c| self.doc.resolve(c)) else { return };
        let streams: &[Object] = match &*contents {
            Object::Array(items) => items,
            Object::Null => &[],
            _ => std::slice::from_ref(&*contents),
        };
        let mut data = Vec::new();
        for s in streams {
            match &*self.doc.resolve(s) {
                Object::Stream(s) => {
                    let item = s.dict.get(b"PCAdded").and_then(|d| self.doc.dict(d));
                    let named = item.as_ref().and_then(|d| targets.get(d.name(b"FontResource")?));
                    if let Some(f) = named.and_then(|r| self.loaded.get_mut(r)) {
                        f.named = true;
                    }
                    data.extend(self.decode(s));
                }
                _ => self.complete = false,
            }
        }
        if self.complete {
            let parsed = Pieces::join(&data).parse();
            self.show(&parsed.ops, parsed.skipped, &targets);
        }
    }

    /// A form, pattern or other stream that draws with resources.
    fn form(&mut self, s: &Stream, names: &HashSet<Vec<u8>>) {
        let own = s.dict.get(b"Resources");
        let targets = self.targets(fonts_of(self.doc, own));
        let Some(data) = self.decode(s) else { return };
        let parsed = pdfcraft_content::parse(&data);
        // Without resources of its own it draws with those of whatever shows it, and text without
        // a `Tf` in effect with the font set there: which font that is isn't followed.
        let borrowed = own.is_none() && parsed.ops.iter().any(|op| op.is("Tf") && op.name_back(1).is_some_and(|n| names.contains(n)));
        if borrowed || inherits_font(&parsed.ops) {
            self.complete = false;
        } else if !targets.is_empty() {
            self.show(&parsed.ops, parsed.skipped, &targets);
        }
    }

    /// Note the codes `ops` show with each of `targets`.
    fn show(&mut self, ops: &[Op], skipped: usize, targets: &HashMap<Vec<u8>, ObjRef>) {
        let Some(left) = self.operators.checked_sub(ops.len()).filter(|_| skipped == 0) else {
            self.complete = false;
            return;
        };
        self.operators = left;
        let mut font = None;
        let mut saved = Vec::new();
        for op in ops {
            match op.op.as_slice() {
                b"q" => saved.push(font),
                b"Q" => font = saved.pop().unwrap_or(font),
                b"Tf" => font = op.name_back(1).and_then(|n| targets.get(n)).copied(),
                b"Tj" | b"'" | b"\"" => {
                    if let (Some(f), Some(Object::String(s))) = (font, op.back(0)) {
                        self.codes(f, &s.bytes);
                    }
                }
                b"TJ" => {
                    if let (Some(f), Some(Object::Array(items))) = (font, op.back(0)) {
                        for item in items {
                            if let Object::String(s) = item {
                                self.codes(f, &s.bytes);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn codes(&mut self, font: ObjRef, text: &[u8]) {
        let Some(f) = self.loaded.get_mut(&font) else { return };
        let (pairs, rest) = text.as_chunks::<2>();
        f.keep |= !rest.is_empty();
        f.codes.extend(pairs.iter().copied().map(u16::from_be_bytes));
    }

    /// The indirect font resource dictionaries, and the names loaded fonts have in any.
    fn font_dicts(&self, o: &Object, dicts: &mut HashSet<ObjRef>, names: &mut HashSet<Vec<u8>>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match o {
            Object::Array(items) => items.iter().for_each(|i| self.font_dicts(i, dicts, names, depth + 1)),
            Object::Dict(d) | Object::Stream(Stream { dict: d, .. }) => {
                if let Some(fonts) = d.get(b"Font") {
                    dicts.extend(fonts.as_ref());
                    names.extend(self.targets(self.doc.dict(fonts)).into_keys());
                }
                d.iter().for_each(|(_, v)| self.font_dicts(v, dicts, names, depth + 1));
            }
            _ => {}
        }
    }

    /// Keep whole the fonts that `o` uses other than as a font resource of a page or form: form
    /// field defaults, Type 3 glyphs, graphics states and anything unknown.
    fn other_uses(&mut self, o: &Object, is_fonts: bool, depth: usize) {
        if depth > MAX_DEPTH {
            self.complete = false;
            return;
        }
        match o {
            Object::Ref(r) if !is_fonts => {
                if let Some(f) = self.loaded.get_mut(r) {
                    f.keep = true;
                }
            }
            Object::Array(items) => items.iter().for_each(|i| self.other_uses(i, false, depth + 1)),
            Object::Dict(d) | Object::Stream(Stream { dict: d, .. }) => {
                let glyphs = d.get(b"Resources").filter(|_| d.name(b"Subtype") == Some(b"Type3"));
                for resources in [d.get(b"DR"), glyphs].into_iter().flatten() {
                    for r in self.targets(fonts_of(self.doc, Some(resources))).into_values() {
                        self.other_uses(&Object::Ref(r), false, depth + 1);
                    }
                }
                for (key, value) in d.iter() {
                    // The entries of a `/Font` dictionary are resources; its own keys are names.
                    let fonts = !is_fonts && &key[..] == b"Font" && !matches!(value, Object::Ref(r) if self.loaded.contains_key(r));
                    match value {
                        Object::Ref(_) if is_fonts => {}
                        _ => self.other_uses(value, fonts, depth + 1),
                    }
                }
            }
            _ => {}
        }
    }
}

/// Whether `ops` show text with the font that was set before them.
fn inherits_font(ops: &[Op]) -> bool {
    let mut own = false;
    let mut saved = Vec::new();
    for op in ops {
        match op.op.as_slice() {
            b"q" => saved.push(own),
            b"Q" => own = saved.pop().unwrap_or(own),
            b"Tf" => own = true,
            b"Tj" | b"TJ" | b"'" | b"\"" if !own => return true,
            _ => {}
        }
    }
    false
}

/// Take `unused` out of every font resource dictionary.
fn remove_fonts(doc: &mut Document, unused: &HashSet<ObjRef>) {
    fn strip(o: &mut Object, unused: &HashSet<ObjRef>, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match o {
            Object::Array(items) => items.iter_mut().fold(false, |changed, i| strip(i, unused, depth + 1) | changed),
            Object::Dict(d) | Object::Stream(Stream { dict: d, .. }) => {
                let gone: Vec<_> = d.iter().filter(|(_, v)| v.as_ref().is_some_and(|r| unused.contains(&r))).map(|(k, _)| k.clone()).collect();
                let mut changed = !gone.is_empty();
                for key in &gone {
                    d.remove(key);
                }
                let nested: Vec<_> = d.iter().filter(|(_, v)| matches!(v, Object::Dict(_) | Object::Array(_))).map(|(k, _)| k.clone()).collect();
                for key in &nested {
                    changed |= d.get_mut(key).is_some_and(|v| strip(v, unused, depth + 1));
                }
                changed
            }
            _ => false,
        }
    }
    let changed: Vec<_> = doc
        .scan_objects()
        .filter_map(|(r, o)| {
            let mut o = (*o).clone();
            strip(&mut o, unused, 0).then_some((r, o))
        })
        .collect();
    for (r, o) in changed {
        doc.set(r, o);
    }
}

/// One font reduced to its codes in use, ready to be written.
struct Reduced {
    top: ObjRef,
    parts: Parts,
    glyphs: BTreeSet<u16>,
    map: Vec<u8>,
    widths: Vec<Object>,
    unicode: String,
    /// See [`FontSource::write`].
    standard: bool,
}

/// Reduce the fonts `used`, which share `program`. `false`, and nothing changed, when one of them
/// isn't in the form `embedding` writes (or has CFF outlines, which stay whole).
fn reduce(doc: &mut Document, used: &[(ObjRef, &Loaded)], program: ObjRef, bytes: &[u8]) -> Result<bool, EditError> {
    let Ok(maps) = embedding::unicode_maps(bytes) else { return Ok(false) };
    // Fonts that share a CIDFont share its map, which is made for one font's codes.
    let cids: HashSet<ObjRef> = used.iter().map(|(_, f)| f.parts.cid).collect();
    if cids.len() < used.len() {
        return Ok(false);
    }
    let mut plans = Vec::with_capacity(used.len());
    for (top, font) in used {
        let Some(plan) = plan(doc, *top, font, &maps) else { return Ok(false) };
        plans.push(plan);
    }
    let glyphs: BTreeSet<u16> = plans.iter().flat_map(|p| p.glyphs.iter().copied()).collect();
    let Ok(small) = glyph_trim::keep_glyphs(bytes, &glyphs) else { return Ok(false) };
    let source = FontSource::of(bytes);
    let mut dict = Dict::new();
    dict.set(b"Length1".to_vec(), Object::Int(i64::try_from(small.len()).unwrap_or(i64::MAX)));
    doc.set(program, Object::Stream(Stream::flate(dict, &small)));
    let tag = subset_tag(&source, &glyphs);
    for p in plans {
        let map = Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), &p.map))));
        let unicode = Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), p.unicode.as_bytes()))));
        doc.update_dict(p.parts.cid, |d| {
            d.set(b"CIDToGIDMap".to_vec(), map);
            d.set(b"W".to_vec(), Object::Array(p.widths));
            d.set(SOURCE.to_vec(), source.write(p.standard));
            rename(d, b"BaseFont", Some(&tag));
        })?;
        doc.update_dict(p.parts.descriptor, |d| rename(d, b"FontName", Some(&tag)))?;
        doc.update_dict(p.top, |d| {
            d.set(b"ToUnicode".to_vec(), unicode);
            rename(d, b"BaseFont", Some(&tag));
        })?;
    }
    Ok(true)
}

fn plan(doc: &Document, top: ObjRef, font: &Loaded, maps: &embedding::FaceMaps) -> Option<Reduced> {
    let stream = |o: &Object, max: usize| match &*doc.resolve(o) {
        Object::Stream(s) => s.decoded_within(max).ok(),
        _ => None,
    };
    let top_object = doc.get(top);
    let top_dict = top_object.as_dict()?;
    let cid_object = doc.get(font.parts.cid);
    let cid = cid_object.as_dict()?;
    if top_dict.name(b"Encoding") != Some(b"Identity-H") || !doc.get(font.parts.descriptor).as_dict()?.contains(b"FontFile2") {
        return None;
    }
    let old_map = stream(cid.get(b"CIDToGIDMap")?, 1 << 17)?;
    let old_unicode = String::from_utf8(stream(top_dict.get(b"ToUnicode")?, 16 << 20)?).ok()?;
    let old_widths = widths(doc, cid.get(b"W")?)?;
    let characters = characters(&old_unicode);

    let last = font.codes.last().copied().map_or(0, usize::from);
    let mut map = vec![0u8; (last + 1) * 2];
    let mut glyphs = BTreeSet::new();
    let mut runs: Vec<(u16, Vec<Object>)> = Vec::new();
    let mut lines = Vec::new();
    for &code in &font.codes {
        let at = usize::from(code) * 2;
        // A code with no glyph draws the missing-glyph box, now and after.
        let Some(glyph) = old_map.get(at..at + 2) else { continue };
        map.get_mut(at..at + 2)?.copy_from_slice(glyph);
        glyphs.insert(u16::from_be_bytes(glyph.try_into().ok()?));
        if let Some(width) = old_widths.get(&code) {
            match runs.last_mut() {
                Some((first, run)) if usize::from(*first) + run.len() == usize::from(code) => run.push(Object::Real(*width)),
                _ => runs.push((code, vec![Object::Real(*width)])),
            }
        }
        if let Some(text) = characters.get(&code) {
            lines.push(format!("<{code:04X}> <{text}>\n"));
        }
    }
    let standard = match FontSource::read(doc, cid) {
        Some((_, standard)) => standard,
        None => old_map == maps.glyphs && old_unicode == maps.unicode,
    };
    Some(Reduced {
        top,
        parts: font.parts,
        glyphs,
        map,
        widths: runs.into_iter().flat_map(|(first, run)| [Object::Int(i64::from(first)), Object::Array(run)]).collect(),
        unicode: unicode_cmap(&old_unicode, &lines)?,
        standard,
    })
}

/// `/W` in its `first [w …]` form; `None` when it has another.
fn widths(doc: &Document, w: &Object) -> Option<HashMap<u16, f64>> {
    let w = doc.resolve(w);
    let mut found = HashMap::new();
    for pair in w.as_array()?.chunks(2) {
        let [first, run] = pair else { return None };
        let first = usize::try_from(first.as_int()?).ok()?;
        for (i, width) in run.as_array()?.iter().enumerate() {
            found.insert(u16::try_from(first.checked_add(i)?).ok()?, width.as_f64()?);
        }
    }
    Some(found)
}

/// The `<code> <text>` lines of a `/ToUnicode` map `embedding` wrote, as hexadecimal text by code.
fn characters(cmap: &str) -> HashMap<u16, &str> {
    cmap.lines()
        .filter_map(|line| {
            let (code, text) = line.strip_prefix('<')?.strip_suffix('>')?.split_once("> <")?;
            Some((u16::from_str_radix(code, 16).ok()?, text))
        })
        .collect()
}

/// `old` with `lines` for its character lines.
fn unicode_cmap(old: &str, lines: &[String]) -> Option<String> {
    let (head, _) = old.split_once("endcodespacerange\n")?;
    let (_, tail) = old.rsplit_once("endcmap\n")?;
    let mut out = format!("{head}endcodespacerange\n");
    for chunk in lines.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n{}endbfchar\n", chunk.len(), chunk.concat()));
    }
    out.push_str("endcmap\n");
    out.push_str(tail);
    Some(out)
}

/// Six letters that differ between different subsets of a face (ISO 32000-2 §9.9.2).
fn subset_tag(source: &FontSource, glyphs: &BTreeSet<u16>) -> String {
    let mut hash = Sha256::new();
    hash.update(source.sha256);
    glyphs.iter().for_each(|g| hash.update(g.to_be_bytes()));
    hash.finalize().iter().take(6).map(|b| char::from(b'A' + b % 26)).collect()
}

/// Set the subset tag of the font name at `key`, or take it off.
fn rename(d: &mut Dict, key: &[u8], tag: Option<&str>) {
    let Some(name) = d.name(key).map(|n| String::from_utf8_lossy(n).into_owned()) else { return };
    let plain = name.rsplit('+').next().unwrap_or(&name);
    let name = tag.map_or_else(|| plain.to_owned(), |tag| format!("{tag}+{plain}"));
    d.set(key.to_vec(), Object::name(&name));
}

fn page_fonts(doc: &Document, page: usize) -> Result<Dict, EditError> {
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    Ok(fonts_of(doc, p.dict.get(b"Resources")).unwrap_or_default())
}

/// The reduced fonts in `page`'s resources, by resource name, with the font file each came from.
pub fn reduced(doc: &Document, page: usize) -> Vec<(String, FontSource)> {
    let fonts = page_fonts(doc, page).unwrap_or_default();
    fonts
        .iter()
        .filter_map(|(name, f)| {
            let cid = doc.get(parts(doc, &doc.dict(f)?)?.cid);
            Some((String::from_utf8_lossy(name).into_owned(), FontSource::read(doc, cid.as_dict()?)?.0))
        })
        .collect()
}

/// Refuse `text` that needs a character saving left out of `font`, naming the font to install or
/// load, so no other face stands in for it unasked. Fonts that aren't reduced always pass.
pub(crate) fn check_shown(doc: &Document, font: &Dict, text: &str) -> Result<(), EditError> {
    // Another page's font may have completed the program they share; this one's own map is still
    // reduced. The map of shaped text stays as it is when the program is completed.
    let reduced = |parts: &Parts| {
        let source = doc.get(parts.cid).as_dict().and_then(|d| FontSource::read(doc, d));
        source.is_some_and(|(_, standard)| standard || full_program(doc, *parts).is_none())
    };
    if !parts(doc, font).as_ref().is_some_and(reduced) {
        return Ok(());
    }
    let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(doc, font);
    let Some(missing) = text.chars().find(|c| !c.is_whitespace() && metrics.encode(c.encode_utf8(&mut [0; 4])).is_none()) else {
        return Ok(());
    };
    Err(incomplete(missing, &metrics.base_font))
}

/// [`check_shown`] for text that needs shaping: a reduced program has none of the tables for it.
pub(crate) fn check_shaped(doc: &Document, font: &Dict, text: &str) -> Result<(), EditError> {
    let reduced = |parts: &Parts| doc.get(parts.cid).as_dict().is_some_and(|d| d.contains(SOURCE)) && full_program(doc, *parts).is_none();
    let shaped = text.chars().find(|c| pdfcraft_fonts::source_shaping::required(c.encode_utf8(&mut [0; 4])));
    match shaped.filter(|_| parts(doc, font).as_ref().is_some_and(reduced)) {
        Some(c) => Err(incomplete(c, &pdfcraft_fonts::pdf::base_font_name(doc, font))),
        None => Ok(()),
    }
}

fn incomplete(missing: char, base_font: &str) -> EditError {
    let name = base_font.rsplit('+').next().unwrap_or_default();
    EditError::Invalid(format!(
        "\"{missing}\" can't be added: this file holds only the characters it uses of the font {name}, and the same font file isn't on this computer. \
         Install {name}, or load its file with Load font…, and try again; or choose another font"
    ))
}

/// A loaded font in a page's resources, with its whole program.
pub struct PageFont {
    /// 0-based.
    pub page: usize,
    pub resource: String,
    pub bytes: std::sync::Arc<Vec<u8>>,
}

/// The fonts [`trim`] may take out of a saved copy of `doc` or reduce in it, by page.
pub fn page_fonts_loaded(doc: &Document) -> Vec<PageFont> {
    let mut programs: HashMap<ObjRef, Option<std::sync::Arc<Vec<u8>>>> = HashMap::new();
    let mut held = 0usize;
    let mut found = Vec::new();
    for (page, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        for (name, font) in fonts_of(doc, p.dict.get(b"Resources")).iter().flat_map(Dict::iter) {
            let Some(parts) = large_program(doc, font) else { continue };
            let bytes = programs.entry(parts.program).or_insert_with(|| {
                let bytes = program_bytes(doc, parts.program).filter(|b| held.saturating_add(b.len()) <= MAX_PROGRAMS)?;
                held += bytes.len();
                Some(std::sync::Arc::new(bytes))
            });
            if let Some(bytes) = bytes.clone() {
                found.push(PageFont { page, resource: String::from_utf8_lossy(name).into_owned(), bytes });
            }
        }
    }
    found
}

/// Put the font `bytes` back in `page`'s resources as `resource`, unless that name is taken.
pub fn reinstate(doc: &mut Document, page: usize, resource: &str, bytes: &[u8]) -> Result<(), EditError> {
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let mut resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let mut fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    if fonts.contains(resource.as_bytes()) {
        return Ok(());
    }
    let (_, postscript) = embedding::names(bytes).map_err(EditError::Invalid)?;
    let mut with = fonts.clone();
    let name = embedding::embed(doc, &mut with, bytes, &postscript).map_err(EditError::Invalid)?;
    if let Some(font) = with.get(name.as_bytes()) {
        fonts.set(resource.as_bytes().to_vec(), font.clone());
        resources.set(b"Font".to_vec(), Object::Dict(fonts));
        doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources)))?;
    }
    Ok(())
}

/// Complete the reduced fonts in `page`'s resources whose font file `find` has. Codes in the page
/// content keep their meaning. Returns how many were completed.
pub fn restore(doc: &mut Document, page: usize, mut find: impl FnMut(&FontSource) -> Option<std::sync::Arc<Vec<u8>>>) -> Result<usize, EditError> {
    let fonts = page_fonts(doc, page)?;
    let tops: BTreeSet<(u32, u16)> = fonts.iter().filter_map(|(_, f)| f.as_ref()).map(|r| (r.num, r.generation)).collect();
    let mut completed = 0;
    for top in tops.into_iter().map(|(num, generation)| ObjRef::new(num, generation)) {
        let Some(parts) = doc.get(top).as_dict().and_then(|d| parts(doc, d)) else { continue };
        let Some((source, standard)) = doc.get(parts.cid).as_dict().and_then(|d| FontSource::read(doc, d)) else { continue };
        // Another page's font may have completed the program already.
        let here = full_program(doc, parts).and_then(|_| program_bytes(doc, parts.program)).map(std::sync::Arc::new);
        let is_source = |b: &std::sync::Arc<Vec<u8>>| FontSource::of(b) == source;
        let Some(bytes) = here.filter(is_source).or_else(|| find(&source).filter(is_source)) else { continue };
        let Ok(maps) = embedding::unicode_maps(&bytes) else { continue };
        if full_program(doc, parts).is_none() {
            let mut dict = Dict::new();
            dict.set(b"Length1".to_vec(), Object::Int(i64::try_from(bytes.len()).unwrap_or(i64::MAX)));
            dict.set(FULL.to_vec(), Object::Bool(true));
            doc.set(parts.program, Object::Stream(Stream::flate(dict, &bytes)));
        }
        // Shaped text has a map of its own, made for the text it draws: that one stays.
        let full_maps = standard.then(|| {
            let map = Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), &maps.glyphs))));
            let unicode = Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), maps.unicode.as_bytes()))));
            (map, unicode, Object::Array(vec![Object::Int(1), Object::Array(maps.widths)]))
        });
        let unicode = full_maps.as_ref().map(|(_, unicode, _)| unicode.clone());
        doc.update_dict(parts.cid, |d| {
            if let Some((map, _, widths)) = full_maps {
                d.set(b"CIDToGIDMap".to_vec(), map);
                d.set(b"W".to_vec(), widths);
                d.remove(SOURCE);
            }
            rename(d, b"BaseFont", None);
        })?;
        doc.update_dict(parts.descriptor, |d| rename(d, b"FontName", None))?;
        doc.update_dict(top, |d| {
            if let Some(unicode) = unicode {
                d.set(b"ToUnicode".to_vec(), unicode);
            }
            rename(d, b"BaseFont", None);
        })?;
        completed += 1;
    }
    Ok(completed)
}

#[cfg(test)]
mod tests;
