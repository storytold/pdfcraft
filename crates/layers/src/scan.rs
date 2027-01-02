// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Finding everything in the pages that names a set of layers: marked content bound through a
//! resource dictionary's `/Properties` (ISO 32000-2 §8.11.3.2), annotations and XObjects with an
//! `/OC` entry (§8.11.3.3, §8.11.3.4), and the visibility rules (§8.11.2.2) among them. Read only:
//! the edits that follow are the caller's.

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;
use crate::scrub::Names;

/// Most resource scopes (pages' and forms' resource dictionaries) looked at.
const MAX_SCOPES: usize = 10_000;
/// How deep forms nest in each other.
const MAX_DEPTH: usize = 32;
/// Most entries read from one array.
const MAX_ENTRIES: usize = 65_536;
/// How far up the page tree a page's resources are looked for.
const MAX_PARENTS: usize = 64;

/// What names the layers, found in the pages.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// Each content stream and the names it uses, as bound where it is drawn.
    pub(crate) streams: BTreeMap<ObjRef, Names>,
    /// The objects that hold a `/Resources` entry, with the names in it that sit on a layer.
    pub(crate) owners: BTreeMap<ObjRef, Names>,
    /// XObjects (forms, images, patterns) with an `/OC` entry that names a layer or a rule on one.
    pub(crate) oc_objects: BTreeSet<ObjRef>,
    /// Annotations like that, with the page that lists each.
    pub(crate) annots: Vec<(ObjRef, ObjRef)>,
    /// Annotations among those whose own `/OC` names a layer or a rule on one, not only an appearance.
    pub(crate) own_oc: BTreeSet<ObjRef>,
    /// Annotations among those, not on a layer themselves, with an appearance on a layer and another that is not.
    pub(crate) mixed: BTreeSet<ObjRef>,
    /// The visibility rules found on the way that name a layer.
    pub(crate) rules: BTreeSet<ObjRef>,
    /// Each page's content streams in the order they are read, which a reader takes as one stream.
    pub(crate) sequences: Vec<Vec<ObjRef>>,
}

/// Whether a value in the pages names one of the layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    No,
    Layer,
    Rule(ObjRef),
}

/// Whether `value` (a reference to a layer or a visibility rule) names one of `layers`. Refused
/// when the answer can't be had: a rule written directly in the page's own dictionaries, which
/// the edits can't rewrite, or one too big or nested too deep to read whole.
pub(crate) fn hit(doc: &Document, layers: &BTreeSet<ObjRef>, value: Option<&Object>) -> Result<Hit, LayerError> {
    let mut budget = MAX_ENTRIES;
    match value {
        Some(Object::Ref(r)) => {
            if names_layer(doc, layers, *r)? {
                return Ok(Hit::Layer);
            }
            let object = doc.get(*r);
            let Some(rule) = object.as_dict() else { return Ok(Hit::No) };
            Ok(if names_layers(doc, layers, rule, &mut budget)? { Hit::Rule(*r) } else { Hit::No })
        }
        Some(Object::Dict(rule)) if names_layers(doc, layers, rule, &mut budget)? => Err(LayerError::DirectRule),
        _ => Ok(Hit::No),
    }
}

/// Whether the reference `r` is one of `layers`. A repaired file can reach one object by two
/// generations (the COS reader accepts both); a reference that differs from a layer's only by
/// generation yet reads the same object is one this scan can't tell apart safely, so it is
/// refused rather than missed.
pub(crate) fn names_layer(doc: &Document, layers: &BTreeSet<ObjRef>, r: ObjRef) -> Result<bool, LayerError> {
    if layers.contains(&r) {
        return Ok(true);
    }
    let live = |x: ObjRef| !matches!(&*doc.get(x), Object::Null);
    if layers.iter().any(|l| l.num == r.num && live(*l) && live(r)) {
        return Err(LayerError::Damaged(format!("a layer is referred to as object {} under two generations", r.num)));
    }
    Ok(false)
}

/// Whether `rule` is a visibility rule that names one of `layers`.
fn names_layers(doc: &Document, layers: &BTreeSet<ObjRef>, rule: &Dict, budget: &mut usize) -> Result<bool, LayerError> {
    if rule.name(b"Type") != Some(b"OCMD") {
        return Ok(false);
    }
    for key in [&b"OCGs"[..], b"VE"] {
        if let Some(v) = rule.get(key)
            && mentions(doc, layers, v, 0, budget)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `value`, a reference or an array of them nested as deep as an expression, names one
/// of `layers`.
fn mentions(doc: &Document, layers: &BTreeSet<ObjRef>, value: &Object, depth: usize, budget: &mut usize) -> Result<bool, LayerError> {
    let too_deep = || LayerError::Damaged("a visibility rule is nested too deeply to read".into());
    match value {
        Object::Ref(r) if names_layer(doc, layers, *r)? => Ok(true),
        Object::Ref(_) => match &*doc.resolve(value) {
            nested @ Object::Array(_) if depth < MAX_DEPTH => mentions(doc, layers, nested, depth.saturating_add(1), budget),
            Object::Array(_) => Err(too_deep()),
            _ => Ok(false),
        },
        Object::Array(_) if depth >= MAX_DEPTH => Err(too_deep()),
        Object::Array(items) => {
            for item in items {
                let Some(rest) = budget.checked_sub(1) else {
                    return Err(LayerError::Damaged("a visibility rule is too big to read".into()));
                };
                *budget = rest;
                if mentions(doc, layers, item, depth.saturating_add(1), budget)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// Everything in the document's pages that names one of `layers`.
pub(crate) fn scan(doc: &Document, layers: &BTreeSet<ObjRef>) -> Result<Plan, LayerError> {
    scan_pages(doc, layers, pdfcraft_model::pages_complete(doc))
}

/// [`scan`] over `pages`, refused when `None`: the page walk was cut off, so some pages were not read.
fn scan_pages(doc: &Document, layers: &BTreeSet<ObjRef>, pages: Option<Vec<pdfcraft_model::Page>>) -> Result<Plan, LayerError> {
    let Some(pages) = pages else {
        return Err(LayerError::Damaged("the page tree is too big to read every page".into()));
    };
    let mut walk = Walk { doc, layers, plan: Plan::default(), scopes: 0, shared: BTreeMap::new(), reads: crate::actions::MAX_READ };
    for page in pages {
        walk.page(page.obj, &page.dict)?;
    }
    crate::actions::check_document(doc, layers, &mut walk.reads)?;
    Ok(walk.plan)
}

/// Refuses a list longer than [`MAX_ENTRIES`] rather than reading part of it.
fn too_many(len: usize) -> Result<(), LayerError> {
    if len > MAX_ENTRIES {
        return Err(LayerError::Damaged("a list in the pages is too long to scan".into()));
    }
    Ok(())
}

struct Walk<'a> {
    doc: &'a Document,
    layers: &'a BTreeSet<ObjRef>,
    plan: Plan,
    scopes: usize,
    /// The names in each indirect resource dictionary pages hold, so pages that share one read it once.
    shared: BTreeMap<ObjRef, Names>,
    /// What is left to read of actions and bookmarks.
    reads: usize,
}

impl Walk<'_> {
    fn page(&mut self, page: ObjRef, dict: &Dict) -> Result<(), LayerError> {
        let entry = dict.get(b"Resources");
        let resources = entry.and_then(|r| self.dict_of(r));
        let names = match (self.resources_owner(page)?, resources) {
            (Some(owner), Some(res)) => self.page_resources(owner, entry.and_then(Object::as_ref), &res)?,
            (None, Some(_)) => {
                return Err(LayerError::Damaged("a page's resources can't be traced up its page tree".into()));
            }
            (_, None) => Names::default(),
        };
        let streams = self.refs_of(dict.get(b"Contents"))?;
        for stream in &streams {
            self.register(*stream, &names)?;
        }
        if !streams.is_empty() {
            self.plan.sequences.push(streams);
        }
        crate::actions::check_all(self.doc, self.layers, dict.get(b"AA"), &mut self.reads)?;
        self.annotations(page, dict, &names)
    }

    /// The names in a page's resources. Pages that hold the same indirect dictionary share one
    /// reading of it, and one scope.
    fn page_resources(&mut self, owner: ObjRef, held: Option<ObjRef>, resources: &Dict) -> Result<Names, LayerError> {
        if let Some(known) = held.and_then(|h| self.shared.get(&h)) {
            let known = known.clone();
            self.plan.owners.entry(owner).or_insert_with(|| known.clone());
            return Ok(known);
        }
        let names = self.resources(owner, resources, 0)?;
        if let Some(held) = held {
            self.shared.insert(held, names.clone());
        }
        Ok(names)
    }

    fn dict_of(&self, value: &Object) -> Option<Dict> {
        self.doc.resolve(value).as_dict().cloned()
    }

    fn refs_of(&self, value: Option<&Object>) -> Result<Vec<ObjRef>, LayerError> {
        let Some(value) = value else { return Ok(Vec::new()) };
        Ok(match &*self.doc.resolve(value) {
            Object::Array(items) => {
                too_many(items.len())?;
                items.iter().filter_map(Object::as_ref).collect()
            }
            Object::Stream(_) => value.as_ref().into_iter().collect(),
            _ => Vec::new(),
        })
    }

    /// The object up the page tree that holds the page's `/Resources` entry.
    fn resources_owner(&self, page: ObjRef) -> Result<Option<ObjRef>, LayerError> {
        let mut at = page;
        for _ in 0..MAX_PARENTS {
            let object = self.doc.get(at);
            let Some(dict) = object.as_dict() else { return Ok(None) };
            if dict.contains(b"Resources") {
                return Ok(Some(at));
            }
            match dict.get(b"Parent").and_then(Object::as_ref) {
                Some(parent) => at = parent,
                None => return Ok(None),
            }
        }
        Err(LayerError::Damaged("a page's resources are more than 64 levels up the page tree".into()))
    }

    fn register(&mut self, stream: ObjRef, names: &Names) -> Result<(), LayerError> {
        match self.plan.streams.get(&stream) {
            Some(known) if known != names => Err(LayerError::ContentNotRewritable(
                stream.num,
                stream.generation,
                "it is drawn with the layers bound to different names in different places",
            )),
            Some(_) => Ok(()),
            None => {
                self.plan.streams.insert(stream, names.clone());
                Ok(())
            }
        }
    }

    /// The layer names in the resources `owner` holds, and what they hold in turn.
    fn resources(&mut self, owner: ObjRef, resources: &Dict, depth: usize) -> Result<Names, LayerError> {
        if let Some(known) = self.plan.owners.get(&owner) {
            return Ok(known.clone());
        }
        self.scopes = self.scopes.saturating_add(1);
        if self.scopes > MAX_SCOPES {
            return Err(LayerError::Damaged("the pages have more resource dictionaries than are read".into()));
        }
        let mut names = Names::default();
        let props = resources.get(b"Properties").and_then(|p| self.dict_of(p));
        for (name, value) in props.iter().flat_map(Dict::iter) {
            let found = hit(self.doc, self.layers, Some(value))?;
            self.keep_rule(found);
            if found != Hit::No {
                names.props.insert(name.clone());
            }
        }
        let xobjects = resources.get(b"XObject").and_then(|x| self.dict_of(x));
        for (name, value) in xobjects.iter().flat_map(Dict::iter) {
            if let Some(r) = value.as_ref()
                && self.oc_hit(r)?
            {
                names.xobjects.insert(name.clone());
            }
        }
        self.plan.owners.insert(owner, names.clone());
        if depth >= MAX_DEPTH {
            return Err(LayerError::Damaged("forms are nested too deeply to scan".into()));
        }
        self.children(resources, &names, depth)?;
        Ok(names)
    }

    /// Whether the object at `r` has an `/OC` entry that names a layer; notes it when it does.
    fn oc_hit(&mut self, r: ObjRef) -> Result<bool, LayerError> {
        let object = self.doc.get(r);
        let Some(dict) = object.as_dict() else { return Ok(false) };
        let found = hit(self.doc, self.layers, dict.get(b"OC"))?;
        self.keep_rule(found);
        if found != Hit::No {
            self.plan.oc_objects.insert(r);
        }
        Ok(found != Hit::No)
    }

    fn keep_rule(&mut self, found: Hit) {
        if let Hit::Rule(rule) = found {
            self.plan.rules.insert(rule);
        }
    }

    fn children(&mut self, resources: &Dict, names: &Names, depth: usize) -> Result<(), LayerError> {
        for key in [&b"XObject"[..], b"Pattern"] {
            let Some(group) = resources.get(key).and_then(|g| self.dict_of(g)) else { continue };
            too_many(group.iter().count())?;
            for (_, value) in group.iter() {
                if let Some(form) = value.as_ref() {
                    self.form(form, names, depth.saturating_add(1))?;
                }
            }
        }
        self.soft_masks(resources, names, depth)?;
        self.type3_fonts(resources, names, depth)
    }

    /// The forms soft masks in `/ExtGState` paint with (`/SMask /G`).
    fn soft_masks(&mut self, resources: &Dict, names: &Names, depth: usize) -> Result<(), LayerError> {
        let Some(group) = resources.get(b"ExtGState").and_then(|g| self.dict_of(g)) else { return Ok(()) };
        too_many(group.iter().count())?;
        for (_, state) in group.iter() {
            let mask = self.dict_of(state).and_then(|s| s.get(b"SMask").and_then(|m| self.dict_of(m)));
            if let Some(form) = mask.and_then(|m| m.get(b"G").and_then(Object::as_ref)) {
                self.form(form, names, depth.saturating_add(1))?;
            }
        }
        Ok(())
    }

    /// The glyph procedures of Type 3 fonts in `/Font`, drawn with the font's own resources or,
    /// when it has none, the ones the font is used with.
    fn type3_fonts(&mut self, resources: &Dict, names: &Names, depth: usize) -> Result<(), LayerError> {
        let Some(group) = resources.get(b"Font").and_then(|g| self.dict_of(g)) else { return Ok(()) };
        too_many(group.iter().count())?;
        for (_, value) in group.iter() {
            let Some(font) = self.dict_of(value) else { continue };
            if font.name(b"Subtype") != Some(b"Type3") {
                continue;
            }
            let procs = font.get(b"CharProcs").and_then(|p| self.dict_of(p));
            if procs.iter().flat_map(Dict::iter).next().is_none() {
                continue;
            }
            let scope = match (value.as_ref(), font.get(b"Resources").and_then(|r| self.dict_of(r))) {
                (Some(owner), Some(res)) => self.resources(owner, &res, depth.saturating_add(1))?,
                (None, Some(_)) => {
                    return Err(LayerError::Damaged("a Type 3 font written directly, with its own resources, can't be scanned".into()));
                }
                (_, None) => names.clone(),
            };
            too_many(procs.iter().flat_map(Dict::iter).count())?;
            for (_, proc) in procs.iter().flat_map(Dict::iter) {
                if let Some(stream) = proc.as_ref() {
                    self.register(stream, &scope)?;
                }
            }
        }
        Ok(())
    }

    /// A form XObject or tiling pattern: its own resources, or the ones it is drawn with.
    fn form(&mut self, form: ObjRef, inherited: &Names, depth: usize) -> Result<(), LayerError> {
        let object = self.doc.get(form);
        let Object::Stream(stream) = &*object else { return Ok(()) };
        let is_form = stream.dict.name(b"Subtype") == Some(b"Form") || stream.dict.int(b"PatternType") == Some(1);
        if !is_form {
            return Ok(());
        }
        let names = match stream.dict.get(b"Resources").and_then(|r| self.dict_of(r)) {
            Some(res) => self.resources(form, &res, depth)?,
            None => inherited.clone(),
        };
        self.register(form, &names)
    }

    /// The page's annotations. One written directly in `/Annots` can't be edited there, so it is
    /// refused when it sits on a layer.
    fn annotations(&mut self, page: ObjRef, dict: &Dict, names: &Names) -> Result<(), LayerError> {
        let Some(list) = dict.get(b"Annots") else { return Ok(()) };
        let items = match &*self.doc.resolve(list) {
            Object::Array(items) => {
                too_many(items.len())?;
                items.clone()
            }
            _ => return Ok(()),
        };
        for item in &items {
            match item {
                Object::Ref(annot) => {
                    let object = self.doc.get(*annot);
                    if let Some(a) = object.as_dict() {
                        self.annotation(page, Some(*annot), a, names)?;
                    }
                }
                Object::Dict(a) => self.annotation(page, None, a, names)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// One annotation: `at` is its object, or `None` when it is written directly in the page's list.
    /// An appearance without `/Resources` is drawn with the page's, `names`.
    fn annotation(&mut self, page: ObjRef, at: Option<ObjRef>, a: &Dict, names: &Names) -> Result<(), LayerError> {
        crate::actions::check(self.doc, self.layers, a.get(b"A"), &mut self.reads)?;
        crate::actions::check_all(self.doc, self.layers, a.get(b"AA"), &mut self.reads)?;
        let found = hit(self.doc, self.layers, a.get(b"OC"))?;
        self.keep_rule(found);
        let own = found != Hit::No;
        let (mut on_layer, mut off_layer) = (0usize, 0usize);
        if let Some(ap) = a.get(b"AP").and_then(|x| self.dict_of(x)) {
            for key in [&b"N"[..], b"R", b"D"] {
                for form in self.appearance_streams(ap.get(key))? {
                    if self.oc_hit(form)? {
                        on_layer = on_layer.saturating_add(1);
                    } else {
                        off_layer = off_layer.saturating_add(1);
                    }
                    self.form(form, names, 1)?;
                }
            }
        }
        // An appearance on a layer hides the annotation with it.
        if !own && on_layer == 0 {
            return Ok(());
        }
        let Some(annot) = at else {
            return Err(LayerError::Damaged("an annotation on a layer is written directly in its page's /Annots, where it can't be edited".into()));
        };
        self.plan.annots.push((page, annot));
        if own {
            self.plan.own_oc.insert(annot);
        } else if off_layer > 0 {
            self.plan.mixed.insert(annot);
        }
        Ok(())
    }

    /// The streams an appearance entry names: itself, or one for each state.
    fn appearance_streams(&self, entry: Option<&Object>) -> Result<Vec<ObjRef>, LayerError> {
        let Some(entry) = entry else { return Ok(Vec::new()) };
        Ok(match &*self.doc.resolve(entry) {
            Object::Stream(_) => entry.as_ref().into_iter().collect(),
            Object::Dict(states) => {
                too_many(states.iter().count())?;
                states.iter().filter_map(|(_, v)| v.as_ref()).collect()
            }
            _ => Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_walk_that_was_cut_off_refuses_the_scan() {
        let doc = Document::new_empty();
        assert!(matches!(scan_pages(&doc, &BTreeSet::new(), None), Err(LayerError::Damaged(_))));
        assert!(scan_pages(&doc, &BTreeSet::new(), Some(Vec::new())).is_ok());
    }
}
