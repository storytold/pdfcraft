use std::sync::Arc;

use super::{
    DecodeBudget, Dict, Document, HashMap, HashSet, MAX_DEPTH, Matrix, Metrics, ObjRef, Object, Op, Pieces, Rc, RedactError, Scope, is_vertical, num,
    overlaps, page_streams, res_dict, type3_glyph_shift,
};

/// Drop every `replaced` name of the XObject resources `xo` that the rewritten `content` no
/// longer draws, so a full-rewrite save stops reaching the original image or form it named. A
/// name still drawn is kept: by a surviving `Do` (the same image shown again outside a mark), or
/// by a form without /Resources of its own, which draws through `xo` too. Such forms are read
/// within `budget`, what is left of the page's allowance ([`resource_ops`]). Fails, as the cleanup
/// of the fonts and properties these forms draw with does, when that can't be told: such a form
/// doesn't decode (an image codec or a /Filter it can't run, say) or runs past `budget` (for the
/// fonts' cleanup, an allowance of its own when no Type 3 font is listed), the walk passes
/// 2,000,000 operators, or the parser can't read all of such a form or of `content`.
/// Corrupt data in such a form is read, tolerantly, up to the damage, which may be nothing.
pub(crate) fn prune(doc: &Document, budget: &mut DecodeBudget, xo: &mut Dict, replaced: &[Vec<u8>], content: &[Vec<u8>]) -> Result<(), RedactError> {
    if replaced.is_empty() {
        return Ok(());
    }
    let res = Dict::from_iter([(b"XObject".to_vec(), Object::Dict(xo.clone()))]);
    let ops = resource_ops(doc, budget, &res, content)?;
    let drawn: HashSet<&[u8]> = ops.iter().filter(|op| op.is("Do")).filter_map(Op::last_name).collect();
    for n in replaced {
        if !drawn.contains(n.as_slice()) {
            xo.remove(n);
        }
    }
    Ok(())
}

/// The XObject names of the resource dictionary `xo` that `content` draws: directly, or through
/// a form that has no /Resources of its own (such a form draws through its caller's). Each such
/// form is read once, however many names are asked about, with its `/DecodeParms` given by
/// reference. The flag says whether some of what `content` draws could not be read (a form that
/// will not decode, or nesting past the limit), so a name missing from the set may still be drawn.
/// Operators are read one at a time, since only the `Do`s matter: no stream's are held whole, and
/// each form is decoded only in its turn.
fn names_content_draws(doc: &Document, content: &[Vec<u8>], xo: &Dict) -> (HashSet<Vec<u8>>, bool) {
    let mut drawn = HashSet::new();
    let mut seen = HashSet::new();
    let joined = Pieces::join(content);
    // What is still to read, each with its depth: `content` itself (`None`), then the forms it draws.
    let mut pending: Vec<(Option<ObjRef>, usize)> = vec![(None, 0)];
    // A form that will not decode makes the answer uncertain, but it does not stop the forms
    // already queued from being read: a name drawn only inside one of those need not be unknown.
    let mut unknown = false;
    while let Some((form, depth)) = pending.pop() {
        let data = match form {
            None => std::borrow::Cow::Borrowed(joined.data()),
            Some(r) => {
                let obj = doc.get(r);
                let Object::Stream(s) = &*obj else { continue };
                match doc.with_direct_parms(s).decoded() {
                    Ok(data) => std::borrow::Cow::Owned(data),
                    Err(_) => {
                        unknown = true;
                        continue;
                    }
                }
            }
        };
        for op in pdfcraft_content::ops(&data).filter(|op| op.is("Do")) {
            let Some(n) = op.last_name() else { continue };
            if !drawn.insert(n.to_vec()) {
                continue;
            }
            let Some(r) = xo.get(n).and_then(Object::as_ref) else { continue };
            let obj = doc.get(r);
            let Object::Stream(s) = &*obj else { continue };
            // A /Resources that isn't a dictionary (null, or a missing object) is no resources of
            // its own, as for `resource_ops` and the interpreter.
            if s.dict.name(b"Subtype") != Some(b"Form")
                || s.dict.get(b"Resources").is_some_and(|r| doc.resolve(r).as_dict().is_some())
                || !seen.insert(r)
            {
                continue;
            }
            if depth < MAX_DEPTH {
                pending.push((Some(r), depth + 1));
            } else {
                unknown = true;
            }
        }
    }
    (drawn, unknown)
}

/// Whether any of `drawn` (from [`names_content_draws`]) draws `name`: `None` when none is known to and
/// one could not be read in full.
fn any_draws(drawn: &[(HashSet<Vec<u8>>, bool)], name: &[u8]) -> Option<bool> {
    if drawn.iter().any(|(names, _)| names.contains(name)) {
        Some(true)
    } else if drawn.iter().any(|(_, unknown)| *unknown) {
        None
    } else {
        Some(false)
    }
}

/// Every page-tree node with a /Resources of its own, and the pages that draw through it (the
/// nearest such node above a page, or the page itself). Cycles are cut as in
/// `pdfcraft_model::pages`. The flag is false when a node was reached twice (listed under two
/// parents, or in a cycle) or the walk stopped early: a page may then draw through a holder it
/// isn't listed under.
fn resource_holders(doc: &Document) -> (Vec<(ObjRef, Vec<ObjRef>)>, bool) {
    let mut holders: Vec<(ObjRef, Vec<ObjRef>)> = Vec::new();
    let mut whole = true;
    let Some(top) = doc.root().and_then(|root| doc.get(root).as_dict().and_then(|d| d.reference(b"Pages"))) else { return (holders, whole) };
    let mut seen = HashSet::new();
    let mut stack: Vec<(ObjRef, Option<usize>)> = vec![(top, None)];
    while let Some((node, mut holder)) = stack.pop() {
        if !seen.insert(node) || seen.len() > 1_000_000 {
            whole = false;
            continue;
        }
        let obj = doc.get(node);
        let Some(d) = obj.as_dict() else { continue };
        if d.contains(b"Resources") {
            holders.push((node, Vec::new()));
            holder = Some(holders.len() - 1);
        }
        let is_pages = d.name(b"Type") == Some(b"Pages") || (d.contains(b"Kids") && d.name(b"Type") != Some(b"Page"));
        if is_pages {
            let kids = d.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned()).unwrap_or_default();
            stack.extend(kids.iter().filter_map(Object::as_ref).map(|k| (k, holder)));
        } else if let Some(h) = holder.and_then(|i| holders.get_mut(i)) {
            h.1.push(node);
        }
    }
    (holders, whole)
}

/// Unlink the image and form XObjects nothing draws from the page-tree resource dictionaries
/// that still name them: Delete Image and Replace Image take an image off the page but leave it
/// listed there, and so in a full-rewrite save. A name stays when anything that draws through the
/// dictionary uses it ([`names_drawn`]), and a dictionary whose use can't be told is left as it
/// is, as is every one when a page is listed twice in the page tree. A dictionary that loses an
/// entry is replaced by a private copy on its node, as in [`unlink_doomed`]. Returns how many
/// names went.
pub(crate) fn unlink_undrawn(doc: &mut Document) -> Result<usize, RedactError> {
    let index: HashMap<ObjRef, usize> = pdfcraft_model::pages(doc).iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let (holders, whole) = resource_holders(doc);
    if !whole {
        return Ok(0);
    }
    let mut n = 0;
    for (node, users) in holders {
        let Some(mut res) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()) else {
            continue;
        };
        let mut xo = res_dict(doc, &res, b"XObject");
        let listed: Vec<Vec<u8>> = xo
            .iter()
            .filter(|(_, v)| {
                v.as_ref().is_some_and(|r| matches!(&*doc.get(r), Object::Stream(s) if matches!(s.dict.name(b"Subtype"), Some(b"Image" | b"Form"))))
            })
            .map(|(name, _)| name.to_vec())
            .collect();
        if listed.is_empty() {
            continue;
        }
        let mut pruned = false;
        // A form that goes may have been all that drew another name: look again while names go.
        for _ in 0..MAX_DEPTH {
            let Some(drawn) = names_drawn(doc, &res, &users, &index) else { break };
            let mut gone = 0;
            for name in listed.iter().filter(|name| !drawn.contains(*name)) {
                gone += usize::from(xo.remove(name).is_some());
            }
            if gone == 0 {
                break;
            }
            n += gone;
            pruned = true;
            res.set(b"XObject".to_vec(), Object::Dict(xo.clone()));
        }
        if pruned {
            doc.update_dict(node, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
        }
    }
    Ok(n)
}

/// Every name used with `Do` by what draws through `res`, the resource dictionary of `pages`:
/// their content, their annotations' appearances, and every form, tiling pattern, Type 3 glyph
/// and soft mask those can reach, with /Resources of their own or not. A name such a stream
/// doesn't define is looked up in the resources of whatever draws it, up to the page's, so a `Do`
/// anywhere in there may draw from `res`. Going by name keeps more than it must, never less.
/// Each stream is read once, against one budget. `None` when that can't be told: a page or
/// stream that won't decode, or the budget spent.
fn names_drawn(doc: &Document, res: &Dict, pages: &[ObjRef], index: &HashMap<ObjRef, usize>) -> Option<HashSet<Vec<u8>>> {
    let mut drawn = HashSet::new();
    let mut note = |data: &[u8]| {
        for op in pdfcraft_content::parse(data).ops.iter().filter(|op| op.is("Do")) {
            if let Some(name) = op.last_name() {
                drawn.insert(name.to_vec());
            }
        }
    };
    // Streams still to read, and resource dictionaries still to look through.
    let mut streams: Vec<ObjRef> = Vec::new();
    let mut dicts: Vec<Dict> = vec![res.clone()];
    let mut read_appearances = AppearancesRead::default();
    for page in pages {
        let dict = doc.get(*page).as_dict().cloned().unwrap_or_default();
        let (_, content) = page_streams(doc, &dict, index.get(page).copied().unwrap_or(0)).ok()?;
        // One stream may end with a name its `Do` begins the next with: read them as one.
        note(Pieces::join(&content).data());
        // Every annotation's, drawn or not: a name one draws stays.
        appearances(doc, &dict, false, &mut read_appearances, |look| {
            streams.push(look);
            Some(())
        });
    }
    let mut budget = DecodeBudget::page();
    let mut read = HashSet::new();
    let mut looked = 0;
    loop {
        while let Some(dict) = dicts.get(looked) {
            let (found, fonts) = drawn_through(doc, dict);
            looked += 1;
            streams.extend(found);
            // Type 3 fonts' own resources, each look charged like a form so fonts naming each
            // other can't go round for ever.
            for font_res in fonts {
                if !budget.enter_form() {
                    return None;
                }
                dicts.push(font_res);
            }
        }
        let Some(r) = streams.pop() else { break };
        if !read.insert(r) {
            continue;
        }
        let obj = doc.resolve(&Object::Ref(r));
        let Object::Stream(s) = &*obj else { continue };
        if !budget.enter_form() {
            return None;
        }
        note(&budget.decode_strict(doc, s).ok()?);
        if let Some(own) = s.dict.get(b"Resources").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()) {
            dicts.push(own);
        }
    }
    Some(drawn)
}

/// What [`appearances`] has read already, across the pages of one walk.
#[derive(Default)]
struct AppearancesRead {
    /// `/Annots` arrays and annotations held by reference.
    annots: HashSet<ObjRef>,
    /// Dictionaries of appearances by state held by reference.
    states: HashSet<ObjRef>,
}

/// Gives `found` the appearance streams of a page's annotations: each of /N, /R and /D, which is
/// an appearance or a dictionary of them by state. With `drawn_only`, only those a viewer or
/// printer draws: of annotations it draws ([`annotation_drawn`]), and of a dictionary of /N or /R
/// states only the one the annotation's `/AS` names. A printer alone draws an annotation that is
/// NoView with Print set, and only its /N, which a `/BBox` with no area places nowhere. An
/// `/Annots` array, annotation or dictionary of states that `read` holds already is passed over,
/// so many pages or annotations sharing one are read once. Stops, with `None`, when `found` does.
fn appearances(doc: &Document, page: &Dict, drawn_only: bool, read: &mut AppearancesRead, mut found: impl FnMut(ObjRef) -> Option<()>) -> Option<()> {
    let Some(annots) = page.get(b"Annots") else { return Some(()) };
    if annots.as_ref().is_some_and(|r| !read.annots.insert(r)) {
        return Some(());
    }
    let annots = doc.resolve(annots);
    for annot in annots.as_array().map(Vec::as_slice).unwrap_or_default() {
        if annot.as_ref().is_some_and(|r| !read.annots.insert(r)) {
            continue;
        }
        let annot = doc.resolve(annot);
        let Some(annot) = annot.as_dict() else { continue };
        if drawn_only && !annotation_drawn(doc, annot) {
            continue;
        }
        let Some(ap) = annot.get(b"AP").map(|ap| doc.resolve(ap)) else { continue };
        let Some(ap) = ap.as_dict() else { continue };
        let printed_only = drawn_only && int_at(doc, annot, b"F").is_some_and(|f| f & NO_VIEW != 0);
        // Only these are shown; a private key holds nothing a viewer draws. A printer draws /N.
        let looks: &[&[u8]] = if printed_only { &[b"N"] } else { &[b"N", b"R", b"D"] };
        for (key, look) in looks.iter().filter_map(|k| ap.get(k).map(|look| (*k, look))) {
            let held = doc.resolve(look);
            match (look.as_ref(), &*held) {
                (Some(r), Object::Stream(_)) => {
                    if !printed_only || placed_bbox(doc, r) {
                        found(r)?;
                    }
                }
                // Of /N or /R states the one `/AS` names is drawn, as the print path picks it;
                // none when there is no `/AS`.
                (_, Object::Dict(states)) if drawn_only && key != b"D" => {
                    let state = annot.get(b"AS").and_then(|s| annotation_value(doc, s));
                    let Some(r) = state.as_deref().and_then(Object::as_name).and_then(|s| states.get(s)).and_then(Object::as_ref) else {
                        continue;
                    };
                    if !printed_only || placed_bbox(doc, r) {
                        found(r)?;
                    }
                }
                (r, Object::Dict(states)) => {
                    if r.is_some_and(|r| !read.states.insert(r)) {
                        continue;
                    }
                    for r in states.iter().filter_map(|(_, v)| v.as_ref()) {
                        found(r)?;
                    }
                }
                _ => {}
            }
        }
    }
    Some(())
}

/// Whether a viewer or a printer draws the annotation `annot`, as the renderer and the print path
/// read its flags (`/F`) and `/Subtype`: neither draws one that is Hidden (bit 2), a pop-up, or
/// Invisible (bit 1) and of a type that isn't standard, and a viewer doesn't draw one that is
/// NoView (bit 6), which only a printer draws, with Print (bit 3) set. Nor does either draw one
/// without a `/Rect` of four numbers to place its appearance in, and one with no area shows
/// nothing, so neither counts.
fn annotation_drawn(doc: &Document, annot: &Dict) -> bool {
    const INVISIBLE: i64 = 1;
    const HIDDEN: i64 = 2;
    const PRINT: i64 = 4;
    let flags = int_at(doc, annot, b"F").unwrap_or(0);
    let subtype = name_at(doc, annot, b"Subtype");
    let standard = subtype.as_deref().is_some_and(|s| crate::ANNOTATION_SUBTYPES.contains(&s));
    flags & HIDDEN == 0
        && subtype.as_deref() != Some(b"Popup")
        && (flags & INVISIBLE == 0 || standard)
        && (flags & NO_VIEW == 0 || flags & PRINT != 0)
        && placed_rect(doc, annot).is_some_and(|[x0, y0, x1, y1]| x0 != x1 && y0 != y1)
}

/// An annotation flag (`/F`, bit 6): a viewer doesn't draw the annotation; a printer does, with
/// Print (bit 3) set too.
const NO_VIEW: i64 = 32;

/// Whether the appearance stream `r`, through its `/Matrix`, has a `/BBox` with some area, as the
/// print path reads it to place the stream on the annotation's rectangle: one with none, or none
/// of four numbers, is printed nowhere.
fn placed_bbox(doc: &Document, r: ObjRef) -> bool {
    let form = doc.resolve(&Object::Ref(r));
    let Some(form) = form.as_dict() else { return false };
    let numbers =
        |k: &[u8]| -> Option<Vec<f64>> { Some(doc.resolve(form.get(k)?).as_array()?.iter().filter_map(|x| doc.resolve(x).as_f64()).collect()) };
    let Some([x0, y0, x1, y1]) = numbers(b"BBox").and_then(|b| <[f64; 4]>::try_from(b).ok()) else { return false };
    let m = numbers(b"Matrix").and_then(|m| <[f64; 6]>::try_from(m).ok()).map(Matrix).unwrap_or_default();
    let [x0, y0, x1, y1] = m.bbox([x0, y0, x1, y1]);
    x1 - x0 > 0.0 && y1 - y0 > 0.0
}

/// `annot`'s `/Rect` as the print path reads it: four finite numbers, the array and each number
/// read through up to 64 references ([`annotation_value`]), so a rectangle it prints is one this
/// counts as drawn.
fn placed_rect(doc: &Document, annot: &Dict) -> Option<[f64; 4]> {
    let rect = annotation_value(doc, annot.get(b"Rect")?)?;
    let [x0, y0, x1, y1] = rect.as_array()?.as_slice() else { return None };
    let number = |v: &Object| annotation_value(doc, v)?.as_f64().filter(|v| v.is_finite());
    Some([number(x0)?, number(y0)?, number(x1)?, number(y1)?])
}

/// `value` read through at most 64 references, as the print path reads an annotation's values
/// (ISO 32000-2 §7.3.10 lets an indirect object hold a reference); a longer chain, or a cycle,
/// is unusable.
fn annotation_value(doc: &Document, value: &Object) -> Option<Arc<Object>> {
    let mut value = Arc::new(value.clone());
    let mut seen = HashSet::new();
    while let Object::Ref(reference) = &*value {
        if seen.len() == 64 || !seen.insert(*reference) {
            return None;
        }
        value = doc.get(*reference);
    }
    Some(value)
}

/// The form XObjects the pages draw ([`forms_pages_draw`]).
#[derive(Default)]
pub(crate) struct FormsDrawn {
    /// Forms a page paints whenever it is shown: drawn with `Do` from its content, or shown as
    /// one of its annotations' appearances, and the forms those draw with `Do` in turn.
    pub(crate) painted: HashSet<ObjRef>,
    /// Streams reached only through a tiling pattern, a soft mask's group or a Type 3 font's glyphs
    /// that some content selects (`scn`, `gs`, `Tf`). Selecting one paints nothing by itself, and
    /// what is painted with it isn't followed, so such a stream may or may not be shown. The
    /// pattern cells and glyph procedures themselves are among them.
    pub(crate) selected: HashSet<ObjRef>,
    /// XObjects other than forms (images) that a page paints with `Do`, whose bytes it shows as
    /// samples, and the images they are shown with ([`image_parts`]).
    pub(crate) images: HashSet<ObjRef>,
    /// Why what the pages draw can't all be told, where that was first so. What the sets hold
    /// was read all the same.
    pub(crate) unread: Option<String>,
    /// The objects, by number, not yet found among `painted` or `images`: the walk ends when none
    /// is left. `None` reads all the pages draw, and stops at the first thing that can't be read.
    seeking: Option<HashSet<u32>>,
}

impl FormsDrawn {
    /// Whether all that was sought is found.
    fn done(&self) -> bool {
        self.seeking.as_ref().is_some_and(HashSet::is_empty)
    }

    /// `shown` is painted: it needn't be sought any longer.
    fn found(&mut self, shown: &[ObjRef]) {
        if let Some(seeking) = &mut self.seeking {
            for r in shown {
                seeking.remove(&r.num);
            }
        }
    }
}

/// The form XObjects some page draws (#7922), from its content, its annotations' appearances and
/// the forms, tiling patterns, soft masks and Type 3 glyphs those draw in turn ([`FormWalk`]),
/// sorted into those it paints and those it only selects. A page with no resources anywhere is
/// read too, for its annotations' appearances, of those annotations a viewer or printer draws.
/// [`FormsDrawn::unread`] says when that can't all be told: a page listed twice in the page tree,
/// a stream that won't decode or that the parser can't read all of, or the budget spent. With
/// `seeking`, some objects by number, the walk goes on past what it can't read, and ends once a
/// page was found to paint each of them: nothing it hasn't read could change that.
pub(crate) fn forms_pages_draw(doc: &Document, seeking: Option<HashSet<u32>>) -> FormsDrawn {
    let mut forms = FormsDrawn { seeking, ..FormsDrawn::default() };
    let pages: Vec<ObjRef> = pdfcraft_model::pages(doc).iter().map(|p| p.obj).collect();
    let index: HashMap<ObjRef, usize> = pages.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let (holders, whole) = resource_holders(doc);
    if !whole {
        forms.unread = Some(CANT_TELL.into());
        if forms.seeking.is_none() {
            return forms;
        }
    }
    let mut groups: Vec<(Dict, Vec<ObjRef>)> = Vec::new();
    let mut covered = HashSet::new();
    for (node, users) in holders {
        if users.is_empty() {
            continue;
        }
        let res = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
        covered.extend(users.iter().copied());
        groups.push((res, users));
    }
    let bare: Vec<ObjRef> = pages.into_iter().filter(|p| !covered.contains(p)).collect();
    if !bare.is_empty() {
        groups.push((Dict::default(), bare));
    }
    for (res, users) in groups {
        FormWalk::new(doc, &res, &mut forms).pages(&users, &index);
        if forms.done() || (forms.seeking.is_none() && forms.unread.is_some()) {
            break;
        }
    }
    forms
}

/// Why [`forms_pages_draw`] refuses: what the pages draw can't all be read.
pub(crate) const CANT_TELL: &str = "which content streams the pages still draw can't be told (a page listed twice, a stream that won't decode or can't all be read, or too much to read), so a redacted page's original content can't be proven gone";

/// `r` and every object along the chain of objects that are nothing but a reference to the next,
/// as [`Document::resolve`] follows it: the last is what the renderer reads.
pub(crate) fn chain(doc: &Document, r: ObjRef) -> Vec<ObjRef> {
    let mut found = vec![r];
    let mut next = r;
    while let Object::Ref(n) = &*doc.get(next) {
        if found.len() > MAX_DEPTH || found.contains(n) {
            break;
        }
        found.push(*n);
        next = *n;
    }
    found
}

/// The other images the image `dict` is shown with: what masks it (its `/SMask`, and a `/Mask` that
/// is an image), and its `/Alternates`, which a viewer may show in its place. With each, the
/// objects on the way to it that are only a reference to the next.
pub(crate) fn image_parts(doc: &Document, dict: &Dict) -> Vec<ObjRef> {
    let list = dict.get(b"Alternates").map(|a| doc.resolve(a));
    let list = list.as_deref().and_then(Object::as_array).map(Vec::as_slice).unwrap_or_default();
    let alternates = list.iter().filter_map(|a| doc.resolve(a).as_dict().and_then(|a| a.reference(b"Image")));
    let masks = [&b"SMask"[..], b"Mask"].into_iter().filter_map(|key| dict.reference(key));
    masks.chain(alternates).flat_map(|r| chain(doc, r)).collect()
}

/// The name `key` of `dict`, written in place or by reference, as the renderer reads it.
fn name_at(doc: &Document, dict: &Dict, key: &[u8]) -> Option<Vec<u8>> {
    dict.get(key).and_then(|v| doc.resolve(v).as_name().map(<[u8]>::to_vec))
}

/// The integer `key` of `dict`, written in place or by reference.
fn int_at(doc: &Document, dict: &Dict, key: &[u8]) -> Option<i64> {
    dict.get(key).and_then(|v| doc.resolve(v).as_int())
}

/// The resource names one content stream uses to draw another: with `Do`, as a pattern colour
/// (`scn`, `SCN`), as a font (`Tf`, for a Type 3 font's glyphs) and as a graphics state (`gs`, for
/// its soft mask's group and the font its `/Font` selects).
#[derive(Default)]
struct Uses {
    xobjects: HashSet<Vec<u8>>,
    patterns: HashSet<Vec<u8>>,
    fonts: HashSet<Vec<u8>>,
    states: HashSet<Vec<u8>>,
}

impl Uses {
    /// What `data` uses, and whether the parser can read all of it: bytes it skips, or an inline
    /// image whose end is a guess, may hide a name the renderer reads.
    fn of(data: &[u8]) -> (Self, bool) {
        let parsed = pdfcraft_content::parse(data);
        let whole = parsed.skipped == 0 && parsed.ambiguous_images == 0;
        let mut uses = Self::default();
        for op in &parsed.ops {
            let (set, name) = match op.op.as_slice() {
                b"Do" => (&mut uses.xobjects, op.last_name()),
                b"scn" | b"SCN" => (&mut uses.patterns, op.operands.last().and_then(Object::as_name)),
                b"Tf" => (&mut uses.fonts, op.operands.len().checked_sub(2).and_then(|i| op.name(i))),
                b"gs" => (&mut uses.states, op.last_name()),
                _ => continue,
            };
            set.extend(name.map(<[u8]>::to_vec));
        }
        (uses, whole)
    }
}

/// The lists of one resource dictionary that [`FormWalk`] looks names up in, each resolved once
/// for the dictionary rather than for every stream that draws from it.
struct ResourceLists {
    xobjects: Dict,
    patterns: Dict,
    fonts: Dict,
    states: Dict,
}

impl ResourceLists {
    fn of(doc: &Document, res: &Dict) -> Self {
        Self {
            xobjects: res_dict(doc, res, b"XObject"),
            patterns: res_dict(doc, res, b"Pattern"),
            fonts: res_dict(doc, res, b"Font"),
            states: res_dict(doc, res, b"ExtGState"),
        }
    }
}

/// `o`, or the object it references: one written in place is read where it is, not copied.
fn in_place<'o>(doc: &Document, o: &'o Object, held: &'o mut Option<Arc<Object>>) -> &'o Object {
    match o {
        Object::Ref(_) => held.insert(doc.resolve(o)),
        _ => o,
    }
}

/// The most references [`FormWalk`] queues, each walk.
const MAX_QUEUED: usize = 1 << 20;

/// [`forms_pages_draw`] for the pages that draw through one resource dictionary. Each name a
/// stream uses is looked up where that stream draws from, as the interpreter reads it: its own
/// /Resources, or, with none, those of what draws it (a Type 3 glyph: its font's, then those).
/// So a name nothing uses in a dictionary keeps nothing, though a stream drawing from another
/// dictionary uses the same name there. Each page's content is decoded within that page's own
/// allowance, as Apply reads a page it redacts. Within one walk each stream those draw is decoded
/// once, and walked once for each dictionary it draws from and each of [`FormsDrawn`]'s sets it
/// counts towards, all charged to the walk's own budget (a page's). Each resource dictionary the
/// pages draw through gets its own walk and budget, so a form many such dictionaries draw is
/// decoded once for each: the work is bounded per dictionary, not for the document as a whole.
struct FormWalk<'a> {
    doc: &'a Document,
    /// The resource dictionaries streams draw from, the pages' first.
    scopes: Vec<Rc<ResourceLists>>,
    /// The dictionary each stream or Type 3 font has in `scopes`: `None` with no /Resources of
    /// its own.
    owned: HashMap<ObjRef, Option<usize>>,
    /// Streams still to visit, each with the dictionary of what draws it, and whether it is
    /// reached only through a selection ([`FormsDrawn::selected`]).
    pending: Vec<(ObjRef, usize, bool)>,
    visited: HashSet<(ObjRef, usize, bool)>,
    uses: HashMap<ObjRef, Rc<Uses>>,
    /// References queued so far ([`MAX_QUEUED`]).
    queued: usize,
    budget: DecodeBudget,
    forms: &'a mut FormsDrawn,
    /// The page (by its place in the document) whose drawing is being read, and the stream it
    /// reaches that is, if any: what a refusal names.
    at: (usize, Option<ObjRef>),
    /// The first page each stream queued was reached from.
    reached_from: HashMap<ObjRef, usize>,
}

impl<'a> FormWalk<'a> {
    fn new(doc: &'a Document, res: &Dict, forms: &'a mut FormsDrawn) -> Self {
        let (owned, pending, visited, uses, reached_from) = Default::default();
        let scopes = vec![Rc::new(ResourceLists::of(doc, res))];
        Self { doc, scopes, owned, pending, visited, uses, queued: 0, budget: DecodeBudget::page(), forms, at: (0, None), reached_from }
    }

    /// Walk what `pages` draw.
    fn pages(mut self, pages: &[ObjRef], index: &HashMap<ObjRef, usize>) {
        if self.walk(pages, index).is_none() {
            self.unread();
        }
    }

    /// Note that what the page at `at` draws can't be told, naming it and the stream it reaches
    /// that couldn't be read. `None` when the walk is to stop there.
    fn unread(&mut self) -> Option<()> {
        if self.forms.unread.is_none() {
            let (page, stream) = self.at;
            let what =
                stream.map_or_else(|| "its content".to_string(), |s| format!("object {} {} R, which it draws or selects,", s.num, s.generation));
            self.forms.unread = Some(format!(
                "what page {} draws can't be told: {what} won't decode, can't all be read, or is past what one walk reads, so a redacted page's original content can't be proven gone",
                page + 1
            ));
        }
        self.forms.seeking.is_some().then_some(())
    }

    /// [`Self::pages`]: `None` when it stops before the end, with `at` where.
    fn walk(&mut self, pages: &[ObjRef], index: &HashMap<ObjRef, usize>) -> Option<()> {
        let doc = self.doc;
        let mut read = AppearancesRead::default();
        for page in pages {
            self.at = (index.get(page).copied().unwrap_or(0), None);
            let dict = doc.get(*page).as_dict().cloned().unwrap_or_default();
            // One stream may end with a name its `Do` begins the next with: read them as one.
            let (used, whole) = page_streams(doc, &dict, self.at.0).map(|(_, content)| Uses::of(Pieces::join(&content).data())).unwrap_or_default();
            if !whole {
                self.unread()?;
            }
            self.follow(0, &used, false)?;
            // An annotation nothing draws keeps nothing: if a viewer shows it after all, it shows
            // the redacted copy.
            appearances(doc, &dict, true, &mut read, |look| self.reach(look, 0, false))?;
            if self.forms.done() {
                return Some(());
            }
        }
        while let Some((r, outer, selected)) = self.pending.pop() {
            if !self.visited.insert((r, outer, selected)) {
                continue;
            }
            self.at = (self.reached_from.get(&r).copied().unwrap_or(self.at.0), Some(r));
            let obj = doc.resolve(&Object::Ref(r));
            let Object::Stream(s) = &*obj else { continue };
            if !self.budget.enter_form() {
                return None;
            }
            let used = match self.uses.get(&r) {
                Some(used) => Rc::clone(used),
                None => {
                    let (used, whole) = self.budget.decode_strict(doc, s).map(|data| Uses::of(&data)).unwrap_or_default();
                    if !whole {
                        self.unread()?;
                    }
                    let used = Rc::new(used);
                    self.uses.insert(r, Rc::clone(&used));
                    used
                }
            };
            let scope = s.dict.get(b"Resources").and_then(|own| self.own(r, own)).unwrap_or(outer);
            self.follow(scope, &used, selected)?;
            if self.forms.done() {
                return Some(());
            }
        }
        Some(())
    }

    /// Note the image (or other XObject that isn't a form) `r`, with the images it is shown with.
    /// It draws nothing further.
    fn image(&mut self, r: ObjRef, selected: bool) -> Option<()> {
        let mut shown = chain(self.doc, r);
        if let Object::Stream(s) = &*self.doc.resolve(&Object::Ref(r)) {
            shown.extend(image_parts(self.doc, &s.dict));
        }
        // Charged as `reach` charges: many streams can draw one image with a long list.
        self.queued = self.queued.saturating_add(shown.len());
        if self.queued > MAX_QUEUED {
            return None;
        }
        if selected {
            self.forms.selected.extend(shown);
        } else {
            self.forms.found(&shown);
            self.forms.images.extend(shown);
        }
        Some(())
    }

    /// Note the stream `r`, drawn from `scope`, and queue it.
    fn reach(&mut self, r: ObjRef, scope: usize, selected: bool) -> Option<()> {
        // Each reference queued is charged, so many streams naming one large list can't make
        // the walk go on for ever.
        self.queued += 1;
        if self.queued > MAX_QUEUED {
            return None;
        }
        // An object that is only a reference to the stream stands for it: each along the chain
        // is noted, and the stream at its end is what is read.
        let chain = chain(self.doc, r);
        let end = chain.last().copied().unwrap_or(r);
        if selected {
            self.forms.selected.extend(chain);
        } else {
            self.forms.found(&chain);
            self.forms.painted.extend(chain);
        }
        self.reached_from.entry(end).or_insert(self.at.0);
        self.pending.push((end, scope, selected));
        Some(())
    }

    /// The place in `scopes` of `res`, the /Resources `owner` has, read once for each owner:
    /// `None` when it isn't a dictionary, which is no resources of its own.
    fn own(&mut self, owner: ObjRef, res: &Object) -> Option<usize> {
        if let Some(&place) = self.owned.get(&owner) {
            return place;
        }
        let res = self.doc.resolve(res);
        let place = res.as_dict().map(|res| {
            self.scopes.push(Rc::new(ResourceLists::of(self.doc, res)));
            self.scopes.len() - 1
        });
        self.owned.insert(owner, place);
        place
    }

    /// Queue what a stream drawing from `scope` draws with `used`, and note the forms among it.
    /// What a pattern, soft mask or font draws is reached only through a selection, as is all
    /// that a stream already reached that way (`selected`) draws. Only the entries `used` names
    /// are read.
    fn follow(&mut self, scope: usize, used: &Uses, selected: bool) -> Option<()> {
        let doc = self.doc;
        let Some(res) = self.scopes.get(scope).map(Rc::clone) else { return Some(()) };
        let stream_where = |r: ObjRef, test: &dyn Fn(&Dict) -> bool| matches!(&*doc.resolve(&Object::Ref(r)), Object::Stream(s) if test(&s.dict));
        for r in used.xobjects.iter().filter_map(|n| res.xobjects.get(n)).filter_map(Object::as_ref) {
            if stream_where(r, &|d| name_at(doc, d, b"Subtype").as_deref() == Some(b"Form")) {
                self.reach(r, scope, selected)?;
            } else if stream_where(r, &|_| true) {
                self.image(r, selected)?;
            }
        }
        for r in used.patterns.iter().filter_map(|n| res.patterns.get(n)).filter_map(Object::as_ref) {
            if stream_where(r, &|d| int_at(doc, d, b"PatternType") == Some(1)) {
                self.reach(r, scope, true)?;
            }
        }
        let mut selected_fonts: Vec<&Object> = used.fonts.iter().filter_map(|n| res.fonts.get(n)).collect();
        // A graphics state can select a font too, as `/Font [font size]`, with no `Tf`.
        let mut state_fonts: Vec<Object> = Vec::new();
        for gs in used.states.iter().filter_map(|n| res.states.get(n)) {
            let mut held = None;
            let Some(gs) = in_place(doc, gs, &mut held).as_dict() else { continue };
            let mask = gs.get(b"SMask").map(|m| doc.resolve(m));
            if let Some(r) = mask.as_ref().and_then(|m| m.as_dict()).and_then(|m| m.reference(b"G")) {
                self.reach(r, scope, true)?;
            }
            let font = gs.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_array().and_then(|a| a.first().cloned()));
            state_fonts.extend(font);
        }
        selected_fonts.extend(&state_fonts);
        for f in selected_fonts {
            let mut held = None;
            let Some(font) = in_place(doc, f, &mut held).as_dict().filter(|f| name_at(doc, f, b"Subtype").as_deref() == Some(b"Type3")) else {
                continue;
            };
            // The glyphs look names up in the font's /Resources, or with none, in `scope`.
            let glyphs = match (font.get(b"Resources"), f.as_ref()) {
                (None, _) => scope,
                (Some(own), Some(owner)) => self.own(owner, own).unwrap_or(scope),
                // A font written in place has no number to hold its dictionary by: each look is a
                // new one, charged like a form so fonts naming each other can't go round for ever.
                (Some(own), None) => match doc.resolve(own).as_dict() {
                    None => scope,
                    Some(own) => {
                        if !self.budget.enter_form() {
                            return None;
                        }
                        self.scopes.push(Rc::new(ResourceLists::of(doc, own)));
                        self.scopes.len() - 1
                    }
                },
            };
            let procs = font.get(b"CharProcs").map(|c| doc.resolve(c));
            for r in procs.as_deref().and_then(Object::as_dict).into_iter().flat_map(|p| p.iter().filter_map(|(_, v)| v.as_ref())) {
                self.reach(r, glyphs, true)?;
            }
        }
        Some(())
    }
}

/// The content streams the resource dictionary `res` lists: its form XObjects, its tiling
/// patterns, its Type 3 fonts' glyph procedures and its soft masks' groups. Then the /Resources
/// of those Type 3 fonts, which their glyphs look names up in first. An object that holds only a
/// reference stands for what it names, as the renderer reads it.
fn drawn_through(doc: &Document, res: &Dict) -> (Vec<ObjRef>, Vec<Dict>) {
    let is_stream = |r: &ObjRef| matches!(&*doc.resolve(&Object::Ref(*r)), Object::Stream(_));
    let mut found: Vec<ObjRef> = Vec::new();
    let mut fonts: Vec<Dict> = Vec::new();
    for (_, x) in res_dict(doc, res, b"XObject").iter() {
        found.extend(
            x.as_ref().filter(|_| matches!(&*doc.resolve(x), Object::Stream(s) if name_at(doc, &s.dict, b"Subtype").as_deref() == Some(b"Form"))),
        );
    }
    for (_, p) in res_dict(doc, res, b"Pattern").iter() {
        found.extend(p.as_ref().filter(|_| matches!(&*doc.resolve(p), Object::Stream(s) if int_at(doc, &s.dict, b"PatternType") == Some(1))));
    }
    for (_, f) in res_dict(doc, res, b"Font").iter() {
        let font = doc.resolve(f);
        let Some(font) = font.as_dict().filter(|f| name_at(doc, f, b"Subtype").as_deref() == Some(b"Type3")) else { continue };
        let procs = font.get(b"CharProcs").map(|c| doc.resolve(c)).and_then(|c| c.as_dict().cloned()).unwrap_or_default();
        found.extend(procs.iter().filter_map(|(_, v)| v.as_ref()).filter(is_stream));
        fonts.extend(font.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()));
    }
    for (_, g) in res_dict(doc, res, b"ExtGState").iter() {
        let gs = doc.resolve(g);
        let mask = gs.as_dict().and_then(|g| g.get(b"SMask")).map(|m| doc.resolve(m));
        found.extend(mask.as_ref().and_then(|m| m.as_dict()).and_then(|m| m.reference(b"G")).filter(is_stream));
    }
    (found, fonts)
}

/// Unlink the XObjects a rewrite dropped or replaced (`doomed`) from every page-tree resource
/// dictionary that still names them. The rewritten page has its own pruned /Resources, but the
/// originals stay reachable, and so stay in a full-rewrite save, when:
/// - the page inherited its /Resources from a /Pages node, which still lists them;
/// - several pages share one resource dictionary, and another page still refers to it;
/// - a form without /Resources drew them through the page's dictionary.
///
/// An entry goes unless a page that draws through that dictionary still draws the name (the same
/// image shown on another page, or again outside a mark). A dictionary that loses an entry is
/// replaced by a private copy on its node, so a dictionary object shared with other nodes is
/// left as it is for them. Retired properties are likewise unlinked only when none of the
/// holder's pages or inheriting forms names them. Fails closed when use cannot be determined.
/// A doomed XObject or retired property list is matched under every generation the document reads
/// it by ([`with_aliases`]).
pub(crate) fn unlink_doomed(doc: &mut Document, doomed: &[ObjRef], retired_properties: &[Object]) -> Result<(), RedactError> {
    crate::type3::unlink_type3(doc)?;
    if doomed.is_empty() && retired_properties.is_empty() {
        return Ok(());
    }
    let doomed = with_aliases(doc, doomed);
    let retired_properties = &with_property_aliases(doc, retired_properties);
    let (holders, _) = resource_holders(doc);
    let index: HashMap<ObjRef, usize> = pdfcraft_model::pages(doc).iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let holder_nodes: Vec<ObjRef> = holders.iter().map(|(node, _)| *node).collect();
    for (node, users) in holders {
        let Some(mut res) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()) else {
            continue;
        };
        let mut xo = res_dict(doc, &res, b"XObject");
        let names: Vec<Vec<u8>> = xo.iter().filter(|(_, v)| v.as_ref().is_some_and(|r| doomed.contains(&r))).map(|(n, _)| n.to_vec()).collect();
        let properties = res_dict(doc, &res, b"Properties");
        let property_names: Vec<Vec<u8>> = properties.iter().filter(|(_, v)| retired_properties.contains(v)).map(|(n, _)| n.to_vec()).collect();
        if names.is_empty() && property_names.is_empty() {
            continue;
        }
        let mut contents = Vec::with_capacity(users.len());
        // Which page each content is, where the page tree lists it.
        let mut numbers = Vec::with_capacity(users.len());
        for user in &users {
            let page = doc.get(*user).as_dict().cloned().unwrap_or_default();
            let at = index.get(user).copied();
            // A page whose content cannot be read may still draw the name: fail closed.
            contents.push(page_streams(doc, &page, at.unwrap_or(0))?.1);
            numbers.push(at.map(|at| at + 1));
        }
        let mut pruned = false;
        // What each page draws through this dictionary, worked out once for all the names.
        let drawn: Vec<_> =
            if names.is_empty() { Vec::new() } else { contents.iter().map(|content| names_content_draws(doc, content, &xo)).collect() };
        for n in names {
            match any_draws(&drawn, &n) {
                Some(true) => {}
                Some(false) => {
                    xo.remove(&n);
                    pruned = true;
                }
                // A page sharing these resources draws through them forms that can't all be read.
                None => {
                    let reason = "a form it draws through resources shared with what was removed can't all be read".to_string();
                    let page = drawn.iter().zip(&numbers).find(|((_, unknown), _)| *unknown).and_then(|(_, page)| *page);
                    return Err(match page {
                        Some(page) => RedactError::PageRefused { page, reason },
                        None => RedactError::Refused(reason),
                    });
                }
            }
        }
        if pruned {
            res.set(b"XObject".to_vec(), Object::Dict(xo));
        }
        pruned |= prune_retired_properties(doc, &mut res, &property_names, &contents, &numbers)?;
        if pruned {
            doc.update_dict(node, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
        }
    }
    // A surviving form can own the same old resource dictionary as a rewritten page. Its
    // unused descriptions and doomed XObjects remain reachable too, even after every page
    // holder is cleaned.
    unlink_from_forms(doc, &holder_nodes, &doomed, retired_properties)?;
    Ok(())
}

/// `refs`, and every other reference that reads the same object: in a repaired file whose
/// cross-reference row and object header give different generations, cos reads the object under
/// either (#1143), so a resource may name it under the one the redaction didn't see. A generation
/// the document doesn't accept for that number reads as null and names nothing, so it isn't added.
pub(crate) fn with_aliases(doc: &Document, refs: &[ObjRef]) -> HashSet<ObjRef> {
    let mut all = HashSet::with_capacity(refs.len());
    for r in refs {
        all.insert(*r);
        let accepted = doc.accepted_generations(r.num);
        if accepted.contains(&r.generation) {
            all.extend(accepted.into_iter().map(|generation| ObjRef::new(r.num, generation)));
        }
    }
    all
}

/// `retired`, and for each reference among them the same reference under every other generation
/// the document reads its object by ([`with_aliases`]), so a resource naming a removed property
/// list under its other generation is matched too.
fn with_property_aliases(doc: &Document, retired: &[Object]) -> Vec<Object> {
    let mut all = retired.to_vec();
    for value in retired {
        if let Object::Ref(r) = value {
            for alias in with_aliases(doc, &[*r]) {
                let alias = Object::Ref(alias);
                if !all.contains(&alias) {
                    all.push(alias);
                }
            }
        }
    }
    all
}

/// Retire only properties removed from a rewritten scope, preserving names still used by any
/// content sharing this holder. Different pages' streams must never be concatenated together.
/// `pages` are the (1-based) pages whose content `contents` are, in order, named when theirs
/// refuses; a form's content has none, nor a page the page tree doesn't list.
fn prune_retired_properties(
    doc: &Document,
    res: &mut Dict,
    names: &[Vec<u8>],
    contents: &[Vec<Vec<u8>>],
    pages: &[Option<usize>],
) -> Result<bool, RedactError> {
    if names.is_empty() {
        return Ok(false);
    }
    let mut used = HashSet::new();
    for (i, content) in contents.iter().enumerate() {
        // Each is one page's content or one form's, with the allowance of a page.
        let ops = resource_ops(doc, &mut DecodeBudget::page(), res, content).map_err(|e| match pages.get(i).copied().flatten() {
            Some(page) => e.on_page(page),
            None => e,
        })?;
        for op in ops {
            if matches!(op.op.as_slice(), b"BDC" | b"DP")
                && let Some(name) = op.last_name()
            {
                used.insert(name.to_vec());
            }
        }
    }
    let mut properties = res_dict(doc, res, b"Properties");
    let mut pruned = false;
    for name in names {
        if !used.contains(name) {
            pruned |= properties.remove(name).is_some();
        }
    }
    if pruned {
        if properties.is_empty() {
            res.remove(b"Properties");
        } else {
            res.set(b"Properties".to_vec(), Object::Dict(properties));
        }
    }
    Ok(pruned)
}

/// Unlink retired properties and `doomed` XObjects from the resources of the forms reachable from
/// the page-tree `holders`, each unless the form's own content (or a form inheriting its
/// resources) still uses the name. Fails closed when that cannot be determined.
fn unlink_from_forms(doc: &mut Document, holders: &[ObjRef], doomed: &HashSet<ObjRef>, retired: &[Object]) -> Result<(), RedactError> {
    if retired.is_empty() && doomed.is_empty() {
        return Ok(());
    }
    let mut pending: Vec<Dict> = holders
        .iter()
        .filter_map(|r| doc.get(*r).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()))
        .collect();
    let mut seen = HashSet::new();
    while let Some(resources) = pending.pop() {
        for (_, value) in res_dict(doc, &resources, b"XObject").iter() {
            let Some(reference) = value.as_ref() else { continue };
            if !seen.insert(reference) {
                continue;
            }
            if seen.len() > 1_000_000 {
                return Err(RedactError::Refused("the forms the document's resources draw are more than can be followed".into()));
            }
            let object = doc.get(reference);
            let Object::Stream(form) = &*object else { continue };
            if form.dict.name(b"Subtype") != Some(b"Form") {
                continue;
            }
            let Some(mut res) = form.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()) else { continue };
            let names: Vec<Vec<u8>> =
                res_dict(doc, &res, b"Properties").iter().filter(|(_, value)| retired.contains(value)).map(|(name, _)| name.to_vec()).collect();
            let mut xo = res_dict(doc, &res, b"XObject");
            let doomed_names: Vec<Vec<u8>> =
                xo.iter().filter(|(_, v)| v.as_ref().is_some_and(|r| doomed.contains(&r))).map(|(n, _)| n.to_vec()).collect();
            if names.is_empty() && doomed_names.is_empty() {
                pending.push(res);
                continue;
            }
            let data = doc.with_direct_parms(form).decoded()?;
            let mut pruned = prune_doomed_xobjects(doc, std::slice::from_ref(&data), &mut xo, &doomed_names)?;
            if pruned {
                res.set(b"XObject".to_vec(), Object::Dict(xo));
            }
            pruned |= prune_retired_properties(doc, &mut res, &names, &[vec![data]], &[])?;
            if pruned {
                doc.update_dict(reference, |d| d.set(b"Resources".to_vec(), Object::Dict(res.clone())))?;
            }
            pending.push(res);
        }
    }
    Ok(())
}

fn prune_doomed_xobjects(doc: &Document, content: &[Vec<u8>], xo: &mut Dict, doomed_names: &[Vec<u8>]) -> Result<bool, RedactError> {
    let mut pruned = false;
    if doomed_names.is_empty() {
        return Ok(false);
    }
    let drawn = [names_content_draws(doc, content, xo)];
    for name in doomed_names {
        match any_draws(&drawn, name) {
            Some(true) => {}
            Some(false) => pruned |= xo.remove(name).is_some(),
            None => {
                return Err(RedactError::Refused("a form that may still draw what was removed draws forms that can't all be read".into()));
            }
        }
    }
    Ok(pruned)
}

/// The clip that hides everything inside each region: one even-odd clip per region (a big
/// rectangle with the region cut out), in the current user space. Returns `None` when the CTM
/// can't be inverted (nothing is painted then anyway).
pub(super) fn clip_out(rects: &[[f64; 4]], ctm: &Matrix, around: [f64; 4]) -> Option<Vec<Op>> {
    let inv = ctm.invert()?;
    let mut ops = Vec::new();
    let big = [around[0] - 10.0, around[1] - 10.0, around[2] + 10.0, around[3] + 10.0];
    for r in rects.iter().filter(|r| overlaps(**r, around, 0.0)) {
        let outer = [(big[0], big[1]), (big[2], big[1]), (big[2], big[3]), (big[0], big[3])];
        let inner = [(r[0], r[1]), (r[0], r[3]), (r[2], r[3]), (r[2], r[1])];
        for poly in [outer, inner] {
            for (k, (x, y)) in poly.iter().enumerate() {
                let (u, v) = inv.apply(*x, *y);
                ops.push(Op::new(if k == 0 { "m" } else { "l" }, vec![num(u), num(v)]));
            }
            ops.push(Op::new("h", vec![]));
        }
        ops.push(Op::new("W*", vec![]));
        ops.push(Op::new("n", vec![]));
    }
    Some(ops)
}

/// The operators of `content`, and of every form without /Resources of its own that it draws
/// through `res`, nested ones too: what draws with these resources. Each such form is read once,
/// with its `/DecodeParms` given by reference, its decoded bytes charged to `budget`, so the
/// cleanups of one page that walk the same forms spend one allowance between them (all but the
/// fonts' cleanup when no Type 3 font is listed, which has one of its own). An error
/// when that can't all be read: the parser can't read all of `content` or of such a form, the walk
/// passes 2,000,000 operators, or such a form doesn't decode or runs past `budget`. Operators are
/// read one at a time, so the walk stops at one past the limit rather than holding them all.
pub(crate) fn resource_ops(doc: &Document, budget: &mut DecodeBudget, res: &Dict, content: &[Vec<u8>]) -> Result<Vec<Op>, RedactError> {
    const MAX_OPS: usize = 2_000_000;
    let joined = Pieces::join(content);
    let mut read = pdfcraft_content::ops(joined.data());
    let mut ops: Vec<Op> = read.by_ref().take(MAX_OPS + 1).collect();
    // Under the limit the reader ran to the end, so `skipped` counts all of it.
    if read.skipped() > 0 || ops.len() > MAX_OPS {
        return Err(RedactError::Refused(
            "content that draws with its resources has bytes that can't be read, or more than 2,000,000 operators".into(),
        ));
    }
    let xobjects = res_dict(doc, res, b"XObject");
    let mut seen = HashSet::new();
    let mut cursor = 0;
    while cursor < ops.len() {
        let op = &ops[cursor];
        if op.is("Do")
            && let Some(r) = op.last_name().and_then(|n| xobjects.get(n)).and_then(Object::as_ref)
            && seen.insert(r)
            && let Object::Stream(s) = &*doc.get(r)
            && s.dict.name(b"Subtype") == Some(b"Form")
            && s.dict.get(b"Resources").is_none_or(|r| doc.resolve(r).as_dict().is_none())
        {
            // Past what the page may read where the budget refused it; a form that doesn't decode
            // says why.
            let refused = budget.refused();
            let data = budget
                .decode(&doc.with_direct_parms(s))
                .map_err(|e| if budget.refused() > refused { RedactError::past_allowance(e) } else { e.into() })?;
            let mut read = pdfcraft_content::ops(&data);
            ops.extend(read.by_ref().take((MAX_OPS + 1).saturating_sub(ops.len())));
            // `seen` gains at most one form for each `Do` in `ops`, so this bounds it too.
            if ops.len() > MAX_OPS || read.skipped() > 0 {
                return Err(RedactError::Refused(
                    "a form without resources of its own has bytes that can't be read, or takes what draws with those resources past 2,000,000 operators".into(),
                ));
            }
        }
        cursor += 1;
    }
    Ok(ops)
}

pub(crate) fn prune_properties(doc: &Document, budget: &mut DecodeBudget, res: &mut Dict, content: &[Vec<u8>]) -> Result<Vec<Object>, RedactError> {
    let mut properties = res_dict(doc, res, b"Properties");
    if properties.is_empty() {
        return Ok(Vec::new());
    }
    let mut retired = Vec::new();
    let ops = resource_ops(doc, budget, res, content)?;
    let names: Vec<Vec<u8>> = properties.iter().map(|(n, _)| n.to_vec()).collect();
    for name in names {
        if !ops.iter().any(|op| matches!(op.op.as_slice(), b"BDC" | b"DP") && op.last_name() == Some(&name))
            && let Some(value) = properties.remove(&name)
        {
            retired.push(value);
        }
    }
    if properties.is_empty() {
        res.remove(b"Properties");
    } else {
        res.set(b"Properties".to_vec(), Object::Dict(properties));
    }
    Ok(retired)
}

pub(super) fn prune_form_resources(doc: &Document, budget: &mut DecodeBudget, res: &mut Dict, content: &[Vec<u8>]) -> Result<(), RedactError> {
    let ops = resource_ops(doc, budget, res, content)?;
    let mut xo = res_dict(doc, res, b"XObject");
    let names: Vec<Vec<u8>> = xo.iter().map(|(n, _)| n.to_vec()).collect();
    for name in names {
        if !ops.iter().any(|op| op.is("Do") && op.last_name() == Some(&name)) {
            xo.remove(&name);
        }
    }
    res.set(b"XObject".to_vec(), Object::Dict(xo));
    Ok(())
}

/// What an ExtGState's `/Font` sets: metrics, vertical writing, size and a Type 3 font matrix's skew and translation.
pub(super) type ExtGStateFont = (Rc<Metrics>, bool, f64, Option<Matrix>);

/// The font, writing direction and size an ExtGState's `/Font [font size]` entry sets, as `Tf`
/// would (ISO 32000-2 §8.4.5); `None` when `name` sets no font. The metrics are cached apart from
/// the fonts `Tf` names, so an ExtGState name can never be taken for a font resource name (a name
/// can hold any byte, `#00` included).
pub(super) fn extgstate_font(
    doc: &Document,
    scope: &mut Scope<'_>,
    ext_gstates: &Dict,
    name: &[u8],
    fallback: &Rc<Metrics>,
) -> Option<ExtGStateFont> {
    let state = doc.resolve(ext_gstates.get(name)?).as_dict().cloned()?;
    let entry = doc.resolve(state.get(b"Font")?).as_array().cloned()?;
    let [font, size] = entry.as_slice() else { return None };
    let size = doc.resolve(size).as_f64()?;
    let (metrics, vertical, _, glyph_shift) = match scope.gs_fonts.get(name) {
        Some(f) => f.clone(),
        None => {
            let font_dict = doc.resolve(font).as_dict().cloned();
            let m = font_dict.as_ref().map(|d| Rc::new(Metrics::from_dict(doc, d))).unwrap_or_else(|| fallback.clone());
            let f = (m, font_dict.as_ref().is_some_and(|d| is_vertical(doc, d)), false, font_dict.as_ref().and_then(|d| type3_glyph_shift(doc, d)));
            scope.gs_fonts.insert(name.to_vec(), f.clone());
            f
        }
    };
    Some((metrics, vertical, size, glyph_shift))
}

/// Drop every `/Pattern` entry this scope saw selected but no surviving painting operator drew
/// with. The `scn` that selected it stays in the content, so the page names a pattern its
/// resources no longer hold; nothing surviving paints with that colour, and
/// `a_page_whose_pruned_pattern_is_still_selected_renders` pins that the page still renders and
/// that operators after the stale selector still draw. A pattern's cell is a content stream of its own which
/// this pass does not enter, so a pattern whose only painting was redacted would otherwise keep
/// its drawing -- text included -- in the saved file (#3647). A pattern some surviving paint
/// still uses, or one the scope never saw, is left alone.
/// `/Pattern` may be an indirect object like any other value, so it is resolved: reading the
/// reference itself as a dictionary found none and pruned nothing, leaving the cell in the file.
/// What is written back is a dictionary of this page's own, so pruning never reaches through a
/// `/Pattern` dictionary another page shares. The pattern objects dropped are added to `pruned`,
/// for [`unlink_pruned_patterns`].
pub(crate) fn prune_patterns(doc: &Document, res: &mut Dict, seen: &[Vec<u8>], painted: &[Vec<u8>], pruned: &mut Vec<ObjRef>) -> usize {
    let Some(mut pat) = res.get(b"Pattern").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()) else { return 0 };
    let mut dropped = 0;
    for n in seen {
        if !painted.contains(n)
            && let Some(value) = pat.get(n)
        {
            // Every object along the reference chain: a name can lead to a reference-valued
            // object whose value is the cell, and the cell is what must not stay reachable.
            let mut next = value.as_ref();
            for _ in 0..MAX_DEPTH {
                let Some(reference) = next else { break };
                pruned.push(reference);
                next = match &*doc.get(reference) {
                    Object::Ref(r) => Some(*r),
                    _ => None,
                };
            }
            pat.remove(n);
            dropped += 1;
        }
    }
    if dropped > 0 {
        if pat.is_empty() {
            res.remove(b"Pattern");
        } else {
            res.set(b"Pattern".to_vec(), Object::Dict(pat));
        }
    }
    dropped
}

/// Unlink the patterns a page's rewrite pruned (`pruned`) from page-tree nodes whose
/// `/Resources` no page inherits any more: a full save keeps whatever Root still reaches, so a
/// `/Pages` node above the page that still names the cell would keep it in the file. That happens
/// when the page's nearest holder was retired but a holder further up, which it shadowed, still
/// names the pattern. A holder some page still inherits from is left alone; whatever stays
/// reachable is checked by `pattern_guard`, which refuses a retained cell it cannot prove safe.
/// When any node's `/Parent` disagrees with where the `/Kids` tree puts it (or the root has
/// one), which holder a page inherits from is ambiguous and a node may be reached only through
/// `/Parent`, so nothing is unlinked and the guard, which follows `/Parent` too, decides.
pub(crate) fn unlink_pruned_patterns(doc: &mut Document, pruned: &[ObjRef]) -> Result<(), RedactError> {
    if pruned.is_empty() {
        return Ok(());
    }
    let pruned: HashSet<ObjRef> = pruned.iter().copied().collect();
    let Some(top) = doc.root().and_then(|root| doc.get(root).as_dict().and_then(|d| d.reference(b"Pages"))) else { return Ok(()) };
    // Every node with a /Resources of its own, and whether any page inherits from it (it is the
    // nearest holder above a page, or the page itself). Cycles are cut as in `unlink_doomed`.
    let mut holders: Vec<(ObjRef, bool)> = Vec::new();
    let mut seen = HashSet::new();
    let mut consistent = true;
    let mut stack: Vec<(ObjRef, Option<ObjRef>, Option<usize>)> = vec![(top, None, None)];
    seen.insert(top);
    while let Some((node, parent, mut holder)) = stack.pop() {
        let obj = doc.get(node);
        let Some(d) = obj.as_dict() else { continue };
        // Every node's /Parent must be the node /Kids reached it from, and the root has none.
        // A node reached only through a /Parent link is then impossible here; when the links
        // disagree, the guard inspects every node they reach instead. A /Parent that is not a
        // reference (a direct dictionary, written inline by a full save) never agrees.
        let agrees = match d.get(b"Parent") {
            None => parent.is_none(),
            Some(Object::Ref(r)) => Some(*r) == parent,
            Some(_) => false,
        };
        if !agrees {
            consistent = false;
            break;
        }
        if d.contains(b"Resources") {
            holders.push((node, false));
            holder = Some(holders.len() - 1);
        }
        let is_pages = d.name(b"Type") == Some(b"Pages") || (d.contains(b"Kids") && d.name(b"Type") != Some(b"Page"));
        if is_pages {
            // Borrowed, not copied: a /Kids array can be shared by many hostile nodes.
            let kids_object = d.get(b"Kids").map(|k| doc.resolve(k));
            for kid in kids_object.as_deref().and_then(Object::as_array).into_iter().flatten().filter_map(Object::as_ref) {
                // A node reached twice (a shared /Kids entry or a cycle) has a /Parent that agrees
                // with at most one of the nodes above it.
                if !seen.insert(kid) || seen.len() > 1_000_000 {
                    consistent = false;
                    break;
                }
                stack.push((kid, Some(node), holder));
            }
            if !consistent {
                break;
            }
        } else if let Some(h) = holder.and_then(|i| holders.get_mut(i)) {
            h.1 = true;
        }
    }
    if !consistent {
        return Ok(());
    }
    for (node, inherited) in holders {
        if inherited {
            continue;
        }
        let Some(mut res) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()) else {
            continue;
        };
        let mut pat = res_dict(doc, &res, b"Pattern");
        let names: Vec<Vec<u8>> = pat.iter().filter(|(_, v)| v.as_ref().is_some_and(|r| pruned.contains(&r))).map(|(n, _)| n.to_vec()).collect();
        if names.is_empty() {
            continue;
        }
        for n in &names {
            pat.remove(n);
        }
        if pat.is_empty() {
            res.remove(b"Pattern");
        } else {
            res.set(b"Pattern".to_vec(), Object::Dict(pat));
        }
        // A private copy on this node: the dictionary object may be shared with other nodes.
        doc.update_dict(node, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    }
    Ok(())
}
