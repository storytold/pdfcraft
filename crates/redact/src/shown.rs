//! Whether a picture is still shown anywhere in the document.
//!
//! A removed page thumbnail can be listed elsewhere too: among the images of a page, a form, a
//! pattern or a field, or on a page outside the page tree. A full save writes whatever is still
//! referenced, so [`clear_unshown`] follows what every page draws, name by name through the
//! resources it is drawn with. A picture nothing shows is emptied where it is stored, whatever
//! still refers to it; one a page shows stays. When it can't be told, the redaction is refused.

use std::collections::{HashMap, HashSet};

use pdfcraft_content::Op;
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};

use crate::interp::{reference_chain, res_dict};
use crate::type3::{appearance_streams, gs_font_object, type3_code_to_glyph};
use crate::{RedactError, annots_of, page_streams};

/// How deep forms, patterns, masks and glyphs are followed into each other.
const MAX_DEPTH: usize = 50;

/// Empty each of `pictures` (references that led to a removed thumbnail) that a full save would
/// still write and no page shows. Costs one walk of the reachable objects, and reads what the
/// pages draw only when one of the pictures is among them.
pub(crate) fn clear_unshown(doc: &mut Document, pictures: &[ObjRef]) -> Result<(), RedactError> {
    let mut left: HashMap<u32, ObjRef> = pictures.iter().filter(|r| matches!(&*doc.get(**r), Object::Stream(_))).map(|r| (r.num, *r)).collect();
    if left.is_empty() {
        return Ok(());
    }
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    left.retain(|num, _| reachable.contains(num));
    if left.is_empty() {
        return Ok(());
    }
    let mut walk = Walk {
        doc,
        shown: HashSet::new(),
        seen: HashSet::new(),
        budget: DecodeBudget::page(),
        unread: None,
        dependencies: HashSet::new(),
        uncertain_paint: false,
        in_pattern: false,
    };
    let pages = pdfcraft_model::pages(doc);
    for (index, page) in pages.iter().enumerate() {
        walk.page(index, page.obj, &page.dict);
    }
    // A full save also writes a page outside the page tree that something names, a template say.
    let listed: HashSet<u32> = pages.iter().map(|page| page.obj.num).collect();
    for num in reachable.iter().filter(|num| !listed.contains(num)) {
        let page = ObjRef::new(*num, doc.generation(*num));
        if let Some(dict) = doc.get(page).as_dict().filter(|d| named(doc, d, b"Type", b"Page")) {
            walk.page(0, page, dict);
        }
    }
    let Walk { shown, unread, uncertain_paint, .. } = walk;
    if uncertain_paint {
        return Err(refused("cleanup cannot establish effective paint use of selected resources; nothing was applied"));
    }
    left.retain(|num, _| !shown.contains(num));
    if left.is_empty() {
        return Ok(());
    }
    if let Some(error) = unread {
        return Err(error);
    }
    for picture in left.into_values() {
        // Only a picture is emptied: a stream of another kind is in use as what it is.
        let is_picture = matches!(&*doc.get(picture), Object::Stream(s) if is_image(doc, &s.dict));
        if !is_picture {
            return Err(refused("the thumbnail of a redacted page is also used as something other than a picture"));
        }
        doc.set_existing(picture, Object::Null)?;
    }
    Ok(())
}

/// Check before shared dictionaries are pruned: a surviving appearance must not lose
/// a dependency merely because selected page content stopped drawing it.
pub(crate) fn guard_appearances(doc: &Document, removed: &[ObjRef], redacted: &HashSet<ObjRef>) -> Result<(), RedactError> {
    if removed.is_empty() {
        return Ok(());
    }
    let mut inventory = HashSet::new();
    for reference in removed {
        inventory.extend(whole_chain(doc, &Object::Ref(*reference))?.into_iter().map(|r| r.num));
    }
    let removed = inventory;
    let mut walk = Walk {
        doc,
        shown: HashSet::new(),
        seen: HashSet::new(),
        budget: DecodeBudget::page(),
        unread: None,
        dependencies: HashSet::new(),
        uncertain_paint: false,
        in_pattern: false,
    };
    for page in pdfcraft_model::pages(doc) {
        let res = page.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
        // What an unrelated comment draws can't cost it a picture, so it is no reason to refuse.
        if !appearances_can_reach(doc, &page.dict, &res, redacted.contains(&page.obj), &removed) {
            continue;
        }
        walk.budget = DecodeBudget::page();
        walk.appearances(page.obj, &page.dict, &res);
    }
    if walk.uncertain_paint {
        return Err(refused("cleanup cannot establish complete surviving appearance paint use; nothing was applied"));
    }
    if let Some(error) = walk.unread {
        return Err(error);
    }
    if removed.iter().any(|r| walk.shown.contains(r) || walk.dependencies.contains(r)) {
        return Err(refused("an image or form being removed is also used by a surviving annotation appearance; nothing was applied"));
    }
    Ok(())
}

/// Whether the appearances of `page`'s annotations refer to one of `removed`, through anything
/// they hold or, for a stream without /Resources, through the page's `res`. Nothing is decoded: an
/// appearance can only draw what it can reach.
///
/// On a `redacted` page `res` no longer lists what was removed, so there a stream without
/// /Resources counts as reaching it.
fn appearances_can_reach(doc: &Document, page: &Dict, res: &Dict, redacted: bool, removed: &HashSet<u32>) -> bool {
    let mut pending: Vec<Object> = Vec::new();
    for annot in annots_of(doc, page) {
        if let Some(annot) = doc.resolve(&annot).as_dict() {
            pending.extend([b"AP", b"MK"].into_iter().filter_map(|key| annot.get(key).cloned()));
        }
    }
    let mut seen = HashSet::new();
    let mut with_page = false;
    while let Some(value) = pending.pop() {
        match value {
            Object::Ref(r) => {
                if removed.contains(&r.num) {
                    return true;
                }
                if seen.insert(r) {
                    pending.push((*doc.get(r)).clone());
                }
            }
            Object::Array(items) => pending.extend(items.iter().cloned()),
            Object::Dict(dict) => pending.extend(dict.iter().map(|(_, value)| value.clone())),
            Object::Stream(s) => {
                let own = s.dict.get(b"Resources").is_some_and(|o| doc.resolve(o).as_dict().is_some());
                if !own && !with_page && !is_image(doc, &s.dict) {
                    if redacted {
                        return true;
                    }
                    with_page = true;
                    pending.push(Object::Dict(res.clone()));
                }
                pending.extend(s.dict.iter().map(|(_, value)| value.clone()));
            }
            _ => {}
        }
    }
    false
}

/// Every object from `value` to what it leads to ([`reference_chain`]), refused when that is too far to follow.
pub(crate) fn whole_chain(doc: &Document, value: &Object) -> Result<Vec<ObjRef>, RedactError> {
    let chain = reference_chain(doc, value);
    if chain.last().is_some_and(|last| matches!(&*doc.get(*last), Object::Ref(_))) {
        return Err(refused("a picture is named through more references than can be followed"));
    }
    Ok(chain)
}

/// A thumbnail needs no /Subtype, but it has a size.
fn is_image(doc: &Document, dict: &Dict) -> bool {
    named(doc, dict, b"Subtype", b"Image") || !dict.contains(b"Subtype") && dict.contains(b"Width") && dict.contains(b"Height")
}

/// Whether the entry `key` of `dict` is the name `name`, written there or in an object of its own.
fn named(doc: &Document, dict: &Dict, key: &[u8], name: &[u8]) -> bool {
    dict.get(key).is_some_and(|value| doc.resolve(value).as_name() == Some(name))
}

fn refused(why: &str) -> RedactError {
    RedactError::Refused(why.into())
}

/// The font text is shown in, kept by `q` and restored by `Q`.
type Font = Option<ObjRef>;

struct Walk<'a> {
    doc: &'a Document,
    /// The numbers of the images drawn, and of their masks and alternates.
    shown: HashSet<u32>,
    /// Streams read, each with the font it starts with and whose resources it draws through.
    seen: HashSet<(ObjRef, Font, ObjRef, bool)>,
    /// What one page's forms, patterns, masks and glyphs may decode to.
    budget: DecodeBudget,
    /// Why some of what the pages draw could not be followed. It matters only if a picture isn't
    /// found, so the walk goes on.
    unread: Option<RedactError>,
    dependencies: HashSet<u32>,
    uncertain_paint: bool,
    /// Pattern entry fonts are not implemented; never silently omit their text.
    in_pattern: bool,
}

impl Walk<'_> {
    fn page(&mut self, index: usize, page: ObjRef, dict: &Dict) {
        self.budget = DecodeBudget::page();
        let res = dict.get(b"Resources").and_then(|r| self.doc.resolve(r).as_dict().cloned()).unwrap_or_default();
        match page_streams(self.doc, dict, index) {
            Ok((_, content)) => {
                // One stream may end inside an operator the next completes.
                let joined = content.join(&b'\n');
                self.content(&joined, page, &res, None, 0);
            }
            Err(error) => self.unsure(error),
        }
        self.appearances(page, dict, &res);
    }

    fn appearances(&mut self, page: ObjRef, dict: &Dict, res: &Dict) {
        for annot in annots_of(self.doc, dict) {
            for appearance in appearance_streams(self.doc, &annot) {
                self.stream(&Object::Ref(appearance), page, res, None, 0);
            }
            // A button's icons, which a viewer builds its appearance from.
            let looks = self.doc.resolve(&annot).as_dict().and_then(|a| a.get(b"MK")).and_then(|mk| self.doc.resolve(mk).as_dict().cloned());
            for icon in looks.iter().flat_map(|mk| [mk.get(b"I"), mk.get(b"RI"), mk.get(b"IX")]).flatten() {
                self.stream(icon, page, res, None, 0);
            }
        }
    }

    fn unsure(&mut self, error: RedactError) {
        self.unread.get_or_insert(error);
    }

    /// What `value` leads to.
    fn target(&mut self, value: &Object) -> Option<ObjRef> {
        whole_chain(self.doc, value).map_err(|error| self.unsure(error)).ok()?.pop()
    }

    /// The stream `value` leads to: an image is shown; a form, pattern cell, mask group or glyph
    /// is read, through its own /Resources or else through `res`, which belong to `holder`.
    fn stream(&mut self, value: &Object, holder: ObjRef, res: &Dict, font: Font, depth: usize) {
        let Some(r) = self.target(value) else { return };
        self.dependencies.insert(r.num);
        let object = self.doc.get(r);
        let Object::Stream(s) = &*object else { return };
        if is_image(self.doc, &s.dict) {
            return self.image(r, &s.dict);
        }
        let own = s.dict.get(b"Resources").and_then(|o| self.doc.resolve(o).as_dict().cloned());
        let holder = if own.is_some() { r } else { holder };
        if !self.seen.insert((r, font, holder, self.in_pattern)) {
            return;
        }
        if depth >= MAX_DEPTH {
            return self.unsure(refused("forms, patterns, masks or glyphs are nested deeper than can be followed"));
        }
        // Strictly: what a damaged stream still gives may end before it draws the picture.
        match self.budget.decode_strict(self.doc, s) {
            Ok(data) => self.content(&data, holder, own.as_ref().unwrap_or(res), font, depth + 1),
            Err(error) => self.unsure(error.into()),
        }
    }

    /// An image is shown with its masks, and one of its alternates may be shown for it. Those have
    /// none of their own.
    fn image(&mut self, image: ObjRef, dict: &Dict) {
        if !self.shown.insert(image.num) {
            return;
        }
        let alternates = dict.get(b"Alternates").map(|a| self.doc.resolve(a));
        let alternates = alternates.iter().filter_map(|a| a.as_array()).flatten().map(|a| self.doc.resolve(a));
        let alternates: Vec<Object> = alternates.filter_map(|a| a.as_dict().and_then(|a| a.get(b"Image").cloned())).collect();
        // A stream SMask takes precedence even if its later decoding fails. Only a
        // non-stream SMask falls through to Mask, matching the pinned renderer.
        let effective = dict
            .get(b"SMask")
            .filter(|p| matches!(&*self.doc.resolve(p), Object::Stream(_)))
            .or_else(|| dict.get(b"Mask").filter(|p| matches!(&*self.doc.resolve(p), Object::Stream(_))));
        for part in effective.into_iter().chain(&alternates) {
            if let Some(part) = self.target(part) {
                self.shown.insert(part.num);
            }
        }
    }

    fn content(&mut self, data: &[u8], holder: ObjRef, res: &Dict, mut font: Font, depth: usize) {
        let entry = |doc: &Document, category: &[u8], name: Option<&[u8]>| res_dict(doc, res, category).get(name?).cloned();
        let mut saved = Vec::new();
        // Only a single nondegenerate rectangle in an unchanged coordinate/clip
        // context is established here. Other paths require a fuller interpreter.
        let mut path = 0u8; // 0: empty, 1: rectangle, 2: unestablished
        let mut simple_context = depth == 0;
        let (mut mask, mut fill, mut stroke): (Option<Object>, Option<Object>, Option<Object>) = (None, None, None);
        // The codes each font shows here, read once the content is.
        let mut text: HashMap<ObjRef, HashSet<u8>> = HashMap::new();
        let mut ops = pdfcraft_content::ops(data);
        for op in ops.by_ref() {
            match op.op.as_slice() {
                b"q" => {
                    if saved.len() >= MAX_DEPTH {
                        self.uncertain_paint = true;
                        return;
                    }
                    saved.push((font, mask.clone(), fill.clone(), stroke.clone()));
                }
                b"Q" => {
                    if let Some(state) = saved.pop() {
                        (font, mask, fill, stroke) = state;
                    } else {
                        self.uncertain_paint = true;
                    }
                }
                b"g" | b"rg" | b"k" | b"cs" => fill = None,
                b"G" | b"RG" | b"K" | b"CS" => stroke = None,
                b"re" => {
                    let rectangle = op.operands.len() == 4
                        && (0..4).all(|i| op.num(i).is_some_and(|n| n.is_finite()))
                        && op.num(2).is_some_and(|n| n != 0.0)
                        && op.num(3).is_some_and(|n| n != 0.0);
                    path = if path == 0 && rectangle { 1 } else { 2 };
                }
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" => path = 2,
                b"n" => path = 0,
                b"cm" | b"W" | b"W*" => simple_context = false,
                b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                    let filling = !matches!(op.op.as_slice(), b"S" | b"s");
                    let stroking = !matches!(op.op.as_slice(), b"f" | b"F" | b"f*");
                    let fill = fill.as_ref().filter(|_| filling);
                    let stroke = stroke.as_ref().filter(|_| stroking);
                    if mask.is_some() || fill.is_some() || stroke.is_some() {
                        if path == 1 && simple_context && op.operands.is_empty() {
                            self.paint(mask.as_ref(), fill, stroke, holder, res, depth);
                        } else {
                            self.uncertain_paint = true;
                        }
                    }
                    // Painting ends the path, independently of q/Q.
                    path = 0;
                }
                b"sh" => {
                    if mask.is_some() {
                        self.uncertain_paint = true;
                    }
                }
                b"BI" => {
                    if mask.is_some() || fill.is_some() || stroke.is_some() {
                        self.uncertain_paint = true;
                    }
                }
                b"Do" => {
                    if mask.is_some() || fill.is_some() || stroke.is_some() {
                        self.uncertain_paint = true;
                    }
                    match entry(self.doc, b"XObject", op.last_name()) {
                        Some(drawn) => self.stream(&drawn, holder, res, font, depth),
                        // A reader may look for it in the resources of whatever drew this.
                        None if depth > 0 => self.unsure(refused("a form draws something its resources don't list")),
                        None => {}
                    }
                }
                b"scn" | b"SCN" => {
                    let selected = entry(self.doc, b"Pattern", op.last_name());
                    if op.is("scn") {
                        fill = selected;
                    } else {
                        stroke = selected;
                    }
                }
                b"Tf" => font = entry(self.doc, b"Font", op.name_back(1)).and_then(|f| self.font(&f)),
                b"gs" => {
                    let Some(state) = entry(self.doc, b"ExtGState", op.last_name()) else { continue };
                    if let Some(set) = gs_font_object(self.doc, &state) {
                        font = self.font(&set);
                    }
                    let state = self.doc.resolve(&state);
                    if let Some(value) = state.as_dict().and_then(|s| s.get(b"SMask")) {
                        let value = self.doc.resolve(value);
                        mask = value.as_dict().and_then(|m| m.get(b"G")).cloned();
                        if mask.is_none() && value.as_name() != Some(b"None") {
                            self.uncertain_paint = true;
                        }
                    }
                }
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    if mask.is_some() || fill.is_some() || stroke.is_some() {
                        self.uncertain_paint = true;
                    }
                    if self.in_pattern && font.is_none() {
                        self.uncertain_paint = true;
                    }
                    if let Some(font) = font {
                        text.entry(font).or_default().extend(codes(&op));
                    }
                }
                _ => {}
            }
        }
        if ops.skipped() > 0 {
            self.unsure(refused("content has bytes that can't be read, so whether it shows a removed thumbnail can't be told"));
        }
        for (font, codes) in text {
            self.glyphs(font, &codes, holder, res, depth);
        }
    }

    /// Follow only established paint. Pattern cells start without a known font;
    /// text relying on unsupported entry state must refuse transactionally.
    fn paint(&mut self, mask: Option<&Object>, fill: Option<&Object>, stroke: Option<&Object>, holder: ObjRef, res: &Dict, depth: usize) {
        if let Some(mask) = mask {
            self.stream(mask, holder, res, None, depth);
        }
        let previous = self.in_pattern;
        self.in_pattern = true;
        for program in [fill, stroke].into_iter().flatten() {
            self.stream(program, holder, res, None, depth);
        }
        self.in_pattern = previous;
    }

    /// `value` if it is a Type 3 font, the only kind whose text can show a picture.
    fn font(&mut self, value: &Object) -> Font {
        if !self.doc.resolve(value).as_dict().is_some_and(|f| named(self.doc, f, b"Subtype", b"Type3")) {
            return None;
        }
        let font = self.target(value);
        if font.is_none() {
            // `unlink_type3` gave every font listed directly an object of its own.
            self.unsure(refused("a Type 3 font is written inside a resource dictionary, not as an object of its own"));
        }
        font
    }

    /// The glyphs of the Type 3 font that `codes` show.
    fn glyphs(&mut self, font: ObjRef, codes: &HashSet<u8>, holder: ObjRef, res: &Dict, depth: usize) {
        let object = self.doc.get(font);
        let Some(dict) = object.as_dict() else { return };
        let names = match type3_code_to_glyph(self.doc, dict) {
            Ok(names) => names,
            Err(error) => return self.unsure(error),
        };
        let programs = res_dict(self.doc, dict, b"CharProcs");
        let own = dict.get(b"Resources").and_then(|o| self.doc.resolve(o).as_dict().cloned());
        let (holder, res) = own.as_ref().map_or((holder, res), |own| (font, own));
        for program in codes.iter().filter_map(|code| programs.get(names[usize::from(*code)].as_deref()?)) {
            self.stream(program, holder, res, None, depth);
        }
    }
}

/// The character codes a text-showing operator shows.
fn codes(op: &Op) -> Vec<u8> {
    match op.operands.last() {
        Some(Object::Array(parts)) => parts.iter().filter_map(Object::as_string).flat_map(|s| s.bytes.iter().copied()).collect(),
        Some(shown) => shown.as_string().map(|s| s.bytes.to_vec()).unwrap_or_default(),
        None => Vec::new(),
    }
}
