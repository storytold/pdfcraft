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
    open: bool,
    children: Vec<OutlineNode>,
}

/// The most text, in bytes, one source's bookmarks bring in their actions. Bookmarks can share one
/// address that the file holds once, and each gets its own copy here.
const MAX_ACTION_TEXT: usize = 4 << 20;

/// The bookmarks of `src`, with destinations mapped through `pages` (source page to copied page). They
/// are read while `src` is at hand, so the source itself need not be kept.
pub(super) fn source_outline(src: &Document, pages: HashMap<ObjRef, ObjRef>) -> Vec<OutlineNode> {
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
    let mut room = MAX_ACTION_TEXT;
    let outline = outline_level(&mapper, first, 0, &mut budget, &mut room);
    // Of some of the pages, only the bookmarks that lead to a copied page and those above them:
    // the others would carry their titles along into a file without their pages.
    if whole { outline } else { kept_bookmarks(outline) }
}

/// A bookmark's action when it opens a web address (URI) or another file (GoToR), rebuilt from plain
/// values only, so it refers to nothing in `src` and brings no page, embedded file or chained action
/// along. A file system marker (`/FS`) stays with it, so a name that is a URL is not read as a local
/// file's. Other actions stay behind: GoToE, Launch, Named, SetOCGState, scripts, form actions and
/// those without a type. So does one that can't be read, or has no address or file name.
///
/// The type is read first, so an action that stays behind costs nothing. Each string or name is
/// taken from `room` (the text still allowed, see [`take`]) before it is copied, so a value that no
/// longer fits is never cloned: the action is left out, with `room` as it was.
fn outside_action(src: &Document, action: &Object, room: &mut usize) -> Option<Object> {
    let action = src.resolve(action);
    let action = action.as_dict()?;
    let kind = action.get(b"S").map(|s| src.resolve(s));
    if !matches!(kind.as_deref().and_then(Object::as_name), Some(b"URI" | b"GoToR")) {
        return None;
    }
    let mut left = *room;
    let action = outside_entries(src, action, &mut left)?;
    *room = left;
    Some(action)
}

/// The part of [`outside_action`] that copies, with `room` taken from as it goes.
fn outside_entries(src: &Document, action: &Dict, room: &mut usize) -> Option<Object> {
    const ACTION: [&[u8]; 5] = [b"S", b"FS", b"URI", b"IsMap", b"NewWindow"];
    const FILE: [&[u8]; 4] = [b"Type", b"FS", b"F", b"UF"];
    let mut out = plain_entries(src, action, &ACTION, room);
    let remote = match out.name(b"S")? {
        b"URI" if has_text(out.get(b"URI")) => false,
        b"GoToR" => true,
        _ => return None,
    };
    if remote {
        let file = src.resolve(action.get(b"F")?);
        let file = match &*file {
            Object::Dict(spec) => {
                let spec = plain_entries(src, spec, &FILE, room);
                (has_text(spec.get(b"UF")) || has_text(spec.get(b"F"))).then_some(Object::Dict(spec))?
            }
            name => {
                if !has_text(Some(name)) || !take(name, room) {
                    return None;
                }
                name.clone()
            }
        };
        out.set(b"F".to_vec(), file);
        // Without a usable place the file still opens.
        if let Some(dest) = action.get(b"D").and_then(|d| remote_dest(src, d, room)) {
            out.set(b"D".to_vec(), dest);
        }
    }
    Some(Object::Dict(out))
}

/// Where a GoToR goes in its file: a name, or an array of a page number, a type and that type's
/// numbers (ISO 32000-2 §12.3.2.2), any of which but `/FitR`'s may be null or left off. Entries past
/// them are dropped. `None` for anything else, such as an array that names a page object, which could
/// only be a page of `src`.
fn remote_dest(src: &Document, dest: &Object, room: &mut usize) -> Option<Object> {
    let dest = src.resolve(dest);
    let Some(a) = dest.as_array() else {
        let named = match &*dest {
            Object::Name(n) => !n.is_empty(),
            other => has_text(Some(other)),
        };
        return (named && take(&dest, room)).then(|| dest.as_ref().clone());
    };
    let page = plain(src, a.first()?, room)?;
    if !matches!(page, Object::Int(n) if n >= 0) {
        return None;
    }
    let kind = plain(src, a.get(1)?, room)?;
    let (count, rectangle) = match kind.as_name()? {
        b"Fit" | b"FitB" => (0, false),
        b"FitH" | b"FitBH" | b"FitV" | b"FitBV" => (1, false),
        b"XYZ" => (3, false),
        b"FitR" => (4, true),
        _ => return None,
    };
    if rectangle && a.len() < 2 + count {
        return None;
    }
    let mut out = vec![page, kind];
    for v in a.iter().skip(2).take(count) {
        let v = plain(src, v, room)?;
        match v {
            Object::Int(_) | Object::Real(_) => {}
            Object::Null if !rectangle => {}
            _ => return None,
        }
        out.push(v);
    }
    Some(Object::Array(out))
}

/// Whether `value` is a string with text in it.
fn has_text(value: Option<&Object>) -> bool {
    value.and_then(Object::as_string).is_some_and(|s| s.text_chars().next().is_some())
}

/// Takes the bytes of the string or name `value` from `room`. `false`, and nothing taken, when more
/// than `room` is left of it: the value is then not to be copied.
fn take(value: &Object, room: &mut usize) -> bool {
    let len = match value {
        Object::String(s) => s.bytes.len(),
        Object::Name(n) => n.len(),
        _ => 0,
    };
    match room.checked_sub(len) {
        Some(left) => {
            *room = left;
            true
        }
        None => false,
    }
}

/// The entries `keys` of `d` whose values are plain (see [`plain`]).
fn plain_entries(src: &Document, d: &Dict, keys: &[&[u8]], room: &mut usize) -> Dict {
    let mut out = Dict::new();
    for key in keys {
        if let Some(v) = d.get(key).and_then(|v| plain(src, v, room)) {
            out.set(key.to_vec(), v);
        }
    }
    out
}

/// `value`, resolved, unless it is an array, a dictionary or a stream, or its text no longer fits in
/// `room` (see [`take`]); it is not cloned then.
fn plain(src: &Document, value: &Object, room: &mut usize) -> Option<Object> {
    let value = src.resolve(value);
    if matches!(*value, Object::Ref(_) | Object::Array(_) | Object::Dict(_) | Object::Stream(_)) || !take(&value, room) {
        return None;
    }
    Some(value.as_ref().clone())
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
/// at most `budget` bookmarks are read in all, and nesting stops at 32 levels. An action whose text no
/// longer fits in the `room` left for the actions' text stays behind (see [`outside_action`]).
fn outline_level(m: &Copier<'_>, first: Option<ObjRef>, depth: u8, budget: &mut usize, room: &mut usize) -> Vec<OutlineNode> {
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
        let action = item.get(b"A").filter(|_| dest.is_none()).and_then(|a| outside_action(m.src, a, room));
        let open = item.get(b"Count").and_then(|c| m.src.resolve(c).as_int()).is_some_and(|c| c > 0);
        let children = outline_level(m, item.reference(b"First"), depth + 1, budget, room);
        made.push(OutlineNode { title, colour, flags, dest, action, open, children });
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
        let nodes = source_outline(&src, HashMap::from([(ObjRef::new(3, 0), ObjRef::new(3, 0))]));
        assert_eq!(nodes.len(), 1);
        assert!(nodes[0].dest.is_some());
        assert!(nodes[0].open);
    }
}
