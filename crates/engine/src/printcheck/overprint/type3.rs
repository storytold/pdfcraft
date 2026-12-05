//! The glyph procedures a Type 3 font's text runs (ISO 32000-2 §9.6.5).

use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::{Font, Here, Painting, Walk};

impl Walk<'_> {
    /// The glyph procedures of `font`, when it is a Type 3 font, that the shown `codes` select
    /// through its `/Encoding`. They draw against the font's resources or, lacking them, the
    /// page's (§9.6.5) and, as a conservative over-approximation, those the text is shown with
    /// from `at`. A code the encoding gives no name, with no `/BaseEncoding`, or a name with no
    /// procedure in a `/CharProcs` dictionary, draws nothing.
    pub(super) fn type3(&mut self, font: &Font, codes: &[u8], at: &Here, render: Option<u8>) {
        let (r, f) = font;
        let Some(dict) = f.as_dict().filter(|_| is_type3(f)) else { return };
        let Some(glyphs) = self.glyphs(*r, dict) else { return };
        let what = r.map(|r| r.to_string()).unwrap_or_else(|| "a Type 3 font".to_string());
        let names = match &glyphs.names {
            Ok(names) => names,
            Err(why) => {
                self.short(format!("{what} on page {} {why}, so the glyphs it shows aren't known", self.page));
                return;
            }
        };
        let procs = glyphs.procs.as_dict();
        let own = glyphs.own.as_ref();
        let entered = Painting { render, ..Painting::with_font(Some(font.clone())) };
        let mut readings = vec![match own {
            Some(own) => (Arc::clone(own), *r),
            None => (Arc::clone(&self.page_resources), self.page_ref),
        }];
        if own.is_none() && at.holder != self.page_ref {
            readings.push((Arc::clone(at.resources), at.holder));
        }
        let mut unmapped = false;
        for &code in codes {
            if !self.tick() {
                return;
            }
            let Some(name) = names.get(&code) else {
                unmapped = true;
                continue;
            };
            let Some(procs) = procs else {
                self.short(format!("{what} on page {} has no /CharProcs dictionary that can be read", self.page));
                continue;
            };
            match procs.get(name) {
                Some(Object::Ref(g)) => {
                    if own.is_none() {
                        self.page_uses = self.page_uses.saturating_add(1);
                    }
                    for (res, from) in &readings {
                        self.drawing(*g, res, *from, entered.clone());
                    }
                }
                None | Some(Object::Null) => {}
                Some(_) => self.short(format!("{what} on page {} has a glyph procedure that is not a stream", self.page)),
            }
        }
        if unmapped && glyphs.based {
            self.short(format!("{what} on page {} names glyphs through a base encoding, which isn't read", self.page));
        }
    }

    /// What `dict`, the font `r` names, gives its glyphs, read once for an indirect font. Each
    /// entry read is charged as it is read; a reading cut short is not kept.
    fn glyphs(&mut self, r: Option<ObjRef>, dict: &Dict) -> Option<Arc<Glyphs>> {
        if let Some(g) = r.and_then(|r| self.type3.get(&r)) {
            return Some(Arc::clone(g));
        }
        let doc = self.doc;
        let g = Arc::new(Glyphs::read(doc, dict, &mut || self.tick())?);
        if let Some(r) = r {
            self.type3.insert(r, Arc::clone(&g));
        }
        Some(g)
    }
}

/// Whether `font` is a Type 3 font dictionary.
pub(super) fn is_type3(font: &Object) -> bool {
    font.as_dict().and_then(|d| d.name(b"Subtype")) == Some(b"Type3")
}

/// A Type 3 font's glyph names by code, or why they can't be told, and what draws them.
pub(super) struct Glyphs {
    names: Result<BTreeMap<u8, Vec<u8>>, &'static str>,
    based: bool,
    procs: Arc<Object>,
    own: Option<Arc<Dict>>,
}

impl Glyphs {
    /// `None` when `tick`, called once and then per `/Differences` entry, says to stop.
    pub(super) fn read(doc: &Document, font: &Dict, tick: &mut impl FnMut() -> bool) -> Option<Glyphs> {
        if !tick() {
            return None;
        }
        let encoding = font.get(b"Encoding").map(|e| Held::of(doc, e));
        let (names, based) = match encoding.as_deref() {
            Some(Object::Dict(e)) => {
                let list = e.get(b"Differences").map(|d| Held::of(doc, d));
                let names = differences(doc, list.as_deref(), tick)?.ok_or("has a /Differences array that can't be read");
                (names, e.get(b"BaseEncoding").is_some())
            }
            Some(Object::Name(_)) => (Err("names its encoding instead of giving its glyph names"), false),
            _ => (Err("has no encoding dictionary"), false),
        };
        let procs = font.get(b"CharProcs").map_or_else(|| Arc::new(Object::Null), |p| doc.resolve(p));
        let own = font.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).map(Arc::new);
        Some(Glyphs { names, based, procs, own })
    }
}

/// An object as it is held: borrowed where it is direct, so a long direct array isn't copied,
/// or what a reference resolves to.
enum Held<'a> {
    Direct(&'a Object),
    Resolved(Arc<Object>),
}

impl<'a> Held<'a> {
    fn of(doc: &Document, o: &'a Object) -> Held<'a> {
        match o {
            Object::Ref(_) => Held::Resolved(doc.resolve(o)),
            direct => Held::Direct(direct),
        }
    }
}

impl Deref for Held<'_> {
    type Target = Object;

    fn deref(&self) -> &Object {
        match self {
            Held::Direct(o) => o,
            Held::Resolved(o) => o,
        }
    }
}

/// The glyph names a `/Differences` array gives to single-byte codes (§9.6.5.1), calling `tick`
/// before each element. `None` when `tick` says to stop; `Some(None)` when it isn't an array, or
/// an element isn't an integer code in range or a name with a code before it, so some names
/// can't be placed.
fn differences(doc: &Document, list: Option<&Object>, tick: &mut impl FnMut() -> bool) -> Option<Option<BTreeMap<u8, Vec<u8>>>> {
    let mut names = BTreeMap::new();
    let Some(list) = list else { return Some(Some(names)) };
    let Some(items) = list.as_array() else { return Some(None) };
    let mut code: Option<u8> = None;
    for item in items {
        if !tick() {
            return None;
        }
        match &*Held::of(doc, item) {
            Object::Int(n) => match u8::try_from(*n) {
                Ok(n) => code = Some(n),
                Err(_) => return Some(None),
            },
            Object::Name(name) => {
                let Some(c) = code else { return Some(None) };
                names.insert(c, name.clone());
                code = c.checked_add(1);
            }
            _ => return Some(None),
        }
    }
    Some(Some(names))
}

/// The codes a text-showing operator's last operand shows: a string's bytes, or those of every
/// string in a `TJ` array. Type 3 fonts use one byte per code.
pub(super) fn shown_codes(shown: &Object) -> Vec<u8> {
    match shown {
        Object::String(s) => s.bytes.clone(),
        Object::Array(items) => items.iter().filter_map(Object::as_string).flat_map(|s| s.bytes.iter().copied()).collect(),
        _ => Vec::new(),
    }
}
