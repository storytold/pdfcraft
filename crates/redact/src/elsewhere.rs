//! Places [`crate::apply`] leaves as they are that may still hold the removed text (#2448
//! review): bookmark titles, attachments, the comments that remain, and XMP on objects other than
//! the catalog and the pages. Removing them is Remove hidden information's job (its bookmarks,
//! attachments, comments and metadata categories); applying redactions only counts them, so the
//! user can be told. Nothing here changes the document.
//!
//! The text is matched as the metadata check matches it ([`crate::metadata::Search`]), with a
//! work limit of its own. Every walk is bounded: outline items and name-tree nodes are each read
//! once (a seen-set for indirect ones) up to a cap, and the XMP walk is Remove hidden
//! information's own.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};

use crate::metadata::Search;

/// Places that may still hold the removed text after [`crate::apply`], which it doesn't change.
/// Remove hidden information removes them. Each count is of places, not of occurrences.
///
/// When the removed text couldn't be searched for (`unsearched`: the text of a removed glyph
/// isn't known, a form was removed unread, or there was too much removed text to collect or
/// search for, as for the metadata check), every place holding any text is counted, since any
/// of them may hold it. A count may also include places that couldn't be read or that lie past
/// a walk's cap (one for each walk cut short), which count as holding it, and, once the search's
/// work limit runs out, every place not yet checked that holds any text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Elsewhere {
    /// Bookmarks (outline items) whose title holds it.
    pub bookmarks: usize,
    /// Embedded files whose name in the document's list of attachments (`/EmbeddedFiles`),
    /// file name (`/F`, `/UF`) or description (`/Desc`) holds it, or whose contents do, and file
    /// attachment annotations whose file's name, description or contents do. The contents searched
    /// are the `/EF` streams and the related files' streams (`/RF`) of every file specification the
    /// list, the file attachment annotations and the multimedia annotations (movie, rich media, screen,
    /// 3D: `/EF`, and a 3D model's `/3DD` stream or file specification) reach, as the document's objects
    /// are read from the catalog.
    /// Not searched: a stream inside a compressed attachment (only its outer bytes are searched),
    /// and an object the catalog does not reach. An embedded file whose contents can't be read in
    /// full (damaged, larger than the search reads, or past the bytes the search reads for all of
    /// them) counts, as a place that can't be read does; so does a reference that is malformed or
    /// unreadable (a file specification that isn't a dictionary, an `/EF` that isn't a dictionary or
    /// names no stream, a file name `/F` or `/UF` that isn't a text string, a catalog `/Names` that isn't
    /// a dictionary, a null included, or a related-file value `/RF` that is malformed or past the search's
    /// `/RF` budget): unknown is counted, never taken for absent.
    pub attachments: usize,
    /// Annotations left on the pages (not form field widgets or pop-ups) whose text
    /// (`/Contents`, rich text `/RC`, subject `/Subj`) or author (`/T`) holds it.
    pub comments: usize,
    /// XMP streams on objects other than the catalog and the pages (images, fonts, form
    /// XObjects, annotations…) whose text holds it, or that can't be read.
    pub xmp: usize,
    /// The removed text couldn't be searched for, so the counts are of every place that holds
    /// any text.
    pub unsearched: bool,
}

impl Elsewhere {
    /// All the places counted.
    pub fn total(&self) -> usize {
        self.bookmarks.saturating_add(self.attachments).saturating_add(self.comments).saturating_add(self.xmp)
    }
}

/// Most decoded bytes of one embedded file the search reads. A larger one counts as holding the text.
const MAX_EMBEDDED_BYTES: usize = 16 << 20;
/// Most decoded bytes of all the embedded files the search reads together. Past it, each further
/// embedded file counts as holding the text.
const MAX_EMBEDDED_TOTAL: usize = 64 << 20;
/// The most outline items read.
const MAX_OUTLINE_ITEMS: usize = 100_000;
/// The most name-tree nodes read, and how deep the tree is followed.
const MAX_NAME_TREE_NODES: usize = 100_000;
const MAX_NAME_TREE_DEPTH: usize = 32;
/// The most `/RF` steps one walk takes, counting every group and every item of every group read. A
/// group may be named by many dictionaries and an array by many groups, so the product of the two is
/// what the limit bounds: past it, the value is malformed (see [`rf_items`]).
pub(crate) const MAX_RF_STEPS: usize = 100_000;

/// Count the places that hold the `removed` text (see [`Elsewhere`]). `complete` is false when
/// the collection of removed text was cut short.
pub(crate) fn find(doc: &Document, removed: &[String], complete: bool) -> Elsewhere {
    let search = Search::of(removed, complete);
    if search.is_nothing() {
        return Elsewhere::default();
    }
    // The attachments have a search of their own. A large attachment that doesn't hold the text
    // would otherwise use up the work the comments and XMP after it are searched with, and every
    // later place would count as holding the text.
    let attached = Search::of(removed, complete);
    Elsewhere {
        bookmarks: bookmarks(doc, &|o: Option<&Object>| hit_text(doc, &search, o)),
        attachments: attachments(doc, &attached),
        comments: comments(doc, &search, &|o: Option<&Object>| hit_text(doc, &search, o)),
        xmp: xmp(doc, &search),
        unsearched: search.is_everything(),
    }
}

/// Whether the text string `o` (a direct or indirect string) holds the removed text. A blank string
/// holds nothing, even when everything counts.
fn hit_text(doc: &Document, search: &Search, o: Option<&Object>) -> bool {
    o.and_then(|o| doc.resolve(o).as_string().map(crate::metadata::text_string)).is_some_and(|t| !t.trim().is_empty() && search.text(&t))
}

/// Outline items whose `/Title` holds the text.
fn bookmarks(doc: &Document, hit: &dyn Fn(Option<&Object>) -> bool) -> usize {
    let Some(root) = doc.root() else { return 0 };
    let Some(first) =
        doc.get(root).as_dict().and_then(|c| c.get(b"Outlines").cloned()).and_then(|o| doc.resolve(&o).as_dict()?.get(b"First").cloned())
    else {
        return 0;
    };
    let (mut n, mut read) = (0usize, 0usize);
    let mut seen = HashSet::new();
    let mut next = vec![first];
    while let Some(o) = next.pop() {
        if let Object::Ref(r) = &o
            && !seen.insert(*r)
        {
            continue;
        }
        let Some(item) = doc.resolve(&o).as_dict().cloned() else { continue };
        if read >= MAX_OUTLINE_ITEMS {
            // Items past the cap aren't read: count one for them.
            return n.saturating_add(1);
        }
        read += 1;
        n += usize::from(hit(item.get(b"Title")));
        next.extend([b"Next".as_slice(), b"First"].into_iter().filter_map(|k| item.get(k).cloned()));
    }
    n
}

/// The embedded-file searches of one walk: each embedded stream is read once, however many places
/// name it, and what it held is remembered. The bytes read for all of them are one allowance.
struct Contents<'a> {
    doc: &'a Document,
    search: &'a Search,
    budget: DecodeBudget,
    /// Each indirect stream read so far, and whether it holds the text.
    read: HashMap<ObjRef, bool>,
    /// The indirect file specifications already counted by the name list or an annotation, so the
    /// walk of the embedded data the catalog reaches doesn't count their `/EF` again.
    specs: HashSet<ObjRef>,
    /// The `/RF` steps taken so far, for the whole walk ([`MAX_RF_STEPS`]).
    rf_steps: usize,
}

impl Contents<'_> {
    /// Whether the embedded stream `o` holds the text, and whether it was read just now (so a place
    /// it adds is counted once). A stream that can't be read in full counts as holding it, as does
    /// anything that isn't a stream: it may hold the text, and nothing shows that it doesn't. The
    /// bytes are read as text, lossily, so a binary file is searched for whatever text it holds.
    fn stream(&mut self, o: &Object) -> (bool, bool) {
        if let Some(holds) = o.as_ref().and_then(|r| self.read.get(&r).copied()) {
            return (holds, false);
        }
        let doc = self.doc;
        let held = doc.resolve(o);
        let holds = match &*held {
            Object::Stream(s) => match self.budget.decode_with_damage(doc, s, MAX_EMBEDDED_BYTES) {
                Ok((bytes, false)) => !bytes.is_empty() && self.search.text(&embedded_text(&bytes)),
                _ => true,
            },
            _ => true,
        };
        if let Some(r) = o.as_ref() {
            self.read.insert(r, holds);
        }
        (holds, true)
    }

    /// The streams the related files (`/RF`) of a file specification name, each as [`Self::stream`]
    /// reads it: `(holds, read just now)`. A malformed value, or one past the walk's `/RF` budget (see
    /// [`rf_items`]), is one unknown stream, never zero: it may name a file whose contents can't be read.
    /// The result holds at most one entry per step, so it is bounded by the same budget.
    fn rf_streams(&mut self, rf: &Object) -> Vec<(bool, bool)> {
        match rf_items(self.doc, rf, &mut self.rf_steps) {
            Some(items) => items.iter().map(|item| self.stream(item)).collect(),
            None => vec![(true, true)],
        }
    }

    /// The places a file specification's `/RF` counts for: each of its streams that holds the text or
    /// can't be read, and read just now.
    fn rf_places(&mut self, rf: &Object) -> usize {
        self.rf_streams(rf).into_iter().filter(|s| *s == (true, true)).count()
    }

    /// Whether one of the `/EF` streams of the file specification `spec` holds the text. A
    /// specification with no `/EF` has no contents. An `/EF` that isn't a dictionary, or one with no
    /// stream in it, is unknown.
    fn ef_holds(&mut self, spec: &Dict) -> bool {
        let doc = self.doc;
        let Some(ef) = spec.get(b"EF") else { return false };
        let ef = doc.resolve(ef);
        let Some(streams) = ef.as_dict() else { return true };
        let values: Vec<Object> = streams.iter().map(|(_, v)| v.clone()).collect();
        if values.is_empty() {
            return true;
        }
        values.iter().any(|v| self.stream(v).0)
    }

    /// The places an `/EF` value counts for: each of its streams that holds the text or can't be
    /// read, and read just now. An `/EF` that isn't a dictionary, or holds no stream, is one unknown
    /// place.
    fn ef_places(&mut self, ef: &Object) -> usize {
        let doc = self.doc;
        let held = doc.resolve(ef);
        let Some(streams) = held.as_dict() else { return 1 };
        let values: Vec<Object> = streams.iter().map(|(_, v)| v.clone()).collect();
        if values.is_empty() {
            return 1;
        }
        values.iter().map(|v| usize::from(self.stream(v) == (true, true))).sum()
    }

    /// The places a 3D model's `/3DD` counts for: a stream of its own, or the `/EF` streams of a file
    /// specification. A file specification with no `/EF` has no embedded contents and counts for
    /// nothing, unless its `/F` or `/UF` is malformed (not a text string), which is one unknown place.
    /// Any other value, including a dictionary that is not a file specification and has no `/EF`, may
    /// be a carrier this reader doesn't know, so it is one unknown place.
    fn model_places(&mut self, v: &Object) -> usize {
        let doc = self.doc;
        let held = doc.resolve(v);
        if matches!(&*held, Object::Stream(_)) {
            return usize::from(self.stream(v) == (true, true));
        }
        match held.as_dict() {
            Some(d) => {
                // A `/F` or `/UF` that isn't a text string is one unknown place, whatever else the dictionary
                // holds, and is never read as a file name that isn't there.
                let unknown = usize::from(malformed_name(doc, d));
                match d.get(b"EF") {
                    Some(ef) => {
                        let ef = ef.clone();
                        unknown + self.ef_places(&ef)
                    }
                    None if is_file_spec(d) => unknown,
                    None => 1,
                }
            }
            None => 1,
        }
    }
}

/// Counts one `/RF` step against `steps`, or `None` once the walk's budget ([`MAX_RF_STEPS`]) is spent.
fn rf_step(steps: &mut usize) -> Option<()> {
    *steps = steps.saturating_add(1);
    (*steps <= MAX_RF_STEPS).then_some(())
}

/// The stream items of a file specification's related files (`/RF`), in order, or `None` when the value
/// is malformed or the walk's budget `steps` (shared by every value of one walk, see [`MAX_RF_STEPS`])
/// runs out before it is read. The value is a dictionary of groups, each an array of strictly alternating
/// file names (strings) and their streams: every stream follows its name, and every name is followed by
/// its stream. It is malformed when it isn't a dictionary, is empty, has a group that isn't an array, has
/// a stream with no name before it (an orphan, or one after another stream), has a name with no stream
/// after it, or has an item that is neither a name nor a stream. A group with no items names no file, and
/// is not malformed.
///
/// Each item is counted against the budget before it is cloned, so the vector holds at most `MAX_RF_STEPS`
/// items for the whole walk, however many groups name the same array.
///
/// A malformed or over-budget value is never read as holding no related files: removal refuses it, and the
/// still-holding search counts it as one unknown place.
pub(crate) fn rf_items(doc: &Document, rf: &Object, steps: &mut usize) -> Option<Vec<Object>> {
    let held = doc.resolve(rf);
    let groups = held.as_dict()?;
    if groups.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for (_, group) in groups.iter() {
        rf_step(steps)?;
        let group = doc.resolve(group);
        // Whether the last item was a file name still waiting for its stream.
        let mut named = false;
        for item in group.as_array()? {
            rf_step(steps)?;
            let value = doc.resolve(item);
            match (&*value, named) {
                (Object::String(_), false) => named = true,
                (Object::Stream(_), true) => {
                    named = false;
                    out.push(item.clone());
                }
                _ => return None,
            }
        }
        if named {
            return None;
        }
    }
    Some(out)
}

/// Whether a dictionary is a file specification (ISO 32000-2 §7.11.3): typed `/Filespec`, or naming
/// its file with `/F` or `/UF`. Anything else in a model's place is not known to be one.
fn is_file_spec(d: &Dict) -> bool {
    d.name(b"Type") == Some(b"Filespec") || d.contains(b"F") || d.contains(b"UF")
}

/// Whether a file specification's `/F` or `/UF` is present but isn't a text string, directly or through an
/// indirect reference: a name, number, dictionary, array, stream or null is malformed. An absent one is not.
fn malformed_name(doc: &Document, d: &Dict) -> bool {
    [b"F".as_slice(), b"UF"].iter().any(|k| d.get(k).is_some_and(|o| doc.resolve(o).as_string().is_none()))
}

/// Whether a file specification holds the text: its name, file name or description does, or one of
/// its embedded streams does. An absent specification, or one that isn't a dictionary, is unknown
/// and counts. So is one whose `/F` or `/UF` is present but isn't a text string (directly or through
/// an indirect reference): a name, number, dictionary, array, stream or null is malformed, never read
/// as absent. An absent `/F` or `/UF` counts nothing.
fn spec_holds(c: &mut Contents<'_>, spec: Option<&Object>) -> bool {
    let Some(spec) = spec else { return true };
    if let Some(r) = spec.as_ref() {
        c.specs.insert(r);
    }
    let doc = c.doc;
    let held = doc.resolve(spec);
    let Some(d) = held.as_dict() else { return true };
    let related = d.get(b"RF").is_some_and(|rf| {
        let rf = rf.clone();
        c.rf_streams(&rf).iter().any(|s| s.0)
    });
    [b"F".as_slice(), b"UF", b"Desc"].iter().any(|k| hit_text(doc, c.search, d.get(k))) || c.ef_holds(d) || related || malformed_name(doc, d)
}

/// Embedded files in the `/EmbeddedFiles` name tree whose name, file name, description or contents
/// hold the text, file attachment annotations (the subtype read as the other annotation readers read
/// it, so an indirect one too) whose file does, and the embedded data of the document's multimedia
/// annotations and 3D models, which the catalog reaches however the annotation is named. A malformed
/// or unreadable node or reference counts as a place, since it may hold the text.
fn attachments(doc: &Document, search: &Search) -> usize {
    let mut c =
        Contents { doc, search, budget: DecodeBudget::new(MAX_EMBEDDED_TOTAL, usize::MAX), read: HashMap::new(), specs: HashSet::new(), rf_steps: 0 };
    let mut n = 0usize;
    // A `/Names` that is present but isn't a dictionary, a null included, may hold the embedded files:
    // one unknown place, never taken for absent.
    let names = doc.root().and_then(|r| doc.get(r).as_dict()?.get(b"Names").cloned());
    let tree = match names {
        None => None,
        Some(names) => {
            let held = doc.resolve(&names);
            match held.as_dict() {
                Some(d) => d.get(b"EmbeddedFiles").cloned(),
                None => {
                    n += 1;
                    None
                }
            }
        }
    };
    if let Some(tree) = tree {
        let mut seen = HashSet::new();
        let mut next = vec![(tree, 0usize)];
        let mut read = 0usize;
        while let Some((o, depth)) = next.pop() {
            if let Object::Ref(r) = &o
                && !seen.insert(*r)
            {
                continue;
            }
            if read >= MAX_NAME_TREE_NODES || depth > MAX_NAME_TREE_DEPTH {
                // A node past the cap isn't read: count one for what it holds.
                n = n.saturating_add(1);
                break;
            }
            read += 1;
            let held = doc.resolve(&o);
            let Some(node) = held.as_dict() else {
                n += 1;
                continue;
            };
            if let Some(leaves) = node.get(b"Names") {
                let leaves = doc.resolve(leaves);
                match leaves.as_array() {
                    Some(leaves) => {
                        for pair in leaves.chunks(2) {
                            // Both are evaluated: the specification is recorded and its contents read
                            // whatever its name says, so the `/EF` sweep below doesn't count them again.
                            let named = hit_text(doc, search, pair.first());
                            let spec = spec_holds(&mut c, pair.get(1));
                            n += usize::from(named || spec);
                        }
                    }
                    None => n += 1,
                }
            }
            if let Some(kids) = node.get(b"Kids") {
                let kids = doc.resolve(kids);
                match kids.as_array() {
                    Some(kids) => next.extend(kids.iter().map(|k| (k.clone(), depth.saturating_add(1)))),
                    None => n += 1,
                }
            }
        }
    }
    for page in pdfcraft_model::pages(doc) {
        for a in crate::annots_of(doc, &page.dict) {
            let held = doc.resolve(&a);
            let Some(annot) = held.as_dict() else {
                n += 1;
                continue;
            };
            if crate::subtype(doc, annot).as_deref() == Some(b"FileAttachment".as_slice()) {
                n += usize::from(spec_holds(&mut c, annot.get(b"FS")));
            }
        }
    }
    // The embedded data the catalog reaches outside those lists: a movie's, a rich media asset's or a
    // rendition's `/EF`, and a 3D model's `/3DD`. A specification's own `/EF` already searched (its
    // holder recorded in `c.specs`) counts nothing here, and a stream already read counts nothing.
    // An `/EF` in a specification written inside another object is not searched by [`spec_holds`],
    // so it is counted here even when its holder is recorded. Failing to walk the graph counts as a
    // place, as it does for XMP.
    match crate::sanitize::owned_values(doc, b"EF") {
        Ok(values) => {
            for (holder, own, v) in &values {
                if !*own || !c.specs.contains(holder) {
                    n = n.saturating_add(c.ef_places(v));
                }
            }
        }
        Err(_) => n = n.saturating_add(1),
    }
    // The related files (`/RF`) of the file specifications the walks above didn't search, as the `/EF`
    // sweep above does for their `/EF`.
    match crate::sanitize::owned_values(doc, b"RF") {
        Ok(values) => {
            for (holder, own, v) in &values {
                if !*own || !c.specs.contains(holder) {
                    n = n.saturating_add(c.rf_places(v));
                }
            }
        }
        Err(_) => n = n.saturating_add(1),
    }
    match crate::sanitize::owned_values(doc, b"3DD") {
        Ok(values) => {
            for (_, _, v) in &values {
                n = n.saturating_add(c.model_places(v));
            }
        }
        Err(_) => n = n.saturating_add(1),
    }
    n
}

/// The text of an embedded file's bytes, lossily: UTF-16 told by its byte-order mark (`FE FF`
/// big-endian, `FF FE` little-endian) is decoded as such, since read as UTF-8 its non-ASCII
/// characters would never match; anything else is read as UTF-8. An odd last byte is left out,
/// and a lone surrogate becomes U+FFFD, so nothing that is there is dropped from the search.
fn embedded_text(bytes: &[u8]) -> String {
    let utf16 = |body: &[u8], be: bool| -> String {
        let units = body.as_chunks::<2>().0.iter().map(|&p| if be { u16::from_be_bytes(p) } else { u16::from_le_bytes(p) });
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
    };
    match bytes {
        [0xFE, 0xFF, rest @ ..] => utf16(rest, true),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, false),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Annotations on the pages, other than form field widgets and pop-ups (which show their
/// parent's text), whose text or author holds it.
fn comments(doc: &Document, search: &Search, hit: &dyn Fn(Option<&Object>) -> bool) -> usize {
    let mut seen = HashSet::new();
    let mut n = 0usize;
    for page in pdfcraft_model::pages(doc) {
        for a in crate::annots_of(doc, &page.dict) {
            if let Some(r) = a.as_ref()
                && !seen.insert(r)
            {
                continue;
            }
            let Some(a) = doc.resolve(&a).as_dict().cloned() else { continue };
            if matches!(a.name(b"Subtype"), Some(b"Widget" | b"Popup")) {
                continue;
            }
            // Rich text is XHTML: its text is searched, not its markup. A rich text stream that
            // can't be read counts as holding it.
            let rich = a.get(b"RC").is_some_and(|o| rich_text(doc, o).is_none_or(|t| !t.trim().is_empty() && search.text(&t)));
            n += usize::from(rich || [b"Contents".as_slice(), b"T", b"Subj"].iter().any(|k| hit(a.get(k))));
        }
    }
    n
}

/// The text of a rich text string or stream (`/RC`), markup left out; `None` when a stream
/// can't be read (strictly, as UTF-8, within the XMP limit).
fn rich_text(doc: &Document, o: &Object) -> Option<String> {
    let xml = match &*doc.resolve(o) {
        Object::String(s) => crate::metadata::text_string(s),
        Object::Stream(s) if s.filters().len() <= 1 => {
            String::from_utf8(doc.with_direct_parms(s).decoded_first_filter_strict(crate::metadata::MAX_XMP_BYTES).ok()?).ok()?
        }
        Object::Stream(_) => return None,
        _ => return Some(String::new()),
    };
    Some(crate::metadata::xml_values(&xml).join(" "))
}

/// XMP streams on anything reachable from the catalog other than the catalog's and the pages'
/// own, each counted once, that hold the text or can't be read.
fn xmp(doc: &Document, search: &Search) -> usize {
    let scrubbed: HashSet<ObjRef> = crate::metadata::catalog_and_pages(doc).into_iter().collect();
    let Ok(values) = crate::sanitize::owned_values(doc, b"Metadata") else {
        // A graph too deep to walk: some XMP may be there, unread.
        return 1;
    };
    let mut seen = HashSet::new();
    let mut n = 0usize;
    for (holder, own, v) in values {
        if own && scrubbed.contains(&holder) {
            continue;
        }
        if let Some(r) = v.as_ref()
            && !seen.insert(r)
        {
            continue;
        }
        // An entry that isn't a stream holds no XMP.
        if !matches!(&*doc.resolve(&v), Object::Stream(_)) {
            continue;
        }
        n += usize::from(search.xmp(doc, &v));
    }
    n
}
