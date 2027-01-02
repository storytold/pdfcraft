//! Recognize text again over a scan: take a page's invisible text (an earlier recognition's
//! layer, from this app or another program) off the page, so the new layer is the only one.
//!
//! Only what shows nothing goes, so the page looks the same afterwards:
//!
//! - In the page's own content, the text-showing operators of a text object (`BT … ET`) whose
//!   every show is invisible (rendering mode 3). A text object that also shows visible text is
//!   left whole: taking its invisible shows out would move the visible text after them.
//! - A Form XObject the page draws that shows only invisible text and paints nothing else (no
//!   path, image, shading or other form): its `Do` goes. Programs that add a recognition layer
//!   to a scan often put it in such a form. The form itself is left as it is, for any other
//!   page that draws it.
//!
//! Invisible text inside marked content with `/ActualText` stays: the replacement text would go
//! on reading from whatever else the span marks, such as the scan itself. Content in or after a
//! stream that does not decode whole is left alone, as other content edits do. A page with
//! invisible text that has to stay is not changed at all.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use pdfcraft_content::{Op, parse};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};
use pdfcraft_model::Page;

use crate::EditError;
use crate::text::{Read, can_rewrite, content_streams, first_op_after_damage, joined, rewritten_contents};

/// What [`remove_invisible_text`] took off a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InvisibleTextRemoved {
    /// Invisible text-showing operators taken out of the page's own content.
    pub shows: usize,
    /// Forms the page no longer draws because they held only invisible text.
    pub forms: usize,
}

impl InvisibleTextRemoved {
    /// Whether anything was taken off.
    pub fn any(&self) -> bool {
        self.shows > 0 || self.forms > 0
    }
}

/// What a page's invisible text allows ([`invisible_text`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvisibleText {
    /// The page has none, and all of its content was read.
    None,
    /// All of it can be taken off ([`remove_invisible_text`]).
    Removable,
    /// Some of it has to stay: drawn together with what shows, marked by a replacement text, in a
    /// stream damaged partway, or past what the check reads. A page whose content can't be read
    /// counts here too.
    Stays,
}

/// The text rendering mode that shows nothing (ISO 32000-2 §9.3.6).
const INVISIBLE: i64 = 3;

fn is_show(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"")
}

/// Operators that paint something other than text: a form drawing one of them is not only a
/// text layer. `Do` counts whatever it draws, and so do inline images.
fn paints(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"sh" | b"BI" | b"Do")
}

/// The text rendering mode an operator list leaves, from `mode`, with the `q`/`Q` stack it keeps:
/// the mode is part of the graphics state.
struct Modes {
    mode: i64,
    saved: Vec<i64>,
}

impl Modes {
    fn new(mode: i64) -> Self {
        Self { mode, saved: Vec::new() }
    }

    /// Follow `op`.
    fn step(&mut self, op: &Op) {
        match op.op.as_slice() {
            b"q" => self.saved.push(self.mode),
            // An unmatched `Q` restores nothing (as renderers treat it).
            b"Q" => self.mode = self.saved.pop().unwrap_or(self.mode),
            b"Tr" => {
                if let Some(mode) = op.num_back(0).filter(|m| m.is_finite()) {
                    self.mode = mode as i64;
                }
            }
            _ => {}
        }
    }
}

/// What taking the invisible text off a page does ([`plan`]).
struct Plan {
    /// The page's content streams, joined.
    streams: Vec<crate::text::ContentStream>,
    pieces: pdfcraft_content::Pieces,
    /// The byte ranges of the joined content replaced, in order.
    edits: Vec<(std::ops::Range<usize>, Vec<u8>)>,
    removed: InvisibleTextRemoved,
    /// Invisible shows that would stay: in a text object that shows visible text too, in a form
    /// that paints something besides (at any depth), in marked content with `/ActualText`, or in
    /// content after a stream that does not decode whole.
    kept: usize,
}

/// How deep forms drawing forms are followed when counting what would stay, and how many forms
/// (each once per text rendering mode it is drawn in) one page may read; past either, the page
/// counts as keeping some.
const MAX_DEPTH: usize = 16;
const MAX_VISITS: usize = 512;

fn plan(doc: &Document, p: &Page) -> Result<Plan, EditError> {
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = pieces.parse().ops;
    // What follows a stream that doesn't decode whole may hold more of a text object or restore
    // a state: nothing from there on is changed.
    let upto = first_op_after_damage(&streams, &pieces, &ops);
    let xobjects = page_resource(doc, &p.dict, b"XObject");
    let scope = Scope { owner: None, xobjects: &xobjects, outer: None };
    let properties = page_resource(doc, &p.dict, b"Properties");
    // The marked content open now: whether each carries `/ActualText`, and how many do.
    let mut spans: Vec<bool> = Vec::new();
    let mut named_open = 0usize;
    let mut forms = Forms::new(doc, &properties);

    let mut removed = InvisibleTextRemoved::default();
    let mut kept = 0usize;
    let mut edits: Vec<(std::ops::Range<usize>, Vec<u8>)> = Vec::new();
    let mut modes = Modes::new(0);
    // The shows of the text object open now: each with whether it is invisible, and whether
    // marked content with `/ActualText` holds it.
    let mut text: Option<Vec<(usize, bool, bool)>> = None;
    let invisible_of = |shows: &[(usize, bool, bool)]| shows.iter().filter(|&&(_, invisible, _)| invisible).count();
    for (i, op) in ops.iter().enumerate() {
        let damaged = i >= upto;
        let named = named_open > 0;
        match op.op.as_slice() {
            // A `BT` inside a text object (which the format doesn't allow) ends the shows pending:
            // nothing of theirs is taken off.
            b"BT" => kept += text.replace(Vec::new()).map_or(0, |shows| invisible_of(&shows)),
            b"ET" => {
                let shows = text.take().unwrap_or_default();
                let invisible = invisible_of(&shows);
                // Every show of the object is invisible, none sits past damage, and no
                // replacement text names one.
                if !damaged && invisible > 0 && invisible == shows.len() && shows.iter().all(|&(at, _, in_span)| at < upto && !in_span) {
                    for (at, ..) in shows {
                        if let Some(show) = ops.get(at) {
                            edits.push((show.span.clone(), kept_of_show(show)));
                            removed.shows += 1;
                        }
                    }
                } else {
                    kept += invisible;
                }
            }
            // A show outside a text object is drawn by no renderer.
            _ if is_show(op) => {
                if let Some(shows) = text.as_mut() {
                    shows.push((i, modes.mode == INVISIBLE, named));
                }
            }
            b"BMC" => spans.push(false),
            b"BDC" => {
                let opens = opens_actual_text(doc, op, &properties);
                named_open += usize::from(opens);
                spans.push(opens);
            }
            b"EMC" => {
                if spans.pop() == Some(true) {
                    named_open = named_open.saturating_sub(1);
                }
            }
            b"Do" => {
                if let Some(name) = op.last_name() {
                    let (form, _) = forms.text_of(&scope, name, modes.mode, 0);
                    if !damaged && !named && text.is_none() && form.only_invisible_text {
                        edits.push((op.span.clone(), Vec::new()));
                        removed.forms += 1;
                    } else {
                        kept = kept.saturating_add(form.invisible);
                    }
                }
            }
            _ => {}
        }
        modes.step(op);
    }
    // A text object still open at the end: its invisible shows stay.
    kept += text.map_or(0, |shows| invisible_of(&shows));
    edits.sort_by_key(|(range, _)| range.start);
    // What a stream not read whole holds isn't known: invisible text in it would stay beside the
    // new words, so none is taken off, and a page with no shows found there is not known to have
    // none.
    if streams.iter().any(|s| s.read != Read::Whole) {
        kept = kept.saturating_add(1);
    }
    Ok(Plan { streams, pieces, edits, removed, kept })
}

/// What page `page`'s (0-based) invisible text allows: none, all of it can go (there is some, none
/// of it has to stay, and the page's content can be written without it), or some has to stay.
pub fn invisible_text(doc: &Document, page: usize) -> InvisibleText {
    pdfcraft_model::page_at(doc, page).map_or(InvisibleText::Stays, |p| page_invisible_text(doc, &p))
}

/// [`invisible_text`] for a page already found in `doc` as it stands ([`pdfcraft_model::pages`]):
/// the way to check many pages, since finding each one by number walks the page tree up to it.
pub fn page_invisible_text(doc: &Document, page: &Page) -> InvisibleText {
    let Ok(plan) = plan(doc, page) else { return InvisibleText::Stays };
    if plan.kept > 0 {
        return InvisibleText::Stays;
    }
    if !plan.removed.any() {
        return InvisibleText::None;
    }
    if can_rewrite(&plan.streams, &plan.pieces.splice(plan.edits)).is_err() {
        return InvisibleText::Stays;
    }
    InvisibleText::Removable
}

/// Whether all of page `page`'s invisible text can be taken off ([`remove_invisible_text`]).
pub fn can_remove_invisible_text(doc: &Document, page: usize) -> bool {
    invisible_text(doc, page) == InvisibleText::Removable
}

/// Take the invisible text off page `page` (0-based), as the module describes. Nothing to take
/// off is no error: the count says so. Invisible text that can't go without what shows, and a
/// page whose content could not be read whole (see [`can_remove_invisible_text`]), are errors,
/// and the page is left as it is: a new layer added over a part of the old one would hold its
/// words twice.
pub fn remove_invisible_text(doc: &mut Document, page: usize) -> Result<InvisibleTextRemoved, EditError> {
    let page = pdfcraft_model::page_at(doc, page).ok_or(EditError::NoSuchPage(page))?;
    remove_from(doc, &page)
}

/// [`remove_invisible_text`] for each of `pages` (0-based), walking the page tree once; returns
/// what went from all of them. A page named twice is done once. The first page that is an error
/// ends the run with the pages before it already changed, so run it on a copy that is kept only
/// when it succeeds.
pub fn remove_invisible_text_from(doc: &mut Document, pages: &[usize]) -> Result<InvisibleTextRemoved, EditError> {
    let all = pdfcraft_model::pages(doc);
    let mut total = InvisibleTextRemoved::default();
    // Each page is an object of its own, so changing one leaves the others found above as they are.
    for page in pages.iter().copied().collect::<BTreeSet<_>>() {
        let removed = remove_from(doc, all.get(page).ok_or(EditError::NoSuchPage(page))?)?;
        total.shows = total.shows.saturating_add(removed.shows);
        total.forms = total.forms.saturating_add(removed.forms);
    }
    Ok(total)
}

fn remove_from(doc: &mut Document, page: &Page) -> Result<InvisibleTextRemoved, EditError> {
    let plan = plan(doc, page)?;
    if plan.kept > 0 {
        return Err(EditError::Invalid(
            "the page's invisible text can't all be taken off: some of it is drawn together with what shows, or the page's content could not be read whole".into(),
        ));
    }
    if plan.edits.is_empty() {
        return Ok(plan.removed);
    }
    let new = plan.pieces.splice(plan.edits);
    let contents = rewritten_contents(doc, &plan.streams, new)?;
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(plan.removed)
}

/// Whether page `page` (0-based) carries a recognized-text layer this app wrote: a content stream
/// tagged `/PCMark /OCR`, or content marked `/OCR` (Recognize text writes both ways). Another
/// program's layer has neither.
pub fn has_recognized_text_layer(doc: &Document, page: usize) -> bool {
    pdfcraft_model::page_at(doc, page).is_some_and(|p| page_has_recognized_text_layer(doc, &p))
}

/// [`has_recognized_text_layer`] for a page already found in `doc` as it stands
/// ([`pdfcraft_model::pages`]).
pub fn page_has_recognized_text_layer(doc: &Document, p: &Page) -> bool {
    let list: Vec<Object> = match p.dict.get(b"Contents") {
        None => return false,
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    if list.iter().any(|o| crate::place::stream_tag(doc, o).as_deref() == Some(OCR_TAG)) {
        return true;
    }
    let Ok(streams) = content_streams(doc, &p.dict) else { return false };
    joined(&streams)
        .parse()
        .ops
        .iter()
        .any(|op| matches!(op.op.as_slice(), b"BMC" | b"BDC") && op.name_back(usize::from(op.is("BDC"))) == Some(OCR_TAG.as_bytes()))
}

/// The tag this app's recognized-text layer is marked with.
const OCR_TAG: &str = "OCR";

/// What stays of a show that goes: `'` and `"` also move to the next line (and `"` sets the word
/// and character spacing first), which the operators after them in the text object may count on.
/// The bytes stand where the show stood, between spaces, so they never run into a token beside
/// them (`10 700 Td(a)'` has none before the show).
fn kept_of_show(op: &Op) -> Vec<u8> {
    match op.op.as_slice() {
        b"'" => b" T* ".to_vec(),
        b"\"" => {
            let mut out = vec![b' '];
            // `aw ac string "`: operands count from the end, as the renderer reads them.
            let (word, character) = (op.back(2), op.back(1));
            if let (Some(word), Some(character)) = (word, character) {
                pdfcraft_content::write_op(&Op::new("Tw", vec![word.clone()]), &mut out);
                out.push(b' ');
                pdfcraft_content::write_op(&Op::new("Tc", vec![character.clone()]), &mut out);
                out.push(b' ');
            }
            out.extend_from_slice(b"T* ");
            out
        }
        _ => Vec::new(),
    }
}

/// The page's resources of kind `key` (`/XObject`, `/Properties`).
fn page_resource(doc: &Document, page: &Dict, key: &[u8]) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|d| d.get(key).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned())))
        .unwrap_or_default()
}

/// Whether the marked content `op` (`BDC`) opens has `/ActualText`: in its property list, given
/// inline or named in the page's `/Properties` (ISO 32000-2 §14.6.2).
fn opens_actual_text(doc: &Document, op: &Op, properties: &Dict) -> bool {
    let list = match op.back(0) {
        Some(Object::Name(name)) => properties.get(name).and_then(|o| doc.dict(o)),
        other => other.and_then(Object::as_dict).cloned(),
    };
    list.is_some_and(|d| d.get(b"ActualText").is_some())
}

/// The XObject names a form looks up, innermost first: its own `/XObject` resources, then those
/// of what draws it, out to the page's. A renderer falls back the same way, name by name.
struct Scope<'a> {
    /// The form whose resources these are; `None` for the page's.
    owner: Option<ObjRef>,
    xobjects: &'a Dict,
    outer: Option<&'a Scope<'a>>,
}

impl Scope<'_> {
    /// The XObject `name` and how many scopes out it was found (0: the innermost).
    fn find(&self, name: &[u8]) -> Option<(&Object, usize)> {
        match self.xobjects.get(name) {
            Some(entry) => Some((entry, 0)),
            None => self.outer.and_then(|o| o.find(name)).map(|(entry, out)| (entry, out + 1)),
        }
    }

    /// Whose the first `n` scopes are, innermost first (all of them, if there are fewer), `None`
    /// standing for the page. Nothing if one is a form without an object number: it can't be
    /// told from another.
    fn owners(&self, n: usize) -> Option<Vec<Option<ObjRef>>> {
        let mut owners = Vec::new();
        let mut next = Some(self);
        while let Some(scope) = next.filter(|_| owners.len() < n) {
            if scope.owner.is_none() && scope.outer.is_some() {
                return None;
            }
            owners.push(scope.owner);
            next = scope.outer;
        }
        Some(owners)
    }
}

/// How many of the scopes a name was looked up in, innermost first, an answer depends on. A name
/// found in none of them depends on all: an outer one could have it.
const ALL_SCOPES: usize = usize::MAX;

/// What a form drawn in some text rendering mode draws, as far as invisible text goes.
#[derive(Clone, Copy)]
struct FormText {
    /// The invisible shows it draws, the forms it draws included.
    invisible: usize,
    /// It shows text, all of it invisible and none of it marked with `/ActualText`, and paints
    /// nothing else (no path, image, shading or form).
    only_invisible_text: bool,
}

/// What nothing invisible is drawn by (an image, a name that isn't there).
const NO_TEXT: FormText = FormText { invisible: 0, only_invisible_text: false };
/// What a form that can't be read counts as: some invisible text that has to stay.
const UNREAD: FormText = FormText { invisible: 1, only_invisible_text: false };

/// The forms one page draws, against one decode allowance. A form is read once per text rendering
/// mode however often it is drawn, and again only where what it draws can differ: drawn by other
/// forms whose resources its names reach.
struct Forms<'d> {
    doc: &'d Document,
    budget: DecodeBudget,
    /// What a form drew in a text rendering mode, by whose the scopes were that it depended on.
    read: HashMap<(ObjRef, i64, Vec<Option<ObjRef>>), FormText>,
    /// How many scopes a form's readings in a mode depended on, each count once.
    depends: HashMap<(ObjRef, i64), Vec<usize>>,
    visits: usize,
    /// The page's `/Properties`, where a form without its own looks a marked-content name up.
    properties: Rc<Dict>,
}

impl<'d> Forms<'d> {
    fn new(doc: &'d Document, properties: &Dict) -> Self {
        Self { doc, budget: DecodeBudget::page(), read: HashMap::new(), depends: HashMap::new(), visits: 0, properties: Rc::new(properties.clone()) }
    }

    /// What the XObject `name` (looked up in `scope`) draws in text rendering mode `mode` (a form
    /// starts from the state it is drawn in), `depth` forms deep, and how many of `scope`'s scopes
    /// that depends on ([`ALL_SCOPES`]). Past [`MAX_DEPTH`] or [`MAX_VISITS`], or a form that
    /// does not decode whole (damaged partway too), counts as [`UNREAD`].
    fn text_of(&mut self, scope: &Scope<'_>, name: &[u8], mode: i64, depth: usize) -> (FormText, usize) {
        let doc = self.doc;
        let Some((entry, out)) = scope.find(name) else { return (NO_TEXT, ALL_SCOPES) };
        // The scopes out to the one that has the name.
        let reach = out + 1;
        let key = match entry {
            Object::Ref(r) => Some((*r, mode)),
            _ => None,
        };
        let known = key.and_then(|(r, mode)| {
            let counts = self.depends.get(&(r, mode))?;
            counts.iter().find_map(|&depends| self.read.get(&(r, mode, scope.owners(depends)?)).map(|&found| (found, depends)))
        });
        if let Some((found, depends)) = known {
            return (found, reach.max(depends));
        }
        let resolved = doc.resolve(entry);
        let Object::Stream(stream) = &*resolved else { return (NO_TEXT, reach) };
        if stream.dict.get(b"Subtype").and_then(Object::as_name) != Some(&b"Form"[..]) {
            return (NO_TEXT, reach);
        }
        self.visits += 1;
        let (found, inner_reach) = if depth >= MAX_DEPTH || self.visits > MAX_VISITS {
            (UNREAD, 0)
        } else {
            match self.budget.decode_with_damage(doc, stream, usize::MAX) {
                Ok((data, false)) => {
                    // A form without `/XObject` resources of its own looks names up where it is drawn.
                    let resources = stream.dict.get(b"Resources").map(|r| doc.resolve(r));
                    let own = resources.as_deref().and_then(Object::as_dict).and_then(|d| d.get(b"XObject")).map(|x| doc.resolve(x));
                    let empty = Dict::new();
                    let xobjects = own.as_deref().and_then(Object::as_dict).unwrap_or(&empty);
                    let inner = Scope { owner: key.map(|(r, _)| r), xobjects, outer: Some(scope) };
                    // Marked-content names in the form's own `/Properties`, else in the page's.
                    let own_properties = resources.as_deref().and_then(Object::as_dict).and_then(|d| d.get(b"Properties")).map(|x| doc.resolve(x));
                    let page_properties = Rc::clone(&self.properties);
                    let properties = own_properties.as_deref().and_then(Object::as_dict).unwrap_or(&page_properties);
                    self.read_form(&inner, properties, &data, mode, depth)
                }
                // Damaged partway: what decoded is not all the form draws.
                Ok((_, true)) | Err(_) => (UNREAD, 0),
            }
        };
        // The form's own scope comes first in `inner_reach`; the rest are `scope`'s. What the form
        // drew holds wherever those scopes are the same.
        let depends = inner_reach.saturating_sub(1);
        if let (Some((r, mode)), Some(owners)) = (key, scope.owners(depends)) {
            let counts = self.depends.entry((r, mode)).or_default();
            if !counts.contains(&depends) {
                counts.push(depends);
            }
            self.read.insert((r, mode, owners), found);
        }
        (found, reach.max(depends))
    }

    /// [`Self::text_of`] for a form's content `data`, its XObject names looked up in `scope` and
    /// its marked-content names in `properties`. Text marked with `/ActualText` is kept as on the
    /// page: the form is not dropped whole.
    fn read_form(&mut self, scope: &Scope<'_>, properties: &Dict, data: &[u8], mode: i64, depth: usize) -> (FormText, usize) {
        let mut modes = Modes::new(mode);
        let (mut shows, mut invisible, mut paints_else, mut reach) = (0usize, 0usize, false, 0usize);
        // The marked content open now (whether each carries `/ActualText`), how many do, and the
        // shows inside one.
        let (mut spans, mut named_open, mut named_shows) = (Vec::new(), 0usize, 0usize);
        for op in parse(data).ops {
            if is_show(&op) {
                shows += 1;
                if modes.mode == INVISIBLE {
                    invisible += 1;
                }
                if named_open > 0 {
                    named_shows += 1;
                }
            } else if op.is("BMC") {
                spans.push(false);
            } else if op.is("BDC") {
                let opens = opens_actual_text(self.doc, &op, properties);
                named_open += usize::from(opens);
                spans.push(opens);
            } else if op.is("EMC") {
                if spans.pop() == Some(true) {
                    named_open = named_open.saturating_sub(1);
                }
            } else if op.is("Do") {
                paints_else = true;
                if let Some(nested) = op.last_name() {
                    let (drawn, needs) = self.text_of(scope, nested, modes.mode, depth + 1);
                    invisible = invisible.saturating_add(drawn.invisible);
                    reach = reach.max(needs);
                }
            } else if paints(&op) {
                paints_else = true;
            }
            modes.step(&op);
        }
        (FormText { invisible, only_invisible_text: !paints_else && shows > 0 && invisible == shows && named_shows == 0 }, reach)
    }
}

#[cfg(test)]
#[path = "invisible_text_tests.rs"]
mod tests;
