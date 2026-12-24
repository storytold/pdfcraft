//! The content streams a redacted page no longer draws (#7922, #10953).
//!
//! A page whose content changes gets new stream objects, and the originals stay: another page may
//! still draw them, in its `/Contents` or, for one that is a form XObject, with `Do`. Such an
//! original stays, with every reference to it. Anything else that names an original -- a private
//! catalog key, a structure element's `/Stm`, a resource name nothing draws, `/PieceInfo` -- would
//! have a full save write the unredacted bytes. Once the other steps have run, those references
//! are pointed at the redacted copy, and a second walk proves that no original is left for a full
//! save to write.
//!
//! An edit made before, or an earlier redaction, replaced streams the same way and left them named by
//! the page's tags ([`crate::old_contents`]). Those have no redacted copy, so the references to one
//! go: an `/MCR` without `/Stm` stands for its page's own content, which is where the edit put it.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::RedactError;

/// Deeper than the parser reads objects written in place (128), so only an object built in
/// memory is refused.
pub(crate) const MAX_DIRECT_DEPTH: usize = 256;

/// The streams that must leave the file, by number (a reference under another accepted generation
/// names the same object): each with the redacted copy its references are pointed at, or `None`
/// when they are removed.
type Copies = HashMap<u32, Option<ObjRef>>;

/// `replaced` pairs each original content stream of a redacted page with its redacted copy.
/// An original some page still lists in `/Contents`, or paints as a form XObject (with `Do`, each
/// name looked up where the stream using it draws from, or as an annotation's appearance:
/// [`crate::interp::forms_pages_draw`]), stays: that page shows what it holds, and is left as
/// it was. Every other reference to an original, from any object a full save writes or from the
/// trailer, is pointed at its copy.
///
/// The older streams that tags for one of `pages` (the pages rewritten) name are held to the same
/// rule, except that they have no copy: every reference to one is removed, an `/MCR`'s `/StmOwn` with
/// its `/Stm`. That includes an `/MCR` of another page that names the same stream.
///
/// # Errors
///
/// - [`RedactError::TooDeep`] for an object nested past [`MAX_DIRECT_DEPTH`].
/// - [`RedactError::Refused`] if an original sits where a page could draw it other than through
///   its `/Contents` ([`in_drawn_place`]) and what the pages draw can't be told, or an original (as
///   a form, a tiling pattern's cell or a Type 3 glyph, whatever its dictionary says) is reached
///   only through a pattern, soft mask or Type 3 font some content selects.
/// - [`RedactError::Residue`] if an original is still reachable after its references were pointed
///   at the copy.
/// - What [`crate::old_contents::find`] gives.
pub(crate) fn release(doc: &mut Document, replaced: &[(ObjRef, ObjRef)], pages: &[ObjRef]) -> Result<(), RedactError> {
    if pages.is_empty() {
        return Ok(());
    }
    let drawn = page_contents(doc);
    let mut copies = Copies::new();
    for &(original, copy) in replaced {
        if !drawn.contains(&original.num) {
            // The same original redacted on two pages: either copy holds no more than the page
            // that drew it shows.
            copies.entry(original.num).or_insert(Some(copy));
        }
    }
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    let known: HashSet<u32> = drawn.iter().chain(copies.keys()).copied().collect();
    let pages: HashSet<u32> = pages.iter().map(|p| p.num).collect();
    copies.extend(crate::old_contents::find(doc, &reachable, &pages, &known)?.into_iter().map(|old| (old, None)));
    if !copies.keys().any(|num| reachable.contains(num)) {
        return Ok(());
    }
    // An original still reachable may also be drawn some other way than as a page's /Contents: as a
    // form, an appearance, a tiling pattern's cell or a Type 3 glyph, whatever its dictionary says.
    // What the pages draw is read only when an original sits where that could be, and only now, as
    // it reads every page.
    if in_drawn_place(doc, reachable.iter().copied(), &copies) {
        let drawn = crate::interp::forms_pages_draw(doc)?;
        let painted: HashSet<u32> = drawn.painted.iter().map(|f| f.num).collect();
        // An original reached only through a pattern, soft mask or Type 3 font some page selects
        // may or may not be shown: keeping it could leave the marked text in the file, and
        // pointing it at the copy could change what that page shows. Refuse instead.
        if drawn.selected.iter().any(|f| copies.contains_key(&f.num) && !painted.contains(&f.num)) {
            return Err(RedactError::Refused(
                "an original or earlier content stream of a redacted page is reached only through a pattern, soft mask or Type 3 font that some content selects, or drawn as an image, so whether a page shows it can't be told".into(),
            ));
        }
        copies.retain(|num, _| !painted.contains(num));
        if copies.is_empty() {
            return Ok(());
        }
    }
    for num in reachable {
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
    Ok(())
}

/// Keys under which a dictionary is read as a list of streams by name: a resource dictionary's
/// form XObjects, tiling patterns and Type 3 glyph procedures, and an appearance's states.
const LISTS: [&[u8]; 6] = [b"XObject", b"Pattern", b"CharProcs", b"N", b"R", b"D"];
/// Keys whose value is itself a stream drawn: an appearance and a soft mask's group.
const DRAWS: [&[u8]; 4] = [b"N", b"R", b"D", b"G"];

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
        if matches!(&*object, Object::Ref(_)) && crate::interp::chain(doc, r).iter().any(|c| copies.contains_key(&c.num)) {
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
            drawn.extend(crate::interp::chain(doc, r).iter().map(|r| r.num));
        }
        if let Object::Array(list) = &*doc.resolve(contents) {
            for r in list.iter().filter_map(Object::as_ref) {
                drawn.extend(crate::interp::chain(doc, r).iter().map(|r| r.num));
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
        if value.as_ref().is_some_and(|r| copies.get(&r.num) == Some(&None)) {
            dict.remove(&key);
            if key == b"Stm" {
                dict.remove(b"StmOwn");
            }
            changed = true;
        } else {
            changed |= repoint(value, copies, depth)?;
        }
    }
    Ok(changed)
}
