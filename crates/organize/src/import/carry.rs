use std::ops::Deref;
use std::sync::Arc;

use super::copy::Copier;
use super::{Dict, Document, HashMap, HashSet, ObjRef, Object, OrganizeError, name_tree_entries};

/// Copy a source's document-level attachments (`/Names /EmbeddedFiles`) into `dst`.
pub(super) fn collect_attachments(dst: &mut Document, src: &Document, out: &mut Vec<(Vec<u8>, Object)>) -> Result<(), OrganizeError> {
    let Some(tree) = src
        .root()
        .and_then(|r| src.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Names").map(|n| src.resolve(n)))
        .and_then(|n| n.as_dict().and_then(|d| d.get(b"EmbeddedFiles").cloned()))
    else {
        return Ok(());
    };
    let mut entries = Vec::new();
    name_tree_entries(src, &tree, 0, &mut HashSet::new(), &mut entries);
    let mut copier = Copier::new(src, HashMap::new(), HashMap::new());
    for (k, v) in entries {
        let v = copier.copy_value(dst, &v, None)?;
        out.push((k, v));
    }
    Ok(())
}

/// Write attachments as a flat, sorted `/EmbeddedFiles` name tree; duplicate names get " (2)"…
pub(crate) fn set_attachments(dst: &mut Document, mut entries: Vec<(Vec<u8>, Object)>) -> Result<(), OrganizeError> {
    write_attachments(dst, &mut entries, true)
}

/// Rewrite the name tree without changing attachment keys (used when editing one file spec).
pub(crate) fn set_attachments_exact(dst: &mut Document, mut entries: Vec<(Vec<u8>, Object)>) -> Result<(), OrganizeError> {
    write_attachments(dst, &mut entries, false)
}

/// Write a flat, sorted `/EmbeddedFiles` name tree, optionally renaming duplicate keys.
fn write_attachments(dst: &mut Document, entries: &mut [(Vec<u8>, Object)], uniquify: bool) -> Result<(), OrganizeError> {
    if entries.is_empty() {
        return Ok(());
    }
    // Names are compared and numbered as text, and a renamed key keeps the encoding it came in:
    // " (2)" is appended as UTF-16 to a UTF-16 key (either byte order) and as bytes to a
    // PDFDocEncoding one, so a name with an accent or Chinese letters never gets ASCII bytes
    // appended to it and the rest of the key stays byte for byte as the file wrote it.
    if uniquify {
        let reserved: std::collections::HashSet<String> = entries.iter().map(|(k, _)| key_text(k)).collect();
        let mut seen = std::collections::HashSet::new();
        for (k, _) in entries.iter_mut() {
            let base = key_text(k);
            if seen.insert(base.clone()) {
                continue;
            }
            let mut n = 2;
            let suffix = loop {
                let suffix = format!(" ({n})");
                n += 1;
                let text = format!("{base}{suffix}");
                if !reserved.contains(&text) && seen.insert(text) {
                    break suffix;
                }
            };
            append_in_encoding(k, &suffix);
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut names = Vec::new();
    for (k, v) in entries.iter() {
        names.push(Object::String(pdfcraft_cos::PdfString::literal(k.clone())));
        names.push(v.clone());
    }
    let mut tree = Dict::new();
    tree.set(b"Names".to_vec(), Object::Array(names));
    let tree = dst.add(tree);
    let root = dst.root().ok_or(OrganizeError::NoPageTree)?;
    // `/Names` may be an indirect dictionary (Acrobat writes it so): update it where it is, so
    // its other trees (/Dests, /JavaScript…) stay.
    if let Some(Object::Ref(names)) = dst.get(root).as_dict().and_then(|c| c.get(b"Names").cloned())
        && dst.get(names).as_dict().is_some()
    {
        dst.update_dict(names, |n| n.set(b"EmbeddedFiles".to_vec(), Object::Ref(tree)))?;
        return Ok(());
    }
    dst.update_dict(root, |c| {
        let mut n = match c.get(b"Names") {
            Some(Object::Dict(d)) => d.clone(),
            _ => Dict::new(),
        };
        n.set(b"EmbeddedFiles".to_vec(), Object::Ref(tree));
        c.set(b"Names".to_vec(), Object::Dict(n));
    })?;
    Ok(())
}

/// A source's entry in the combined outline (see [`add_outline`]): its title, its first page in the
/// result, and its own bookmarks, read from the source when it was added.
pub(super) struct Mark {
    pub(super) title: String,
    pub(super) page: ObjRef,
    pub(super) outline: Vec<OutlineNode>,
}

/// One of a source's bookmarks, read and ready to write: its title, colour and flags, its destination
/// in the result (`None` when the page it points at was not copied), its action when it opens a web
/// address or another file (see [`outside_action`]), whether it is open, and its own bookmarks.
pub(super) struct OutlineNode {
    title: Option<Object>,
    colour: Option<Object>,
    flags: Option<Object>,
    dest: Option<Object>,
    action: Option<Object>,
    /// The source's action, until it is read (see [`add_actions`]).
    pending: Option<Object>,
    open: bool,
    children: Vec<OutlineNode>,
}

/// The most text, in bytes, one source's bookmarks bring in their actions: only the actions of
/// bookmarks that stay count. Bookmarks can share one address that the file holds once, and each
/// gets its own copy here.
const MAX_ACTION_TEXT: usize = 4 << 20;

/// The bookmarks of `src`, with destinations mapped through `pages` (source page to copied page). They
/// are read while `src` is at hand, so the source itself need not be kept. With `actions`, a bookmark
/// that opens a web address or another file keeps that (see [`outside_action`]): Combine and Insert
/// Pages from File ask for it, Extract Pages and Split do not, and keep titles and destinations only.
pub(super) fn source_outline(src: &Document, pages: HashMap<ObjRef, ObjRef>, actions: bool) -> Vec<OutlineNode> {
    let first = src
        .root()
        .and_then(|r| src.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Outlines").map(|o| src.resolve(o)))
        .and_then(|o| o.as_dict().and_then(|d| d.reference(b"First")));
    // Alias keys name one copy by several generations: count the copies, not the keys.
    let copied = pages.values().collect::<HashSet<_>>().len();
    let whole = crate::page_count(src).is_ok_and(|n| copied >= n);
    let mapper = Copier::new(src, HashMap::new(), pages);
    let mut budget = 10_000usize;
    let outline = outline_level(&mapper, first, 0, &mut budget, actions);
    // Of some of the pages, only the bookmarks that lead to a copied page and those above them:
    // the others would carry their titles along into a file without their pages.
    let mut outline = if whole { outline } else { kept_bookmarks(outline) };
    // After that, so the room for text goes to the actions that stay, not to those of bookmarks that
    // are left out.
    let mut room = MAX_ACTION_TEXT;
    add_actions(src, &mut outline, &mut room);
    outline
}

/// Read the pending actions of `nodes` and of the bookmarks under them, in order, each taking its text
/// from `room` (see [`outside_action`]). [`outline_level`] already bounds the depth.
fn add_actions(src: &Document, nodes: &mut [OutlineNode], room: &mut usize) {
    for node in nodes {
        if let Some(action) = node.pending.take() {
            node.action = outside_action(src, &action, room);
        }
        add_actions(src, &mut node.children, room);
    }
}

/// A bookmark's action when it opens a web address (URI) or another file (GoToR), rebuilt from plain
/// values only, so it refers to nothing in `src` and brings no page, embedded file or chained action
/// along. A file system marker (`/FS`) stays with it, so a name that is a URL is not read as a local
/// file's. Other actions stay behind: GoToE, Launch, Named, SetOCGState, scripts, form actions and
/// those without a type. So does one that can't be read, or has no address or file name.
///
/// Nothing is copied before the action is known to stay, since many bookmarks can share one that
/// stays behind: its values are looked at where they are (see [`follow`]), and their strings and
/// names, and those of a GoToR's place, are measured against `room` (the text still allowed, see
/// [`text_len`]). An action that doesn't fit is left out whole, a place that can be used included,
/// and one that is left out leaves `room` as it was.
fn outside_action(src: &Document, action: &Object, room: &mut usize) -> Option<Object> {
    const ACTION: [&[u8]; 5] = [b"S", b"FS", b"URI", b"IsMap", b"NewWindow"];
    const FILE: [&[u8]; 4] = [b"Type", b"FS", b"F", b"UF"];
    let action = follow(src, action);
    let action = action.as_dict()?;
    let kind = follow(src, action.get(b"S")?);
    let remote = match kind.as_name()? {
        b"URI" => false,
        b"GoToR" => true,
        _ => return None,
    };
    let entries = plain_entries(src, action, &ACTION);
    // A GoToR's file: a name, or a file specification, of which only some entries are copied.
    let file = if remote { Some(follow(src, action.get(b"F")?)) } else { None };
    let spec = file.as_deref().and_then(Object::as_dict).map(|d| plain_entries(src, d, &FILE));
    let file_len = match (&spec, &file) {
        (Some(spec), _) => entries_len(spec),
        (None, Some(name)) => text_len(name),
        (None, None) => 0,
    };
    // Before the text is looked at, so one too long is not even read through.
    let mut left = room.checked_sub(entries_len(&entries).saturating_add(file_len))?;
    let usable = match (&spec, &file) {
        (Some(spec), _) => has_text(entry(spec, b"UF")) || has_text(entry(spec, b"F")),
        (None, Some(name)) => has_text(Some(name)),
        (None, None) => has_text(entry(&entries, b"URI")),
    };
    if !usable {
        return None;
    }
    // A GoToR's place, decided before anything is copied. One that can't be used leaves the file to
    // open at its default view; a usable one that doesn't fit leaves the whole action out, since
    // the link would otherwise open somewhere else than the source's.
    let dest = match action.get(b"D").filter(|_| remote) {
        Some(d) => match remote_dest(src, d, left) {
            Place::Usable(dest, len) => {
                left -= len;
                Some(dest)
            }
            Place::Unusable => None,
            Place::TooLong => return None,
        },
        None => None,
    };
    *room = left;
    let mut out = copy_entries(&entries);
    if let Some(file) = &file {
        let file = match &spec {
            Some(spec) => Object::Dict(copy_entries(spec)),
            None => Object::clone(file),
        };
        out.set(b"F".to_vec(), file);
    }
    if let Some(dest) = dest {
        out.set(b"D".to_vec(), dest);
    }
    Some(Object::Dict(out))
}

/// What a GoToR's `/D` comes to (see [`remote_dest`]).
enum Place {
    /// The place to write, and the bytes of text it takes of the room.
    Usable(Object, usize),
    /// Nothing that can be used: the file opens at its default view.
    Unusable,
    /// A place that can be used, but whose text is more than the room left.
    TooLong,
}

/// Where a GoToR goes in its file: a name, or an array of a page number, a type and that type's
/// numbers (ISO 32000-2 §12.3.2.2), any of which but `/FitR`'s may be null or left off. Entries past
/// them are dropped. Anything else is [`Place::Unusable`], such as an array that names a page object,
/// which could only be a page of `src`. A place that is usable but whose text is more than the `room`
/// left is [`Place::TooLong`], and is not copied. Nothing is taken from `room` here.
fn remote_dest(src: &Document, dest: &Object, room: usize) -> Place {
    let dest = follow(src, dest);
    let Some(a) = dest.as_array() else {
        let named = match &*dest {
            Object::Name(n) => !n.is_empty(),
            other => has_text(Some(other)),
        };
        return match (named, text_len(&dest)) {
            (false, _) => Place::Unusable,
            (true, len) if len > room => Place::TooLong,
            (true, len) => Place::Usable(Object::clone(&dest), len),
        };
    };
    let (Some(page), Some(kind)) = (a.first().map(|p| follow(src, p)), a.get(1).map(|k| follow(src, k))) else {
        return Place::Unusable;
    };
    if !matches!(*page, Object::Int(n) if n >= 0) {
        return Place::Unusable;
    }
    let (count, rectangle) = match kind.as_name() {
        Some(b"Fit" | b"FitB") => (0, false),
        Some(b"FitH" | b"FitBH" | b"FitV" | b"FitBV") => (1, false),
        Some(b"XYZ") => (3, false),
        Some(b"FitR") => (4, true),
        _ => return Place::Unusable,
    };
    if rectangle && a.len() < 2 + count {
        return Place::Unusable;
    }
    let mut out = vec![Object::clone(&page), Object::clone(&kind)];
    for v in a.iter().skip(2).take(count) {
        let v = follow(src, v);
        match *v {
            Object::Int(_) | Object::Real(_) => {}
            Object::Null if !rectangle => {}
            _ => return Place::Unusable,
        }
        out.push(Object::clone(&v));
    }
    let len = text_len(&kind);
    if len > room { Place::TooLong } else { Place::Usable(Object::Array(out), len) }
}

/// Whether `value` is a string with text in it.
fn has_text(value: Option<&Object>) -> bool {
    value.and_then(Object::as_string).is_some_and(|s| s.text_chars().next().is_some())
}

/// The bytes of the string or name `value`: what copying it takes of the room for text.
fn text_len(value: &Object) -> usize {
    match value {
        Object::String(s) => s.bytes.len(),
        Object::Name(n) => n.len(),
        _ => 0,
    }
}

/// A value of the source, not cloned: where it is, or the object a reference leads to.
enum Followed<'a> {
    Direct(&'a Object),
    Referenced(Arc<Object>),
}

impl Deref for Followed<'_> {
    type Target = Object;

    fn deref(&self) -> &Object {
        match self {
            Followed::Direct(value) => value,
            Followed::Referenced(value) => value,
        }
    }
}

/// `value`, followed when it is a reference. Unlike [`Document::resolve`], which clones a direct
/// value, this never copies one.
fn follow<'a>(src: &Document, value: &'a Object) -> Followed<'a> {
    match value {
        Object::Ref(_) => Followed::Referenced(src.resolve(value)),
        direct => Followed::Direct(direct),
    }
}

/// The entries `keys` of `d` whose values are plain: not an array, a dictionary or a stream. None is
/// cloned yet (see [`copy_entries`]).
fn plain_entries<'a>(src: &Document, d: &'a Dict, keys: &[&'static [u8]]) -> Vec<(&'static [u8], Followed<'a>)> {
    keys.iter()
        .filter_map(|&key| {
            let value = follow(src, d.get(key)?);
            (!matches!(*value, Object::Ref(_) | Object::Array(_) | Object::Dict(_) | Object::Stream(_))).then_some((key, value))
        })
        .collect()
}

/// The value of `key` in `entries`.
fn entry<'a>(entries: &'a [(&[u8], Followed<'_>)], key: &[u8]) -> Option<&'a Object> {
    entries.iter().find(|(k, _)| *k == key).map(|(_, v)| &**v)
}

/// The [`text_len`] of all `entries`.
fn entries_len(entries: &[(&[u8], Followed<'_>)]) -> usize {
    entries.iter().fold(0, |len, (_, v)| len.saturating_add(text_len(v)))
}

/// A dictionary of copies of `entries`.
fn copy_entries(entries: &[(&[u8], Followed<'_>)]) -> Dict {
    let mut out = Dict::new();
    for (key, v) in entries {
        out.set(key.to_vec(), Object::clone(v));
    }
    out
}

/// `nodes` without the bookmarks whose page was not copied (no destination left), unless a bookmark
/// under them stays. [`outline_level`] already bounds the depth.
pub(super) fn kept_bookmarks(nodes: Vec<OutlineNode>) -> Vec<OutlineNode> {
    nodes
        .into_iter()
        .filter_map(|mut n| {
            n.children = kept_bookmarks(n.children);
            (n.dest.is_some() || !n.children.is_empty()).then_some(n)
        })
        .collect()
}

/// One level of bookmarks from `first` (its siblings), each with its children. Cycle- and size-safe:
/// at most `budget` bookmarks are read in all, and nesting stops at 32 levels. With `actions`, the
/// action of a bookmark without a destination is kept for [`add_actions`], which reads it.
fn outline_level(m: &Copier<'_>, first: Option<ObjRef>, depth: u8, budget: &mut usize, actions: bool) -> Vec<OutlineNode> {
    if depth > 32 {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut made = Vec::new();
    let mut cur = first;
    while let Some(r) = cur {
        if !seen.insert(r) || *budget == 0 {
            break;
        }
        *budget -= 1;
        let Some(item) = m.src.get(r).as_dict().cloned() else { break };
        cur = item.reference(b"Next");
        let title = item.get(b"Title").map(|t| m.src.resolve(t).as_ref().clone());
        let colour = item.get(b"C").map(|v| m.src.resolve(v).as_ref().clone());
        let flags = item.get(b"F").map(|v| m.src.resolve(v).as_ref().clone());
        let target = item.get(b"Dest").cloned().or_else(|| {
            let a = m.src.resolve(item.get(b"A")?);
            let a = a.as_dict()?;
            let is_goto = a.get(b"S").map(|s| m.src.resolve(s)).as_deref().and_then(Object::as_name) == Some(b"GoTo");
            is_goto.then(|| a.get(b"D").cloned()).flatten()
        });
        let dest = target.and_then(|t| m.map_dest(&t));
        let pending = item.get(b"A").filter(|_| actions && dest.is_none()).cloned();
        let open = item.get(b"Count").and_then(|c| m.src.resolve(c).as_int()).is_some_and(|c| c > 0);
        let children = outline_level(m, item.reference(b"First"), depth + 1, budget, actions);
        made.push(OutlineNode { title, colour, flags, dest, action: None, pending, open, children });
    }
    made
}

/// Write `nodes` as one level under `parent`: each bookmark is created, then its children, depth first
/// and in order, so the object numbers come out as they always did. Returns the level's first and last
/// item and how many items it has (`None` when it is empty).
pub(super) fn write_outline_level(
    dst: &mut Document,
    parent: ObjRef,
    nodes: &[OutlineNode],
) -> Result<Option<(ObjRef, ObjRef, usize)>, OrganizeError> {
    let mut made: Vec<ObjRef> = Vec::new();
    for node in nodes {
        let new = dst.add(Object::Null);
        let mut d = Dict::new();
        if let Some(t) = &node.title {
            d.set(b"Title".to_vec(), t.clone());
        }
        if let Some(c) = &node.colour {
            d.set(b"C".to_vec(), c.clone());
        }
        if let Some(f) = &node.flags {
            d.set(b"F".to_vec(), f.clone());
        }
        if let Some(dest) = &node.dest {
            d.set(b"Dest".to_vec(), dest.clone());
        }
        if let Some(action) = &node.action {
            d.set(b"A".to_vec(), action.clone());
        }
        d.set(b"Parent".to_vec(), Object::Ref(parent));
        if let Some(prev) = made.last() {
            d.set(b"Prev".to_vec(), Object::Ref(*prev));
            dst.update_dict(*prev, |p| p.set(b"Next".to_vec(), Object::Ref(new)))?;
        }
        if let Some((f, l, n)) = write_outline_level(dst, new, &node.children)? {
            d.set(b"First".to_vec(), Object::Ref(f));
            d.set(b"Last".to_vec(), Object::Ref(l));
            // Keep the source's open/closed state.
            d.set(b"Count".to_vec(), Object::Int(if node.open { n as i64 } else { -(n as i64) }));
        }
        dst.set(new, Object::Dict(d));
        made.push(new);
    }
    Ok(match (made.first(), made.last()) {
        (Some(first), Some(last)) => Some((*first, *last, made.len())),
        _ => None,
    })
}

/// Replace the outline with one bookmark per source (title → its first page), each holding a collapsed
/// copy of that source's own bookmarks with destinations mapped to the copied pages.
pub(super) fn add_outline(doc: &mut Document, marks: &[Mark]) -> Result<(), OrganizeError> {
    if marks.is_empty() {
        return Ok(());
    }
    let outlines = doc.add(Object::Null);
    let items: Vec<ObjRef> = marks.iter().map(|_| doc.add(Object::Null)).collect();
    let (Some(&first_item), Some(&last_item)) = (items.first(), items.last()) else { return Ok(()) };
    for (i, (mark, r)) in marks.iter().zip(&items).enumerate() {
        let mut d = Dict::new();
        d.set(b"Title".to_vec(), Object::String(pdfcraft_cos::PdfString::text(&mark.title)));
        d.set(b"Parent".to_vec(), Object::Ref(outlines));
        d.set(b"Dest".to_vec(), Object::Array(vec![Object::Ref(mark.page), Object::name("Fit")]));
        if i > 0 {
            d.set(b"Prev".to_vec(), Object::Ref(items[i - 1]));
        }
        if let Some(next) = items.get(i + 1) {
            d.set(b"Next".to_vec(), Object::Ref(*next));
        }
        if let Some((f, l, n)) = write_outline_level(doc, *r, &mark.outline)? {
            d.set(b"First".to_vec(), Object::Ref(f));
            d.set(b"Last".to_vec(), Object::Ref(l));
            d.set(b"Count".to_vec(), Object::Int(-(n as i64))); // collapsed
        }
        doc.set(*r, Object::Dict(d));
    }
    let mut o = Dict::new();
    o.set(b"Type".to_vec(), Object::name("Outlines"));
    o.set(b"First".to_vec(), Object::Ref(first_item));
    o.set(b"Last".to_vec(), Object::Ref(last_item));
    o.set(b"Count".to_vec(), Object::Int(items.len() as i64));
    doc.set(outlines, Object::Dict(o));
    let root = doc.root().ok_or(OrganizeError::NoPageTree)?;
    doc.update_dict(root, |c| {
        c.set(b"Outlines".to_vec(), Object::Ref(outlines));
        c.set(b"PageMode".to_vec(), Object::name("UseOutlines"));
    })?;
    Ok(())
}

/// A name-tree key as text: UTF-16 with either byte-order mark, else PDFDocEncoding.
fn key_text(key: &[u8]) -> String {
    match key {
        [0xff, 0xfe, rest @ ..] => {
            let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            String::from_utf16_lossy(&units)
        }
        _ => pdfcraft_cos::PdfString::literal(key.to_vec()).to_text(),
    }
}

/// Appends `suffix` (ASCII) to `key` in the key's own encoding.
fn append_in_encoding(key: &mut Vec<u8>, suffix: &str) {
    match key.get(..2) {
        Some([0xfe, 0xff]) | Some([0xff, 0xfe]) => {
            // A leftover last byte is not a unit (readers leave it out when decoding). Drop it
            // so the suffix stays aligned, then append in the key's byte order.
            if key.len() % 2 == 1 {
                key.pop();
            }
            if key[0] == 0xfe {
                key.extend(suffix.encode_utf16().flat_map(u16::to_be_bytes));
            } else {
                key.extend(suffix.encode_utf16().flat_map(u16::to_le_bytes));
            }
        }
        _ => key.extend_from_slice(suffix.as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::attachment_keys;

    fn build(bodies: &[&str]) -> Document {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, b) in bodies.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", bodies.len() + 1).as_bytes());
        Document::open(Arc::new(out)).expect("opens")
    }

    #[test]
    fn set_attachments_renames_a_truncated_utf16_key_without_misaligning_the_suffix() {
        // A UTF-16 "A" with a leftover trailing byte: to_text ignores that byte, and a
        // byte-preserving append of " (2)" would pair it with the suffix and store the wrong name.
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ];
        for (order, truncated) in [("BE", [0xfe, 0xff, 0x00, 0x41, 0x00].as_slice()), ("LE", [0xff, 0xfe, 0x41, 0x00, 0x00].as_slice())] {
            let mut doc = build(&bodies);
            set_attachments(&mut doc, vec![(truncated.to_vec(), Object::Null), (truncated.to_vec(), Object::Null)]).unwrap();
            let entries = crate::attachments::entries(&doc);
            let names: Vec<String> = entries.iter().map(|(k, _)| key_text(k)).collect();
            assert_eq!(names, ["A", "A (2)"], "{order}");
            let renamed = entries.iter().map(|(k, _)| k).find(|k| key_text(k) == "A (2)").expect("{order}: renamed key");
            assert_eq!(renamed.len() % 2, 0, "{order}: the renamed key is a complete UTF-16 string");
        }
    }

    #[test]
    fn set_attachments_does_not_clobber_later_numbered_attachment_name() {
        let mut doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ]);
        let entries =
            vec![(b"report.pdf".to_vec(), Object::Null), (b"report.pdf".to_vec(), Object::Null), (b"report.pdf (2)".to_vec(), Object::Null)];
        set_attachments(&mut doc, entries).unwrap();
        assert_eq!(attachment_keys(&doc), ["report.pdf", "report.pdf (2)", "report.pdf (3)"]);
    }

    #[test]
    fn source_outline_resolves_indirect_goto_action_type_and_count() {
        let src = build(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Outlines /First 5 0 R /Last 5 0 R /Count 1 >>",
            "<< /Title (Parent) /Parent 4 0 R /First 6 0 R /Last 6 0 R /Count 8 0 R /A << /S 7 0 R /D [3 0 R /Fit] >> >>",
            "<< /Title (Child) /Parent 5 0 R /Dest [3 0 R /Fit] >>",
            "/GoTo",
            "1",
        ]);
        let nodes = source_outline(&src, HashMap::from([(ObjRef::new(3, 0), ObjRef::new(3, 0))]), true);
        assert_eq!(nodes.len(), 1);
        assert!(nodes[0].dest.is_some());
        assert!(nodes[0].open);
    }
}
