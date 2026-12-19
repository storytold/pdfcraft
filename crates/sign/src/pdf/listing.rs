use std::rc::Rc;

use super::types::{Detail, Modification, Status, TrustStore};
use super::validate::{
    Judging, SignatureValidation, current_time, earliest_signed, holds_doc_timestamp, is_doc_timestamp, signed_at, validate_as_signed,
    validate_doc_timestamp,
};
use super::{Arc, Dict, DigestAlg, Document, HashMap, HashSet, ObjRef, Object, SignatureInfo, Time};

/// Digests of signed byte ranges (and parsed signed revisions), kept across revalidations of
/// one document: incremental edits only append to the file, so the signed bytes and their
/// digest don't change, and rehashing a large file on every edit was the expensive part of
/// validation (120 MB: 84 ms per comment edit before, 6 ms after). Keyed by the ranges, the
/// algorithm and a sampled fingerprint of the covered bytes; use one cache per document, whose
/// bytes only ever grow.
#[derive(Debug, Default)]
pub struct DigestCache {
    map: std::sync::Mutex<HashMap<RangeKey, Vec<u8>>>,
    /// Signed revisions opened for change classification, by length and fingerprint.
    revisions: std::sync::Mutex<HashMap<(usize, [u8; 32]), Document>>,
    /// Candidate identities only: validation still uses current bytes and current trust.
    pub(crate) discovery: std::sync::Mutex<Option<TimestampCandidates>>,
    #[cfg(test)]
    pub(crate) discovery_scans: std::sync::atomic::AtomicUsize,
    /// The bytes of every revision [`DigestCache::revision`] opened, to count those still held.
    #[cfg(test)]
    pub(crate) opened: std::sync::Mutex<Vec<std::sync::Weak<Vec<u8>>>>,
    /// The most revisions opened here still held (by the cache or anything else) when
    /// [`list_cached_at`] began its last pass.
    #[cfg(test)]
    pub(crate) revisions_held: std::sync::atomic::AtomicUsize,
}

/// Keep only the most recently visited source/overlay. In particular, this must not retain
/// a Document, its bytes, or parsed signature dictionaries across edits and saves.
#[derive(Debug)]
pub(crate) struct TimestampCandidates {
    source: pdfcraft_cos::SourceIdentity,
    modified: Vec<u32>,
    pub(crate) candidates: Vec<ObjRef>,
}

pub(crate) const DISCOVERY_CACHE_LIMIT: usize = 4096;

pub(crate) fn is_document_timestamp(object: &Object) -> bool {
    object.as_dict().is_some_and(|d| is_doc_timestamp(d) && d.contains(b"ByteRange"))
}

/// Only dictionary/null edits have a local effect on candidate membership. Changes to an
/// object stream or a scalar used as an indirect /Length can affect unedited objects too.
/// Checking both the original and current objects also covers freeing those dependencies.
/// Unsupported or unreadable edits deliberately fall back to the complete bounded scan.
fn changed_timestamp_candidates(doc: &Document, numbers: &[u32]) -> Option<Vec<ObjRef>> {
    for (reference, object) in doc.scan_original_objects_subset(numbers.to_vec()) {
        match object.ok()?.as_ref() {
            Object::Dict(_) => {}
            Object::Null if matches!(doc.xref_entry(reference.num), None | Some(pdfcraft_cos::XrefEntry::Free { .. })) => {}
            _ => return None,
        }
    }
    let mut candidates = Vec::new();
    for (reference, object) in doc.scan_objects_subset(numbers.to_vec()) {
        let object = object.ok()?;
        if !matches!(object.as_ref(), Object::Dict(_) | Object::Null) {
            return None;
        }
        if is_document_timestamp(&object) {
            candidates.push(reference);
        }
    }
    Some(candidates)
}

/// (end of first range, start of second, end of second, algorithm, fingerprint).
type RangeKey = (usize, usize, usize, DigestAlg, [u8; 32]);

/// 64 KiB sampled from across `covered`, plus its length.
fn fingerprint(covered: &[u8]) -> [u8; 32] {
    let mut parts: Vec<&[u8]> = (0..64)
        .map(|i| {
            let at = covered.len().saturating_sub(1024) * i / 63;
            &covered[at..(at + 1024).min(covered.len())]
        })
        .collect();
    let len = (covered.len() as u64).to_be_bytes();
    parts.push(&len);
    DigestAlg::Sha256.digest(&parts).try_into().unwrap_or([0; 32])
}

impl DigestCache {
    pub(crate) fn timestamp_candidates(&self, doc: &Document) -> Vec<ObjRef> {
        let mut slot = self.discovery.lock().ok();
        let previous = slot.as_mut().and_then(|slot| slot.take());
        let source = doc.source_identity();
        let modified = doc.modified_objects();
        // Reconstructed/unknown input and output-security changes take the original path.
        let eligible = slot.is_some()
            && !doc.structure_repaired()
            && !doc.revisions().is_empty()
            && !doc.encryption_changed()
            && modified.len() <= DISCOVERY_CACHE_LIMIT;
        if eligible && let Some(previous) = previous.filter(|previous| previous.source == source) {
            // Undo/redo can remove overlays as well as add them. Revisit the union so an
            // original candidate replaced or freed in the last snapshot can reappear.
            let mut changed = previous.modified;
            changed.extend_from_slice(&modified);
            changed.sort_unstable();
            changed.dedup();
            if changed.len() <= DISCOVERY_CACHE_LIMIT
                && let Some(mut candidates) = changed_timestamp_candidates(doc, &changed)
            {
                candidates.extend(previous.candidates.into_iter().filter(|r| changed.binary_search(&r.num).is_err()));
                candidates.sort_unstable_by_key(|r| r.num);
                if candidates.len() <= DISCOVERY_CACHE_LIMIT
                    && let Some(slot) = slot.as_mut()
                {
                    **slot = Some(TimestampCandidates { source, modified, candidates: candidates.clone() });
                }
                return candidates;
            }
        }
        #[cfg(test)]
        self.discovery_scans.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut complete = true;
        let candidates: Vec<_> = doc
            .scan_objects_checked()
            .filter_map(|(reference, object)| match object {
                Ok(object) => is_document_timestamp(&object).then_some(reference),
                Err(_) => {
                    complete = false;
                    None
                }
            })
            .collect();
        if eligible
            && complete
            && candidates.len() <= DISCOVERY_CACHE_LIMIT
            && changed_timestamp_candidates(doc, &modified).is_some()
            && let Some(slot) = slot.as_mut()
        {
            **slot = Some(TimestampCandidates { source, modified, candidates: candidates.clone() });
        }
        candidates
    }

    /// The signed revision `bytes[..end]`, parsed (and kept). An encrypted one is opened with
    /// `doc`'s own key (the same `/Encrypt` and `/ID`), so a user password the document was
    /// opened with is neither needed again nor kept here (#1808).
    pub(super) fn revision(&self, doc: &Document, bytes: &[u8], end: usize) -> Option<Document> {
        let key = (end, fingerprint(&bytes[..end]));
        if let Some(d) = self.revisions.lock().ok().and_then(|m| m.get(&key).cloned()) {
            return Some(d);
        }
        let prefix = Arc::new(bytes[..end].to_vec());
        #[cfg(test)]
        if let Ok(mut opened) = self.opened.lock() {
            opened.push(Arc::downgrade(&prefix));
        }
        let d = doc.open_with_same_credentials(prefix).ok()?;
        if let Ok(mut m) = self.revisions.lock() {
            if m.len() > 8 {
                m.clear();
            }
            m.insert(key, d.clone());
        }
        Some(d)
    }

    /// Count the revisions opened here that are still held ([`DigestCache::revisions_held`]).
    #[cfg(test)]
    fn note_revisions_held(&self) {
        let held = self.opened.lock().map(|o| o.iter().filter(|w| w.strong_count() > 0).count()).unwrap_or(0);
        self.revisions_held.fetch_max(held, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn digest(&self, alg: DigestAlg, bytes: &[u8], l0: usize, o1: usize, end: usize) -> Vec<u8> {
        let key = (l0, o1, end, alg, fingerprint(&bytes[..end]));
        if let Some(d) = self.map.lock().ok().and_then(|m| m.get(&key).cloned()) {
            return d;
        }
        let d = alg.digest(&[&bytes[..l0], &bytes[o1..end]]);
        if let Ok(mut m) = self.map.lock() {
            if m.len() > 64 {
                m.clear();
            }
            m.insert(key, d.clone());
        }
        d
    }
}

pub(crate) fn text(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    let o = doc.resolve(d.get(key)?);
    let s = match &*o {
        Object::String(s) => s.to_text(),
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        _ => return None,
    };
    let s = s.trim_matches('\0').trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// A signature field [`walk_sig_fields`] found.
pub(crate) struct Field {
    /// Fully qualified: the `/T` parts down the tree joined with dots, at most
    /// [`MAX_FIELD_NAME_BYTES`].
    pub(crate) name: String,
    /// The field dictionary (and its widget(s)).
    pub(super) r: Option<ObjRef>,
    pub(super) dict: Dict,
    /// A widget several fields list is listed under each of them, as one shared copy.
    pub(crate) widgets: Vec<(Option<ObjRef>, Rc<Dict>)>,
    /// Effective ReadOnly flag (`/Ff` bit 1): the field's own `/Ff`, else the one carried down
    /// the `/Kids` walk, else (for a field `/Fields` lists itself) the first found up `/Parent`;
    /// or'ed with the own `/Ff` of its separate widgets. Every field dictionary is cloned by the
    /// walk.
    pub(super) read_only: bool,
    /// True when the `/Kids` walk stopped early because the shared entry budget ran out before
    /// reading all of this field's children.
    pub(super) kids_truncated: bool,
}

impl Field {
    /// The field's ReadOnly flag, as worked out when the field was listed.
    pub(super) fn read_only(&self) -> bool {
        self.read_only
    }

    /// The signature dictionary in /V. A field without one is unsigned, whether /V is missing,
    /// null or not a dictionary.
    pub(super) fn signature(&self, doc: &Document) -> Option<Dict> {
        self.dict.get(b"V").map(|v| doc.resolve(v)).and_then(|v| v.as_dict().cloned())
    }

    /// True when /V holds something that is neither null nor a signature dictionary: signing the
    /// field would overwrite a value we can't read as a signature.
    pub(super) fn has_foreign_value(&self, doc: &Document) -> bool {
        self.dict.get(b"V").map(|v| doc.resolve(v)).is_some_and(|v| !matches!(*v, Object::Null) && v.as_dict().is_none())
    }
}

/// A dictionary's own `/Ff`, read as the forms reader reads it: a value that is not a `u32` is
/// ignored, so the field keeps what it inherits.
fn own_flags(doc: &Document, d: &Dict) -> Option<u32> {
    d.get(b"Ff").map(|f| doc.resolve(f)).and_then(|f| f.as_int()).and_then(|f| u32::try_from(f).ok())
}

/// The `/Ff` a field inherits through `/Parent` when it has none of its own. The whole chain is
/// followed, each indirect parent once; one that loops back can't be searched to its end, so it
/// reads as ReadOnly rather than as writable. A direct parent dictionary is copied by
/// [`Document::resolve`] at its step; an indirect one is shared. `known` remembers what each
/// indirect parent led to, so fields sharing a chain walk it once between them.
fn parent_flags(doc: &Document, d: &Dict, known: &mut HashMap<ObjRef, Option<u32>>) -> Option<u32> {
    let mut held: Option<std::sync::Arc<Object>> = None;
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    let found = 'walk: loop {
        let cur = match &held {
            Some(h) => match h.as_dict() {
                Some(c) => c,
                None => break 'walk None,
            },
            None => d,
        };
        let Some(link) = cur.get(b"Parent") else { break 'walk None };
        if let Some(r) = link.as_ref() {
            if let Some(f) = known.get(&r) {
                break 'walk *f;
            }
            if !seen.insert(r) {
                break 'walk Some(1);
            }
            path.push(r);
        }
        let parent = doc.resolve(link);
        let Some(pd) = parent.as_dict() else { break 'walk None };
        if let Some(f) = own_flags(doc, pd) {
            break 'walk Some(f);
        }
        held = Some(parent);
    };
    for r in path {
        known.insert(r, found);
    }
    found
}

/// Most fields looked at for signature fields; real forms have far fewer. Past it no more are
/// taken, and [`list_cached`] stands for the ones not read with one row ([`unread_fields`]).
pub(super) const MAX_FIELDS: usize = 20_000;
/// Most entries read from `/Fields` and all the `/Kids` arrays together: room for a few widgets
/// for each of [`MAX_FIELDS`]. A `/Kids` array several fields list is read under each of them, so
/// this bounds the walk where the field count can't. Past it no more entries are read: fields
/// already taken are still listed, without the widgets past it.
pub(super) const MAX_ENTRIES: usize = 100_000;
/// Longest fully qualified field name read, in bytes. Real names are far shorter; a field named
/// longer is passed over, and counts as unread as fields past [`MAX_FIELDS`] do unless it is a leaf
/// of another type.
pub(crate) const MAX_FIELD_NAME_BYTES: usize = 4096;
/// Most bytes of names the walk keeps, all the fields it lists together. A kid's name repeats its
/// parent's, so under the caps above one long name over many kids would still come to 80 MB.
pub(super) const MAX_NAME_BYTES: usize = 4 << 20;

/// Every signature field the walk reads ([`walk_sig_fields`] has its caps), depth first in
/// `/Fields` order.
pub(super) fn sig_fields(doc: &Document) -> Vec<Field> {
    walk_sig_fields(doc).0
}

/// [`sig_fields`], and whether the walk read the whole form. It did not when a cap stopped it, a
/// field that is or holds a signature field was passed over for its name, a signature had no named
/// field to be listed under (a signed field without a usable /T, or a kid without one claiming a
/// signature its field doesn't have), or the form or its `/Fields` was there but of the wrong type:
/// a field it did not read may be signed, or claim one of the widgets listed.
///
/// Kids share their parent's name instead of each copying it. A kid with no /T but kids of its own
/// is a field all the same, which adds nothing to the names below it. A widget is listed under every field
/// that lists it, so two claims on one widget stay visible, and it is copied once. A field taken
/// by reference is taken where the walk first reaches it; one written in place in an indirect
/// array is queued once, however many fields list that array.
pub(crate) fn walk_sig_fields(doc: &Document) -> (Vec<Field>, bool) {
    let mut out = Vec::new();
    let Some(root) = doc.root() else { return (out, true) };
    // A form that isn't there holds no fields; one that is there but isn't a dictionary may hold any.
    let Some(form) = doc.get(root).as_dict().and_then(|c| c.get(b"AcroForm")).map(|a| doc.resolve(a)) else { return (out, true) };
    let Some(af) = form.as_dict() else { return (out, matches!(*form, Object::Null)) };
    let Some(top) = af.get(b"Fields") else { return (out, true) };
    let (mut fields_left, mut entries_left, mut names_left, mut whole) = (MAX_FIELDS, MAX_ENTRIES, MAX_NAME_BYTES, true);
    // Fields by reference, and by slot those written in place in an indirect array.
    let mut seen = HashSet::new();
    let mut copies: HashMap<(ObjRef, Option<usize>), Rc<Dict>> = HashMap::new();
    let mut known = HashMap::new();
    let unnamed: Rc<str> = Rc::from("");
    // A field still to read: its object, its parent's name, whether it is a signature field by
    // what it inherits, and the `/Ff` a `/Kids` ancestor passed down (`None` for a field
    // `/Fields` lists itself).
    type Pending = (Object, Rc<str>, bool, Option<u32>);
    let mut stack: Vec<Pending> = Vec::new();
    let fields = doc.resolve(top);
    if !matches!(*fields, Object::Null | Object::Array(_)) {
        return (out, false);
    }
    for (i, f) in fields.as_array().into_iter().flatten().enumerate() {
        if !take(&mut entries_left) {
            whole = false;
            break;
        }
        // A field written in place here is marked, so one that also lists this array as its /Kids
        // does not walk it again.
        if let Some(s) = slot(f, top.as_ref(), i) {
            seen.insert(s);
        }
        if !take(&mut fields_left) {
            whole = false;
            break;
        }
        stack.push((f.clone(), unnamed.clone(), false, None));
    }
    stack.reverse();
    while let Some((o, prefix, inherited_sig, inherited_ff)) = stack.pop() {
        if let Some(r) = o.as_ref()
            && !seen.insert((r, None))
        {
            continue;
        }
        let Some(d) = doc.resolve(&o).as_dict().cloned() else { continue };
        let sig = d.name(b"FT").map_or(inherited_sig, |ft| ft == b"Sig");
        // Passed over for its name, a leaf of another type hides no signature: it is none, and
        // has no kids to hold one.
        let hides = sig || d.contains(b"Kids");
        // Even as UTF-16, a name within the cap takes at most twice its length plus a two-byte
        // mark. A /T stored in more is passed over undecoded, whatever it would trim to: a long
        // string named by many fields would otherwise be decoded once for each.
        let stored = d.get(b"T").map(|t| doc.resolve(t)).map_or(0, |t| match &*t {
            Object::String(s) => s.bytes.len(),
            Object::Name(n) => n.len(),
            _ => 0,
        });
        if stored > 2 * MAX_FIELD_NAME_BYTES + 2 {
            whole &= !hides;
            continue;
        }
        let part = text(doc, &d, b"T");
        let name: Rc<str> = match (&part, prefix.is_empty()) {
            (Some(p), true) => p.as_str().into(),
            (Some(p), false) => format!("{prefix}.{p}").into(),
            (None, _) => prefix,
        };
        if name.len() > MAX_FIELD_NAME_BYTES {
            whole &= !hides;
            continue;
        }
        let listed = sig && part.is_some();
        // Signed, but with no name to be listed under: the signature is there all the same.
        if sig && part.is_none() && holds_signature(doc, &d) {
            whole = false;
        }
        // `/Ff` is inheritable: a field without its own takes its `/Kids` ancestor's, which
        // already holds whatever that ancestor inherited. Only a field `/Fields` lists itself
        // looks up `/Parent`: it can list a field whose parent it does not list, and that
        // parent's flags still govern it.
        let ff = own_flags(doc, &d).or(inherited_ff).or_else(|| parent_flags(doc, &d, &mut known)).unwrap_or(0);
        let mut widget_ff = 0;
        let mut ws: Vec<(Option<ObjRef>, Rc<Dict>)> = Vec::new();
        if listed && d.name(b"Subtype") == Some(b"Widget") {
            ws.push((o.as_ref(), Rc::new(d.clone())));
        }
        let array = d.get(b"Kids").and_then(Object::as_ref);
        let kids = d.get(b"Kids").map(|k| doc.resolve(k));
        let mut sub = Vec::new();
        let mut kids_truncated = false;
        for (i, k) in kids.as_deref().and_then(Object::as_array).into_iter().flatten().enumerate() {
            if !take(&mut entries_left) {
                kids_truncated = true;
                whole = false;
                break;
            }
            let resolved;
            let kd = match k {
                Object::Ref(r) => {
                    resolved = doc.get(*r);
                    resolved.as_dict()
                }
                direct => direct.as_dict(),
            };
            let Some(kd) = kd else { continue };
            let at = slot(k, array, i);
            // Kids with a /T are fields, and so are those with kids of their own; the others are
            // this field's widgets.
            if kd.contains(b"T") || kd.contains(b"Kids") {
                if at.is_some_and(|s| !seen.insert(s)) {
                    continue;
                }
                if !take(&mut fields_left) {
                    whole = false;
                    continue;
                }
                sub.push(k.clone());
            } else if listed {
                // A widget signed apart from its field holds a signature nothing lists.
                if holds_signature(doc, kd) && kd.get(b"V") != d.get(b"V") {
                    whole = false;
                }
                let w = match k.as_ref().map(|r| (r, None)).or(at) {
                    Some(key) => copies.entry(key).or_insert_with(|| Rc::new(kd.clone())).clone(),
                    None => Rc::new(kd.clone()),
                };
                ws.push((k.as_ref(), w));
                // A separate widget's own `/Ff` counts too, as the forms reader counts it.
                widget_ff |= own_flags(doc, kd).unwrap_or(0);
            } else if kd.name(b"FT") == Some(b"Sig") || holds_signature(doc, kd) {
                // A signature field and its widget in one, with no name, under a field that isn't
                // a signature field: nothing lists it, yet it may be signed.
                whole = false;
            }
        }
        for k in sub.into_iter().rev() {
            stack.push((k, name.clone(), sig, Some(ff)));
        }
        if listed {
            let Some(left) = names_left.checked_sub(name.len()) else {
                whole = false;
                break;
            };
            names_left = left;
            // A field with a `/Rect` is its own widget and its kids are not read.
            let widget_ff = if d.contains(b"Rect") { 0 } else { widget_ff };
            out.push(Field { name: name.to_string(), r: o.as_ref(), dict: d, widgets: ws, read_only: (ff | widget_ff) & 1 != 0, kids_truncated });
        }
    }
    (out, whole)
}

/// The slot of an entry written in place in an indirect array, which tells it apart when several
/// fields list that array. An entry by reference, or in a direct array (one owner), has none.
fn slot(entry: &Object, array: Option<ObjRef>, i: usize) -> Option<(ObjRef, Option<usize>)> {
    array.filter(|_| entry.as_ref().is_none()).map(|a| (a, Some(i)))
}

/// Whether `d`'s own /V is a signature dictionary.
fn holds_signature(doc: &Document, d: &Dict) -> bool {
    d.get(b"V").is_some_and(|v| doc.resolve(v).as_dict().is_some())
}

/// Take one from a budget; false once it is spent.
fn take(left: &mut usize) -> bool {
    let some = *left > 0;
    *left = left.saturating_sub(1);
    some
}

/// Which page holds each annotation.
fn annot_pages(doc: &Document) -> HashMap<ObjRef, usize> {
    let mut map = HashMap::new();
    for (i, p) in pdfcraft_annot::page_refs(doc).unwrap_or_default().into_iter().enumerate() {
        if let Some(a) = doc.get(p).as_dict().and_then(|d| d.get(b"Annots").map(|a| doc.resolve(a))).and_then(|a| a.as_array().cloned()) {
            for r in a.iter().filter_map(Object::as_ref) {
                map.insert(r, i);
            }
        }
    }
    map
}

/// Whether a signature widget is shown on its page: it isn't Hidden (`/F` bit 2) or NoView (bit 6),
/// as the forms crate reads a widget's flags, and its `/Rect` is four finite numbers whose box,
/// corners in either order, is wider and taller than half a point. The page badge
/// ([`SignatureInfo::visible`]) and the redrawn status layers ([`crate::show_status_layers`]) both
/// go by it, so they never disagree about a widget.
pub(crate) fn widget_shown(doc: &Document, widget: &Dict) -> bool {
    let flags = widget.get(b"F").and_then(|o| doc.resolve(o).as_int()).unwrap_or(0);
    let spans = |a: f64, b: f64| (a - b).abs() > 0.5;
    flags & (2 | 32) == 0
        && nums(doc, widget, b"Rect").is_some_and(|r| r.len() == 4 && r.iter().all(|v| v.is_finite()) && spans(r[0], r[2]) && spans(r[1], r[3]))
}

pub(super) fn nums(doc: &Document, d: &Dict, key: &[u8]) -> Option<Vec<f64>> {
    doc.resolve(d.get(key)?).as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f64()).collect())
}

/// List and validate every signature field. `bytes` is the file as stored (the ranges index it).
/// A form not read whole ([`walk_sig_fields`]) gets one more row, signed and of unknown validity,
/// for the fields not read: any of them may be signed, so the document still counts as signed.
pub fn list(doc: &Document, bytes: &[u8], trust: &TrustStore) -> Vec<SignatureInfo> {
    list_cached(doc, bytes, trust, &DigestCache::default())
}

/// [`list`], reusing digests and standalone-timestamp discovery from `cache`. Field/widget
/// structure and validation against `bytes` and `trust` are read again on every call.
pub fn list_cached(doc: &Document, bytes: &[u8], trust: &TrustStore, cache: &DigestCache) -> Vec<SignatureInfo> {
    list_cached_at(doc, bytes, trust, cache, current_time())
}

/// [`list_cached`] with `now` from the caller's clock: the time a signature that no trusted
/// timestamp covers is judged at.
pub fn list_cached_at(doc: &Document, bytes: &[u8], trust: &TrustStore, cache: &DigestCache, now: Time) -> Vec<SignatureInfo> {
    let pages = annot_pages(doc);
    let (fields, whole) = walk_sig_fields(doc);
    let mut field_values: HashSet<ObjRef> = HashSet::new();
    // Document timestamps are judged first: a trusted one proves that the signatures it covers
    // existed at its time, so they are judged then (#7929). A value several fields share is
    // judged once, here as below.
    let early = Judging { now, stamps: Vec::new() };
    let mut stamps = Vec::new();
    let mut stamped: HashMap<usize, SignatureInfo> = HashMap::new();
    let mut stamped_values: HashSet<ObjRef> = HashSet::new();
    // Each value's dictionary as first signed, found once: whether it is a document timestamp is
    // read there too, so one a later revision rewrote still gives its time. An ordinary signature
    // keeps only where that revision ends, not the revision itself: the last pass opens it again
    // through `cache`, so the revisions held at once stay within the cache's bound however many
    // signatures there are.
    let mut pending: HashMap<usize, Option<usize>> = HashMap::new();
    for (i, f) in fields.iter().enumerate() {
        if let Some(v_ref) = f.dict.get(b"V").and_then(Object::as_ref) {
            field_values.insert(v_ref);
        }
        // A repeat of a value is skipped before its dictionary is copied.
        if shared_value(doc, f).is_some_and(|r| !stamped_values.insert(r)) {
            continue;
        }
        let Some(v) = f.signature(doc) else { continue };
        // Finding the signed revision writes nothing to the row: an ordinary signature's row is
        // built in the last pass, a document timestamp's here.
        let mut unused = standalone_row();
        let context = SignatureValidation { doc, bytes, trust, field: Some(f), stamp_ref: None, info: &mut unused, cache, when: &early };
        let (end, sig_doc, sig_v) = earliest_signed(&context, &v);
        if holds_doc_timestamp(&v, &sig_v) {
            let mut info = field_row(doc, &pages, f, true);
            stamps.extend(validate_as_signed(SignatureValidation { info: &mut info, ..context }, &v, (sig_doc, sig_v)));
            stamped.insert(i, info);
        } else {
            pending.insert(i, end);
        }
    }
    // Standalone document timestamps (ISO 32000-2 §12.8.2.2) live outside AcroForm fields.
    let mut standalone = Vec::new();
    let candidates = cache.timestamp_candidates(doc).into_iter().map(|r| r.num).collect();
    for (r, o) in doc.scan_objects_subset(candidates) {
        if field_values.contains(&r) {
            continue;
        }
        let Ok(o) = o else { continue };
        let Some(d) = o.as_dict() else { continue };
        if !is_document_timestamp(&o) {
            continue;
        }
        let mut info = standalone_row();
        stamps.extend(validate_doc_timestamp(
            SignatureValidation { doc, bytes, trust, field: None, stamp_ref: Some(r), info: &mut info, cache, when: &early },
            d,
        ));
        standalone.push(info);
    }
    #[cfg(test)]
    cache.note_revisions_held();
    let when = Judging { now, stamps };
    let mut out: Vec<SignatureInfo> = Vec::new();
    // Fields that name one signature value are judged once: validation does not depend on the
    // field, and repeating it per field would repeat the digest, chain and evidence work.
    // The row of `out` that holds each value's verdict: a later field copies it, not a map of copies.
    let mut judged: HashMap<ObjRef, usize> = HashMap::new();
    for (i, f) in fields.iter().enumerate() {
        // A repeat of a judged value reads nothing of it: the signature dictionary is not copied.
        let shared = shared_value(doc, f);
        if let Some(first) = shared.and_then(|r| judged.get(&r)).and_then(|&i| out.get(i)) {
            let row = field_row(doc, &pages, f, true);
            let own = SignatureInfo {
                field: row.field,
                signed: true,
                read_only: row.read_only,
                page: row.page,
                rect: row.rect,
                visible: row.visible,
                ..first.clone()
            };
            out.push(own);
            continue;
        }
        let info = match (stamped.remove(&i), pending.remove(&i)) {
            (Some(info), _) => info,
            (None, Some(end)) => {
                let mut info = field_row(doc, &pages, f, true);
                // The value, read again: the first pass kept none of it.
                if let Some(v) = f.signature(doc) {
                    let context = SignatureValidation { doc, bytes, trust, field: Some(f), stamp_ref: None, info: &mut info, cache, when: &when };
                    let signed = signed_at(&context, &v, end);
                    validate_as_signed(context, &v, signed);
                }
                info
            }
            // No signature: a repeat of a value was copied above.
            (None, None) => field_row(doc, &pages, f, false),
        };
        if let Some(r) = shared {
            judged.insert(r, out.len());
        }
        out.push(info);
    }
    out.extend(standalone);
    if !whole {
        out.push(unread_fields());
    }
    out
}

/// The signature value `f` names by reference, when it is a dictionary: the value fields that
/// share it share its verdict.
fn shared_value(doc: &Document, f: &Field) -> Option<ObjRef> {
    f.dict.get(b"V").and_then(Object::as_ref).filter(|_| f.dict.get(b"V").is_some_and(|v| doc.resolve(v).as_dict().is_some()))
}

/// The row of signature field `f` before its signature is validated: where its first widget is.
fn field_row(doc: &Document, pages: &HashMap<ObjRef, usize>, f: &Field, signed: bool) -> SignatureInfo {
    let widget = f.widgets.first();
    let page = widget.and_then(|(r, w)| r.and_then(|r| pages.get(&r).copied()).or_else(|| w.reference(b"P").and_then(|p| page_index(doc, p))));
    let rect = widget
        .and_then(|(_, w)| nums(doc, w, b"Rect"))
        .filter(|r| r.len() == 4)
        .map(|r| [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]);
    let visible = widget.is_some_and(|(_, w)| widget_shown(doc, w));
    SignatureInfo {
        field: f.name.clone(),
        signed,
        read_only: f.read_only(),
        page,
        rect,
        visible,
        signer: None,
        certificate: None,
        chain: Vec::new(),
        date: None,
        signing_time: None,
        reason: None,
        location: None,
        contact: None,
        sub_filter: None,
        doc_timestamp: false,
        certify: None,
        revision: 0,
        signed_len: 0,
        digest: None,
        algorithm: None,
        timestamp: false,
        timestamp_time: None,
        status: Status::Unknown,
        modification: Modification::None,
        verdict_shown: false,
        details: Vec::new(),
    }
}

/// The row of a document timestamp outside the form, before it is validated.
fn standalone_row() -> SignatureInfo {
    SignatureInfo {
        field: "DocumentTimestamp".to_string(),
        signed: true,
        read_only: false,
        page: None,
        rect: None,
        visible: false,
        signer: None,
        certificate: None,
        chain: Vec::new(),
        date: None,
        signing_time: None,
        reason: None,
        location: None,
        contact: None,
        sub_filter: Some("ETSI.RFC3161".to_string()),
        doc_timestamp: true,
        certify: None,
        revision: 0,
        signed_len: 0,
        digest: None,
        algorithm: None,
        timestamp: true,
        timestamp_time: None,
        status: Status::Unknown,
        modification: Modification::None,
        verdict_shown: false,
        details: Vec::new(),
    }
}

fn unread_fields() -> SignatureInfo {
    SignatureInfo {
        field: "UnreadFields".to_string(),
        signed: true,
        read_only: false,
        page: None,
        rect: None,
        visible: false,
        signer: None,
        certificate: None,
        chain: Vec::new(),
        date: None,
        signing_time: None,
        reason: None,
        location: None,
        contact: None,
        sub_filter: None,
        doc_timestamp: false,
        certify: None,
        revision: 0,
        signed_len: 0,
        digest: None,
        algorithm: None,
        timestamp: false,
        timestamp_time: None,
        status: Status::Unknown,
        modification: Modification::None,
        verdict_shown: false,
        details: vec![Detail::plain(
            "This form has too many fields, or a field name too long, for PdfCraft to read them all. Any signature among the rest is not listed, so the document is treated as signed.",
        )],
    }
}

fn page_index(doc: &Document, p: ObjRef) -> Option<usize> {
    pdfcraft_annot::page_refs(doc).ok()?.iter().position(|r| *r == p)
}

/// A widget's `/MK /R` as a quarter turn (0, 90, 180 or 270); missing, malformed or not a
/// multiple of 90 counts as 0, as `pdfcraft-forms` reads it for the fields it draws.
pub(super) fn mk_rotation(doc: &Document, widget: &Dict) -> i64 {
    let r = widget
        .get(b"MK")
        .map(|mk| doc.resolve(mk))
        .and_then(|mk| mk.as_dict().and_then(|mk| mk.get(b"R")).map(|r| doc.resolve(r)))
        .and_then(|r| r.as_int().or_else(|| r.as_f64().filter(|v| v.is_finite() && v.abs() <= 1.0e6).map(|v| v.round() as i64)));
    r.map(|r| r.rem_euclid(360)).filter(|q| matches!(q, 90 | 180 | 270)).unwrap_or(0)
}

#[cfg(test)]
mod read_only_tests {
    use super::*;

    /// A document whose AcroForm lists a signature field `depth` levels below a root field, with
    /// `ff` on that root: the flag reaches the leaf through `/Kids`, not through `/Parent`.
    fn field_doc(depth: usize, ff: Option<i64>) -> Document {
        let mut doc = Document::new_empty();
        let mut leaf = Dict::new();
        leaf.set(b"T".to_vec(), Object::Name(b"leaf".to_vec()));
        let mut kid = doc.add(Object::Dict(leaf));
        for _ in 1..depth {
            let mut d = Dict::new();
            // Each level is a field of its own (`/T`), so the walk follows `/Kids` through it.
            d.set(b"T".to_vec(), Object::Name(b"mid".to_vec()));
            d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(kid)]));
            kid = doc.add(Object::Dict(d));
        }
        let mut top = Dict::new();
        top.set(b"T".to_vec(), Object::Name(b"root".to_vec()));
        top.set(b"FT".to_vec(), Object::Name(b"Sig".to_vec()));
        if let Some(ff) = ff {
            top.set(b"Ff".to_vec(), Object::Int(ff));
        }
        top.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(kid)]));
        let top_ref = doc.add(Object::Dict(top));
        let mut form = Dict::new();
        form.set(b"Fields".to_vec(), Object::Array(vec![Object::Ref(top_ref)]));
        let form_ref = doc.add(Object::Dict(form));
        let root = doc.root().expect("a catalog");
        doc.update_dict(root, |d| d.set(b"AcroForm".to_vec(), Object::Ref(form_ref))).expect("catalog");
        doc
    }

    #[test]
    fn a_read_only_flag_is_inherited_through_kids() {
        let leaf = |doc: &Document| sig_fields(doc).into_iter().find(|f| f.name.ends_with("leaf")).expect("the leaf field");
        assert!(leaf(&field_doc(3, Some(1))).read_only());
        assert!(!leaf(&field_doc(3, Some(0))).read_only());
        assert!(!leaf(&field_doc(3, None)).read_only(), "a short chain with no flags is writable");
        // 80 levels deep the flag still reaches the leaf: the walk carries it, not a /Parent scan
        assert!(leaf(&field_doc(80, Some(1))).read_only());
    }

    /// A signature field listed directly in `/Fields`, under `depth` parents linked by `/Parent`
    /// alone, the topmost carrying `ff` (or, with `cycle`, linking back to the field).
    fn parent_chain_doc(depth: usize, ff: Option<i64>, cycle: bool) -> Document {
        let mut doc = Document::new_empty();
        let mut leaf = Dict::new();
        leaf.set(b"T".to_vec(), Object::Name(b"leaf".to_vec()));
        leaf.set(b"FT".to_vec(), Object::Name(b"Sig".to_vec()));
        let leaf_ref = doc.add(Object::Dict(leaf.clone()));
        let mut parent = leaf_ref;
        for i in 0..depth {
            let mut d = Dict::new();
            if i + 1 == depth {
                match (ff, cycle) {
                    (_, true) => d.set(b"Parent".to_vec(), Object::Ref(leaf_ref)),
                    (Some(ff), _) => d.set(b"Ff".to_vec(), Object::Int(ff)),
                    _ => {}
                }
            }
            let this = doc.add(Object::Dict(d));
            doc.update_dict(parent, |p| p.set(b"Parent".to_vec(), Object::Ref(this))).expect("parent");
            parent = this;
        }
        let mut form = Dict::new();
        form.set(b"Fields".to_vec(), Object::Array(vec![Object::Ref(leaf_ref)]));
        let form_ref = doc.add(Object::Dict(form));
        let root = doc.root().expect("a catalog");
        doc.update_dict(root, |d| d.set(b"AcroForm".to_vec(), Object::Ref(form_ref))).expect("catalog");
        doc
    }

    #[test]
    fn a_read_only_flag_is_inherited_through_a_long_parent_chain() {
        let leaf = |doc: &Document| sig_fields(doc).into_iter().find(|f| f.name == "leaf").expect("the leaf field");
        assert!(leaf(&parent_chain_doc(3, Some(1), false)).read_only());
        assert!(leaf(&parent_chain_doc(200, Some(1), false)).read_only(), "past 64 parents");
        assert!(!leaf(&parent_chain_doc(200, Some(0), false)).read_only());
        assert!(!leaf(&parent_chain_doc(200, None, false)).read_only());
        assert!(leaf(&parent_chain_doc(5, None, true)).read_only(), "a loop can't be searched to its end");
    }

    fn with_fields(mut doc: Document, listed: Vec<ObjRef>) -> Document {
        let mut form = Dict::new();
        form.set(b"Fields".to_vec(), Object::Array(listed.into_iter().map(Object::Ref).collect()));
        let form_ref = doc.add(Object::Dict(form));
        let root = doc.root().expect("a catalog");
        doc.update_dict(root, |d| d.set(b"AcroForm".to_vec(), Object::Ref(form_ref))).expect("catalog");
        doc
    }

    fn dict(entries: &[(&str, Object)]) -> Dict {
        let mut d = Dict::new();
        for (k, v) in entries {
            d.set(k.as_bytes().to_vec(), v.clone());
        }
        d
    }

    fn read_only_of(doc: &Document, name: &str) -> bool {
        sig_fields(doc).into_iter().find(|f| f.name == name).expect("the field").read_only()
    }

    #[test]
    fn a_separate_widgets_own_flag_counts() {
        let build = |widget_ff: i64| {
            let mut doc = Document::new_empty();
            let widget = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Widget")), ("Ff", Object::Int(widget_ff))])));
            let field = doc.add(Object::Dict(dict(&[
                ("T", Object::Name(b"sig".to_vec())),
                ("FT", Object::name("Sig")),
                ("Kids", Object::Array(vec![Object::Ref(widget)])),
            ])));
            with_fields(doc, vec![field])
        };
        assert!(read_only_of(&build(1), "sig"));
        assert!(!read_only_of(&build(0), "sig"));
    }

    #[test]
    fn a_flag_that_is_not_a_u32_is_ignored_as_the_forms_reader_ignores_it() {
        let top = |ff: i64| {
            let mut doc = Document::new_empty();
            let field = doc.add(Object::Dict(dict(&[("T", Object::Name(b"sig".to_vec())), ("FT", Object::name("Sig")), ("Ff", Object::Int(ff))])));
            with_fields(doc, vec![field])
        };
        assert!(!read_only_of(&top(-1), "sig"), "-1 sets every bit as an i64, and no bit as a u32 flag");
        // The kid's -2 is dropped, so it keeps the ReadOnly its parent field set.
        let mut doc = Document::new_empty();
        let kid = doc.add(Object::Dict(dict(&[("T", Object::Name(b"kid".to_vec())), ("Ff", Object::Int(-2))])));
        let field = doc.add(Object::Dict(dict(&[
            ("T", Object::Name(b"sig".to_vec())),
            ("FT", Object::name("Sig")),
            ("Ff", Object::Int(1)),
            ("Kids", Object::Array(vec![Object::Ref(kid)])),
        ])));
        assert!(read_only_of(&with_fields(doc, vec![field]), "sig.kid"));
    }

    #[test]
    fn a_kids_ancestor_governs_before_parent_does() {
        let mut doc = Document::new_empty();
        let parent = doc.add(Object::Dict(dict(&[("Ff", Object::Int(0))])));
        let kid = doc.add(Object::Dict(dict(&[("T", Object::Name(b"kid".to_vec())), ("Parent", Object::Ref(parent))])));
        let field = doc.add(Object::Dict(dict(&[
            ("T", Object::Name(b"sig".to_vec())),
            ("FT", Object::name("Sig")),
            ("Ff", Object::Int(1)),
            ("Kids", Object::Array(vec![Object::Ref(kid)])),
        ])));
        assert!(read_only_of(&with_fields(doc, vec![field]), "sig.kid"));
    }

    #[test]
    fn fields_sharing_a_long_parent_chain_read_it_correctly() {
        let mut doc = Document::new_empty();
        let mut above = doc.add(Object::Dict(dict(&[("Ff", Object::Int(1))])));
        for _ in 0..300 {
            above = doc.add(Object::Dict(dict(&[("Parent", Object::Ref(above))])));
        }
        let listed: Vec<ObjRef> = (0..50)
            .map(|i| {
                doc.add(Object::Dict(dict(&[
                    ("T", Object::Name(format!("f{i}").into_bytes())),
                    ("FT", Object::name("Sig")),
                    ("Parent", Object::Ref(above)),
                ])))
            })
            .collect();
        let doc = with_fields(doc, listed);
        let fields = sig_fields(&doc);
        assert_eq!(fields.len(), 50);
        assert!(fields.iter().all(Field::read_only));
    }
}
