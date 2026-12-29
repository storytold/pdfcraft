//! Unlink unused Type 3 font glyph programs and prune exclusive graphical resources (F-011).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pdfcraft_content::Pieces;
use pdfcraft_cos::{CosError, DecodeBudget, Dict, Document, ObjRef, Object};

use crate::{RedactError, page_streams};

const MAX_DEPTH: usize = 64;
const MAX_HOLDERS: usize = 1_000_000;

fn res_dict(doc: &Document, res: &Dict, key: &[u8]) -> Dict {
    res.get(key).and_then(|o| doc.resolve(o).as_dict().cloned()).unwrap_or_default()
}

/// Identifies a font in the document by its object. A Type 3 font written directly in a resource
/// dictionary that discovery reads is given an object of its own first (see [`unlink_type3`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum FontKey {
    Ref(ObjRef),
}

/// Build the mapping from character code (0..=255) to glyph name in a Type 3 font.
/// Fails closed if the encoding cannot be safely resolved or parsed.
pub(crate) fn type3_code_to_glyph(doc: &Document, font_dict: &Dict) -> Result<[Option<Vec<u8>>; 256], RedactError> {
    let Some(enc_obj) = font_dict.get(b"Encoding") else {
        return Err(RedactError::Refused("a Type 3 font has no /Encoding".into()));
    };
    let resolved_enc = doc.resolve(enc_obj);

    let mut differences = HashMap::new();
    let base_name: Option<Vec<u8>>;

    match &*resolved_enc {
        Object::Dict(enc_dict) => {
            if let Some(diffs) = enc_dict.get(b"Differences").and_then(|d| doc.resolve(d).as_array().cloned()) {
                let mut cur_code = 0i64;
                for item in &diffs {
                    match &*doc.resolve(item) {
                        Object::Int(n) => cur_code = *n,
                        Object::Name(name) => {
                            if let Ok(c) = u8::try_from(cur_code) {
                                differences.insert(c, name.clone());
                            }
                            cur_code = cur_code.saturating_add(1);
                        }
                        _ => {}
                    }
                }
            }
            if let Some(base) = enc_dict.name(b"BaseEncoding") {
                base_name = Some(base.to_vec());
            } else {
                // ISO 32000 §9.6.6.1: default base encoding for Type 3 fonts is StandardEncoding.
                base_name = Some(b"StandardEncoding".to_vec());
            }
        }
        Object::Name(name) => {
            base_name = Some(name.clone());
        }
        _ => {
            return Err(RedactError::Refused("a Type 3 font's /Encoding is neither a name nor a dictionary".into()));
        }
    }

    let base_table: Option<&'static [Option<&'static [u8]>; 256]> = match base_name.as_deref() {
        Some(b"StandardEncoding") => Some(&pdfcraft_model::encodings::STANDARD),
        Some(b"WinAnsiEncoding") => Some(&pdfcraft_model::encodings::WIN_ANSI),
        Some(b"MacRomanEncoding") => Some(&pdfcraft_model::encodings::MAC_ROMAN),
        Some(b"MacExpertEncoding") => Some(&pdfcraft_model::encodings::MAC_EXPERT),
        Some(other) => {
            return Err(RedactError::Refused(format!(
                "a Type 3 font's base encoding /{} isn't one whose glyph names are known",
                String::from_utf8_lossy(other)
            )));
        }
        None => None,
    };

    let mut map: [Option<Vec<u8>>; 256] = std::array::from_fn(|_| None);
    for (code, entry) in map.iter_mut().enumerate() {
        let c = code as u8;
        if let Some(diff_glyph) = differences.get(&c) {
            *entry = Some(diff_glyph.clone());
        } else if let Some(table) = base_table
            && let Some(base_glyph) = table[code]
        {
            *entry = Some(base_glyph.to_vec());
        }
    }

    Ok(map)
}

fn resolve_font_in_res(doc: &Document, res: &Dict, font_name: &[u8]) -> Option<(FontKey, Dict)> {
    let fonts = res_dict(doc, res, b"Font");
    let font_obj = fonts.get(font_name)?;
    // Discovery gave an object to every direct Type 3 font it cleans: a direct one isn't one of them.
    let font_ref = font_obj.as_ref()?;
    let dict = doc.resolve(font_obj).as_dict()?.clone();
    (dict.name(b"Subtype") == Some(b"Type3")).then_some((FontKey::Ref(font_ref), dict))
}

fn resolve_extgstate_font(doc: &Document, res: &Dict, gs_name: &[u8]) -> Option<(FontKey, Dict)> {
    let extg = res_dict(doc, res, b"ExtGState");
    let state = doc.resolve(extg.get(gs_name)?).as_dict().cloned()?;
    let font_entry = state.get(b"Font").and_then(|f| doc.resolve(f).as_array().cloned())?;
    let font_obj = font_entry.first()?;
    let font_ref = font_obj.as_ref()?;
    let dict = doc.resolve(font_obj).as_dict()?.clone();
    (dict.name(b"Subtype") == Some(b"Type3")).then_some((FontKey::Ref(font_ref), dict))
}

#[derive(Default)]
struct UsedInGlyphs {
    xobjects: HashSet<Vec<u8>>,
    colorspaces: HashSet<Vec<u8>>,
    patterns: HashSet<Vec<u8>>,
    shadings: HashSet<Vec<u8>>,
    extgstates: HashSet<Vec<u8>>,
    fonts: HashSet<Vec<u8>>,
    properties: HashSet<Vec<u8>>,
}

impl UsedInGlyphs {
    fn merge(&mut self, other: &UsedInGlyphs) {
        self.xobjects.extend(other.xobjects.iter().cloned());
        self.colorspaces.extend(other.colorspaces.iter().cloned());
        self.patterns.extend(other.patterns.iter().cloned());
        self.shadings.extend(other.shadings.iter().cloned());
        self.extgstates.extend(other.extgstates.iter().cloned());
        self.fonts.extend(other.fonts.iter().cloned());
        self.properties.extend(other.properties.iter().cloned());
    }
}

/// What one Type 3 cleanup reads of glyph programs: the resource names each indirect program
/// uses, read once however many fonts share it, and one decoding allowance for all of them.
struct GlyphReads {
    used: HashMap<ObjRef, UsedInGlyphs>,
    budget: DecodeBudget,
}

/// Why the cleanup refuses a glyph program it can't read in full.
const GLYPH_UNREADABLE: &str = "a Type 3 font's glyph has bytes that can't be read";
/// Why the scan refuses content it can't read in full.
const CONTENT_UNREADABLE: &str = "content that may show a Type 3 font has bytes that can't be read";

fn collect_used_resources_in_stream(data: &[u8], used: &mut UsedInGlyphs) -> Result<(), RedactError> {
    // One operator at a time, so a glyph program of millions of them is never held whole. A byte
    // that can't be read anywhere in it still refuses, once the loop has read it all.
    let mut read = pdfcraft_content::ops(data);
    read.by_ref().for_each(|op| record_used(&op, used));
    if read.skipped() > 0 {
        return Err(RedactError::Refused(GLYPH_UNREADABLE.into()));
    }
    Ok(())
}

/// Record the resource name `op` uses, if any.
fn record_used(op: &pdfcraft_content::Op, used: &mut UsedInGlyphs) {
    {
        match op.op.as_slice() {
            b"Do" => {
                if let Some(n) = op.last_name() {
                    used.xobjects.insert(n.to_vec());
                }
            }
            b"cs" | b"CS" => {
                if let Some(n) = op.last_name() {
                    used.colorspaces.insert(n.to_vec());
                }
            }
            b"scn" | b"SCN" => {
                if let Some(n) = op.last_name() {
                    used.patterns.insert(n.to_vec());
                }
            }
            b"sh" => {
                if let Some(n) = op.last_name() {
                    used.shadings.insert(n.to_vec());
                }
            }
            b"gs" => {
                if let Some(n) = op.last_name() {
                    used.extgstates.insert(n.to_vec());
                }
            }
            b"Tf" => {
                if let Some(n) = op.name_back(1) {
                    used.fonts.insert(n.to_vec());
                }
            }
            b"BDC" | b"DP" => {
                if let Some(n) = op.last_name() {
                    used.properties.insert(n.to_vec());
                }
            }
            _ => {}
        }
    }
}

/// Prune the own `/Resources` of every Form a Type 3 font's (already pruned) resources still
/// list, and of the Forms those list in turn, to the names each Form's content uses. A Form a
/// surviving glyph draws may name, unused, an image only a removed glyph drew; that entry would
/// keep the image in the file. Pruning only unused entries is safe for a shared Form: no drawer
/// of it can use a name its content doesn't. Fails closed when a Form can't be read.
fn prune_font_forms(doc: &mut Document, font_res: &Dict) -> Result<(), RedactError> {
    let mut pending: Vec<(ObjRef, usize)> = res_dict(doc, font_res, b"XObject").iter().filter_map(|(_, v)| v.as_ref()).map(|r| (r, 0)).collect();
    let mut seen = HashSet::new();
    while let Some((form_ref, depth)) = pending.pop() {
        if !seen.insert(form_ref) {
            continue;
        }
        if depth > MAX_DEPTH || seen.len() > MAX_HOLDERS {
            return Err(RedactError::Refused("the forms a Type 3 font's resources draw nest deeper, or are more, than can be followed".into()));
        }
        let Object::Stream(form) = &*doc.get(form_ref) else { continue };
        if form.dict.name(b"Subtype") != Some(b"Form") {
            continue;
        }
        // A Form without resources of its own (no key, or `null`) draws through its caller's,
        // which were pruned already. Any other value that isn't a dictionary may still reference
        // what a removed glyph drew, and can't be pruned: fail closed.
        let mut res = match form.dict.get(b"Resources").map(|r| doc.resolve(r)) {
            None => continue,
            Some(r) if matches!(*r, Object::Null) => continue,
            Some(r) => match r.as_dict() {
                Some(d) => d.clone(),
                None => {
                    return Err(RedactError::Refused("a form a Type 3 font's resources draw has /Resources that isn't a dictionary".into()));
                }
            },
        };
        let data = doc.with_direct_parms(form).decoded()?;
        let mut used = UsedInGlyphs::default();
        // Each Form's walk has the allowance of a page, as `prune_retired_properties` gives each
        // content it reads.
        crate::interp::resource_ops(doc, &mut pdfcraft_cos::DecodeBudget::page(), &res, std::slice::from_ref(&data))?
            .iter()
            .for_each(|op| record_used(op, &mut used));
        // `rg`, `g` and `k` draw through these entries when the Form keeps them as its defaults,
        // and nothing cites them with `cs`/`CS`: pruning them would change the Form's colours.
        used.colorspaces.extend([b"DefaultRGB".to_vec(), b"DefaultGray".to_vec(), b"DefaultCMYK".to_vec()]);
        if prune_type3_font_resources(doc, &mut res, &used) {
            doc.update_dict(form_ref, |d| d.set(b"Resources".to_vec(), Object::Dict(res.clone())))?;
        }
        pending.extend(res_dict(doc, &res, b"XObject").iter().filter_map(|(_, v)| v.as_ref()).map(|r| (r, depth + 1)));
    }
    Ok(())
}

/// Removes the entries of `font_res`'s `category` sub-dictionary that `used` does not name,
/// dropping the sub-dictionary when nothing is left. Whether anything changed.
fn prune_category(doc: &Document, font_res: &mut Dict, category: &[u8], used: &HashSet<Vec<u8>>) -> bool {
    let Some(sub_obj) = font_res.get(category) else { return false };
    let mut sub = doc.resolve(sub_obj).as_dict().cloned().unwrap_or_default();
    let unused: Vec<Vec<u8>> = sub.iter().map(|(n, _)| n.to_vec()).filter(|n| !used.contains(n)).collect();
    if unused.is_empty() {
        return false;
    }
    for name in &unused {
        sub.remove(name);
    }
    if sub.is_empty() {
        font_res.remove(category);
    } else {
        font_res.set(category.to_vec(), Object::Dict(sub));
    }
    true
}

fn prune_type3_font_resources(doc: &Document, font_res: &mut Dict, used: &UsedInGlyphs) -> bool {
    let categories: [(&[u8], &HashSet<Vec<u8>>); 7] = [
        (b"XObject", &used.xobjects),
        (b"ColorSpace", &used.colorspaces),
        (b"Pattern", &used.patterns),
        (b"Shading", &used.shadings),
        (b"ExtGState", &used.extgstates),
        (b"Font", &used.fonts),
        (b"Properties", &used.properties),
    ];
    // Every category is pruned, even after an earlier one changed.
    categories.into_iter().fold(false, |changed, (category, names)| prune_category(doc, font_res, category, names) | changed)
}

struct ScanContext<'a> {
    doc: &'a Document,
    font_maps: &'a HashMap<FontKey, [Option<Vec<u8>>; 256]>,
    used_glyphs: &'a mut HashMap<FontKey, HashSet<Vec<u8>>>,
    /// A form scanned with its inherited font and the resources it draws through: the same form
    /// drawn in another context is scanned again.
    seen_forms: &'a mut HashSet<(ObjRef, Option<FontKey>, ObjRef)>,
    /// The Type 3 fonts without `/Resources` of their own, whose glyph programs look names up in
    /// the resources of the content that shows them (ISO 32000-2 §9.6.4 d).
    bare: &'a HashSet<FontKey>,
    /// Each glyph of a font in `bare` that is shown, with the holders (the page, form or
    /// appearance whose resources the showing content draws through) it is shown through.
    shown_in: HashMap<(FontKey, Vec<u8>), HashSet<ObjRef>>,
    /// The resources each holder in `shown_in` stands for.
    contexts: HashMap<ObjRef, Rc<Dict>>,
    /// How many (glyph, holder) pairs `shown_in` holds, capped at [`MAX_HOLDERS`].
    shown_pairs: usize,
}

fn scan_content_stream(
    ctx: &mut ScanContext<'_>,
    content: &[Vec<u8>],
    holder_ref: ObjRef,
    res: &Dict,
    initial_font: Option<FontKey>,
    depth: usize,
) -> Result<(), RedactError> {
    if depth > MAX_DEPTH {
        return Err(RedactError::Refused(
            "content that may show a Type 3 font nests forms, patterns or soft masks deeper than can be followed".into(),
        ));
    }
    let joined = Pieces::join(content);
    // One operator at a time, so content of millions of them is never held whole. The scan only
    // reads, and a byte that can't be read anywhere still refuses, once the loop has read it all.
    let mut read = pdfcraft_content::ops(joined.data());

    let mut stack: Vec<Option<FontKey>> = Vec::new();
    let mut current_font = initial_font;

    for op in read.by_ref() {
        match op.op.as_slice() {
            b"q" => stack.push(current_font),
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    current_font = saved;
                }
            }
            b"Do" => {
                if let Some(name) = op.last_name() {
                    scan_xobject(ctx, res, holder_ref, name, current_font, depth)?;
                }
            }
            b"gs" => {
                apply_text_op(ctx, res, holder_ref, &op, &mut current_font);
                if let Some(name) = op.last_name() {
                    scan_soft_mask(ctx, res, holder_ref, name, depth)?;
                }
            }
            b"scn" | b"SCN" => {
                if let Some(name) = op.last_name() {
                    scan_pattern(ctx, res, holder_ref, name, depth)?;
                }
            }
            _ => apply_text_op(ctx, res, holder_ref, &op, &mut current_font),
        }
    }
    if read.skipped() > 0 {
        return Err(RedactError::Refused(CONTENT_UNREADABLE.into()));
    }
    Ok(())
}

/// Apply an operator that changes or uses the current font: `Tf`, `gs`, and the text-showing
/// operators, which record the glyphs they draw.
fn apply_text_op(ctx: &mut ScanContext<'_>, res: &Dict, holder_ref: ObjRef, op: &pdfcraft_content::Op, current_font: &mut Option<FontKey>) {
    match op.op.as_slice() {
        b"Tf" => {
            if let Some(name) = op.name_back(1) {
                *current_font = resolve_font_in_res(ctx.doc, res, name).map(|(k, _)| k);
            }
        }
        b"gs" => {
            if let Some(name) = op.last_name()
                && let Some((k, _)) = resolve_extgstate_font(ctx.doc, res, name)
            {
                *current_font = Some(k);
            }
        }
        b"Tj" | b"'" | b"\"" => {
            if let Some(s) = op.operands.last().and_then(Object::as_string) {
                mark_shown(ctx, *current_font, &s.bytes, holder_ref, res);
            }
        }
        b"TJ" => {
            if let Some(arr) = op.operands.last().and_then(Object::as_array) {
                for item in arr {
                    if let Some(s) = item.as_string() {
                        mark_shown(ctx, *current_font, &s.bytes, holder_ref, res);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Record every glyph of `font` that the shown string `bytes` uses, and, for a font without
/// `/Resources`, that it is shown through the holder `holder_ref` and its resources `res`.
fn mark_shown(ctx: &mut ScanContext<'_>, font: Option<FontKey>, bytes: &[u8], holder_ref: ObjRef, res: &Dict) {
    let Some(fk) = font else { return };
    let Some(map) = ctx.font_maps.get(&fk) else { return };
    let bare = ctx.bare.contains(&fk);
    for b in bytes {
        if let Some(g) = &map[*b as usize] {
            ctx.used_glyphs.entry(fk).or_default().insert(g.clone());
            if bare && ctx.shown_pairs <= MAX_HOLDERS && ctx.shown_in.entry((fk, g.clone())).or_default().insert(holder_ref) {
                // Past the cap the scan is refused (in `unlink_type3`), so nothing more is held.
                ctx.shown_pairs = ctx.shown_pairs.saturating_add(1);
                ctx.contexts.entry(holder_ref).or_insert_with(|| Rc::new(res.clone()));
            }
        }
    }
}

/// Scan the Form XObject `name` drawn by a `Do` operator, once per (form, font, drawing holder).
fn scan_xobject(
    ctx: &mut ScanContext<'_>,
    res: &Dict,
    holder_ref: ObjRef,
    name: &[u8],
    current_font: Option<FontKey>,
    depth: usize,
) -> Result<(), RedactError> {
    let xo = res_dict(ctx.doc, res, b"XObject");
    let Some(r) = xo.get(name).and_then(Object::as_ref) else { return Ok(()) };
    if !matches!(&*ctx.doc.get(r), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form")) {
        return Ok(());
    }
    scan_stream_object(ctx, res, holder_ref, r, current_font, depth)
}

/// Scan the tiling pattern `name` that an `scn` or `SCN` operator selects. Its cell is content of
/// its own and can show glyphs of a font the page lists too. A shading pattern is not a stream and
/// draws no text.
fn scan_pattern(ctx: &mut ScanContext<'_>, res: &Dict, holder_ref: ObjRef, name: &[u8], depth: usize) -> Result<(), RedactError> {
    let patterns = res_dict(ctx.doc, res, b"Pattern");
    let Some(r) = patterns.get(name).and_then(Object::as_ref) else { return Ok(()) };
    scan_stream_object(ctx, res, holder_ref, r, None, depth)
}

/// Scan the transparency group of the soft mask that the ExtGState `name` sets: what it shows
/// shapes the page, so its glyphs are in use.
fn scan_soft_mask(ctx: &mut ScanContext<'_>, res: &Dict, holder_ref: ObjRef, name: &[u8], depth: usize) -> Result<(), RedactError> {
    let states = res_dict(ctx.doc, res, b"ExtGState");
    let Some(state) = states.get(name).and_then(|s| ctx.doc.resolve(s).as_dict().cloned()) else { return Ok(()) };
    let Some(mask) = state.get(b"SMask").and_then(|m| ctx.doc.resolve(m).as_dict().cloned()) else { return Ok(()) };
    let Some(group) = mask.get(b"G").and_then(Object::as_ref) else { return Ok(()) };
    scan_stream_object(ctx, res, holder_ref, group, None, depth)
}

/// Scan the appearance streams of a page's annotations. A comment, stamp or field can show glyphs
/// of a Type 3 font that the page lists too. An appearance without resources of its own draws
/// through the page's.
fn scan_appearances(ctx: &mut ScanContext<'_>, page: &Dict, page_ref: ObjRef, page_res: &Dict) -> Result<(), RedactError> {
    for annot in crate::annots_of(ctx.doc, page) {
        for r in appearance_streams(ctx.doc, &annot) {
            scan_stream_object(ctx, page_res, page_ref, r, None, 0)?;
        }
    }
    Ok(())
}

/// The object at the end of the chain of references `r` starts, where an object holds nothing but
/// a reference to another: the one the renderer reads, as [`Document::resolve`] reads it (which
/// follows 32 such links).
fn chain_end(doc: &Document, mut r: ObjRef) -> ObjRef {
    for _ in 0..32 {
        let Object::Ref(next) = &*doc.get(r) else { break };
        r = *next;
    }
    r
}

/// The streams an annotation can show: its normal, rollover and down appearances (ISO 32000-2
/// §12.5.5), each one stream or a dictionary of streams by appearance state. Readers draw no
/// other `/AP` entry, so one can't keep a glyph the page no longer shows. An entry naming an
/// object that holds only a reference stands for the stream at the end of that chain.
pub(crate) fn appearance_streams(doc: &Document, annot: &Object) -> Vec<ObjRef> {
    let Some(ap) = doc.resolve(annot).as_dict().and_then(|a| a.get(b"AP").cloned()) else { return Vec::new() };
    let Some(ap) = doc.resolve(&ap).as_dict().cloned() else { return Vec::new() };
    let mut streams = Vec::new();
    for key in [b"N", b"R", b"D"] {
        let Some(entry) = ap.get(key) else { continue };
        match &*doc.resolve(entry) {
            Object::Dict(states) => streams.extend(states.iter().filter_map(|(_, s)| s.as_ref())),
            _ => streams.extend(entry.as_ref()),
        }
    }
    streams.into_iter().map(|r| chain_end(doc, r)).collect()
}

/// The appearance streams of a page's annotations that have no resources of their own: they draw
/// through the page's, as [`scan_stream_object`] reads them.
fn resourceless_appearances(doc: &Document, page: &Dict) -> Vec<ObjRef> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for annot in crate::annots_of(doc, page) {
        for r in appearance_streams(doc, &annot) {
            if !seen.insert(r) {
                continue;
            }
            if let Object::Stream(s) = &*doc.get(r)
                && s.dict.get(b"Resources").is_none_or(|ro| doc.resolve(ro).as_dict().is_none())
            {
                out.push(r);
            }
        }
    }
    out
}

/// Add to `ops` those of the soft mask groups without resources of their own that `ops` set
/// (`gs`), and of the forms and further ones those draw in turn: they draw through `res`, as
/// [`scan_stream_object`] reads them. The forms that the first `known` operators draw are in `ops`
/// already. Tiling patterns are not read here: a tiling pattern must have resources of its own,
/// so its cell draws through them, and Apply Redactions refuses one without them
/// (`pattern_guard`).
fn add_soft_mask_ops(doc: &Document, res: &Dict, ops: &mut Vec<pdfcraft_content::Op>, known: usize) -> Result<(), RedactError> {
    let xobjects = res_dict(doc, res, b"XObject");
    let states = res_dict(doc, res, b"ExtGState");
    let mut seen = HashSet::new();
    let mut cursor = 0;
    while let Some(op) = ops.get(cursor) {
        let selected = match op.op.as_slice() {
            b"gs" => op
                .last_name()
                .and_then(|n| states.get(n))
                .and_then(|s| doc.resolve(s).as_dict().and_then(|s| s.get(b"SMask").cloned()))
                .and_then(|m| doc.resolve(&m).as_dict().and_then(|m| m.get(b"G").and_then(Object::as_ref))),
            b"Do" if cursor >= known => op
                .last_name()
                .and_then(|n| xobjects.get(n))
                .and_then(Object::as_ref)
                .filter(|r| matches!(&*doc.get(*r), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form"))),
            _ => None,
        };
        cursor += 1;
        let Some(r) = selected else { continue };
        if !seen.insert(r) {
            continue;
        }
        let obj = doc.get(r);
        let Object::Stream(s) = &*obj else { continue };
        if s.dict.get(b"Resources").is_some_and(|ro| doc.resolve(ro).as_dict().is_some()) {
            continue;
        }
        let parsed = pdfcraft_content::parse(&doc.with_direct_parms(s).decoded()?);
        if parsed.skipped > 0 || ops.len().saturating_add(parsed.ops.len()) > 2_000_000 {
            return Err(RedactError::Refused(
                "a soft mask or form without resources of its own has bytes that can't be read, or takes what draws with those resources past 2,000,000 operators".into(),
            ));
        }
        ops.extend(parsed.ops);
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Content stream objects [`scan_stream_object`] has read on this thread.
    static STREAM_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many content stream objects the Type 3 scan has read on this thread, for tests to count
/// the work.
#[cfg(test)]
pub(crate) fn stream_scans() -> usize {
    STREAM_SCANS.with(std::cell::Cell::get)
}

/// Scan a content stream object (a form, a pattern cell, a soft mask group or an appearance), once
/// per (stream, font, drawing holder). One with resources of its own draws through them; one
/// without draws through its caller's.
fn scan_stream_object(
    ctx: &mut ScanContext<'_>,
    res: &Dict,
    holder_ref: ObjRef,
    r: ObjRef,
    current_font: Option<FontKey>,
    depth: usize,
) -> Result<(), RedactError> {
    let obj = ctx.doc.get(r);
    let Object::Stream(s) = &*obj else { return Ok(()) };
    let own_res = s.dict.get(b"Resources").and_then(|ro| ctx.doc.resolve(ro).as_dict().cloned());
    let through = if own_res.is_some() { r } else { holder_ref };
    if !ctx.seen_forms.insert((r, current_font, through)) {
        return Ok(());
    }
    #[cfg(test)]
    STREAM_SCANS.with(|n| n.set(n.get() + 1));
    let data = ctx.doc.with_direct_parms(s).decoded()?;
    match own_res {
        Some(own) => scan_content_stream(ctx, std::slice::from_ref(&data), r, &own, current_font, depth + 1),
        None => scan_content_stream(ctx, std::slice::from_ref(&data), holder_ref, res, current_font, depth + 1),
    }
}

/// The font object an ExtGState's `/Font` entry names (its first element), if any.
pub(crate) fn gs_font_object(doc: &Document, state_obj: &Object) -> Option<Object> {
    let state = doc.resolve(state_obj).as_dict()?.clone();
    let font_entry = doc.resolve(state.get(b"Font")?).as_array()?.clone();
    font_entry.into_iter().next()
}

/// Whether font `f` (a reference, or a font dictionary) is a Type 3 font, the only kind the font
/// cleanup prunes: its `/Subtype` is read directly, as the cleanup's other readers read it, so one
/// given by reference isn't recognised by any of them. Which allowance the cleanup's read is charged
/// to, and what it prunes, both go by this.
fn is_type3(doc: &Document, f: &Object) -> bool {
    doc.resolve(f).as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Type3"))
}

/// Prune Type 3 fonts from a rewritten page or form's `/Resources` dictionary if the rewritten
/// content no longer draws any text using that font name. `page` is the page's dictionary when
/// `res` are a page's resources. What it reads is charged to `budget`, what is left of the page's
/// allowance, when the resources list a Type 3 font, and otherwise to an allowance of a page of its
/// own (below).
pub(crate) fn prune_type3_from_resources(
    doc: &Document,
    budget: &mut pdfcraft_cos::DecodeBudget,
    res: &mut Dict,
    content: &[Vec<u8>],
    page: Option<&Dict>,
) -> Result<(), RedactError> {
    let mut fonts = res_dict(doc, res, b"Font");
    if fonts.is_empty() {
        return Ok(());
    }

    // The operators of forms that draw through these resources count too: dropping a font a child
    // form still shows would leave its text without one. Without a Type 3 font nothing is pruned,
    // but the read is still made: it refuses bytes the parser can't read in what the content draws,
    // and on a page with nothing replaced and no properties listed no other check does, unless the
    // document still lists a Type 3 font (`unlink_type3` then reads every page). The walk reads
    // past them, so text they hide would stay under the mark. The read is then charged to an
    // allowance of a page of its own, not to what the walk left of the page's, since it decides
    // nothing about the fonts.
    let type3 = fonts.iter().any(|(_, f)| is_type3(doc, f));
    let mut own = pdfcraft_cos::DecodeBudget::page();
    let mut ops = crate::interp::resource_ops(doc, if type3 { &mut *budget } else { &mut own }, res, content)?;
    // So do those of a page's annotation appearances, and of soft mask groups, without resources of
    // their own. They are read only when there is a Type 3 font to keep, so other files are not
    // refused over them.
    if type3 {
        if let Some(page) = page {
            // One total for all of them, as for the content: each appearance under the cap could
            // still add up to far more than it. Their decoded bytes, and their forms', are charged to
            // the page's allowance, which the content and its forms spend too, and each is decoded
            // only in its turn, so they are never all held at once.
            for r in resourceless_appearances(doc, page) {
                let Object::Stream(s) = &*doc.get(r) else { continue };
                // Past what the page may read where the budget refused it, as in `resource_ops`.
                let refused = budget.refused();
                let data = budget
                    .decode(&doc.with_direct_parms(s))
                    .map_err(|e| if budget.refused() > refused { RedactError::past_allowance(e) } else { e.into() })?;
                let more = crate::interp::resource_ops(doc, budget, res, std::slice::from_ref(&data))?;
                if ops.len().saturating_add(more.len()) > 2_000_000 {
                    return Err(RedactError::Refused(
                        "the page's annotation appearances take what draws with its resources past 2,000,000 operators".into(),
                    ));
                }
                ops.extend(more);
            }
        }
        let known = ops.len();
        add_soft_mask_ops(doc, res, &mut ops, known)?;
    }

    // The font names `ops` select, by `Tf` or by an ExtGState's `/Font`, that `drawn` doesn't hold
    // yet: they are added to it and returned.
    let extg = res_dict(doc, res, b"ExtGState");
    let note_drawn = |ops: &[pdfcraft_content::Op], drawn: &mut HashSet<Vec<u8>>| -> Vec<Vec<u8>> {
        let mut new = Vec::new();
        for op in ops {
            if op.is("Tf") {
                if let Some(name) = op.name_back(1)
                    && drawn.insert(name.to_vec())
                {
                    new.push(name.to_vec());
                }
            } else if op.is("gs")
                && let Some(name) = op.last_name()
                && let Some(font_obj) = extg.get(name).and_then(|state_obj| gs_font_object(doc, state_obj))
            {
                for (fn_name, fn_obj) in fonts.iter() {
                    if fn_obj.as_ref().is_some() && fn_obj.as_ref() == font_obj.as_ref() && drawn.insert(fn_name.to_vec()) {
                        new.push(fn_name.to_vec());
                    }
                }
            }
        }
        new
    };
    let mut drawn_font_names = HashSet::new();
    let mut pending = note_drawn(&ops, &mut drawn_font_names);

    // A drawn Type 3 font without `/Resources` looks the names its glyph programs use up in these
    // resources (ISO 32000-2 §9.6.4 d), so a font one of its programs selects is drawn too, and so
    // on. Each name is followed once, and only while a Type 3 font listed here is not yet known to
    // be drawn; the programs' decoded bytes are charged to `budget`, as the content's are.
    let mut undrawn = fonts.iter().filter(|(n, f)| is_type3(doc, f) && !drawn_font_names.contains(*n)).count();
    while undrawn > 0
        && let Some(name) = pending.pop()
    {
        let Some(font) = fonts.get(&name).and_then(|f| doc.resolve(f).as_dict().cloned()) else { continue };
        if font.name(b"Subtype") != Some(b"Type3") || font_resources(doc, &font).is_some() {
            continue;
        }
        let Some(procs) = font.get(b"CharProcs").and_then(|cp| doc.resolve(cp).as_dict().cloned()) else { continue };
        for (_, proc_obj) in procs.iter() {
            let resolved = doc.resolve(proc_obj);
            let Object::Stream(s) = &*resolved else { continue };
            // Past what the page may read where the budget refused it, as in `resource_ops`.
            let refused = budget.refused();
            let data = budget
                .decode(&doc.with_direct_parms(s))
                .map_err(|e| if budget.refused() > refused { RedactError::past_allowance(e) } else { e.into() })?;
            let more = crate::interp::resource_ops(doc, budget, res, std::slice::from_ref(&data))?;
            for found in note_drawn(&more, &mut drawn_font_names) {
                if fonts.get(&found).is_some_and(|f| is_type3(doc, f)) {
                    undrawn = undrawn.saturating_sub(1);
                }
                pending.push(found);
            }
        }
    }

    let mut changed = false;
    let font_names: Vec<Vec<u8>> = fonts.iter().map(|(n, _)| n.to_vec()).collect();
    for name in font_names {
        if let Some(font_obj) = fonts.get(&name)
            && is_type3(doc, font_obj)
            && !drawn_font_names.contains(&name)
        {
            fonts.remove(&name);
            changed = true;
        }
    }

    if changed {
        if fonts.is_empty() {
            res.remove(b"Font");
        } else {
            res.set(b"Font".to_vec(), Object::Dict(fonts));
        }
    }

    Ok(())
}

/// Unlink unused Type 3 glyph programs from `CharProcs`, prune their exclusive resources from the
/// font's `/Resources`, and remove completely unused Type 3 fonts across all reachable resource
/// holders in the document. Fails closed if safe cleanup cannot be established.
pub(crate) fn unlink_type3(doc: &mut Document) -> Result<(), RedactError> {
    let Some(top) = doc.root().and_then(|root| doc.get(root).as_dict().and_then(|d| d.reference(b"Pages"))) else {
        return Ok(());
    };

    // Find all page-tree nodes with /Resources of their own, and the pages that draw through them.
    let mut holders: Vec<(ObjRef, Vec<ObjRef>)> = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<(ObjRef, Option<usize>)> = vec![(top, None)];
    while let Some((node, mut holder)) = stack.pop() {
        if !seen.insert(node) || seen.len() > MAX_HOLDERS {
            continue;
        }
        let obj = doc.get(node);
        let Some(d) = obj.as_dict() else { continue };
        if d.contains(b"Resources") {
            holders.push((node, Vec::new()));
            holder = Some(holders.len() - 1);
        }
        let is_pages = d.name(b"Type") == Some(b"Pages") || (d.contains(b"Kids") && d.name(b"Type") != Some(b"Page"));
        if is_pages {
            let kids = d.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned()).unwrap_or_default();
            stack.extend(kids.iter().filter_map(Object::as_ref).map(|k| (k, holder)));
        } else if let Some(h) = holder.and_then(|i| holders.get_mut(i)) {
            h.1.push(node);
        }
    }

    // Discovery names a font by its object. A Type 3 font written directly where a page-tree node,
    // or a form it draws, looks gets an object of its own first; appearances are read after.
    let page_forms = reachable_form_holders(doc, &holders, Vec::new())?;
    let mut giving = Giving::default();
    for holder in holders.iter().map(|(node, _)| *node).chain(page_forms.iter().map(|(form, _)| *form)) {
        give_type3_fonts_objects(doc, &Object::Ref(holder), Part::Holder, &mut giving)?;
    }

    // Annotation appearances with resources of their own list fonts too, which the page need not:
    // a Type 3 font that two annotations' appearances alone list keeps, after one annotation goes,
    // the glyph programs only that one showed unless it is cleaned like a page's.
    let page_list = pdfcraft_model::pages(doc);
    let appearances = appearance_holders(doc, &page_list)?;
    // Those whose resources are written in the stream itself: no other annotation can reach a font
    // written in them in turn.
    let inline: HashSet<ObjRef> = appearances
        .iter()
        .filter(|(r, _)| matches!(&*doc.get(*r), Object::Stream(s) if matches!(s.dict.get(b"Resources"), Some(Object::Dict(_)))))
        .map(|(r, _)| *r)
        .collect();
    let form_holders = reachable_form_holders(doc, &holders, appearances)?;

    // Discover all Type 3 fonts in holders, appearances and forms.
    let mut type3_fonts: HashMap<FontKey, Dict> = HashMap::new();
    for (node, _) in &holders {
        if let Some(res) = doc.get(*node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()) {
            collect_type3_fonts(doc, &res, &mut type3_fonts, false, &mut Vec::new())?;
        }
    }
    // The direct fonts that appearances' own resources hold, each with its appearance and those
    // resources.
    let mut own_fonts: Vec<(ObjRef, &Dict, Dict)> = Vec::new();
    for (form, form_res) in &form_holders {
        let mut own = Vec::new();
        collect_type3_fonts(doc, form_res, &mut type3_fonts, inline.contains(form), &mut own)?;
        own_fonts.extend(own.into_iter().map(|font| (*form, form_res, font)));
    }
    // A glyph program can select a Type 3 font that only its own font's `/Resources` list (ISO
    // 32000-2 §9.6.4), and such a font keeps every glyph program in it unless it is cleaned too.
    // Those `/Resources` belong to a font object that every user of the font shares, so a direct
    // font in them is refused rather than given an object. Each font is read once, so a font that lists itself,
    // or a cycle of them, ends, and a `/Resources` object that many fonts share is read once.
    let mut nested_only: HashSet<FontKey> = HashSet::new();
    let mut read_resources: HashSet<ObjRef> = HashSet::new();
    let mut pending: Vec<Dict> = type3_fonts.values().chain(own_fonts.iter().map(|(_, _, font)| font)).cloned().collect();
    while let Some(font) = pending.pop() {
        let Some(res_obj) = font.get(b"Resources") else { continue };
        if res_obj.as_ref().is_some_and(|r| !read_resources.insert(r)) {
            continue;
        }
        let Some(res) = doc.resolve(res_obj).as_dict().cloned() else { continue };
        let mut found = HashMap::new();
        collect_type3_fonts(doc, &res, &mut found, false, &mut Vec::new())?;
        for (key, dict) in found {
            if type3_fonts.contains_key(&key) {
                continue;
            }
            if type3_fonts.len() >= MAX_HOLDERS {
                return Err(RedactError::Refused("the Type 3 fonts that other Type 3 fonts list are more than can be followed".into()));
            }
            nested_only.insert(key);
            pending.push(dict.clone());
            type3_fonts.insert(key, dict);
        }
    }

    if type3_fonts.is_empty() {
        return Ok(());
    }

    // Build code-to-glyph mappings for each Type 3 font. Fails closed on error.
    let mut font_maps: HashMap<FontKey, [Option<Vec<u8>>; 256]> = HashMap::new();
    for (key, font_dict) in &type3_fonts {
        let map = type3_code_to_glyph(doc, font_dict)?;
        font_maps.insert(*key, map);
    }

    // Scan all page contents and reachable forms to discover surviving glyph usage.
    let mut used_glyphs: HashMap<FontKey, HashSet<Vec<u8>>> = HashMap::new();
    let mut seen_drawn_forms = HashSet::new();

    // A glyph program of a font whose `/Resources` is absent (or not a dictionary, which reads as
    // none) looks names up in the resources it is shown through (ISO 32000-2 §9.6.4 d).
    let bare: HashSet<FontKey> = type3_fonts.iter().filter(|(_, font)| font_resources(doc, font).is_none()).map(|(key, _)| *key).collect();
    let mut ctx = ScanContext {
        doc,
        font_maps: &font_maps,
        used_glyphs: &mut used_glyphs,
        seen_forms: &mut seen_drawn_forms,
        bare: &bare,
        shown_in: HashMap::new(),
        contexts: HashMap::new(),
        shown_pairs: 0,
    };

    for (pi, p) in page_list.iter().enumerate() {
        let (_, content) = page_streams(ctx.doc, &p.dict, pi)?;
        let page_res = p
            .dict
            .get(b"Resources")
            .and_then(|r| ctx.doc.resolve(r).as_dict().cloned())
            .or_else(|| {
                holders.iter().find(|(_, users)| users.contains(&p.obj)).and_then(|(h, _)| {
                    ctx.doc.get(*h).as_dict().and_then(|d| d.get(b"Resources")).and_then(|ro| ctx.doc.resolve(ro).as_dict().cloned())
                })
            })
            .unwrap_or_default();

        scan_content_stream(&mut ctx, &content, p.obj, &page_res, None, 0)
            .and_then(|()| scan_appearances(&mut ctx, &p.dict, p.obj, &page_res))
            .map_err(|e| e.on_page(pi + 1))?;
    }

    // Also scan any surviving form that wasn't reached by page streams directly.
    for (form_ref, form_res) in &form_holders {
        if !ctx.seen_forms.iter().any(|(form, _, _)| form == form_ref) {
            let Object::Stream(s) = &*ctx.doc.get(*form_ref) else { continue };
            let data = ctx.doc.with_direct_parms(s).decoded()?;
            scan_content_stream(&mut ctx, std::slice::from_ref(&data), *form_ref, form_res, None, 0)?;
        }
    }

    // What can't be read in a glyph's program is refused as such.
    let glyph_error = |e: RedactError| match e {
        RedactError::Refused(why) if why == CONTENT_UNREADABLE => RedactError::Refused(GLYPH_UNREADABLE.into()),
        e => e,
    };

    // A direct font in a kept appearance's own resources is not cleaned, so every glyph program in
    // it stays, and what those show through the font's `/Resources` is in use. Those resources
    // are written in the font, so each program is read for that font alone, as content of a holder
    // of its own: the shared `/Resources` object, or else the program. A font without them draws
    // through the resources of the appearance that shows it (ISO 32000-2 §9.6.4 d).
    for (appearance, appearance_res, font) in &own_fonts {
        let Some(procs) = font.get(b"CharProcs").and_then(|cp| ctx.doc.resolve(cp).as_dict().cloned()) else { continue };
        let font_res = font_resources(ctx.doc, font);
        for (_, proc_obj) in procs.iter() {
            let resolved = ctx.doc.resolve(proc_obj);
            let Object::Stream(s) = &*resolved else { continue };
            let data = ctx.doc.with_direct_parms(s).decoded().map_err(|e| glyph_error(e.into()))?;
            let (holder, res) = match &font_res {
                None => (*appearance, *appearance_res),
                // A stream is always an indirect object, so the program has a reference.
                Some(own) => (font.get(b"Resources").and_then(Object::as_ref).or(proc_obj.as_ref()).unwrap_or(*appearance), own),
            };
            scan_content_stream(&mut ctx, std::slice::from_ref(&data), holder, res, None, 0).map_err(glyph_error)?;
        }
    }
    if ctx.shown_pairs > MAX_HOLDERS {
        return Err(too_many_shown());
    }

    // A surviving glyph's program can show glyphs of another Type 3 font through its font's
    // `/Resources` (ISO 32000-2 §9.6.4: a glyph description is a content stream), and those glyphs
    // are in use too. A font without `/Resources` looks the names up in the resources of the page
    // (or form, or appearance) that shows the glyph instead (§9.6.4 d), so its glyph is followed
    // through each holder it is shown through. Follow each (glyph, holder) once, until no new one
    // is found; the glyphs and holders are finite (the pairs capped), so a glyph that shows itself,
    // or a cycle of them, ends.
    let mut followed: HashSet<(FontKey, Vec<u8>, Option<ObjRef>)> = HashSet::new();
    loop {
        let mut pending: Vec<(FontKey, Vec<u8>, Option<ObjRef>)> = ctx
            .used_glyphs
            .iter()
            .filter(|(key, _)| !bare.contains(key))
            .flat_map(|(key, glyphs)| glyphs.iter().map(move |g| (*key, g.clone(), None)))
            .collect();
        pending.extend(ctx.shown_in.iter().flat_map(|((key, glyph), shown)| shown.iter().map(move |holder| (*key, glyph.clone(), Some(*holder)))));
        pending.retain(|entry| !followed.contains(entry));
        if pending.is_empty() {
            break;
        }
        for (key, glyph, via) in pending {
            followed.insert((key, glyph.clone(), via));
            let Some(font) = type3_fonts.get(&key) else { continue };
            let FontKey::Ref(font_ref) = key;
            let Some(proc_ref) =
                font.get(b"CharProcs").and_then(|cp| ctx.doc.resolve(cp).as_dict().and_then(|d| d.get(&glyph).and_then(Object::as_ref)))
            else {
                continue;
            };
            match (via, font_resources(ctx.doc, font)) {
                // Read once per holder, for every glyph and font shown through it.
                (Some(holder), _) => {
                    let Some(res) = ctx.contexts.get(&holder).cloned() else { continue };
                    scan_stream_object(&mut ctx, &res, holder, proc_ref, None, 0).map_err(glyph_error)?;
                }
                // The program draws through its font's resources, so fonts that share one program
                // and one `/Resources` object see the same glyphs in it: it is read once for all
                // of them, not once per font.
                (None, Some(font_res)) => {
                    let through = font.get(b"Resources").and_then(Object::as_ref).unwrap_or(font_ref);
                    scan_stream_object(&mut ctx, &font_res, through, proc_ref, None, 0).map_err(glyph_error)?;
                }
                (None, None) => {}
            }
            if ctx.shown_pairs > MAX_HOLDERS {
                return Err(too_many_shown());
            }
        }
    }

    // For each Type 3 font: unlink unused glyphs from CharProcs and prune exclusive resources.
    let mut reads = GlyphReads { used: HashMap::new(), budget: DecodeBudget::page() };
    for (font_key, font_dict) in &type3_fonts {
        let surviving = used_glyphs.get(font_key).cloned().unwrap_or_default();
        let listing = (!nested_only.contains(font_key)).then_some((holders.as_slice(), form_holders.as_slice()));
        clean_type3_font(doc, listing, font_key, font_dict, &surviving, &mut reads)?;
    }

    Ok(())
}

/// A Type 3 font's `/Resources`, when they are a dictionary.
fn font_resources(doc: &Document, font: &Dict) -> Option<Dict> {
    font.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned())
}

/// Why the cleanup refuses fonts without `/Resources` shown through more holders than it follows.
fn too_many_shown() -> RedactError {
    RedactError::Refused("the glyphs of Type 3 fonts without resources are shown in more places than can be followed".into())
}

/// The appearance streams of the pages' annotations that have resources of their own, each once,
/// with those resources.
fn appearance_holders(doc: &Document, pages: &[pdfcraft_model::Page]) -> Result<Vec<(ObjRef, Dict)>, RedactError> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for page in pages {
        for annot in crate::annots_of(doc, &page.dict) {
            for r in appearance_streams(doc, &annot) {
                if !seen.insert(r) {
                    continue;
                }
                if seen.len() > MAX_HOLDERS {
                    return Err(RedactError::Refused("the pages' annotation appearances are more than can be followed".into()));
                }
                if let Object::Stream(s) = &*doc.get(r)
                    && let Some(res) = s.dict.get(b"Resources").and_then(|ro| doc.resolve(ro).as_dict().cloned())
                {
                    out.push((r, res));
                }
            }
        }
    }
    Ok(out)
}

/// Every reachable Form XObject with resources of its own, with those resources, found by
/// walking the resources of the holders and of the forms they draw, and the `appearances`
/// (annotation appearance streams with resources of their own) with the forms they draw.
fn reachable_form_holders(
    doc: &Document,
    holders: &[(ObjRef, Vec<ObjRef>)],
    appearances: Vec<(ObjRef, Dict)>,
) -> Result<Vec<(ObjRef, Dict)>, RedactError> {
    let mut pending_res: Vec<Dict> = holders
        .iter()
        .filter_map(|(r, _)| doc.get(*r).as_dict().and_then(|d| d.get(b"Resources")).and_then(|ro| doc.resolve(ro).as_dict().cloned()))
        .collect();
    pending_res.extend(appearances.iter().map(|(_, res)| res.clone()));
    // An appearance a page also draws as a form is listed once.
    let mut seen_forms: HashSet<ObjRef> = appearances.iter().map(|(r, _)| *r).collect();
    let mut form_holders = appearances;
    while let Some(res) = pending_res.pop() {
        for (_, value) in res_dict(doc, &res, b"XObject").iter() {
            let Some(reference) = value.as_ref() else { continue };
            if !seen_forms.insert(reference) {
                continue;
            }
            if seen_forms.len() > MAX_HOLDERS {
                return Err(RedactError::Refused("the forms the document's resources draw are more than can be followed".into()));
            }
            let object = doc.get(reference);
            let Object::Stream(form) = &*object else { continue };
            if form.dict.name(b"Subtype") != Some(b"Form") {
                continue;
            }
            if let Some(r) = form.dict.get(b"Resources").and_then(|ro| doc.resolve(ro).as_dict().cloned()) {
                form_holders.push((reference, r.clone()));
                pending_res.push(r);
            }
        }
    }
    Ok(form_holders)
}

/// A part of what a page-tree node or a form lists, down to the fonts discovery reads.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    /// The node or form: its `/Resources`.
    Holder,
    /// A resource dictionary: its `/Font` and `/ExtGState` maps.
    Resources,
    /// A `/Font` map: every entry is a font.
    Fonts,
    /// An `/ExtGState` map: every entry is a graphics state.
    States,
    /// A graphics state: its `/Font` entry.
    State,
    /// A graphics state's `[font size]` array.
    FontAndSize,
    /// A font: one written directly that is a Type 3 font gets an object.
    Font,
}

/// What [`give_type3_fonts_objects`] has read, and as which part.
#[derive(Default)]
struct Giving {
    seen: HashSet<(ObjRef, Part)>,
}

/// `value`, a `part` of what a holder lists, with each Type 3 font written directly in it moved to
/// an object of its own and its entry pointed there. ISO 32000-2 lets a font dictionary be direct,
/// and both draw the same, but discovery names a font by its object ([`FontKey`]). A part that is
/// an object of its own is changed there, so what shares it shares the new font object too, and
/// `None` comes back; a direct part that changed comes back for its holder to store. The same
/// direct font written in two places becomes two objects: each is drawn only through the entry
/// that holds it, so each one's glyphs are counted where they are shown. The parts nest a fixed
/// number of levels and each object is read once per part. A reference to a reference is left as
/// it is, and discovery still refuses a direct font behind one.
fn give_type3_fonts_objects(doc: &mut Document, value: &Object, part: Part, giving: &mut Giving) -> Result<Option<Object>, CosError> {
    if let Object::Ref(r) = value {
        let held = doc.get(*r);
        if part != Part::Font
            && !matches!(*held, Object::Ref(_))
            && giving.seen.insert((*r, part))
            && let Some(changed) = give_type3_fonts_objects(doc, &held, part, giving)?
        {
            doc.set_existing(*r, changed)?;
        }
        return Ok(None);
    }
    let mut value = value.clone();
    // Where the fonts are below this part: entries of a dictionary, or an array's first element.
    let children: Vec<(Option<Vec<u8>>, Part)> = match (part, value.as_dict()) {
        (Part::Font, Some(font)) => {
            let type3 = font.name(b"Subtype") == Some(b"Type3");
            return Ok(type3.then(|| Object::Ref(doc.add(value))));
        }
        (Part::Holder, Some(_)) => vec![(Some(b"Resources".to_vec()), Part::Resources)],
        (Part::Resources, Some(_)) => vec![(Some(b"Font".to_vec()), Part::Fonts), (Some(b"ExtGState".to_vec()), Part::States)],
        (Part::Fonts, Some(d)) => d.iter().map(|(n, _)| (Some(n.to_vec()), Part::Font)).collect(),
        (Part::States, Some(d)) => d.iter().map(|(n, _)| (Some(n.to_vec()), Part::State)).collect(),
        (Part::State, Some(_)) => vec![(Some(b"Font".to_vec()), Part::FontAndSize)],
        (Part::FontAndSize, None) => vec![(None, Part::Font)],
        _ => return Ok(None),
    };
    let mut changed = false;
    for (key, child) in children {
        let Some(entry) = slot(&mut value, key.as_deref()).cloned() else { continue };
        if let Some(given) = give_type3_fonts_objects(doc, &entry, child, giving)?
            && let Some(entry) = slot(&mut value, key.as_deref())
        {
            *entry = given;
            changed = true;
        }
    }
    Ok(changed.then_some(value))
}

/// The entry `key` of a dictionary, or without a key, the first element of an array.
fn slot<'a>(value: &'a mut Object, key: Option<&[u8]>) -> Option<&'a mut Object> {
    match (key, value) {
        (Some(key), value) => value.as_dict_mut()?.get_mut(key),
        (None, Object::Array(elements)) => elements.first_mut(),
        (None, _) => None,
    }
}

/// Record every Type 3 font named by a resource dictionary's `/Font` and `/ExtGState` entries.
/// [`unlink_type3`] gave each one written directly in a page-tree node's or a page's form's
/// resources an object of its own first. One still direct elsewhere can't be named, so redaction
/// fails closed rather than leave its glyphs unchecked, with one exception:
/// `inline` says `res` are an annotation appearance's own, written in its stream: a direct font
/// reached from them without following a reference belongs to that appearance alone (PdfCraft
/// writes the Type 3 fonts of the Thai it draws in an appearance so), so no annotation removed can
/// leave glyphs in it that only it showed, and it is passed over rather than refused. Such fonts
/// go into `own_fonts`: their glyph programs can still show glyphs of fonts that are cleaned.
fn collect_type3_fonts(
    doc: &Document,
    res: &Dict,
    t3_fonts: &mut HashMap<FontKey, Dict>,
    inline: bool,
    own_fonts: &mut Vec<Dict>,
) -> Result<(), RedactError> {
    let direct = || RedactError::Refused("a Type 3 font is written inside a resource dictionary, not as an object of its own".into());
    let mut consider = |font_obj: &Object, own: bool| -> Result<(), RedactError> {
        if let Some(dict) = doc.resolve(font_obj).as_dict().cloned()
            && dict.name(b"Subtype") == Some(b"Type3")
        {
            let Some(font_ref) = font_obj.as_ref() else {
                if !own {
                    return Err(direct());
                }
                own_fonts.push(dict);
                return Ok(());
            };
            t3_fonts.entry(FontKey::Ref(font_ref)).or_insert(dict);
        }
        Ok(())
    };
    let is_ref = |o: Option<&Object>| matches!(o, Some(Object::Ref(_)));
    let fonts_own = inline && !is_ref(res.get(b"Font"));
    for (_, font_obj) in res_dict(doc, res, b"Font").iter() {
        consider(font_obj, fonts_own)?;
    }
    let states_own = inline && !is_ref(res.get(b"ExtGState"));
    for (_, state_obj) in res_dict(doc, res, b"ExtGState").iter() {
        // Each link on the way may be a reference another dictionary shares.
        let own = states_own && !is_ref(Some(state_obj)) && !doc.resolve(state_obj).as_dict().is_some_and(|state| is_ref(state.get(b"Font")));
        if let Some(font_obj) = gs_font_object(doc, state_obj) {
            consider(&font_obj, own)?;
        }
    }
    Ok(())
}

/// The page-tree nodes with resources of their own (each with the pages drawing through them),
/// and the forms and appearances with resources of their own: every place a font can be listed
/// other than a Type 3 font's resources.
type Listing<'a> = (&'a [(ObjRef, Vec<ObjRef>)], &'a [(ObjRef, Dict)]);

/// Unlink the glyph programs of one Type 3 font that no longer draw, then either remove the font
/// (when no glyph survives) or prune the resources only its surviving glyphs used. `listing` are
/// the page-tree holders and the forms whose resources can list the font, or `None` when only
/// other Type 3 fonts' resources list it.
fn clean_type3_font(
    doc: &mut Document,
    listing: Option<Listing<'_>>,
    font_key: &FontKey,
    font_dict: &Dict,
    surviving: &HashSet<Vec<u8>>,
    reads: &mut GlyphReads,
) -> Result<(), RedactError> {
    let Some(char_procs_val) = font_dict.get(b"CharProcs") else {
        return Err(RedactError::Refused("a Type 3 font has no /CharProcs".into()));
    };
    let mut char_procs =
        doc.resolve(char_procs_val).as_dict().cloned().ok_or_else(|| RedactError::Refused("a Type 3 font's /CharProcs isn't a dictionary".into()))?;

    let mut procs_changed = false;
    let glyph_names: Vec<Vec<u8>> = char_procs.iter().map(|(n, _)| n.to_vec()).collect();
    for g in glyph_names {
        if !surviving.contains(&g) {
            char_procs.remove(&g);
            procs_changed = true;
        }
    }

    let FontKey::Ref(fr) = font_key;
    if char_procs.is_empty()
        && let Some((holders, form_holders)) = listing
    {
        // The font has no surviving glyphs: clear its own glyph programs and resources, then
        // remove font from /Font across all holders.
        doc.update_dict(*fr, |d| {
            d.remove(b"CharProcs");
            d.remove(b"Resources");
        })?;
        return remove_font_from_holders(doc, holders, form_holders, font_key);
    }
    if char_procs.is_empty() {
        // Only other Type 3 fonts list this one, and a surviving glyph of theirs may still select
        // it, so it is not taken out of their resources: it keeps an empty `/CharProcs`, which a
        // Type 3 font requires (ISO 32000-2 Table 110). Where no surviving glyph selects it, its
        // listing font's own cleanup drops it.
        doc.update_dict(*fr, |d| {
            d.set(b"CharProcs".to_vec(), Object::Dict(Dict::new()));
            d.remove(b"Resources");
        })?;
        return Ok(());
    }

    // A CharProcs object can be shared with another Type 3 font, so never rewrite it in place:
    // give this font its own filtered dictionary instead.
    if procs_changed {
        doc.update_dict(*fr, |d| {
            d.set(b"CharProcs".to_vec(), Object::Dict(char_procs.clone()));
        })?;
    }

    // Clean exclusive resources from the Type 3 font's /Resources.
    let Some(f_res_val) = font_dict.get(b"Resources") else { return Ok(()) };
    let mut f_res = doc.resolve(f_res_val).as_dict().cloned().unwrap_or_default();

    let mut used_in_glyphs = UsedInGlyphs::default();
    for (_, proc_val) in char_procs.iter() {
        if let Some(used) = proc_val.as_ref().and_then(|r| reads.used.get(&r)) {
            used_in_glyphs.merge(used);
            continue;
        }
        let resolved = doc.resolve(proc_val);
        let Object::Stream(s) = &*resolved else {
            return Err(RedactError::Refused("a Type 3 font's glyph isn't a stream".into()));
        };
        // Past the allowance the cleanup can't be shown complete, and the redaction is refused, as
        // in `resource_ops`; a glyph that doesn't decode says why.
        let refused = reads.budget.refused();
        let data = reads
            .budget
            .decode(&doc.with_direct_parms(s))
            .map_err(|e| if reads.budget.refused() > refused { RedactError::past_glyph_allowance(e) } else { e.into() })?;
        let mut used = UsedInGlyphs::default();
        collect_used_resources_in_stream(&data, &mut used)?;
        used_in_glyphs.merge(&used);
        if let Some(r) = proc_val.as_ref() {
            reads.used.insert(r, used);
        }
    }

    if prune_type3_font_resources(doc, &mut f_res, &used_in_glyphs) {
        // The pruned dictionary goes into the font object: a font's /Resources object is
        // often the page's own, and rewriting that would strip the page of its resources.
        doc.update_dict(*fr, |d| {
            if f_res.is_empty() {
                d.remove(b"Resources");
            } else {
                d.set(b"Resources".to_vec(), Object::Dict(f_res.clone()));
            }
        })?;
    }
    prune_font_forms(doc, &f_res)?;
    Ok(())
}

fn remove_font_from_holders(
    doc: &mut Document,
    holders: &[(ObjRef, Vec<ObjRef>)],
    form_holders: &[(ObjRef, Dict)],
    target_key: &FontKey,
) -> Result<(), RedactError> {
    let clean_res = |doc: &Document, res: &mut Dict| -> bool {
        let mut fonts = res_dict(doc, res, b"Font");
        let mut changed = false;
        let names: Vec<Vec<u8>> = fonts.iter().map(|(n, _)| n.to_vec()).collect();
        for n in names {
            if let Some(val) = fonts.get(&n)
                && val.as_ref().map(FontKey::Ref) == Some(*target_key)
            {
                fonts.remove(&n);
                changed = true;
            }
        }
        if changed {
            if fonts.is_empty() {
                res.remove(b"Font");
            } else {
                res.set(b"Font".to_vec(), Object::Dict(fonts));
            }
        }
        changed
    };

    for (node, _) in holders {
        if let Some(mut res) = doc.get(*node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned())
            && clean_res(doc, &mut res)
        {
            doc.update_dict(*node, |d| {
                d.set(b"Resources".to_vec(), Object::Dict(res));
            })?;
        }
    }

    for (form_ref, _) in form_holders {
        let obj = doc.get(*form_ref);
        if let Object::Stream(s) = &*obj
            && let Some(mut res) = s.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned())
            && clean_res(doc, &mut res)
        {
            doc.update_dict(*form_ref, |d| {
                d.set(b"Resources".to_vec(), Object::Dict(res));
            })?;
        }
    }

    Ok(())
}
