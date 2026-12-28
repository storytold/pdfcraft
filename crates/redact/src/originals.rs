//! What a redacted page no longer draws: its original content streams (#7922), and the images and
//! forms the redaction cleared, rewrote or dropped (#9795).
//!
//! A page whose content changes gets new stream objects, and the originals stay: another page may
//! still draw them, in its `/Contents` or with `Do`. Such an original stays, with every reference to
//! it. Anything else that names an original -- a private catalog key, a structure element's `/Stm`,
//! a resource name nothing draws, `/PieceInfo` -- would have a full save write the unredacted bytes.
//! Once the other steps have run, those references are pointed at the redacted copy, or removed
//! when there is none, and a second walk proves that no original is left for a full save to write.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::RedactError;
use crate::interp::{chain, image_parts, with_aliases};

/// Deeper than the parser reads objects written in place (128), so only an object built in
/// memory is refused.
const MAX_DIRECT_DEPTH: usize = 256;

/// The originals by number (a reference under another accepted generation names the same object),
/// each with the redacted copy its references are pointed at, or `None` when they are removed.
type Copies = HashMap<u32, Option<ObjRef>>;

/// `replaced` pairs each original content stream of a redacted page with its redacted copy.
/// `doomed` are the original images and forms the redaction took off a page, and `cleaned` pairs
/// those it replaced with their redacted copies. The images an original was shown with
/// ([`image_parts`]) are originals too, without a copy, as no copy has them.
///
/// An original some page still lists in `/Contents`, or paints ([`crate::interp::forms_pages_draw`]:
/// a form or image with `Do`, each name looked up where the stream using it draws from, a form as
/// an annotation's appearance, or an image with an image that is painted), stays: that page shows
/// what it holds, and is left as it was. Every other reference to an original, from any object a
/// full save writes or from the trailer, is pointed at its copy; with no copy, it is removed, along
/// with a marked-content reference into it and a tag of it as an object. Returns how many of those
/// tags went.
///
/// # Errors
///
/// - [`RedactError::TooDeep`] for an object nested past [`MAX_DIRECT_DEPTH`].
/// - [`RedactError::Refused`] if an original sits where a page could draw it other than through
///   its `/Contents` ([`in_drawn_place`]), no page is known to paint it, and what the pages draw
///   can't be told, or it is reached only through a pattern, soft mask or Type 3 font some content
///   selects (as a form, an image, a tiling pattern's cell or a Type 3 glyph, whatever its
///   dictionary says). An original content stream refuses too when what the pages draw can't be
///   told though one paints it, and when one draws it as an image.
/// - [`RedactError::Tags`] if a tag of a dropped original can't be removed.
/// - [`RedactError::Residue`] if an original is still reachable after its references were pointed
///   at the copy or removed.
pub(crate) fn release(
    doc: &mut Document,
    replaced: &[(ObjRef, ObjRef)],
    doomed: &[ObjRef],
    cleaned: &[(ObjRef, ObjRef)],
) -> Result<usize, RedactError> {
    if replaced.is_empty() && doomed.is_empty() {
        return Ok(0);
    }
    let mut copies = Copies::new();
    for &(original, copy) in replaced.iter().chain(cleaned) {
        // The same original redacted on two pages: either copy holds no more than the page
        // that drew it shows.
        copies.entry(original.num).or_insert(Some(copy));
    }
    for original in doomed {
        copies.entry(original.num).or_insert(None);
        if let Object::Stream(s) = &*doc.get(*original) {
            for part in image_parts(doc, &s.dict) {
                copies.entry(part.num).or_insert(None);
            }
        }
    }
    let listed = page_contents(doc);
    copies.retain(|num, _| !listed.contains(num));
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    let left = |copies: &Copies| -> HashSet<u32> { copies.keys().filter(|num| reachable.contains(num)).copied().collect() };
    let kept = left(&copies);
    if kept.is_empty() {
        return Ok(0);
    }
    // An original still reachable may also be drawn some other way than as a page's /Contents: as a
    // form, an image, an appearance, a tiling pattern's cell or a Type 3 glyph, whatever its
    // dictionary says. What the pages draw is read only when an original sits where that could be,
    // and only now, as it can read every page.
    if in_drawn_place(doc, reachable.iter().copied(), &copies) {
        let contents: HashSet<u32> = replaced.iter().map(|(original, _)| original.num).collect();
        let whole = !kept.is_disjoint(&contents);
        let drawn = crate::interp::forms_pages_draw(doc, (!whole).then_some(kept));
        if whole && let Some(reason) = drawn.unread {
            return Err(RedactError::Refused(reason));
        }
        // An image or form a page paints is what it was. Content drawn as an image is not: the
        // page would show the copy's bytes as other samples.
        let images = drawn.images.iter().map(|r| r.num).filter(|num| !contents.contains(num));
        let painted: HashSet<u32> = drawn.painted.iter().map(|r| r.num).chain(images).collect();
        copies.retain(|num, _| !painted.contains(num));
        let kept = left(&copies);
        if kept.is_empty() {
            return Ok(0);
        }
        if let Some(reason) = drawn.unread {
            return Err(RedactError::Refused(reason));
        }
        // An original reached only through a pattern, soft mask or Type 3 font some page selects
        // may or may not be shown: keeping it could leave the marked text in the file, and
        // pointing it at the copy could change what that page shows. Refuse instead.
        if drawn.selected.iter().chain(&drawn.images).any(|r| kept.contains(&r.num)) {
            return Err(RedactError::Refused(
                "an original content stream, form or image that was redacted is reached only through a pattern, soft mask or Type 3 font that some content selects, or is content drawn as an image, so whether a page shows it can't be told".into(),
            ));
        }
    }
    // A tag of a dropped image or form as an object goes whole, as a removed comment's does.
    let dropped: Vec<ObjRef> =
        left(&copies).into_iter().filter(|num| copies.get(num) == Some(&None)).map(|num| ObjRef::new(num, doc.generation(num))).collect();
    let tags = crate::tags::drop_object_refs(doc, &with_aliases(doc, &dropped))?;
    // The copies too: one nothing reached until now is reached once something names it.
    let nums: HashSet<u32> = reachable.into_iter().chain(copies.values().flatten().map(|copy| copy.num)).collect();
    for num in nums {
        if copies.contains_key(&num) {
            continue;
        }
        let r = ObjRef::new(num, doc.generation(num));
        // Only an object that names an original is copied to be changed.
        if !names(&doc.get(r), &copies, 0)? {
            continue;
        }
        let mut object = (*doc.get(r)).clone();
        if repoint(&mut object, &copies, 0)? {
            doc.set_existing(r, object)?;
        }
    }
    let mut trailer = doc.trailer().clone();
    if repoint_dict(&mut trailer, &copies, 0)? {
        *doc.trailer_mut() = trailer;
    }
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    let left = copies.keys().filter(|num| reachable.contains(num)).count();
    if left > 0 {
        return Err(RedactError::Residue(left));
    }
    Ok(tags)
}

/// Keys under which a dictionary is read as a list of streams by name: a resource dictionary's
/// form XObjects, tiling patterns and Type 3 glyph procedures, and an appearance's states.
const LISTS: [&[u8]; 6] = [b"XObject", b"Pattern", b"CharProcs", b"N", b"R", b"D"];
/// Keys whose value is itself a stream drawn: an appearance, a soft mask's group, what masks an
/// image, and an image's alternate.
const DRAWS: [&[u8]; 7] = [b"N", b"R", b"D", b"G", b"SMask", b"Mask", b"Image"];

/// Whether some reference to an original, in one of the objects `nums`, sits where
/// [`crate::interp::forms_pages_draw`] could find it drawn: as a value of a dictionary read as a
/// list of streams ([`LISTS`]), or of a key that names a drawn stream ([`DRAWS`]). That walk
/// records only references in those places, so when no original is in one it can neither keep
/// nor refuse any, and needn't run: an original that only an orphan page or `/Pages` node lists,
/// say, is pointed at its copy as any other reference is. A dictionary held by reference counts
/// as a list when it is referenced under one of `LISTS`, or as the whole value of another object.
/// An object that is only a reference along a chain to an original names that original wherever
/// it sits, as the renderer follows it. Nesting past [`MAX_DIRECT_DEPTH`] counts as such a place.
fn in_drawn_place(doc: &Document, nums: impl Iterator<Item = u32> + Clone, copies: &Copies) -> bool {
    let mut lists = HashSet::new();
    let mut originals: HashSet<u32> = copies.keys().copied().collect();
    for num in nums.clone() {
        let r = ObjRef::new(num, doc.generation(num));
        let object = doc.get(r);
        if !note_lists(&object, Place::Whole, &mut lists, 0) {
            return true;
        }
        if matches!(&*object, Object::Ref(_)) && chain(doc, r).iter().any(|c| copies.contains_key(&c.num)) {
            originals.insert(num);
        }
    }
    let mut nums = nums;
    nums.any(|num| finds(&doc.get(ObjRef::new(num, doc.generation(num))), lists.contains(&num), &originals, 0))
}

/// Where a value sits in an object.
#[derive(Clone, Copy)]
enum Place<'a> {
    /// The object's whole value.
    Whole,
    /// A dictionary's value under this key.
    Under(&'a [u8]),
    /// An array's element, which no lookup reads as a list.
    Item,
}

/// Note in `lists` each object that `object`, sitting at `place`, references under a key of
/// [`LISTS`] or as its whole value. False when nested past [`MAX_DIRECT_DEPTH`].
fn note_lists(object: &Object, place: Place<'_>, lists: &mut HashSet<u32>, depth: usize) -> bool {
    if depth > MAX_DIRECT_DEPTH {
        return false;
    }
    match object {
        Object::Ref(r) => {
            if matches!(place, Place::Whole) || matches!(place, Place::Under(key) if LISTS.contains(&key)) {
                lists.insert(r.num);
            }
            true
        }
        Object::Array(items) => items.iter().all(|item| note_lists(item, Place::Item, lists, depth + 1)),
        Object::Dict(dict) | Object::Stream(Stream { dict, .. }) => {
            dict.iter().all(|(key, value)| note_lists(value, Place::Under(key.as_slice()), lists, depth + 1))
        }
        _ => true,
    }
}

/// Whether `object` holds a reference to one of `originals` (an original or an object that is only a
/// reference to one) as a value of a list (`list`: `object` is one) or of a key of [`DRAWS`]. True
/// when nested past [`MAX_DIRECT_DEPTH`].
fn finds(object: &Object, list: bool, originals: &HashSet<u32>, depth: usize) -> bool {
    if depth > MAX_DIRECT_DEPTH {
        return true;
    }
    match object {
        Object::Array(items) => items.iter().any(|item| finds(item, false, originals, depth + 1)),
        Object::Dict(dict) | Object::Stream(Stream { dict, .. }) => dict.iter().any(|(k, v)| match v {
            Object::Ref(r) => originals.contains(&r.num) && (list || DRAWS.contains(&k.as_slice())),
            _ => finds(v, LISTS.contains(&k.as_slice()), originals, depth + 1),
        }),
        _ => false,
    }
}

/// The object numbers every page lists in `/Contents`, an indirect array's elements included,
/// each with every object along its chain of references: a page whose `/Contents` names an object
/// that is only a reference to a stream draws that stream.
fn page_contents(doc: &Document) -> HashSet<u32> {
    let mut drawn = HashSet::new();
    for page in pdfcraft_model::pages(doc) {
        let Some(contents) = page.dict.get(b"Contents") else { continue };
        if let Some(r) = contents.as_ref() {
            drawn.extend(chain(doc, r).iter().map(|r| r.num));
        }
        if let Object::Array(list) = &*doc.resolve(contents) {
            for r in list.iter().filter_map(Object::as_ref) {
                drawn.extend(chain(doc, r).iter().map(|r| r.num));
            }
        }
    }
    drawn
}

/// Whether `object`, or what it holds in place, references a key of `copies`.
fn names(object: &Object, copies: &Copies, depth: usize) -> Result<bool, RedactError> {
    if depth > MAX_DIRECT_DEPTH {
        return Err(RedactError::TooDeep);
    }
    Ok(match object {
        Object::Ref(r) => copies.contains_key(&r.num),
        Object::Array(items) => {
            for item in items {
                if names(item, copies, depth + 1)? {
                    return Ok(true);
                }
            }
            false
        }
        Object::Dict(dict) | Object::Stream(Stream { dict, .. }) => {
            for (_, value) in dict.iter() {
                if names(value, copies, depth + 1)? {
                    return Ok(true);
                }
            }
            false
        }
        _ => false,
    })
}

/// Whether `r` names an original without a copy.
fn gone(r: ObjRef, copies: &Copies) -> bool {
    copies.get(&r.num) == Some(&None)
}

/// Points every reference in `object` (and what it holds in place) that names a key of `copies`
/// at its value, or removes it when that is `None`. Returns whether anything changed.
fn repoint(object: &mut Object, copies: &Copies, depth: usize) -> Result<bool, RedactError> {
    if depth > MAX_DIRECT_DEPTH {
        return Err(RedactError::TooDeep);
    }
    let mut changed = false;
    match object {
        Object::Ref(r) => {
            if let Some(copy) = copies.get(&r.num) {
                *object = copy.map_or(Object::Null, Object::Ref);
                changed = true;
            }
        }
        Object::Array(items) => {
            for item in items {
                changed |= repoint(item, copies, depth + 1)?;
            }
        }
        // A marked-content reference into a dropped form goes whole: without its /Stm it would
        // name the page's own content.
        Object::Dict(dict) if dict.contains(b"MCID") && dict.reference(b"Stm").is_some_and(|r| gone(r, copies)) => {
            *object = Object::Null;
            changed = true;
        }
        Object::Dict(dict) | Object::Stream(Stream { dict, .. }) => changed = repoint_dict(dict, copies, depth + 1)?,
        _ => {}
    }
    Ok(changed)
}

/// [`repoint`] for each value of `dict`.
fn repoint_dict(dict: &mut Dict, copies: &Copies, depth: usize) -> Result<bool, RedactError> {
    let keys: Vec<Vec<u8>> = dict.iter().map(|(key, _)| key.clone()).collect();
    let mut changed = false;
    for key in keys {
        let Some(value) = dict.get_mut(&key) else { continue };
        if value.as_ref().is_some_and(|r| gone(r, copies)) {
            dict.remove(&key);
            changed = true;
        } else {
            changed |= repoint(value, copies, depth)?;
        }
    }
    Ok(changed)
}
