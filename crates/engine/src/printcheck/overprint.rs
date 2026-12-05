//! Whether a document asks for overprint (ISO 32000-2 §8.6.7, §11.7.4).
//!
//! Overprint is asked for when content that is drawn invokes, with `gs`, a graphics state whose
//! `/OP` or `/op` is true (§8.4.5, Table 57), or paints with a shading pattern whose own graphics
//! state has one (§8.7.4.3). The content walked is each page's, the form XObjects and soft-mask
//! groups it draws, the tiling patterns it paints with, the glyph procedures of the Type 3 glyphs
//! its text shows (with the font in force, whether set by `Tf`, by `gs` or before a form was
//! drawn), and every appearance stream of the page's annotations, in any state and whatever their
//! flags (§12.5.5), so an appearance that is never shown can still be reported. A graphics state
//! that is listed in the resources but never invoked asks for nothing. The walk is bounded; where
//! it stops short the answer is "not proven", never "no".

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_content::Pieces;
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};
use pdfcraft_model::Page;

/// How far one walk goes before it stops and says the answer isn't proven.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// Operators read, plus annotations and glyph procedures looked at, across the document.
    pub(super) operators: u64,
    /// Streams entered across the document (page content excluded).
    pub(super) streams: usize,
    /// Decoded content bytes across the document.
    pub(super) bytes: usize,
    /// How deep drawings nest: a form in a form, a pattern in a glyph procedure, ...
    pub(super) depth: usize,
}

impl Limits {
    pub(super) const DOCUMENT: Limits = Limits { operators: 20_000_000, streams: 20_000, bytes: 512 << 20, depth: 28 };
}

/// `q` nesting tracked for the font in force; deeper content is not read on.
const MAX_SAVES: usize = 256;
/// Reasons kept for a walk that didn't reach everything.
const MAX_REASONS: usize = 8;

/// Whether the drawn content of a document asks for overprint.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overprint {
    /// The first page, in page order (1-based), whose drawing turns overprint on. When `unwalked`
    /// is not empty, what couldn't be read before it may turn overprint on too.
    pub page: Option<u32>,
    /// The stream on that page the request is in (a form XObject, pattern, soft-mask group,
    /// glyph procedure or appearance stream), as `n g R`. `None` for the page's own content.
    pub object: Option<String>,
    /// What the walk could not read. Empty when it read everything it was looking for.
    pub unwalked: Vec<String>,
}

impl Overprint {
    /// Something drawn turns overprint on.
    pub fn asks(&self) -> bool {
        self.page.is_some()
    }

    /// The answer is known: a request was found, or nothing was left unread.
    pub fn proven(&self) -> bool {
        self.asks() || self.unwalked.is_empty()
    }
}

/// [`overprint_use_within`] at [`Limits::DOCUMENT`].
pub(super) fn overprint_use(doc: &Document, pages: &[Page]) -> Overprint {
    overprint_use_within(doc, pages, Limits::DOCUMENT)
}

/// Walks `pages` in order and stops at the first request for overprint, or at `limits`.
pub(super) fn overprint_use_within(doc: &Document, pages: &[Page], limits: Limits) -> Overprint {
    let mut walk = Walk {
        doc,
        limits,
        budget: DecodeBudget::new(limits.bytes, limits.streams),
        page: 0,
        path: Vec::new(),
        seen: HashSet::new(),
        operators: 0,
        stopped: false,
        found: None,
        unwalked: Vec::new(),
        type3: HashMap::new(),
        page_resources: Arc::new(Dict::default()),
        page_ref: None,
        page_uses: 0,
        held: HashMap::new(),
        empty: Arc::new(Dict::default()),
    };
    for (index, page) in pages.iter().enumerate() {
        walk.page = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
        walk.page_resources = Arc::new(resolved_dict(doc, page.dict.get(b"Resources")));
        walk.page_ref = Some(page.obj);
        walk.page_content(page);
        walk.appearances(&page.dict);
        if walk.done() {
            break;
        }
    }
    let (page, object) = match walk.found {
        Some((page, object)) => (Some(page), object.map(|r| r.to_string())),
        None => (None, None),
    };
    Overprint { page, object, unwalked: walk.unwalked }
}

struct Walk<'a> {
    doc: &'a Document,
    limits: Limits,
    budget: DecodeBudget,
    /// The page being walked, 1-based.
    page: u32,
    /// Streams on the current drawing path (the cycle guard; the last is where an operator is).
    path: Vec<ObjRef>,
    /// Streams already walked, by [`visit_key`] and, when what they draw looks a name up in the
    /// page's resources, the page.
    seen: HashSet<(VisitKey, Option<u32>)>,
    operators: u64,
    /// A document-wide limit was reached: nothing more is read.
    stopped: bool,
    found: Option<(u32, Option<ObjRef>)>,
    unwalked: Vec<String>,
    /// What each indirect Type 3 font's encoding and glyph procedures are, read once.
    type3: HashMap<ObjRef, Arc<Glyphs>>,
    /// The resources of the page being walked, which a Type 3 font without its own uses (§9.6.5).
    page_resources: Arc<Dict>,
    page_ref: Option<ObjRef>,
    /// Counts the glyph walks that used the page's resources, so a stream whose walk did is
    /// remembered for its page only.
    page_uses: u64,
    /// The own `/Resources` of each stream or dictionary looked at, read once.
    held: HashMap<ObjRef, Option<Arc<Dict>>>,
    empty: Arc<Dict>,
}

impl Walk<'_> {
    fn done(&self) -> bool {
        self.stopped || self.found.is_some()
    }

    fn short(&mut self, why: String) {
        if self.unwalked.len() < MAX_REASONS && !self.unwalked.contains(&why) {
            self.unwalked.push(why);
        }
    }

    fn stop(&mut self, why: String) {
        self.stopped = true;
        self.short(why);
    }

    /// Counts one unit of work; `false` once the walk is over.
    fn tick(&mut self) -> bool {
        if self.done() {
            return false;
        }
        self.operators += 1;
        if self.operators > self.limits.operators {
            self.stop(format!("the walk stopped after {} operators, on page {}", self.limits.operators, self.page));
            return false;
        }
        true
    }

    fn note(&mut self) {
        if self.found.is_none() {
            self.found = Some((self.page, self.path.last().copied()));
        }
    }

    /// Whether a decode that failed did so because the byte allowance ran out, which ends the walk.
    fn out_of_bytes(&mut self) -> bool {
        if self.budget.refused() > 0 || self.budget.remaining() == 0 {
            self.stop(format!("the walk stopped after {} MB of decoded content, on page {}", self.limits.bytes >> 20, self.page));
            return true;
        }
        false
    }

    fn page_content(&mut self, page: &Page) {
        let Some(contents) = page.dict.get(b"Contents") else { return };
        let mut pieces = Vec::new();
        for read in self.budget.decode_contents_with_damage(self.doc, contents) {
            match read {
                Ok((data, damaged)) => {
                    if damaged {
                        self.short(format!("a content stream of page {} is damaged partway", self.page));
                    }
                    pieces.push(data);
                }
                Err(_) if self.out_of_bytes() => return,
                Err(_) => self.short(format!("a content stream of page {} can't be decoded", self.page)),
            }
        }
        let resources = Arc::clone(&self.page_resources);
        self.content(Pieces::join(&pieces).data(), &resources, Some(page.obj), Painting::with_font(None));
    }

    /// The own `/Resources` of the stream or dictionary `r`, when it has a dictionary there.
    fn own(&mut self, r: ObjRef) -> Option<Arc<Dict>> {
        if let Some(held) = self.held.get(&r) {
            return held.clone();
        }
        let object = self.doc.get(r);
        let d = match &*object {
            Object::Stream(s) => Some(&s.dict),
            Object::Dict(d) => Some(d),
            _ => None,
        };
        let own = d.and_then(|d| d.get(b"Resources")).and_then(|o| self.doc.resolve(o).as_dict().cloned()).map(Arc::new);
        self.held.insert(r, own.clone());
        own
    }

    /// What `r` is read against: its own resources, held by `r`, or lacking them `fallback`,
    /// held by `holder`.
    fn reading(&mut self, r: ObjRef, fallback: &Arc<Dict>, holder: Option<ObjRef>) -> (Arc<Dict>, Option<ObjRef>) {
        match self.own(r) {
            Some(own) => (own, Some(r)),
            None => (Arc::clone(fallback), holder),
        }
    }

    /// Every appearance stream of the page's annotations: normal, rollover and down, each a
    /// stream or a dictionary of streams by state (§12.5.5).
    fn appearances(&mut self, page: &Dict) {
        let Some(annots) = page.get(b"Annots") else { return };
        let annots = self.doc.resolve(annots);
        for annot in annots.as_array().into_iter().flatten() {
            if !self.tick() {
                return;
            }
            let annot = self.doc.resolve(annot);
            let Some(ap) = annot.as_dict().and_then(|a| a.get(b"AP")).map(|ap| self.doc.resolve(ap)) else { continue };
            let mut streams = Vec::new();
            for (_, v) in ap.as_dict().into_iter().flat_map(Dict::iter) {
                match &*self.doc.resolve(v) {
                    Object::Stream(_) => streams.extend(v.as_ref()),
                    Object::Dict(states) => streams.extend(states.iter().filter_map(|(_, s)| s.as_ref())),
                    _ => {}
                }
            }
            for r in streams {
                if !self.tick() {
                    return;
                }
                // An appearance stream draws with its own resources only, from the default state.
                let empty = Arc::clone(&self.empty);
                let (resources, holder) = self.reading(r, &empty, Some(r));
                self.drawing(r, &resources, holder, Painting::with_font(None));
            }
        }
    }

    /// Reads the operators of `data` against `resources`, which come from `holder`, starting with
    /// the font and patterns `entered` with from the content that draws it.
    fn content(&mut self, data: &[u8], resources: &Arc<Dict>, holder: Option<ObjRef>, entered: Painting) {
        let mut reader = pdfcraft_content::ops(data);
        let at = Here { resources, holder, start: entered.font.clone() };
        let mut state = entered;
        let mut saved: Vec<Painting> = Vec::new();
        for op in reader.by_ref() {
            if !self.tick() {
                return;
            }
            match op.op.as_slice() {
                b"q" if saved.len() >= MAX_SAVES => {
                    self.short(format!("graphics states on page {} nest deeper than {MAX_SAVES}", self.page));
                    return;
                }
                b"q" => saved.push(state.clone()),
                b"Q" => state = saved.pop().unwrap_or(state),
                b"Tf" => state.font = op.name(0).and_then(|n| entry(self.doc, resources, b"Font", n)),
                b"scn" => state.fill = op.last_name().map(|n| Selected::Named(n.to_vec())),
                b"SCN" => state.stroke = op.last_name().map(|n| Selected::Named(n.to_vec())),
                b"cs" | b"sc" | b"g" | b"rg" | b"k" => state.fill = None,
                b"CS" | b"SC" | b"G" | b"RG" | b"K" => state.stroke = None,
                b"f" | b"F" | b"f*" | b"BI" => self.paint(&state, true, false, &at),
                b"S" | b"s" => self.paint(&state, false, true, &at),
                b"B" | b"B*" | b"b" | b"b*" => self.paint(&state, true, true, &at),
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    // Text that shows no codes paints nothing.
                    let codes = op.back(0).map(shown_codes).unwrap_or_default();
                    if !codes.is_empty() {
                        self.paint(&state, true, true, &at);
                        if let Some(f) = &state.font {
                            self.type3(f, &codes, resources, holder);
                        }
                    }
                }
                b"Do" => {
                    if let Some(n) = op.name(0) {
                        self.xobject(n, &state, &at);
                    }
                }
                b"gs" => {
                    if let Some(set) = op.name(0).and_then(|n| self.ext_gstate(n, &state, &at)) {
                        state.font = Some(set);
                    }
                }
                _ => {}
            }
        }
        if !self.done() && reader.ambiguous_images() > 0 {
            self.short(format!("an inline image on page {} leaves the operators after it uncertain", self.page));
        }
    }

    /// The stream `r`, `entered` with a font and patterns, against `resources` from `holder`. A
    /// walk [`Walk::visit_key`] can't name is never taken as done before.
    fn drawing(&mut self, r: ObjRef, resources: &Arc<Dict>, holder: Option<ObjRef>, entered: Painting) {
        if self.done() || self.path.contains(&r) {
            return;
        }
        let key = self.visit_key(r, holder, &entered);
        if let Some(key) = key {
            if self.seen.contains(&(key, Some(self.page))) {
                self.page_uses = self.page_uses.saturating_add(1);
                return;
            }
            if self.seen.contains(&(key, None)) {
                return;
            }
        }
        // Checked before the visit is remembered, so a shallower visit later is still walked.
        if self.path.len() >= self.limits.depth {
            self.short(format!("drawing on page {} nests deeper than {} at {r}", self.page, self.limits.depth));
            return;
        }
        if let Some(key) = key {
            self.seen.insert((key, None));
        }
        if !self.budget.enter_form() {
            self.stop(format!("the walk stopped after {} streams, on page {}", self.limits.streams, self.page));
            return;
        }
        let object = self.doc.get(r);
        let Object::Stream(stream) = &*object else {
            // A null is an absent object (§7.3.10); anything else is a stream that can't be read.
            if !matches!(*object, Object::Null) {
                self.short(format!("{r} on page {} is not a stream", self.page));
            }
            return;
        };
        let data = match self.budget.decode_with_damage(self.doc, stream, usize::MAX) {
            Ok((data, damaged)) => {
                if damaged {
                    self.short(format!("{r} on page {} is damaged partway", self.page));
                }
                data
            }
            Err(_) => {
                if !self.out_of_bytes() {
                    self.short(format!("{r} on page {} can't be decoded", self.page));
                }
                return;
            }
        };
        let uses = self.page_uses;
        self.path.push(r);
        self.content(&data, resources, holder, entered);
        self.path.pop();
        if let Some(key) = key
            && self.page_uses != uses
        {
            self.seen.remove(&(key, None));
            self.seen.insert((key, Some(self.page)));
        }
    }

    /// What a walk of `r` from `holder`, `entered` as given, is remembered by. `None` when the
    /// stream, holder, a Type 3 font or an inherited pattern has no reference.
    fn visit_key(&self, r: ObjRef, holder: Option<ObjRef>, entered: &Painting) -> Option<VisitKey> {
        let (fill, stroke) = (self.pattern_key(&entered.fill)?, self.pattern_key(&entered.stroke)?);
        Some(VisitKey { stream: r, holder: holder?, font: font_key(&entered.font)?, fill, stroke })
    }

    /// The pattern a form inherits as `selected`, by what tells it apart: `Some(None)` when there
    /// is none, or the name selects nothing and so paints nothing; `None` when it can't be named.
    fn pattern_key(&self, selected: &Option<Selected>) -> Option<Option<PatternKey>> {
        let from = match selected {
            None => return Some(None),
            Some(Selected::Named(_)) => return None,
            Some(Selected::Inherited(from)) => from,
        };
        match entry(self.doc, &from.resources, b"Pattern", &from.name) {
            None => Some(None),
            Some((pattern, _)) => Some(Some((pattern?, from.holder?, font_key(&from.start)?))),
        }
    }

    /// Painting with the patterns `state` selects for fill and, when `stroke`, for stroke. An
    /// inherited pattern is read against the resources it was named in.
    fn paint(&mut self, state: &Painting, fill: bool, stroke: bool, at: &Here) {
        for (used, selected) in [(fill, &state.fill), (stroke, &state.stroke)] {
            match selected {
                Some(Selected::Named(name)) if used => self.pattern(name, at, None),
                Some(Selected::Inherited(from)) if used => {
                    let there = Here { resources: &from.resources, holder: from.holder, start: from.start.clone() };
                    self.pattern(&from.name, &there, Some(&at.start));
                }
                _ => {}
            }
        }
    }

    /// A `Do`: a form starts with the font and the patterns in force; anything else, such as an
    /// image mask, paints with them here.
    fn xobject(&mut self, name: &[u8], state: &Painting, at: &Here) {
        let Some((r, x)) = entry(self.doc, at.resources, b"XObject", name) else { return };
        let form = x.as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Form"));
        let (Some(r), true) = (r, form) else {
            self.paint(state, true, true, at);
            return;
        };
        let entered = Painting { font: state.font.clone(), fill: hand_on(&state.fill, at), stroke: hand_on(&state.stroke, at) };
        let (resources, holder) = self.reading(r, at.resources, at.holder);
        self.drawing(r, &resources, holder, entered);
    }

    /// The pattern `name` in `at`. A tiling cell starts with the graphics state, font included, in
    /// force at the start of the stream whose resources hold it (§8.7.3.1). A cell a form
    /// inherited is also read with the font `also` that the form started with. That second
    /// reading is a deliberate, conservative over-approximation: the check may report a request
    /// a cell would not make, but does not miss one.
    fn pattern(&mut self, name: &[u8], at: &Here, also: Option<&Option<Font>>) {
        let Some((r, p)) = entry(self.doc, at.resources, b"Pattern", name) else { return };
        match &*p {
            Object::Stream(_) => {
                if let Some(r) = r {
                    let (resources, holder) = self.reading(r, at.resources, at.holder);
                    for font in std::iter::once(&at.start).chain(also) {
                        self.drawing(r, &resources, holder, Painting::with_font(font.clone()));
                    }
                }
            }
            // A shading pattern's own graphics state (§8.7.4.1).
            Object::Dict(shading) => {
                let gs = resolved_dict(self.doc, shading.get(b"ExtGState"));
                if asks_overprint(self.doc, &gs) {
                    self.note();
                }
            }
            _ => {}
        }
    }

    /// A `gs`: its overprint flags, the group its soft mask draws, and the font it selects with
    /// `/Font`, which is returned (§8.4.5, Table 57). A `/Font` that can't be read leaves the
    /// walk unproven. The mask's group is given the font and the patterns in force.
    fn ext_gstate(&mut self, name: &[u8], state: &Painting, at: &Here) -> Option<Font> {
        let (doc, resources, holder, font) = (self.doc, at.resources, at.holder, &state.font);
        let (_, gs) = entry(doc, resources, b"ExtGState", name)?;
        let gs = gs.as_dict()?;
        if asks_overprint(doc, gs) {
            self.note();
            return None;
        }
        let mask = resolved_dict(doc, gs.get(b"SMask"));
        if let Some(group) = mask.get(b"G").and_then(Object::as_ref) {
            self.paint(state, true, true, at);
            let (resources, holder) = self.reading(group, resources, holder);
            self.drawing(group, &resources, holder, Painting::with_font(font.clone()));
        }
        let set = gs.get(b"Font").map(|f| doc.resolve(f))?;
        let selected = set.as_array().and_then(|a| a.first()).map(|f| (f.as_ref(), doc.resolve(f)));
        if selected.as_ref().is_none_or(|(_, f)| f.as_dict().is_none()) {
            self.short(format!("a graphics state on page {} sets a font that can't be read", self.page));
        }
        selected
    }

    /// The glyph procedures of `font`, when it is a Type 3 font, that the shown `codes` select
    /// through its `/Encoding`. They draw against the font's resources or, lacking them, the
    /// page's (§9.6.5) and, as a conservative over-approximation, those the text is shown with. A
    /// code the encoding gives no name, with no `/BaseEncoding`, or a name with no procedure,
    /// draws nothing.
    fn type3(&mut self, font: &Font, codes: &[u8], resources: &Arc<Dict>, holder: Option<ObjRef>) {
        let (r, f) = font;
        let Some(dict) = f.as_dict() else { return };
        if dict.name(b"Subtype") != Some(b"Type3") {
            return;
        }
        let glyphs = match r.and_then(|r| self.type3.get(&r)) {
            Some(g) => Arc::clone(g),
            None => {
                // Each entry read is charged as it is read; a reading cut short is not kept.
                let doc = self.doc;
                let Some(g) = Glyphs::read(doc, dict, &mut || self.tick()).map(Arc::new) else { return };
                if let Some(r) = r {
                    self.type3.insert(*r, Arc::clone(&g));
                }
                g
            }
        };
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
        let in_force = Some(font.clone());
        let mut readings = vec![match own {
            Some(own) => (Arc::clone(own), *r),
            None => (Arc::clone(&self.page_resources), self.page_ref),
        }];
        if own.is_none() && holder != self.page_ref {
            readings.push((Arc::clone(resources), holder));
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
            match procs.and_then(|p| p.get(name)) {
                Some(Object::Ref(g)) => {
                    if own.is_none() {
                        self.page_uses = self.page_uses.saturating_add(1);
                    }
                    for (res, from) in &readings {
                        self.drawing(*g, res, *from, Painting::with_font(in_force.clone()));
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
}

/// A Type 3 font's glyph names by code, or why they can't be told, and what draws them.
struct Glyphs {
    names: Result<BTreeMap<u8, Vec<u8>>, &'static str>,
    based: bool,
    procs: Arc<Object>,
    own: Option<Arc<Dict>>,
}

impl Glyphs {
    /// `None` when `tick`, called once and then per `/Differences` entry, says to stop.
    fn read(doc: &Document, font: &Dict, tick: &mut impl FnMut() -> bool) -> Option<Glyphs> {
        if !tick() {
            return None;
        }
        let encoding = font.get(b"Encoding").map(|e| doc.resolve(e));
        let (names, based) = match encoding.as_deref() {
            Some(Object::Dict(e)) => {
                let list = e.get(b"Differences").map(|d| doc.resolve(d));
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

/// A font resource: the reference it was named by, when indirect, and the font dictionary.
type Font = (Option<ObjRef>, Arc<Object>);

/// What `q` saves and `Q` restores that the walk follows: the font, and the fill and stroke
/// patterns `scn` and `SCN` select, which are read when something paints with them.
#[derive(Clone)]
struct Painting {
    font: Option<Font>,
    fill: Option<Selected>,
    stroke: Option<Selected>,
}

impl Painting {
    fn with_font(font: Option<Font>) -> Painting {
        Painting { font, fill: None, stroke: None }
    }
}

/// A pattern selected for painting: by name in the stream's resources, or inherited by a form
/// from the stream that drew it.
#[derive(Clone)]
enum Selected {
    Named(Vec<u8>),
    Inherited(Arc<Inherited>),
}

/// A pattern a form inherited: its name, the resources it is named in, the object holding them,
/// and the font the stream they belong to started with.
struct Inherited {
    name: Vec<u8>,
    resources: Arc<Dict>,
    holder: Option<ObjRef>,
    start: Option<Font>,
}

/// `selected` as a form drawn from `at` inherits it.
fn hand_on(selected: &Option<Selected>, at: &Here) -> Option<Selected> {
    match selected.as_ref()? {
        Selected::Named(name) => {
            let resources = Arc::clone(at.resources);
            let from = Inherited { name: name.clone(), resources, holder: at.holder, start: at.start.clone() };
            Some(Selected::Inherited(Arc::new(from)))
        }
        inherited => Some(inherited.clone()),
    }
}

/// The stream being read: its resources, the object they come from, and its starting font.
struct Here<'r> {
    resources: &'r Arc<Dict>,
    holder: Option<ObjRef>,
    start: Option<Font>,
}

/// What a walk of a stream is remembered by: the stream, the object its resources come from,
/// the Type 3 font in force (other fonts draw no content) and the fill and stroke patterns it
/// inherits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct VisitKey {
    stream: ObjRef,
    holder: ObjRef,
    font: Option<ObjRef>,
    fill: Option<PatternKey>,
    stroke: Option<PatternKey>,
}

/// An inherited pattern: the pattern, the object whose resources name it, and the Type 3 font
/// the stream holding those resources started with.
type PatternKey = (ObjRef, ObjRef, Option<ObjRef>);

/// The reference of `font` when it is a Type 3 font, `Some(None)` for any other font or none, and
/// `None` for a Type 3 font with no reference.
fn font_key(font: &Option<Font>) -> Option<Option<ObjRef>> {
    match font {
        Some((named, f)) if f.as_dict().and_then(|d| d.name(b"Subtype")) == Some(b"Type3") => Some(Some((*named)?)),
        _ => Some(None),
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
        match &*doc.resolve(item) {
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
fn shown_codes(shown: &Object) -> Vec<u8> {
    match shown {
        Object::String(s) => s.bytes.clone(),
        Object::Array(items) => items.iter().filter_map(Object::as_string).flat_map(|s| s.bytes.iter().copied()).collect(),
        _ => Vec::new(),
    }
}

/// `/OP` or `/op` true. `/OP` alone sets both, so either asks for overprint on some painting
/// (§8.6.7, Table 57).
fn asks_overprint(doc: &Document, gs: &Dict) -> bool {
    [b"OP".as_slice(), b"op"].iter().any(|k| gs.get(k).is_some_and(|v| matches!(*doc.resolve(v), Object::Bool(true))))
}

/// The resource `name` in the `category` subdictionary of `resources`.
fn entry(doc: &Document, resources: &Dict, category: &[u8], name: &[u8]) -> Option<(Option<ObjRef>, Arc<Object>)> {
    let held = doc.resolve(resources.get(category)?);
    let o = held.as_dict()?.get(name)?;
    Some((o.as_ref(), doc.resolve(o)))
}

/// The dictionary `o` is or names; empty when it is neither.
fn resolved_dict(doc: &Document, o: Option<&Object>) -> Dict {
    o.and_then(|o| doc.resolve(o).as_dict().cloned()).unwrap_or_default()
}

#[cfg(test)]
#[path = "overprint_tests.rs"]
mod tests;
