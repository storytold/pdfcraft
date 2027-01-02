//! The glyph procedures a Type 3 font's text runs (ISO 32000-2 §9.6.5).

use std::collections::BTreeMap;
use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object};

use super::{Font, Held, Here, Painting, Walk, hand_on};

impl<'a> Walk<'a> {
    /// The glyph procedures of `font`, when it is a Type 3 font, that the shown `codes` select
    /// through its `/Encoding`. They draw against the font's resources or, lacking them, the
    /// page's (§9.6.5) and, as a conservative over-approximation, those the text is shown with
    /// from `at`. They start with the patterns `state` has in force, which they paint with where
    /// they paint in the colour they inherit. A code the encoding gives no name, with no
    /// `/BaseEncoding`, or a name with no procedure in a `/CharProcs` dictionary, draws nothing.
    pub(super) fn type3(&mut self, font: &Font<'a>, codes: &[u8], state: &Painting<'a>, at: &Here<'_, 'a>) {
        let (r, f) = font;
        if !is_type3(f.get()) {
            return;
        }
        let Some(glyphs) = self.glyphs(*r, f) else { return };
        let what = r.map(|r| r.to_string()).unwrap_or_else(|| "a Type 3 font".to_string());
        let names = match &glyphs.names {
            Ok(names) => names,
            Err(why) => {
                self.short(format!("{what} on page {} {why}, so the glyphs it shows aren't known", self.page));
                return;
            }
        };
        let procs = glyphs.procs.as_ref().and_then(|p| p.get().as_dict());
        let own = glyphs.own.as_ref();
        let entered = Painting {
            fill: hand_on(&state.fill, at),
            stroke: hand_on(&state.stroke, at),
            render: state.render,
            glyph: true,
            ..Painting::with_font(Some(font.clone()))
        };
        let mut readings = vec![match own {
            Some(own) => (own.clone(), *r),
            None => (self.page_resources.clone(), self.page_ref),
        }];
        if own.is_none() && at.holder != self.page_ref {
            readings.push((at.resources.clone(), at.holder));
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
                        // A glyph's own resources come first (ISO 32000-2 §7.8.3).
                        let (res, from) = self.reading(*g, res, *from);
                        self.drawing(*g, &res, from, entered.clone());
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

    /// What `font`, which `r` names, gives its glyphs, read once for an indirect font. Each entry
    /// read is charged as it is read; a reading cut short is not kept.
    fn glyphs(&mut self, r: Option<ObjRef>, font: &Held<'a>) -> Option<Arc<Glyphs<'a>>> {
        if let Some(g) = r.and_then(|r| self.type3.get(&r)) {
            return Some(Arc::clone(g));
        }
        let doc = self.doc;
        let g = Arc::new(Glyphs::read(doc, font, &mut || self.tick())?);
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
pub(super) struct Glyphs<'a> {
    names: Result<BTreeMap<u8, Vec<u8>>, &'static str>,
    based: bool,
    procs: Option<Held<'a>>,
    own: Option<Held<'a>>,
}

impl<'a> Glyphs<'a> {
    /// `None` when `tick`, called once and then per `/Differences` entry, says to stop. Nothing
    /// of `font` is copied.
    pub(super) fn read(doc: &Document, font: &Held<'a>, tick: &mut impl FnMut() -> bool) -> Option<Glyphs<'a>> {
        if !tick() {
            return None;
        }
        let encoding = font.key(doc, b"Encoding");
        let (names, based) = match encoding.as_ref().map(Held::get) {
            Some(Object::Dict(e)) => {
                let list = encoding.as_ref().and_then(|e| e.key(doc, b"Differences"));
                let names = differences(doc, list.as_ref().map(Held::get), tick)?.ok_or("has a /Differences array that can't be read");
                (names, e.get(b"BaseEncoding").is_some())
            }
            Some(Object::Name(_)) => (Err("names its encoding instead of giving its glyph names"), false),
            _ => (Err("has no encoding dictionary"), false),
        };
        let procs = font.key(doc, b"CharProcs");
        let own = font.key(doc, b"Resources").filter(|r| r.get().as_dict().is_some());
        Some(Glyphs { names, based, procs, own })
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
        match Held::of(doc, item).get() {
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
