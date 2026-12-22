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
//! it stops short the answer is "not proven", never "no". A request found where the walk can't be
//! sure the content is drawn as read is kept as a reason the answer isn't proven, not as a request.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_content::{Op, Pieces};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};
use pdfcraft_model::Page;

mod held;
mod type3;

use held::Held;
use type3::Glyphs;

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
    let empty = Held::shared(Arc::new(Object::Dict(Dict::default())));
    let mut walk = Walk {
        doc,
        limits,
        budget: DecodeBudget::new(limits.bytes, limits.streams),
        page: 0,
        path: Vec::new(),
        seen: HashSet::new(),
        starts: HashMap::new(),
        cutoffs: 0,
        doubt: None,
        operators: 0,
        stopped: false,
        found: None,
        unwalked: Vec::new(),
        type3: HashMap::new(),
        page_resources: empty.clone(),
        page_ref: None,
        page_uses: 0,
        held: HashMap::new(),
        empty,
    };
    for (index, page) in pages.iter().enumerate() {
        walk.page = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
        let resources = page.dict.get(b"Resources").map(|o| Held::of(doc, o)).filter(|r| r.get().as_dict().is_some());
        walk.page_resources = resources.unwrap_or_else(|| walk.empty.clone());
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
    /// Streams already walked, by [`VisitKey`] and, when what they draw looks a name up in the
    /// page's resources, the page.
    seen: HashSet<(VisitKey, Option<u32>)>,
    /// Each distinct way a stream starts, numbered so a [`VisitKey`] can name it.
    starts: HashMap<StartKey, u32>,
    /// Drawings cut off by the depth limit so far; a walk that met one is not taken as done.
    cutoffs: u64,
    /// While set, a request found is not proven: this is recorded as why the answer isn't.
    doubt: Option<String>,
    operators: u64,
    /// A document-wide limit was reached: nothing more is read.
    stopped: bool,
    found: Option<(u32, Option<ObjRef>)>,
    unwalked: Vec<String>,
    /// What each indirect Type 3 font's encoding and glyph procedures are, read once.
    type3: HashMap<ObjRef, Arc<Glyphs<'a>>>,
    /// The resources of the page being walked, which a Type 3 font without its own uses (§9.6.5).
    page_resources: Held<'a>,
    page_ref: Option<ObjRef>,
    /// Counts the glyph walks that used the page's resources, so a stream whose walk did is
    /// remembered for its page only.
    page_uses: u64,
    /// The own `/Resources` of each stream or dictionary looked at, read once.
    held: HashMap<ObjRef, Option<Held<'a>>>,
    empty: Held<'a>,
}

impl<'a> Walk<'a> {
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

    /// A request for overprint here: found, or under a doubt, a reason the answer isn't proven.
    fn note(&mut self) {
        if let Some(why) = self.doubt.clone() {
            self.short(why);
        } else if self.found.is_none() {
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

    fn page_content(&mut self, page: &'a Page) {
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
        let resources = self.page_resources.clone();
        let entered = Painting::with_font(None);
        let id = self.start_id(&entered);
        self.content(Pieces::join(&pieces).data(), &resources, Some(page.obj), entered, id);
    }

    /// The own `/Resources` of the stream or dictionary `r`, when it has a dictionary there.
    fn own(&mut self, r: ObjRef) -> Option<Held<'a>> {
        if let Some(held) = self.held.get(&r) {
            return held.clone();
        }
        let own = Held::shared(self.doc.get(r)).key(self.doc, b"Resources").filter(|o| o.get().as_dict().is_some());
        self.held.insert(r, own.clone());
        own
    }

    /// What `r` is read against: its own resources, held by `r`, or lacking them `fallback`,
    /// held by `holder`.
    fn reading(&mut self, r: ObjRef, fallback: &Held<'a>, holder: Option<ObjRef>) -> (Held<'a>, Option<ObjRef>) {
        match self.own(r) {
            Some(own) => (own, Some(r)),
            None => (fallback.clone(), holder),
        }
    }

    /// Every appearance stream of the page's annotations: normal, rollover and down, each a
    /// stream or a dictionary of streams by state (§12.5.5).
    fn appearances(&mut self, page: &'a Dict) {
        let doc = self.doc;
        let Some(annots) = page.get(b"Annots").map(|a| Held::of(doc, a)) else { return };
        for i in 0..annots.get().as_array().map_or(0, Vec::len) {
            if !self.tick() {
                return;
            }
            let Some(ap) = annots.at(doc, i).and_then(|a| a.key(doc, b"AP")) else { continue };
            let mut streams = Vec::new();
            for (k, v) in ap.get().as_dict().into_iter().flat_map(Dict::iter) {
                let Some(held) = ap.key(doc, k) else { continue };
                match held.get() {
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
                let empty = self.empty.clone();
                let (resources, holder) = self.reading(r, &empty, Some(r));
                self.drawing(r, &resources, holder, Painting::with_font(None));
            }
        }
    }

    /// Reads the operators of `data` against `resources`, which come from `holder`, starting with
    /// the state `entered` with from the content that draws it, numbered `id`. After an inline
    /// image whose end had to be guessed, what follows may not be what is drawn: a request found
    /// there is a doubt, and the walk is not proven.
    fn content(&mut self, data: &[u8], resources: &Held<'a>, holder: Option<ObjRef>, mut entered: Painting<'a>, id: Option<u32>) {
        let was = self.doubt.clone();
        let mut reader = pdfcraft_content::ops(data);
        // Only the glyph procedure itself may declare its colour the text's; what it draws may not.
        let glyph = std::mem::take(&mut entered.glyph);
        let mut at = Here { resources, holder, start: entered.clone(), id, glyph, first: true };
        let mut state = entered;
        let mut saved: Vec<Painting> = Vec::new();
        while let Some(op) = reader.next() {
            if !self.tick() {
                break;
            }
            if self.doubt.is_none() && reader.ambiguous_images() > 0 {
                self.doubt = Some(self.inline_doubt());
            }
            if !self.operator(&op, &mut state, &mut saved, &at) {
                break;
            }
            at.first = false;
        }
        self.doubt = was;
        if !self.done() && reader.ambiguous_images() > 0 {
            let why = self.inline_doubt();
            self.short(why);
        }
    }

    fn inline_doubt(&self) -> String {
        format!("an inline image on page {} leaves the operators after it uncertain", self.page)
    }

    /// One operator of a stream read from `at`; `false` when the rest of the stream isn't read.
    fn operator(&mut self, op: &Op, state: &mut Painting<'a>, saved: &mut Vec<Painting<'a>>, at: &Here<'_, 'a>) -> bool {
        match op.op.as_slice() {
            b"q" if saved.len() >= MAX_SAVES => {
                self.short(format!("graphics states on page {} nest deeper than {MAX_SAVES}", self.page));
                return false;
            }
            b"q" => saved.push(state.clone()),
            b"Q" => *state = saved.pop().unwrap_or_else(|| state.clone()),
            b"Tf" => state.font = op.name_back(1).and_then(|n| entry(self.doc, at.resources, b"Font", n)),
            b"Tr" => state.render = render_mode(op),
            // A glyph procedure begun with `d1` paints in the text's colour, whatever colour it
            // sets (§9.6.5, Table 113). A `d1` must come first; one later may or may not be
            // honoured, so what the procedure paints after it is a doubt.
            b"d1" if at.glyph && at.first => state.shape_only = true,
            b"d1" if at.glyph => {
                let why = format!("a glyph procedure on page {} has d1 after its first operator", self.page);
                self.short(why.clone());
                self.doubt.get_or_insert(why);
            }
            b"cs" | b"sc" | b"scn" | b"g" | b"rg" | b"k" | b"CS" | b"SC" | b"SCN" | b"G" | b"RG" | b"K" if state.shape_only => {}
            b"scn" => state.fill = op.last_name().map(|n| Selected::Named(n.to_vec())),
            b"SCN" => state.stroke = op.last_name().map(|n| Selected::Named(n.to_vec())),
            b"cs" | b"sc" | b"g" | b"rg" | b"k" => state.fill = None,
            b"CS" | b"SC" | b"G" | b"RG" | b"K" => state.stroke = None,
            b"f" | b"F" | b"f*" => self.paint(state, true, false, at),
            // Only a stencil mask paints with the fill colour; a sampled image has its own (§8.9.6.2).
            b"BI" if op.inline.as_ref().is_none_or(|(d, _)| flag(self.doc, d, &[b"IM", b"ImageMask"])) => {
                self.paint(state, true, false, at);
            }
            b"S" | b"s" => self.paint(state, false, true, at),
            b"B" | b"B*" | b"b" | b"b*" => self.paint(state, true, true, at),
            b"Tj" | b"TJ" | b"'" | b"\"" => self.text(op, state, at),
            b"Do" => {
                if let Some(n) = op.last_name() {
                    self.xobject(n, state, at);
                }
            }
            b"gs" => {
                if let Some(set) = op.last_name().and_then(|n| self.ext_gstate(n, state, at)) {
                    state.font = Some(set);
                }
            }
            _ => {}
        }
        true
    }

    /// Text shown in the font and rendering mode in force (§9.3.6, Table 106): it paints with the
    /// fill pattern, the stroke pattern, both or neither as the mode says. For a Type 3 font only
    /// mode 3, invisible, has an effect; otherwise its glyph procedures run, and paint with the
    /// patterns in force only where they paint in the colour they inherit.
    fn text(&mut self, op: &Op, state: &Painting<'a>, at: &Here<'_, 'a>) {
        // Text that shows no codes paints nothing.
        let codes = op.back(0).map(type3::shown_codes).unwrap_or_default();
        if codes.is_empty() {
            return;
        }
        let Some(mode) = state.render else {
            self.short(format!("text on page {} is shown in a rendering mode that can't be read", self.page));
            return;
        };
        if let Some(f) = state.font.as_ref().filter(|(_, f)| type3::is_type3(f.get())) {
            if mode != 3 {
                self.type3(f, &codes, state, at);
            }
            return;
        }
        let (fill, stroke) = match mode {
            0 | 4 => (true, false),
            1 | 5 => (false, true),
            2 | 6 => (true, true),
            _ => (false, false),
        };
        self.paint(state, fill, stroke, at);
    }

    /// The stream `r`, `entered` with a font and patterns, against `resources` from `holder`. A
    /// walk [`Walk::visit_key`] can't name, or that met the depth limit, is never taken as done.
    fn drawing(&mut self, r: ObjRef, resources: &Held<'a>, holder: Option<ObjRef>, entered: Painting<'a>) {
        if self.done() || self.path.contains(&r) {
            return;
        }
        let id = self.start_id(&entered);
        let key = self.visit_key(r, holder, id);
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
            self.cutoffs = self.cutoffs.saturating_add(1);
            self.short(format!("drawing on page {} nests deeper than {} at {r}", self.page, self.limits.depth));
            return;
        }
        if let Some(key) = key {
            self.seen.insert((key, None));
        }
        let Some(data) = self.stream_data(r) else { return };
        let (uses, cutoffs) = (self.page_uses, self.cutoffs);
        self.path.push(r);
        self.content(&data, resources, holder, entered, id);
        self.path.pop();
        if let Some(key) = key {
            if self.cutoffs != cutoffs {
                self.seen.remove(&(key, None));
            } else if self.page_uses != uses {
                self.seen.remove(&(key, None));
                self.seen.insert((key, Some(self.page)));
            }
        }
    }

    /// The decoded data of the stream `r`, entered as one of the walk's streams.
    fn stream_data(&mut self, r: ObjRef) -> Option<Vec<u8>> {
        if !self.budget.enter_form() {
            self.stop(format!("the walk stopped after {} streams, on page {}", self.limits.streams, self.page));
            return None;
        }
        let object = self.doc.get(r);
        let Object::Stream(stream) = &*object else {
            // A null is an absent object (§7.3.10); anything else is a stream that can't be read.
            if !matches!(*object, Object::Null) {
                self.short(format!("{r} on page {} is not a stream", self.page));
            }
            return None;
        };
        match self.budget.decode_with_damage(self.doc, stream, usize::MAX) {
            Ok((data, damaged)) => {
                if damaged {
                    self.short(format!("{r} on page {} is damaged partway", self.page));
                }
                Some(data)
            }
            Err(_) => {
                if !self.out_of_bytes() {
                    self.short(format!("{r} on page {} can't be decoded", self.page));
                }
                None
            }
        }
    }

    /// What a walk of `r` from `holder`, starting as numbered `id`, is remembered by. `None` when
    /// the stream's holder or start can't be named.
    fn visit_key(&self, r: ObjRef, holder: Option<ObjRef>, id: Option<u32>) -> Option<VisitKey> {
        Some(VisitKey { stream: r, holder: holder?, start: id?, doubt: self.doubt.is_some() })
    }

    /// The number of the start `entered`, the same for starts that walk alike. `None` when a Type 3
    /// font or an inherited pattern in it has no reference.
    fn start_id(&mut self, entered: &Painting<'a>) -> Option<u32> {
        let (fill, stroke) = (self.pattern_key(&entered.fill)?, self.pattern_key(&entered.stroke)?);
        let (render, glyph, shape_only) = (entered.render, entered.glyph, entered.shape_only);
        let key = StartKey { font: font_key(&entered.font)?, fill, stroke, render, glyph, shape_only };
        let next = u32::try_from(self.starts.len()).ok()?;
        Some(*self.starts.entry(key).or_insert(next))
    }

    /// The pattern a stream inherits as `selected`, by what tells it apart: `Some(None)` when
    /// there is none, or the name selects nothing and so paints nothing; `None` when it can't be
    /// named.
    fn pattern_key(&self, selected: &Option<Selected<'a>>) -> Option<Option<PatternKey>> {
        let from = match selected {
            None => return Some(None),
            Some(Selected::Named(_)) => return None,
            Some(Selected::Inherited(from)) => from,
        };
        match entry(self.doc, &from.resources, b"Pattern", &from.name) {
            None => Some(None),
            Some((pattern, _)) => Some(Some((pattern?, from.holder?, from.start_id?))),
        }
    }

    /// Painting with the patterns `state` selects for fill and, when `stroke`, for stroke. An
    /// inherited pattern is read against the resources it was named in.
    fn paint(&mut self, state: &Painting<'a>, fill: bool, stroke: bool, at: &Here<'_, 'a>) {
        for (used, selected) in [(fill, &state.fill), (stroke, &state.stroke)] {
            match selected {
                Some(Selected::Named(name)) if used => self.pattern(name, at, None),
                Some(Selected::Inherited(from)) if used => {
                    let there = Here {
                        resources: &from.resources,
                        holder: from.holder,
                        start: from.start.clone(),
                        id: from.start_id,
                        glyph: false,
                        first: false,
                    };
                    self.pattern(&from.name, &there, Some(&at.start.font));
                }
                _ => {}
            }
        }
    }

    /// A `Do`: a form starts with the font and the patterns in force; an image mask paints with
    /// the fill pattern; a sampled image paints with its own colours (§8.9.6.2), so with neither.
    fn xobject(&mut self, name: &[u8], state: &Painting<'a>, at: &Here<'_, 'a>) {
        let Some((r, x)) = entry(self.doc, at.resources, b"XObject", name) else { return };
        let Some(d) = x.get().as_dict() else { return };
        if d.name(b"Subtype") != Some(b"Form") {
            if flag(self.doc, d, &[b"ImageMask"]) {
                self.paint(state, true, false, at);
            }
            return;
        }
        let Some(r) = r else { return };
        let entered = Painting { fill: hand_on(&state.fill, at), stroke: hand_on(&state.stroke, at), ..state.clone() };
        let (resources, holder) = self.reading(r, at.resources, at.holder);
        self.drawing(r, &resources, holder, entered);
    }

    /// The pattern `name` in `at`. A tiling cell starts with the graphics state, font and patterns
    /// included, in force at the start of the stream whose resources hold it (§8.7.3.1). A cell a
    /// form inherited is also read with the font `also` that form started with; a request found
    /// only that way is a doubt, so it leaves the walk unproven but is never reported as found.
    fn pattern(&mut self, name: &[u8], at: &Here<'_, 'a>, also: Option<&Option<Font<'a>>>) {
        let Some((r, p)) = entry(self.doc, at.resources, b"Pattern", name) else { return };
        match p.get() {
            Object::Stream(_) => {
                let Some(r) = r else { return };
                let (resources, holder) = self.reading(r, at.resources, at.holder);
                self.drawing(r, &resources, holder, at.start.clone());
                if let Some(font) = also
                    && (font_key(font).is_none() || font_key(font) != font_key(&at.start.font))
                {
                    let was = self.doubt.clone();
                    let why =
                        format!("a pattern a form inherits on page {} turns overprint on only if its cell starts in the form's font", self.page);
                    self.doubt.get_or_insert(why);
                    self.drawing(r, &resources, holder, Painting { font: font.clone(), ..at.start.clone() });
                    self.doubt = was;
                }
            }
            // A shading pattern's own graphics state (§8.7.4.1).
            Object::Dict(_) => {
                let gs = p.key(self.doc, b"ExtGState");
                if gs.is_some_and(|gs| gs.get().as_dict().is_some_and(|gs| asks_overprint(self.doc, gs))) {
                    self.note();
                }
            }
            _ => {}
        }
    }

    /// A `gs`: its overprint flags, the group its soft mask draws, and the font it selects with
    /// `/Font`, which is returned (§8.4.5, Table 57). A `/Font` that can't be read leaves the
    /// walk unproven. The mask's group is given the font and the patterns in force.
    fn ext_gstate(&mut self, name: &[u8], state: &Painting<'a>, at: &Here<'_, 'a>) -> Option<Font<'a>> {
        let (doc, resources, holder, font) = (self.doc, at.resources, at.holder, &state.font);
        let (_, gs) = entry(doc, resources, b"ExtGState", name)?;
        if asks_overprint(doc, gs.get().as_dict()?) {
            self.note();
            if self.done() {
                return None;
            }
        }
        let mask = gs.key(doc, b"SMask");
        if let Some(group) = mask.as_ref().and_then(|m| m.get().as_dict()?.get(b"G")?.as_ref()) {
            let (fill, stroke) = (hand_on(&state.fill, at), hand_on(&state.stroke, at));
            let (resources, holder) = self.reading(group, resources, holder);
            let entered = Painting { fill, stroke, render: state.render, ..Painting::with_font(font.clone()) };
            self.drawing(group, &resources, holder, entered);
        }
        let set = gs.key(doc, b"Font")?;
        let selected = set.get().as_array().and_then(|a| a.first()).map(Object::as_ref).zip(set.at(doc, 0));
        if selected.as_ref().is_none_or(|(_, f)| f.get().as_dict().is_none()) {
            self.short(format!("a graphics state on page {} sets a font that can't be read", self.page));
        }
        selected
    }
}

/// A font resource: the reference it was named by, when indirect, and the font dictionary.
type Font<'a> = (Option<ObjRef>, Held<'a>);

/// What `q` saves and `Q` restores that the walk follows: the font, the fill and stroke patterns
/// `scn` and `SCN` select, which are read when something paints with them, the text rendering
/// mode, `None` when `Tr` gave one that can't be read, and whether colour operators are ignored,
/// as they are after a glyph procedure's `d1`. `glyph` marks a glyph procedure's start, where a
/// `d1` is honoured; it is never part of the state within.
#[derive(Clone)]
struct Painting<'a> {
    font: Option<Font<'a>>,
    fill: Option<Selected<'a>>,
    stroke: Option<Selected<'a>>,
    render: Option<u8>,
    shape_only: bool,
    glyph: bool,
}

impl<'a> Painting<'a> {
    fn with_font(font: Option<Font<'a>>) -> Painting<'a> {
        Painting { font, fill: None, stroke: None, render: Some(0), shape_only: false, glyph: false }
    }
}

/// The mode a `Tr` sets: an integer from 0 to 7 (§9.3.6), or `None`.
fn render_mode(op: &Op) -> Option<u8> {
    match op.back(0) {
        Some(Object::Int(n)) => u8::try_from(*n).ok().filter(|m| *m <= 7),
        _ => None,
    }
}

/// A pattern selected for painting: by name in the stream's resources, or inherited by a form
/// from the stream that drew it.
#[derive(Clone)]
enum Selected<'a> {
    Named(Vec<u8>),
    Inherited(Arc<Inherited<'a>>),
}

/// A pattern a form inherited: its name, the resources it is named in, the object holding them,
/// and how the stream they belong to started, with that start's number.
struct Inherited<'a> {
    name: Vec<u8>,
    resources: Held<'a>,
    holder: Option<ObjRef>,
    start: Painting<'a>,
    start_id: Option<u32>,
}

/// `selected` as a form or glyph procedure drawn from `at` inherits it.
fn hand_on<'a>(selected: &Option<Selected<'a>>, at: &Here<'_, 'a>) -> Option<Selected<'a>> {
    match selected.as_ref()? {
        Selected::Named(name) => {
            let resources = at.resources.clone();
            let from = Inherited { name: name.clone(), resources, holder: at.holder, start: at.start.clone(), start_id: at.id };
            Some(Selected::Inherited(Arc::new(from)))
        }
        inherited => Some(inherited.clone()),
    }
}

/// The stream being read: its resources, the object they come from, how it started, with that
/// start's number, whether it is a glyph procedure, and whether no operator has been read yet.
struct Here<'r, 'a> {
    resources: &'r Held<'a>,
    holder: Option<ObjRef>,
    start: Painting<'a>,
    id: Option<u32>,
    glyph: bool,
    first: bool,
}

/// What a walk of a stream is remembered by: the stream, the object its resources come from,
/// the number of how it started, and whether a request found in it would be a doubt.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct VisitKey {
    stream: ObjRef,
    holder: ObjRef,
    start: u32,
    doubt: bool,
}

/// How a stream starts, by what tells starts apart: the Type 3 font in force (other fonts draw
/// no content), the fill and stroke patterns it inherits, the text rendering mode, whether it is
/// a glyph procedure and whether its colour operators are ignored.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct StartKey {
    font: Option<ObjRef>,
    fill: Option<PatternKey>,
    stroke: Option<PatternKey>,
    render: Option<u8>,
    glyph: bool,
    shape_only: bool,
}

/// An inherited pattern: the pattern, the object whose resources name it, and the number of how
/// the stream holding those resources started.
type PatternKey = (ObjRef, ObjRef, u32);

/// The reference of `font` when it is a Type 3 font, `Some(None)` for any other font or none, and
/// `None` for a Type 3 font with no reference.
fn font_key(font: &Option<Font<'_>>) -> Option<Option<ObjRef>> {
    match font {
        Some((named, f)) if type3::is_type3(f.get()) => Some(Some((*named)?)),
        _ => Some(None),
    }
}

/// Whether any of `keys` in `d` is `true`.
fn flag(doc: &Document, d: &Dict, keys: &[&[u8]]) -> bool {
    keys.iter().any(|k| d.get(k).is_some_and(|v| matches!(Held::of(doc, v).get(), Object::Bool(true))))
}

/// `/OP` or `/op` true. `/OP` alone sets both, so either asks for overprint on some painting
/// (§8.6.7, Table 57).
fn asks_overprint(doc: &Document, gs: &Dict) -> bool {
    flag(doc, gs, &[b"OP", b"op"])
}

/// The resource `name` in the `category` subdictionary of `resources`: the reference it is named
/// by, when indirect, and what it is.
fn entry<'a>(doc: &Document, resources: &Held<'a>, category: &[u8], name: &[u8]) -> Option<(Option<ObjRef>, Held<'a>)> {
    let held = resources.key(doc, category)?;
    let named = held.get().as_dict()?.get(name)?.as_ref();
    Some((named, held.key(doc, name)?))
}

#[cfg(test)]
#[path = "overprint_tests.rs"]
mod tests;
