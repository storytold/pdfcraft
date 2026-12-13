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
//! Content after a stream that does not decode whole is left alone, as other content edits do.

use pdfcraft_content::{Op, parse};
use pdfcraft_cos::{DecodeBudget, Dict, Document, Object};

use crate::EditError;
use crate::text::{content_streams, first_op_after_damage, joined, rewritten_contents};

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
    /// The page and its content streams, joined.
    page: pdfcraft_model::Page,
    streams: Vec<crate::text::ContentStream>,
    pieces: pdfcraft_content::Pieces,
    /// The byte ranges of the joined content replaced, in order.
    edits: Vec<(std::ops::Range<usize>, Vec<u8>)>,
    removed: InvisibleTextRemoved,
    /// Invisible shows that would stay: in a text object that shows visible text too, in a form
    /// that paints something besides (at any depth), or in content after a stream that does not
    /// decode whole.
    kept: usize,
}

/// How deep forms drawing forms are followed when counting what would stay, and how many form
/// visits one page may take; past either, the page counts as keeping some.
const MAX_DEPTH: usize = 16;
const MAX_VISITS: usize = 512;

fn plan(doc: &Document, page: usize) -> Result<Plan, EditError> {
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = pieces.parse().ops;
    // What follows a stream that doesn't decode whole may hold more of a text object or restore
    // a state: nothing from there on is changed.
    let upto = first_op_after_damage(&streams, &pieces, &ops);
    let xobjects = xobjects(doc, &p.dict);
    let mut visits = 0usize;
    // One allowance for every form the page draws, however often the file names them.
    let mut budget = DecodeBudget::page();

    let mut removed = InvisibleTextRemoved::default();
    let mut kept = 0usize;
    let mut edits: Vec<(std::ops::Range<usize>, Vec<u8>)> = Vec::new();
    let mut modes = Modes::new(0);
    // The shows of the text object open now: each with whether it is invisible.
    let mut text: Option<Vec<(usize, bool)>> = None;
    for (i, op) in ops.iter().enumerate() {
        let damaged = i >= upto;
        match op.op.as_slice() {
            b"BT" => text = Some(Vec::new()),
            b"ET" => {
                let shows = text.take().unwrap_or_default();
                let invisible = shows.iter().filter(|&&(_, invisible)| invisible).count();
                // Every show of the object is invisible and none sits past damage.
                if !damaged && invisible > 0 && invisible == shows.len() && shows.iter().all(|&(at, _)| at < upto) {
                    for (at, _) in shows {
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
                    shows.push((i, modes.mode == INVISIBLE));
                }
            }
            b"Do" => {
                if let Some(name) = op.last_name() {
                    if !damaged && text.is_none() && form_shows_only_invisible_text(doc, &xobjects, name, modes.mode, &mut budget) {
                        edits.push((op.span.clone(), Vec::new()));
                        removed.forms += 1;
                    } else {
                        kept += invisible_shows_in_form(doc, &xobjects, name, modes.mode, 0, &mut visits, &mut budget);
                    }
                }
            }
            _ => {}
        }
        modes.step(op);
    }
    // A text object still open at the end: its invisible shows stay.
    kept += text.map_or(0, |shows| shows.iter().filter(|&&(_, invisible)| invisible).count());
    edits.sort_by_key(|(range, _)| range.start);
    Ok(Plan { page: p, streams, pieces, edits, removed, kept })
}

/// Whether all of page `page`'s invisible text can be taken off ([`remove_invisible_text`]):
/// there is some, and none of it is drawn together with what shows.
pub fn can_remove_invisible_text(doc: &Document, page: usize) -> bool {
    plan(doc, page).is_ok_and(|p| p.kept == 0 && p.removed.any())
}

/// Take the invisible text off page `page` (0-based), as the module describes. Nothing to take
/// off is no error: the count says so. Invisible text that can't go without what shows (see
/// [`can_remove_invisible_text`]) is an error, and the page is left as it is: a new layer added
/// over a part of the old one would hold its words twice.
pub fn remove_invisible_text(doc: &mut Document, page: usize) -> Result<InvisibleTextRemoved, EditError> {
    let plan = plan(doc, page)?;
    if plan.kept > 0 {
        return Err(EditError::Invalid(
            "some of the page's invisible text is drawn together with what shows, so the earlier recognition can't be taken off".into(),
        ));
    }
    if plan.edits.is_empty() {
        return Ok(plan.removed);
    }
    let new = plan.pieces.splice(plan.edits);
    let contents = rewritten_contents(doc, &plan.streams, new)?;
    doc.update_dict(plan.page.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(plan.removed)
}

/// Whether page `page` (0-based) carries a recognized-text layer this app wrote: a content stream
/// tagged `/PCMark /OCR`, or content marked `/OCR` (Recognize text writes both ways). Another
/// program's layer has neither.
pub fn has_recognized_text_layer(doc: &Document, page: usize) -> bool {
    let Some(p) = pdfcraft_model::pages(doc).into_iter().nth(page) else { return false };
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

/// The page's `/XObject` resources.
fn xobjects(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|d| d.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned())))
        .unwrap_or_default()
}

/// Whether the XObject `name` is a form that shows text, all of it invisible, and paints
/// nothing else, when drawn with the text rendering mode `mode` in effect (a form starts from
/// the state it is drawn in).
fn form_shows_only_invisible_text(doc: &Document, xobjects: &Dict, name: &[u8], mode: i64, budget: &mut DecodeBudget) -> bool {
    let Some(entry) = xobjects.get(name) else { return false };
    let resolved = doc.resolve(entry);
    let Object::Stream(stream) = &*resolved else { return false };
    if stream.dict.get(b"Subtype").and_then(Object::as_name) != Some(&b"Form"[..]) {
        return false;
    }
    let Ok(data) = budget.decode(stream) else { return false };
    let mut modes = Modes::new(mode);
    let mut shows = 0usize;
    for op in parse(&data).ops {
        if paints(&op) {
            return false;
        }
        if is_show(&op) {
            if modes.mode != INVISIBLE {
                return false;
            }
            shows += 1;
        }
        modes.step(&op);
    }
    shows > 0
}

/// How many invisible shows the XObject `name` draws when drawn with the text rendering mode
/// `mode`, the forms it draws included (`depth` deep already; `visits` counts every form entered).
/// An image draws none. Past [`MAX_DEPTH`] or [`MAX_VISITS`], or a form that does not decode,
/// counts as one, so a page with it does not count as clear.
fn invisible_shows_in_form(
    doc: &Document,
    xobjects: &Dict,
    name: &[u8],
    mode: i64,
    depth: usize,
    visits: &mut usize,
    budget: &mut DecodeBudget,
) -> usize {
    let Some(entry) = xobjects.get(name) else { return 0 };
    let resolved = doc.resolve(entry);
    let Object::Stream(stream) = &*resolved else { return 0 };
    if stream.dict.get(b"Subtype").and_then(Object::as_name) != Some(&b"Form"[..]) {
        return 0;
    }
    *visits += 1;
    if depth >= MAX_DEPTH || *visits > MAX_VISITS {
        return 1;
    }
    let Ok(data) = budget.decode(stream) else { return 1 };
    // A form without resources of its own draws with those it is drawn with.
    let own = stream.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned());
    let inner = match own {
        Some(resources) => resources.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default(),
        None => xobjects.clone(),
    };
    let mut modes = Modes::new(mode);
    let mut count = 0usize;
    for op in parse(&data).ops {
        if is_show(&op) && modes.mode == INVISIBLE {
            count += 1;
        } else if op.is("Do")
            && let Some(nested) = op.last_name()
        {
            count += invisible_shows_in_form(doc, &inner, nested, modes.mode, depth + 1, visits, budget);
        }
        modes.step(&op);
    }
    count
}

#[cfg(test)]
#[path = "invisible_text_tests.rs"]
mod tests;
