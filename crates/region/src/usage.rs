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
    let mut walk = Walk { doc, budget: DecodeBudget::page(), seen: HashSet::new(), work: Vec::new(), found: BTreeMap::new() };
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
    seen: HashSet<(ObjRef, Holder)>,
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
        let resources = self.doc.resolve(entry).as_dict()?.clone();
        let holder = entry.as_ref().map_or(Holder::In(owner), Holder::Shared);
        self.found.entry(holder).or_insert_with(|| (resources, Names::default()));
        Some(holder)
    }

    /// Notes what `content` asks `holder` for, and what that draws in turn.
    fn read(&mut self, content: &[u8], holder: Holder) -> Result<(), String> {
        let names = names_in(content)?;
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
                b"ExtGState" => self.graphics_state(&entry, holder),
                b"Font" => self.font(&entry, holder),
                _ => {}
            }
        }
        Ok(())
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

    fn graphics_state(&mut self, entry: &Object, holder: Holder) {
        let state = self.doc.resolve(entry);
        let Some(state) = state.as_dict() else { return };
        let mask = state.get(b"SMask").map(|m| self.doc.resolve(m));
        if let Some(group) = mask.as_deref().and_then(Object::as_dict).and_then(|m| m.get(b"G")).and_then(Object::as_ref) {
            self.work.push((group, holder));
        }
        let font = state.get(b"Font").map(|f| self.doc.resolve(f));
        if let Some(font) = font.as_deref().and_then(Object::as_array).and_then(|a| a.first()) {
            self.font(font, holder);
        }
    }

    /// A Type 3 font's glyphs are content streams.
    fn font(&mut self, entry: &Object, caller: Holder) {
        let font = self.doc.resolve(entry);
        let Some(font) = font.as_dict() else { return };
        let Some(glyphs) = font.get(b"CharProcs").map(|c| self.doc.resolve(c)) else { return };
        let holder = entry.as_ref().and_then(|r| self.holder(r, font)).unwrap_or(caller);
        for (_, glyph) in glyphs.as_dict().into_iter().flat_map(Dict::iter) {
            if let Some(r) = glyph.as_ref() {
                self.work.push((r, holder));
            }
        }
    }
}

fn is_content(doc: &Document, s: &Stream) -> bool {
    let image = s.dict.get(b"Subtype").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Image"));
    !image
}

/// A marked-content block that is open: the property list it names, and whether something was
/// drawn in it.
struct Block {
    property: Option<Vec<u8>>,
    drawn: bool,
}

/// The names `content` draws with. A property list is drawn with when something is drawn in a
/// block it marks; content whose blocks don't balance keeps every one it names.
fn names_in(content: &[u8]) -> Result<Names, String> {
    let mut names = Names::default();
    let mut blocks: Vec<Block> = Vec::new();
    let mut every: Vec<Vec<u8>> = Vec::new();
    let mut balanced = true;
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
                if let Some(kind) = kind_named(&op)
                    && let Some(name) = op.name_back(usize::from(op.is("Tf")))
                {
                    names.used.insert((kind, name.to_vec()));
                }
                names.inline_image |= op.is("BI");
                if draws(&op) {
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

/// The kind of resource an operator names.
fn kind_named(op: &Op) -> Option<&'static [u8]> {
    Some(match op.op.as_slice() {
        b"Do" => b"XObject",
        b"gs" => b"ExtGState",
        b"scn" | b"SCN" => b"Pattern",
        b"sh" => b"Shading",
        b"Tf" => b"Font",
        b"cs" | b"CS" => b"ColorSpace",
        _ => return None,
    })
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
