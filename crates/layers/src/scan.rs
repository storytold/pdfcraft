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
    /// The visibility rules found on the way that name a layer.
    pub(crate) rules: BTreeSet<ObjRef>,
}

/// Whether a value in the pages names one of the layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    No,
    Layer,
    Rule(ObjRef),
}

/// Whether `value` (a reference to a layer or a visibility rule) names one of `layers`.
pub(crate) fn hit(doc: &Document, layers: &BTreeSet<ObjRef>, value: Option<&Object>) -> Hit {
    let Some(Object::Ref(r)) = value else { return Hit::No };
    if layers.contains(r) {
        return Hit::Layer;
    }
    let object = doc.get(*r);
    let Some(rule) = object.as_dict() else { return Hit::No };
    if rule.name(b"Type") != Some(b"OCMD") {
        return Hit::No;
    }
    let mut budget = MAX_ENTRIES;
    let mut names = |key: &[u8]| rule.get(key).is_some_and(|v| mentions(doc, layers, v, 0, &mut budget));
    if names(b"OCGs") || names(b"VE") { Hit::Rule(*r) } else { Hit::No }
}

/// Whether `value`, a reference or an array of them nested as deep as an expression, names one
/// of `layers`.
fn mentions(doc: &Document, layers: &BTreeSet<ObjRef>, value: &Object, depth: usize, budget: &mut usize) -> bool {
    match value {
        Object::Ref(r) if layers.contains(r) => true,
        Object::Ref(_) => match &*doc.resolve(value) {
            nested @ Object::Array(_) if depth < MAX_DEPTH => mentions(doc, layers, nested, depth.saturating_add(1), budget),
            _ => false,
        },
        Object::Array(items) if depth < MAX_DEPTH => items.iter().any(|item| {
            let Some(rest) = budget.checked_sub(1) else { return false };
            *budget = rest;
            mentions(doc, layers, item, depth.saturating_add(1), budget)
        }),
        _ => false,
    }
}

/// Everything in the document's pages that names one of `layers`.
pub(crate) fn scan(doc: &Document, layers: &BTreeSet<ObjRef>) -> Result<Plan, LayerError> {
    let mut walk = Walk { doc, layers, plan: Plan::default(), scopes: 0 };
    for page in pdfcraft_model::pages(doc) {
        walk.page(page.obj, &page.dict)?;
    }
    Ok(walk.plan)
}

struct Walk<'a> {
    doc: &'a Document,
    layers: &'a BTreeSet<ObjRef>,
    plan: Plan,
    scopes: usize,
}

impl Walk<'_> {
    fn page(&mut self, page: ObjRef, dict: &Dict) -> Result<(), LayerError> {
        let resources = dict.get(b"Resources").and_then(|r| self.dict_of(r));
        let names = match (self.resources_owner(page), resources) {
            (Some(owner), Some(res)) => self.resources(owner, &res, 0)?,
            _ => Names::default(),
        };
        for stream in self.refs_of(dict.get(b"Contents")) {
            self.register(stream, &names)?;
        }
        self.annotations(page, dict)
    }

    fn dict_of(&self, value: &Object) -> Option<Dict> {
        self.doc.resolve(value).as_dict().cloned()
    }

    fn refs_of(&self, value: Option<&Object>) -> Vec<ObjRef> {
        let Some(value) = value else { return Vec::new() };
        match &*self.doc.resolve(value) {
            Object::Array(items) => items.iter().take(MAX_ENTRIES).filter_map(Object::as_ref).collect(),
            Object::Stream(_) => value.as_ref().into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// The object up the page tree that holds the page's `/Resources` entry.
    fn resources_owner(&self, page: ObjRef) -> Option<ObjRef> {
        let mut at = page;
        for _ in 0..MAX_PARENTS {
            let object = self.doc.get(at);
            let dict = object.as_dict()?;
            if dict.contains(b"Resources") {
                return Some(at);
            }
            at = dict.get(b"Parent")?.as_ref()?;
        }
        None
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
            let found = hit(self.doc, self.layers, Some(value));
            self.keep_rule(found);
            if found != Hit::No {
                names.props.insert(name.clone());
            }
        }
        let xobjects = resources.get(b"XObject").and_then(|x| self.dict_of(x));
        for (name, value) in xobjects.iter().flat_map(Dict::iter) {
            if value.as_ref().is_some_and(|r| self.oc_hit(r)) {
                names.xobjects.insert(name.clone());
            }
        }
        self.plan.owners.insert(owner, names.clone());
        if depth < MAX_DEPTH {
            self.children(resources, &names, depth)?;
        }
        Ok(names)
    }

    /// Whether the object at `r` has an `/OC` entry that names a layer; notes it when it does.
    fn oc_hit(&mut self, r: ObjRef) -> bool {
        let object = self.doc.get(r);
        let Some(dict) = object.as_dict() else { return false };
        let found = hit(self.doc, self.layers, dict.get(b"OC"));
        self.keep_rule(found);
        if found != Hit::No {
            self.plan.oc_objects.insert(r);
        }
        found != Hit::No
    }

    fn keep_rule(&mut self, found: Hit) {
        if let Hit::Rule(rule) = found {
            self.plan.rules.insert(rule);
        }
    }

    fn children(&mut self, resources: &Dict, names: &Names, depth: usize) -> Result<(), LayerError> {
        for key in [&b"XObject"[..], b"Pattern"] {
            let Some(group) = resources.get(key).and_then(|g| self.dict_of(g)) else { continue };
            for (_, value) in group.iter().take(MAX_ENTRIES) {
                if let Some(form) = value.as_ref() {
                    self.form(form, names, depth.saturating_add(1))?;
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

    fn annotations(&mut self, page: ObjRef, dict: &Dict) -> Result<(), LayerError> {
        for annot in self.refs_of(dict.get(b"Annots")) {
            let object = self.doc.get(annot);
            let Some(a) = object.as_dict() else { continue };
            let found = hit(self.doc, self.layers, a.get(b"OC"));
            self.keep_rule(found);
            if found != Hit::No {
                self.plan.annots.push((page, annot));
            }
            let Some(ap) = a.get(b"AP").and_then(|x| self.dict_of(x)) else { continue };
            for key in [&b"N"[..], b"R", b"D"] {
                for form in self.appearance_streams(ap.get(key)) {
                    self.form(form, &Names::default(), 1)?;
                }
            }
        }
        Ok(())
    }

    /// The streams an appearance entry names: itself, or one for each state.
    fn appearance_streams(&self, entry: Option<&Object>) -> Vec<ObjRef> {
        let Some(entry) = entry else { return Vec::new() };
        match &*self.doc.resolve(entry) {
            Object::Stream(_) => entry.as_ref().into_iter().collect(),
            Object::Dict(states) => states.iter().take(MAX_ENTRIES).filter_map(|(_, v)| v.as_ref()).collect(),
            _ => Vec::new(),
        }
    }
}
