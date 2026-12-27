// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

//! Resources the new page lists but no longer draws with leave the file: a picture outside the
//! area that nothing draws any more is still a picture in the file.
//!
//! What is drawn is read with the parser the renderer and the redaction use, over every stream the
//! page reaches: its content, forms, tiling patterns, soft masks and Type 3 glyphs. A stream
//! without resources of its own draws with those of whatever draws it.

use std::collections::{BTreeMap, HashSet};

use pdfcraft_content::Op;
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object, Stream};

/// The resource kinds that are named by an operator, and pruned by those names.
const KINDS: [&[u8]; 7] = [b"XObject", b"ExtGState", b"Pattern", b"Shading", b"Font", b"ColorSpace", b"Properties"];

/// Most forms drawn through one another that are followed to tell whether the innermost paints.
const MAX_FORM_DEPTH: usize = 16;

/// Most streams, each with each set of resources it draws with, one page is read through.
const MAX_STREAMS: usize = 50_000;

/// A set of resources: the object that is one, or the object that holds one in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Holder {
    Shared(ObjRef),
    In(ObjRef),
}

/// The names one set of resources is asked for, by kind.
#[derive(Default)]
struct Names {
    used: HashSet<(&'static [u8], Vec<u8>)>,
    /// An inline image names colour spaces in a dictionary of its own, so they all stay.
    inline_image: bool,
}

/// Remove from every set of resources the page draws with the entries nothing draws with.
pub(crate) fn drop_undrawn(doc: &mut Document) -> Result<(), String> {
    let page = pdfcraft_model::page_at(doc, 0).ok_or("the new document has no page")?;
    let mut walk = Walk {
        doc,
        budget: DecodeBudget::page(),
        probe: DecodeBudget::page(),
        painted: BTreeMap::new(),
        seen: HashSet::new(),
        queued: HashSet::new(),
        work: Vec::new(),
        found: BTreeMap::new(),
    };
    walk.page(page.obj, &page.dict)?;
    let found = walk.found;
    for (holder, (resources, names)) in found {
        let kept = prune(doc, resources, &names);
        match holder {
            Holder::Shared(r) => doc.update_dict(r, |d| *d = kept),
            Holder::In(r) => doc.update_dict(r, |d| d.set(b"Resources".to_vec(), Object::Dict(kept))),
        }
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn prune(doc: &Document, mut resources: Dict, names: &Names) -> Dict {
    for kind in KINDS {
        let Some(entries) = resources.get(kind).map(|e| doc.resolve(e)).and_then(|e| e.as_dict().cloned()) else { continue };
        let mut kept = Dict::new();
        for (name, value) in entries.iter() {
            let asked = names.used.contains(&(kind, name.to_vec()));
            // The default colour spaces are used without being named.
            let implied = kind == b"ColorSpace" && (names.inline_image || name.starts_with(b"Default"));
            if asked || implied {
                kept.set(name.clone(), value.clone());
            }
        }
        if kept.is_empty() {
            resources.remove(kind);
        } else {
            resources.set(kind.to_vec(), Object::Dict(kept));
        }
    }
    resources
}

struct Walk<'a> {
    doc: &'a Document,
    budget: DecodeBudget,
    /// The allowance for reading forms to tell whether they paint, apart from the walk's own.
    probe: DecodeBudget,
    /// Forms already known to paint (`true`) or not.
    /// Whether a form paints, by the form and the resources it draws with: a form with none of
    /// its own draws with its caller's, so the answer can differ by caller.
    painted: BTreeMap<(ObjRef, Holder), bool>,
    seen: HashSet<(ObjRef, Holder)>,
    /// Every glyph stream already put on `work`, so a font met under many names is queued once.
    queued: HashSet<(ObjRef, Holder)>,
    /// Streams still to read, with the resources of whatever draws them.
    work: Vec<(ObjRef, Holder)>,
    found: BTreeMap<Holder, (Dict, Names)>,
}

impl Walk<'_> {
    fn page(&mut self, page: ObjRef, dict: &Dict) -> Result<(), String> {
        let mut content = Vec::new();
        if let Some(contents) = dict.get(b"Contents") {
            for part in self.budget.decode_contents(self.doc, contents) {
                content.extend(part.map_err(|e| e.to_string())?);
                content.push(b'\n');
            }
        }
        let holder = self.holder(page, dict).unwrap_or(Holder::In(page));
        self.found.entry(holder).or_default();
        self.read(&content, holder)?;
        while let Some((stream, caller)) = self.work.pop() {
            let object = self.doc.get(stream);
            let Object::Stream(s) = &*object else { continue };
            let holder = self.holder(stream, &s.dict).unwrap_or(caller);
            if !self.seen.insert((stream, holder)) {
                continue;
            }
            if self.seen.len() > MAX_STREAMS {
                return Err("the page draws through too many forms to find what it uses".into());
            }
            let data = self.budget.decode_strict(self.doc, s).map_err(|e| e.to_string())?;
            self.read(&data, holder)?;
        }
        Ok(())
    }

    /// The set of resources `dict` (object `owner`) has of its own.
    fn holder(&mut self, owner: ObjRef, dict: &Dict) -> Option<Holder> {
        let entry = dict.get(b"Resources")?;
        let doc = self.doc;
        let resolved = doc.resolve(entry);
        let resources = resolved.as_dict()?;
        let holder = entry.as_ref().map_or(Holder::In(owner), Holder::Shared);
        if let std::collections::btree_map::Entry::Vacant(v) = self.found.entry(holder) {
            v.insert((resources.clone(), Names::default()));
        }
        Some(holder)
    }

    /// Notes what `content` asks `holder` for, and what that draws in turn.
    fn read(&mut self, content: &[u8], holder: Holder) -> Result<(), String> {
        let mut paints = |name: &[u8]| self.paints(holder, name);
        let names = names_in(content, &mut paints)?;
        let fresh: Vec<(&'static [u8], Vec<u8>)> = {
            let Some((_, known)) = self.found.get_mut(&holder) else { return Ok(()) };
            known.inline_image |= names.inline_image;
            names.used.into_iter().filter(|n| known.used.insert(n.clone())).collect()
        };
        for (kind, name) in fresh {
            let entry = self.found.get(&holder).and_then(|(r, _)| r.get(kind)).map(|e| self.doc.resolve(e));
            let Some(entry) = entry.as_deref().and_then(Object::as_dict).and_then(|d| d.get(&name)).cloned() else { continue };
            match kind {
                b"XObject" | b"Pattern" => self.stream(&entry, holder),
                b"ExtGState" => self.graphics_state(&entry, holder)?,
                b"Font" => self.font(&entry, holder)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether drawing the XObject `name` of `holder` paints anything: a picture does, a form does
    /// when its content paints or draws one that does. What cannot be read counts as painting.
    fn paints(&mut self, holder: Holder, name: &[u8]) -> bool {
        self.nested(holder, name).is_none_or(|r| self.form_paints(r, holder, 0))
    }

    fn form_paints(&mut self, r: ObjRef, caller: Holder, depth: usize) -> bool {
        let doc = self.doc;
        let object = doc.get(r);
        let Object::Stream(s) = &*object else { return true };
        if !is_content(doc, s) || depth > MAX_FORM_DEPTH {
            return true;
        }
        let holder = self.holder(r, &s.dict).unwrap_or(caller);
        if let Some(known) = self.painted.get(&(r, holder)) {
            return *known;
        }
        // Taken to paint while it is read, so a form that draws itself ends.
        self.painted.insert((r, holder), true);
        let Ok(data) = self.probe.decode_strict(doc, s) else { return true };
        let mut ops = pdfcraft_content::ops(&data);
        let mut paints = false;
        for op in ops.by_ref() {
            if !draws(&op) {
                continue;
            }
            let inner = if op.is("Do") { op.last_name().and_then(|n| self.nested(holder, n)) } else { None };
            if inner.is_none_or(|nested| self.form_paints(nested, holder, depth.saturating_add(1))) {
                paints = true;
                break;
            }
        }
        paints |= ops.skipped() > 0;
        self.painted.insert((r, holder), paints);
        paints
    }

    /// The object the XObject `name` of `holder` is, when it is a reference.
    fn nested(&self, holder: Holder, name: &[u8]) -> Option<ObjRef> {
        let doc = self.doc;
        let found = self.found.get(&holder).and_then(|(res, _)| res.get(b"XObject")).map(|x| doc.resolve(x));
        found.as_deref().and_then(Object::as_dict).and_then(|d| d.get(name)).and_then(Object::as_ref)
    }

    /// A form or a tiling pattern is content; a picture or a gradient is not.
    fn stream(&mut self, entry: &Object, holder: Holder) {
        let Some(r) = entry.as_ref() else { return };
        if let Object::Stream(s) = &*self.doc.get(r) {
            if is_content(self.doc, s) {
                self.work.push((r, holder));
            } else {
                self.image_colour(&s.dict, holder);
            }
        }
    }

    /// A picture names its colour space in the resources of what draws it: a name there, or one
    /// inside an array (the base of an indexed space).
    fn image_colour(&mut self, image: &Dict, holder: Holder) {
        let Some(space) = image.get(b"ColorSpace").map(|c| self.doc.resolve(c)) else { return };
        let mut wanted: Vec<Vec<u8>> = Vec::new();
        match &*space {
            Object::Name(n) => wanted.push(n.to_vec()),
            Object::Array(items) => wanted.extend(items.iter().filter_map(|i| self.doc.resolve(i).as_name().map(<[u8]>::to_vec))),
            _ => {}
        }
        if let Some((_, known)) = self.found.get_mut(&holder) {
            known.used.extend(wanted.into_iter().map(|n| (b"ColorSpace".as_slice(), n)));
        }
    }

    fn graphics_state(&mut self, entry: &Object, holder: Holder) -> Result<(), String> {
        let state = self.doc.resolve(entry);
        let Some(state) = state.as_dict() else { return Ok(()) };
        let mask = state.get(b"SMask").map(|m| self.doc.resolve(m));
        if let Some(group) = mask.as_deref().and_then(Object::as_dict).and_then(|m| m.get(b"G")).and_then(Object::as_ref) {
            self.work.push((group, holder));
        }
        let font = state.get(b"Font").map(|f| self.doc.resolve(f));
        if let Some(font) = font.as_deref().and_then(Object::as_array).and_then(|a| a.first()) {
            self.font(font, holder)?;
        }
        Ok(())
    }

    /// A Type 3 font's glyphs are content streams.
    fn font(&mut self, entry: &Object, caller: Holder) -> Result<(), String> {
        let font = self.doc.resolve(entry);
        let Some(font) = font.as_dict() else { return Ok(()) };
        let Some(glyphs) = font.get(b"CharProcs").map(|c| self.doc.resolve(c)) else { return Ok(()) };
        let holder = entry.as_ref().and_then(|r| self.holder(r, font)).unwrap_or(caller);
        for (_, glyph) in glyphs.as_dict().into_iter().flat_map(Dict::iter) {
            if let Some(r) = glyph.as_ref()
                && self.queued.insert((r, holder))
            {
                if self.queued.len() > MAX_STREAMS {
                    return Err("the page draws through too many glyphs to find what it uses".into());
                }
                self.work.push((r, holder));
            }
        }
        Ok(())
    }
}

fn is_content(doc: &Document, s: &Stream) -> bool {
    let image = s.dict.get(b"Subtype").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Image"));
    !image
}

/// The most `q` levels, and the most graphics-state names set at once, the walk follows; past them
/// the page is refused rather than the walk's memory growing with the content.
const MAX_SAVED: usize = 256;
const MAX_NAMES: usize = 256;

/// A marked-content block that is open: the property list it names, and whether something was
/// drawn in it.
struct Block {
    property: Option<Vec<u8>>,
    drawn: bool,
}

/// The colour space and pattern one side (fill or stroke) of the graphics state selects.
#[derive(Clone, Default)]
struct Selected {
    space: Option<Vec<u8>>,
    pattern: Option<Vec<u8>>,
}

/// What the graphics state would draw with, by name. Setting one is not using it: it is used when
/// something is drawn while it is set.
#[derive(Clone, Default)]
struct State {
    gs: Vec<Vec<u8>>,
    font: Option<Vec<u8>>,
    fill: Selected,
    stroke: Selected,
}

impl State {
    fn set(&mut self, op: &Op) -> Result<(), String> {
        let name = op.name_back(usize::from(op.is("Tf"))).map(<[u8]>::to_vec);
        match op.op.as_slice() {
            b"gs" => {
                if let Some(n) = name.filter(|n| !self.gs.contains(n)) {
                    if self.gs.len() >= MAX_NAMES {
                        return Err("the page nests or names more graphics states than can be told apart".into());
                    }
                    self.gs.push(n);
                }
            }
            b"Tf" => self.font = name,
            b"cs" => self.fill = Selected { space: name, pattern: None },
            b"CS" => self.stroke = Selected { space: name, pattern: None },
            b"scn" => self.fill.pattern = name,
            b"SCN" => self.stroke.pattern = name,
            b"g" | b"rg" | b"k" => self.fill = Selected::default(),
            b"G" | b"RG" | b"K" => self.stroke = Selected::default(),
            _ => {}
        }
        Ok(())
    }

    /// The names drawing with `op` uses. Text and forms take both sides, as the render mode and
    /// what a form paints are not told here.
    fn drawn_by(&self, op: &Op, used: &mut HashSet<(&'static [u8], Vec<u8>)>) {
        let (fill, stroke) = match op.op.as_slice() {
            b"f" | b"F" | b"f*" => (true, false),
            b"S" | b"s" => (false, true),
            b"sh" => (false, false),
            _ => (true, true),
        };
        used.extend(self.gs.iter().map(|n| (b"ExtGState".as_slice(), n.clone())));
        let text = matches!(op.op.as_slice(), b"Tj" | b"'" | b"\"" | b"TJ" | b"Do");
        if text {
            used.extend(self.font.iter().map(|n| (b"Font".as_slice(), n.clone())));
        }
        for (on, side) in [(fill, &self.fill), (stroke, &self.stroke)] {
            if on {
                used.extend(side.space.iter().map(|n| (b"ColorSpace".as_slice(), n.clone())));
                used.extend(side.pattern.iter().map(|n| (b"Pattern".as_slice(), n.clone())));
            }
        }
        let own = match op.op.as_slice() {
            b"Do" => Some(b"XObject".as_slice()),
            b"sh" => Some(b"Shading".as_slice()),
            _ => None,
        };
        if let (Some(kind), Some(name)) = (own, op.name_back(0)) {
            used.insert((kind, name.to_vec()));
        }
    }
}

/// The names `content` draws with. A property list is drawn with when something is drawn in a
/// block it marks; content whose blocks don't balance keeps every one it names. A font, colour
/// space, pattern or graphics state is drawn with when something is drawn while it is set.
fn names_in(content: &[u8], form_paints: &mut dyn FnMut(&[u8]) -> bool) -> Result<Names, String> {
    let mut names = Names::default();
    let mut blocks: Vec<Block> = Vec::new();
    let mut every: Vec<Vec<u8>> = Vec::new();
    let mut balanced = true;
    let mut state = State::default();
    let mut saved: Vec<State> = Vec::new();
    let mut ops = pdfcraft_content::ops(content);
    for op in ops.by_ref() {
        match op.op.as_slice() {
            b"BDC" | b"BMC" => {
                let property = if op.is("BDC") { op.last_name().map(<[u8]>::to_vec) } else { None };
                every.extend(property.clone());
                blocks.push(Block { property, drawn: false });
            }
            b"EMC" => balanced &= blocks.pop().is_some(),
            _ => {
                match op.op.as_slice() {
                    b"q" => {
                        if saved.len() >= MAX_SAVED {
                            return Err("the page nests or names more graphics states than can be told apart".into());
                        }
                        saved.push(state.clone());
                    }
                    b"Q" => state = saved.pop().unwrap_or(state),
                    _ => state.set(&op)?,
                }
                names.inline_image |= op.is("BI");
                // A form is drawn only when it paints something, which cutting may have ended.
                let paints = !op.is("Do") || op.last_name().is_none_or(&mut *form_paints);
                if draws(&op) && paints {
                    state.drawn_by(&op, &mut names.used);
                    // A block already drawn in has its outer blocks marked too.
                    for block in blocks.iter_mut().rev().take_while(|b| !b.drawn) {
                        block.drawn = true;
                        names.used.extend(block.property.take().map(|p| (b"Properties".as_slice(), p)));
                    }
                }
            }
        }
    }
    if ops.skipped() > 0 {
        return Err("the page has content that can't be read, so what it uses can't be told".into());
    }
    if !balanced || !blocks.is_empty() {
        names.used.extend(every.into_iter().map(|p| (b"Properties".as_slice(), p)));
    }
    Ok(names)
}

/// Whether an operator paints: text with something in it, an XObject, a shading, an inline image
/// or a path.
fn draws(op: &Op) -> bool {
    let holds_text = |o: &Object| o.as_string().is_some_and(|s| !s.bytes.is_empty());
    match op.op.as_slice() {
        b"Tj" | b"'" | b"\"" | b"TJ" => op.operands.iter().any(|o| holds_text(o) || o.as_array().is_some_and(|a| a.iter().any(holds_text))),
        b"Do" | b"sh" | b"BI" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pdfcraft_testkit::Pdf;

    use super::*;

    #[test]
    fn a_font_met_under_many_names_queues_its_glyphs_once() {
        let bytes = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>")
            .obj("<< /Type /Font /Subtype /Type3 /CharProcs << /a 5 0 R /b 6 0 R /c 7 0 R >> >>")
            .stream("", "0 0 m")
            .stream("", "0 0 m")
            .stream("", "0 0 m")
            .build();
        let doc = Document::open(Arc::new(bytes)).unwrap();
        let page = pdfcraft_model::page_at(&doc, 0).unwrap();
        let mut walk = Walk {
            doc: &doc,
            budget: DecodeBudget::page(),
            probe: DecodeBudget::page(),
            painted: BTreeMap::new(),
            seen: HashSet::new(),
            queued: HashSet::new(),
            work: Vec::new(),
            found: BTreeMap::new(),
        };
        let font = Object::Ref(ObjRef::new(4, 0));
        walk.font(&font, Holder::In(page.obj)).unwrap();
        assert_eq!(walk.work.len(), 3);
        walk.font(&font, Holder::In(page.obj)).unwrap();
        assert_eq!(walk.work.len(), 3, "the same font under a second name adds nothing");
    }
}
