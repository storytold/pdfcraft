use super::annotations::MAX_LINK_ATTACHMENT_TEXT_BYTES;
#[cfg(test)]
use super::core::inspect;
use super::core::{load_options, spend};
use super::model::{DestView, LinkTarget, MAX_DEST_NAME_BYTES, OutlineItem, PageInfo};
use super::{
    Arc, AssertUnwindSafe, BTreeMap, Dictionary, Document, HashMap, HashSet, Inspector, LazyStructure, MAX_LABEL_BYTES, MAX_LABEL_TOTAL_BYTES,
    MAX_LABEL_TREE_DEPTH, MAX_LABEL_TREE_WORK, MAX_PREFIX_BYTES, MAX_PREFIX_TOTAL_BYTES, Object, ObjectId, Structure, alpha, catch_unwind, roman,
};

/// `DocInfo::outline` holds the first this many bookmarks in outline order. Opening a document
/// reads only this window; the rest are listed by page through `freakreader_organize`.
pub(super) const OUTLINE_WINDOW: usize = 10_000;

/// Deepest level `DocInfo::outline` nests (the top level is 0); deeper bookmarks are left out.
pub(super) const OUTLINE_DEPTH: usize = 32;

impl<'a> Inspector<'a> {
    /// The destination `/OpenAction` opens at (ISO 32000-2 §7.7.2 Table 29): an explicit
    /// destination array, a `/GoTo` action's `/D`, or (leniently, since Table 29 asks for an array
    /// or an action) a destination name or string; a name or string is looked up as a named
    /// destination (§12.3.2.4). Any other action (a script, a remote go-to) has none here, and
    /// neither has a page number past the end of the document.
    pub(super) fn open_dest(&self, action: &Object) -> Option<(usize, DestView)> {
        let dest = match self.resolve(action) {
            Object::Dictionary(d) => {
                if d.get(b"S").ok().and_then(|o| self.resolve(o).as_name().ok()) != Some(&b"GoTo"[..]) {
                    return None;
                }
                d.get(b"D").ok()?
            }
            other => other,
        };
        self.dest(dest, 0).filter(|(page, _)| *page < self.page_ids.len())
    }

    pub(super) fn page_of(&self, o: &Object) -> Option<usize> {
        match o {
            Object::Reference(id) => self.page_index.get(id).copied(),
            // Some producers write page *numbers* in remote-style destinations.
            Object::Integer(n) => usize::try_from(*n).ok(),
            _ => None,
        }
    }

    // ── destinations ────────────────────────────────────────────────────────────────────────

    /// The page and view of a destination: an explicit array (`[page /XYZ left top zoom]`, …),
    /// a dictionary with `/D`, or a named destination that resolves to one.
    pub(super) fn dest(&self, dest: &Object, depth: u32) -> Option<(usize, DestView)> {
        if depth > 8 {
            return None;
        }
        match self.resolve(dest) {
            Object::Array(a) => {
                let page = a.first().and_then(|p| self.page_of(p))?;
                let kind = a.get(1).map(|k| self.resolve(k)).and_then(|k| k.as_name().ok());
                let operands: Vec<Option<f32>> = a.iter().skip(2).take(4).map(|o| self.resolve(o).as_float().ok()).collect();
                Some((page, DestView::from_operands(kind, &operands)))
            }
            Object::Dictionary(d) => d.get(b"D").ok().and_then(|d| self.dest(d, depth + 1)),
            Object::String(key, _) | Object::Name(key) => self.named_dest(key).and_then(|d| self.dest(d, depth + 1)),
            _ => None,
        }
    }

    /// The name a destination is given by, when it is a name or a string (ISO 32000-2
    /// §12.3.2.4) rather than an explicit array: the key read as a text string, spent from
    /// `text_budget`. `None` past [`MAX_DEST_NAME_BYTES`] bytes as written, or once the budget is
    /// spent.
    pub(super) fn dest_name(&self, dest: &Object, text_budget: &mut usize) -> Option<String> {
        let key = match self.resolve(dest) {
            Object::String(key, _) | Object::Name(key) => key,
            _ => return None,
        };
        if key.len() > MAX_DEST_NAME_BYTES {
            return None;
        }
        spend(key, text_budget, text_string)
    }

    fn named_dest(&self, key: &[u8]) -> Option<&'a Object> {
        let catalog = self.doc.catalog().ok()?;
        if let Some(v) = self.named.get(key) {
            return Some(v);
        }
        // PDF 1.1 style /Dests dictionary.
        catalog.get(b"Dests").ok().and_then(|o| self.dict(o)).and_then(|d| d.get(key).ok())
    }

    /// The destination whose key, read as a text string (UTF-16 or PDFDocEncoding), is `name`:
    /// a name tree key, then a key of the PDF 1.1 `/Dests` dictionary, whose names older files
    /// write in PDFDocEncoding rather than UTF-8.
    fn named_dest_by_text(&self, name: &str) -> Option<&'a Object> {
        if let Some((_, dest)) = self.named.iter().find(|(key, _)| text_string(key) == name) {
            return Some(dest);
        }
        let dests = self.doc.catalog().ok()?.get(b"Dests").ok().and_then(|o| self.dict(o))?;
        dests.iter().find(|(key, _)| text_string(key) == name).map(|(_, dest)| dest)
    }

    /// A name tree's leaves keyed by their raw key bytes (first occurrence wins).
    pub(super) fn name_tree_raw(
        &self,
        node: &'a Dictionary,
        seen: &mut HashSet<*const Dictionary>,
        depth: u32,
        out: &mut HashMap<Vec<u8>, &'a Object>,
        key_budget: &mut usize,
    ) {
        if depth > 32 || !seen.insert(node as *const _) {
            return;
        }
        if let Ok(Object::Array(pairs)) = node.get(b"Names").map(|o| self.resolve(o)) {
            for pair in pairs.chunks(2) {
                if let [k, v] = pair {
                    let key = match self.resolve(k) {
                        Object::String(s, _) => s,
                        Object::Name(n) => n,
                        _ => continue,
                    };
                    // Every key is hashed, so its bytes are spent from one allowance for the whole
                    // tree (a key repeated by reference is charged each time); one past it is
                    // not indexed. Only a first occurrence is copied.
                    let Some(left) = key_budget.checked_sub(key.len()) else { continue };
                    *key_budget = left;
                    if !out.contains_key(key.as_slice()) {
                        out.insert(key.clone(), v);
                    }
                }
            }
        }
        if let Ok(Object::Array(kids)) = node.get(b"Kids").map(|o| self.resolve(o)) {
            for k in kids {
                if let Some(d) = self.dict(k) {
                    self.name_tree_raw(d, seen, depth + 1, out, key_budget);
                }
            }
        }
    }

    /// The entries of an embedded-files name tree. Each string key is spent from `text_budget`
    /// (see [`MAX_LINK_ATTACHMENT_TEXT_BYTES`]), and an entry whose key does not fit is left out.
    pub(super) fn name_tree(
        &self,
        node: &'a Dictionary,
        seen: &mut HashSet<*const Dictionary>,
        depth: u32,
        text_budget: &mut usize,
    ) -> Vec<(String, &'a Object)> {
        let mut out = Vec::new();
        if depth > 32 || !seen.insert(node as *const _) {
            return out;
        }
        if let Ok(Object::Array(pairs)) = node.get(b"Names").map(|o| self.resolve(o)) {
            for pair in pairs.chunks(2) {
                if let [k, v] = pair {
                    let key = match self.resolve(k) {
                        Object::String(bytes, _) => match spend(bytes, text_budget, text_string) {
                            Some(key) => key,
                            None => continue,
                        },
                        _ => String::new(),
                    };
                    out.push((key, v));
                }
            }
        }
        if let Ok(Object::Array(kids)) = node.get(b"Kids").map(|o| self.resolve(o)) {
            for k in kids {
                if let Some(d) = self.dict(k) {
                    out.extend(self.name_tree(d, seen, depth + 1, text_budget));
                }
            }
        }
        out
    }

    /// The first entry of an embedded-files name tree whose key is `key`, in the order
    /// [`Self::name_tree`] lists them, with no key budget. It keeps no key, and converts a key
    /// object or `/Names` array that several places reference only once (a second visit cannot
    /// match, since the first would have returned).
    pub(super) fn name_tree_find(&self, node: &'a Dictionary, key: &str, seen: &mut NameTreeSeen, depth: u32) -> Option<&'a Object> {
        if depth > 32 || !seen.nodes.insert(node as *const _) {
            return None;
        }
        let names = node.get(b"Names").ok();
        if let Some(names) = names
            && self.resolved_id(names).is_none_or(|id| seen.objects.insert(id))
            && let Object::Array(pairs) = self.resolve(names)
        {
            for pair in pairs.chunks(2) {
                if let [k, v] = pair {
                    if self.resolved_id(k).is_some_and(|id| !seen.objects.insert(id)) {
                        continue;
                    }
                    let found = match self.resolve(k) {
                        Object::String(bytes, _) => text_string(bytes) == key,
                        _ => key.is_empty(),
                    };
                    if found {
                        return Some(v);
                    }
                }
            }
        }
        if let Ok(Object::Array(kids)) = node.get(b"Kids").map(|o| self.resolve(o)) {
            for k in kids {
                if let Some(d) = self.dict(k)
                    && let Some(v) = self.name_tree_find(d, key, seen, depth + 1)
                {
                    return Some(v);
                }
            }
        }
        None
    }

    // ── outline ─────────────────────────────────────────────────────────────────────────────

    /// The window `DocInfo::outline` keeps: the first `OUTLINE_WINDOW` bookmarks in outline order,
    /// nested no deeper than `OUTLINE_DEPTH`, and whether any bookmark was left out. Iterative, and
    /// each bookmark is read once, so the work and memory stay within the window. Web addresses are
    /// spent from `text_budget`, as links' are.
    pub(super) fn outline_window(&self, first: &'a Object, text_budget: &mut usize) -> (Vec<OutlineItem>, bool) {
        let mut seen = HashSet::new();
        // The listed bookmarks in outline order, with their depth.
        let mut listed: Vec<(usize, OutlineItem)> = Vec::new();
        // One entry per open level: its next sibling, or `None` once that run of siblings has ended.
        let mut levels: Vec<Option<&'a Object>> = vec![Some(first)];
        let mut more = false;
        while let Some(depth) = levels.len().checked_sub(1) {
            let Some(slot) = levels.get_mut(depth) else { break };
            let Some(o) = slot.take() else {
                levels.pop();
                continue;
            };
            if let Object::Reference(id) = o
                && !seen.insert(*id)
            {
                continue; // cycle: this run of siblings ends here
            }
            let Some(d) = self.dict(o) else { continue };
            if listed.len() >= OUTLINE_WINDOW {
                more = true;
                break;
            }
            *slot = d.get(b"Next").ok();
            // A bookmark goes to its `/Dest`, else does what its action `/A` does, as a link would.
            // Only a go-to's `/D` is a page here: a remote go-to's names a page of the other file.
            // An action without a type is still read as the go-to its `/D` suggests.
            let action = match d.get(b"Dest").ok().and_then(|dest| self.dest(dest, 0)) {
                Some((page, view)) => Some(LinkTarget::Page(page, view)),
                None => d.get(b"A").ok().and_then(|a| self.dict(a)).and_then(|a| match a.get(b"S") {
                    Ok(_) => self.action_target(a, text_budget),
                    Err(_) => a.get(b"D").ok().and_then(|dest| self.dest(dest, 0)).map(|(page, view)| LinkTarget::Page(page, view)),
                }),
            };
            let ((page, view), action) = match action {
                Some(LinkTarget::Page(page, view)) => ((Some(page), view), None),
                other => ((None, DestView::Top), other),
            };
            match d.get(b"First").ok() {
                Some(child) if depth < OUTLINE_DEPTH => levels.push(Some(child)),
                Some(_) => more = true,
                None => {}
            }
            let open = d.get(b"Count").ok().and_then(|c| c.as_i64().ok()).is_some_and(|c| c > 0);
            let title = self.field_text(d, b"Title").unwrap_or_default();
            let color = match d.get(b"C").map(|o| self.resolve(o)) {
                Ok(Object::Array(c)) => outline_color(c.iter().map(|v| self.resolve(v).as_float().ok())),
                _ => None,
            };
            let flags = d.get(b"F").ok().and_then(|f| self.resolve(f).as_i64().ok()).unwrap_or(0);
            let (italic, bold) = (flags & 1 != 0, flags & 2 != 0);
            listed.push((depth, OutlineItem { title, page, view, action, children: Vec::new(), open, color, italic, bold }));
        }
        (nest_outline(listed), more)
    }

    // ── page labels (ISO 32000-2 §12.4.2) ───────────────────────────────────────────────────

    fn label_object(&self, object: &'a Object) -> Result<&'a Object, &'static str> {
        self.doc.dereference(object).map(|(_, o)| o).map_err(|_| "a number tree reference is missing or cyclic")
    }

    fn label_dict(&self, object: &'a Object) -> Result<Option<&'a Dictionary>, &'static str> {
        Ok(match self.label_object(object)? {
            Object::Dictionary(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        })
    }

    /// Apply `/PageLabels` to `pages`. `Err`: the tree is unusable and no label is applied.
    /// `Ok(notes)`: labels applied, with what was repaired on the way (a duplicated start page,
    /// a range whose labels are too long to show).
    pub(super) fn page_labels(&self, catalog: &Dictionary, pages: &mut [PageInfo]) -> Result<Vec<String>, &'static str> {
        let mut notes = Vec::new();
        let Ok(tree) = catalog.get(b"PageLabels") else { return Ok(notes) };
        let Some(tree) = self.label_dict(tree)? else { return Ok(notes) };
        let mut ranges: BTreeMap<usize, &Dictionary> = BTreeMap::new();
        let mut stack = vec![(tree, 0usize)];
        let mut seen = HashSet::new();
        let mut left = MAX_LABEL_TREE_WORK;
        while let Some((node, depth)) = stack.pop() {
            label_work(&mut left, 1)?;
            if depth > MAX_LABEL_TREE_DEPTH {
                return Err("the number tree is too deep");
            }
            if !seen.insert(node as *const Dictionary) {
                return Err("the number tree repeats a node or contains a cycle");
            }
            if let Ok(nums) = node.get(b"Nums")
                && let Object::Array(nums) = self.label_object(nums)?
            {
                label_work(&mut left, nums.len().div_ceil(2))?;
                for pair in nums.chunks(2) {
                    if let [k, v] = pair
                        && let (Ok(start), Some(d)) = (self.label_object(k)?.as_i64(), self.label_dict(v)?)
                        && let Ok(start) = usize::try_from(start)
                        && ranges.insert(start, d).is_some()
                    {
                        // The later range wins, as in readers that overwrite.
                        notes.push(format!("a range starts on page {} twice; the later one is used", start.saturating_add(1)));
                    }
                }
            }
            if let Ok(kids) = node.get(b"Kids")
                && let Object::Array(kids) = self.label_object(kids)?
            {
                label_work(&mut left, kids.len())?;
                if kids.len() > MAX_LABEL_TREE_WORK.saturating_sub(stack.len()) {
                    return Err("the number tree has too many pending nodes");
                }
                if !kids.is_empty() && depth == MAX_LABEL_TREE_DEPTH {
                    return Err("the number tree is too deep");
                }
                for kid in kids {
                    if let Some(d) = self.label_dict(kid)? {
                        stack.push((d, depth + 1));
                    }
                }
            }
        }
        // Decode each bounded prefix once, rather than once for every page in its range.
        let mut specs = BTreeMap::new();
        let mut prefix_total = 0usize;
        for (start, d) in ranges {
            let first = d.get(b"St").ok().and_then(|o| self.resolve(o).as_i64().ok()).unwrap_or(1).max(1) as u64;
            let prefix = match d.get(b"P").ok().map(|o| self.resolve(o)) {
                Some(Object::String(raw, _)) => {
                    if raw.len() > MAX_PREFIX_BYTES {
                        return Err("a raw prefix exceeds 2050 bytes");
                    }
                    // A label prefix is literal text, not trimmed document metadata.
                    text_string(raw).trim_matches('\0').to_string()
                }
                Some(Object::Name(raw)) => {
                    if raw.len() > MAX_PREFIX_BYTES {
                        return Err("a raw prefix exceeds 2050 bytes");
                    }
                    // Retain the existing name compatibility and boundary-NUL handling.
                    String::from_utf8_lossy(raw).trim_matches('\0').to_string()
                }
                _ => String::new(),
            };
            if prefix.len() > MAX_LABEL_BYTES {
                return Err("a decoded prefix exceeds 1024 UTF-8 bytes");
            }
            // A prefix object shared by many ranges is decoded once per range: count every copy.
            prefix_total = prefix_total.saturating_add(prefix.len());
            if prefix_total > MAX_PREFIX_TOTAL_BYTES {
                return Err("decoded prefixes exceed 4 MiB in total");
            }
            let style = d.get(b"S").ok().and_then(|o| self.resolve(o).as_name().ok());
            specs.insert(start, (first, prefix, style));
        }
        let mut staged = Vec::new();
        let mut total = 0usize;
        for (i, _) in pages.iter().enumerate() {
            let Some((&start, (first, prefix, style))) = specs.range(..=i).next_back() else { continue };
            let n = if matches!(*style, Some(b"D" | b"R" | b"r" | b"A" | b"a")) {
                let offset = u64::try_from(i - start).map_err(|_| "a page number is too large")?;
                first.checked_add(offset).ok_or("a page number overflows")?
            } else {
                0 // /St is unused when the label consists only of its prefix.
            };
            let remaining = MAX_LABEL_BYTES - prefix.len();
            let number = match *style {
                Some(b"D") => Some(n.to_string()),
                Some(b"R" | b"r") => roman(n, remaining),
                Some(b"A" | b"a") => alpha(n, remaining),
                _ => Some(String::new()),
            }
            .filter(|number| number.len() <= remaining);
            // A label too long to show keeps that page's physical number; other ranges stay.
            let Some(mut number) = number else {
                let note = format!(
                    "labels from page {} exceed {MAX_LABEL_BYTES} UTF-8 bytes; those pages show their physical page numbers",
                    start.saturating_add(1)
                );
                if !notes.contains(&note) {
                    notes.push(note);
                }
                continue;
            };
            if matches!(*style, Some(b"R" | b"A")) {
                number.make_ascii_uppercase();
            }
            let mut label = prefix.clone();
            label.push_str(&number);
            if label.is_empty() {
                continue; // Keep the existing physical number for an empty custom label.
            }
            total = total.checked_add(label.len()).ok_or("the total label size overflows")?;
            if total > MAX_LABEL_TOTAL_BYTES {
                return Err("custom labels exceed 4 MiB in total");
            }
            staged.push((i, label));
        }
        // A malformed later range must not leave a partially applied custom label sequence.
        for (i, label) in staged {
            if let Some(page) = pages.get_mut(i) {
                page.label = label;
            }
        }
        Ok(notes)
    }
}

/// A text string's value, decoded by the same rules as the engine's object model
/// ([`freakreader_cos::PdfString::to_text`]) so the panels and outline editing agree.
pub(super) fn text_string(bytes: &[u8]) -> String {
    freakreader_cos::PdfString::literal(bytes).to_text()
}

/// What [`Inspector::name_tree_find`] has visited: node dictionaries, and the key and `/Names`
/// array objects it reached by reference.
#[derive(Default)]
pub(super) struct NameTreeSeen {
    nodes: HashSet<*const Dictionary>,
    objects: HashSet<ObjectId>,
}

/// A bookmark title's colour from its `/C` entries, each kept within 0–1 (ISO 32000-2 §12.3.3,
/// Table 151: "An array of three numbers in the range 0.0 to 1.0, representing the components in
/// the DeviceRGB colour space"). Black, the default, and anything that isn't three numbers give
/// `None`.
pub(crate) fn outline_color(values: impl Iterator<Item = Option<f32>>) -> Option<[f32; 3]> {
    let v: Vec<Option<f32>> = values.take(4).collect();
    let [Some(r), Some(g), Some(b)] = v.as_slice() else { return None };
    // A number past the range, however large, is kept at its edge.
    let rgb = [*r, *g, *b].map(|c| c.clamp(0.0, 1.0));
    (rgb != [0.0; 3]).then_some(rgb)
}

/// Nests a pre-order list of `(depth, item)` into the outline tree.
fn nest_outline(listed: Vec<(usize, OutlineItem)>) -> Vec<OutlineItem> {
    let mut roots = Vec::new();
    // The open ancestors, outermost first; each collects its children until it closes.
    let mut open: Vec<(usize, OutlineItem)> = Vec::new();
    for (depth, item) in listed {
        while open.last().is_some_and(|(d, _)| *d >= depth) {
            close_outline(&mut open, &mut roots);
        }
        open.push((depth, item));
    }
    while !open.is_empty() {
        close_outline(&mut open, &mut roots);
    }
    roots
}

/// Closes the innermost open bookmark: it joins its parent's children, or the top level.
fn close_outline(open: &mut Vec<(usize, OutlineItem)>, roots: &mut Vec<OutlineItem>) {
    if let Some((_, item)) = open.pop() {
        match open.last_mut() {
            Some((_, parent)) => parent.children.push(item),
            None => roots.push(item),
        }
    }
}

fn label_work(left: &mut usize, count: usize) -> Result<(), &'static str> {
    *left = left.checked_sub(count).ok_or("the number tree has too many entries")?;
    Ok(())
}

/// The (0-based page, view) of the named destination `name` (ISO 32000-2 §12.3.2.4): a key of
/// the `/Names /Dests` name tree or of the PDF 1.1 catalog `/Dests` dictionary, as a link's or
/// `/OpenAction`'s name resolves. `None` when the document can't be read, has no such name, or
/// the name leads to no page of it. A key matches `name` written in UTF-8 or in PDFDocEncoding,
/// or as a text string (UTF-16 or PDFDocEncoding) that reads as `name`, the way a link's string
/// destination is read.
/// Read like [`inspect`]: the lazy reader first, lopdf's tolerant one when the lazy reader fails.
pub fn named_destination(bytes: Arc<Vec<u8>>, password: Option<&str>, name: &str) -> Option<(usize, DestView)> {
    // PDFDocEncoding bytes that are also UTF-8 read as UTF-8, so only this finds "Ã©" written C3 A9.
    let pdfdoc: Option<Vec<u8>> = name.chars().map(freakreader_cos::pdfdoc_byte).collect();
    let find = |doc: &dyn Structure| {
        let insp = Inspector::new(doc);
        let dest = insp
            .named_dest(name.as_bytes())
            .or_else(|| pdfdoc.as_deref().and_then(|key| insp.named_dest(key)))
            .or_else(|| insp.named_dest_by_text(name))?;
        insp.dest(dest, 1).filter(|(page, _)| *page < insp.page_ids.len())
    };
    let lazy = catch_unwind(AssertUnwindSafe(|| {
        let doc = LazyStructure::new(bytes.clone(), password).ok()?;
        let found = find(&doc);
        (!doc.failed()).then_some(found)
    }))
    .ok()
    .flatten();
    if let Some(found) = lazy {
        return found;
    }
    catch_unwind(AssertUnwindSafe(|| find(&Document::load_mem_with_options(&bytes, load_options(password)).ok()?))).ok().flatten()
}

/// Most named destinations [`named_destinations`] lists. A paper has a few hundred; a hostile
/// file can name millions from a few bytes each.
pub const MAX_NAMED_DESTINATIONS: usize = 100_000;

/// One named destination of a document.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedDestination {
    /// The name, read as a text string (UTF-16, PDFDocEncoding or UTF-8 as written).
    pub name: String,
    /// The 0-based page it goes to.
    pub page: usize,
    /// Where on the page.
    pub view: DestView,
}

/// A document's named destinations ([`named_destinations`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NamedDestinations {
    /// In page order, then top to bottom on the page, then by name.
    pub list: Vec<NamedDestination>,
    /// Names left out: past [`MAX_NAMED_DESTINATIONS`], longer than [`MAX_DEST_NAME_BYTES`],
    /// or past the document's allowance for name text.
    pub left_out: usize,
    /// Names that lead to no page of the document: a missing or deleted page, a cycle of names,
    /// or a value that is not a destination.
    pub unresolved: usize,
}

/// Every named destination of the document (ISO 32000-2 §12.3.2.4): the `/Names /Dests` name
/// tree, then the PDF 1.1 catalog `/Dests` dictionary for names the tree does not have. A name
/// that two keys read as (or a key repeated in the tree) is listed once, the first. Bounded:
/// the tree's depth and cycles as [`named_destination`] reads it, its keys' bytes by the
/// document's text allowance, and the list by [`MAX_NAMED_DESTINATIONS`]. `None` when the
/// document can't be read. Read like [`named_destination`].
pub fn named_destinations(bytes: Arc<Vec<u8>>, password: Option<&str>) -> Option<NamedDestinations> {
    let find = |doc: &dyn Structure| {
        let insp = Inspector::new(doc);
        let mut out = NamedDestinations::default();
        let mut seen: HashSet<String> = HashSet::new();
        let mut text_budget = MAX_LINK_ATTACHMENT_TEXT_BYTES;
        let catalog_dests = insp.doc.catalog().ok().and_then(|c| c.get(b"Dests").ok()).and_then(|o| insp.dict(o));
        let tree = insp.named.iter().map(|(k, v)| (k.as_slice(), *v));
        let old = catalog_dests.into_iter().flat_map(|d| d.iter().map(|(k, v)| (k.as_slice(), v)));
        // The tree's own order is a hash map's: sort its keys, so which of two keys reading as
        // one name is kept does not change from run to run.
        let mut keys: Vec<(&[u8], &Object)> = tree.collect();
        keys.sort_by(|a, b| a.0.cmp(b.0));
        for (key, value) in keys.into_iter().chain(old) {
            if out.list.len() >= MAX_NAMED_DESTINATIONS || key.len() > MAX_DEST_NAME_BYTES {
                out.left_out = out.left_out.saturating_add(1);
                continue;
            }
            let Some(name) = spend(key, &mut text_budget, text_string) else {
                out.left_out = out.left_out.saturating_add(1);
                continue;
            };
            if seen.contains(&name) {
                continue;
            }
            match insp.dest(value, 1).filter(|(page, _)| *page < insp.page_ids.len()) {
                Some((page, view)) => {
                    seen.insert(name.clone());
                    out.list.push(NamedDestination { name, page, view });
                }
                None => out.unresolved = out.unresolved.saturating_add(1),
            }
        }
        // Top to bottom: a larger user-space `top` is higher on the page; one with none first.
        let top = |d: &NamedDestination| match d.view {
            DestView::Xyz { top, .. } | DestView::FitH { top } => top.filter(|t| t.is_finite()).unwrap_or(f32::INFINITY),
            DestView::FitR { rect } => rect[1].max(rect[3]),
            DestView::Top | DestView::Fit | DestView::FitV { .. } => f32::INFINITY,
        };
        out.list.sort_by(|a, b| a.page.cmp(&b.page).then(top(b).total_cmp(&top(a))).then_with(|| a.name.cmp(&b.name)));
        out
    };
    let lazy = catch_unwind(AssertUnwindSafe(|| {
        let doc = LazyStructure::new(bytes.clone(), password).ok()?;
        let found = find(&doc);
        (!doc.failed()).then_some(found)
    }))
    .ok()
    .flatten();
    if lazy.is_some() {
        return lazy;
    }
    catch_unwind(AssertUnwindSafe(|| Some(find(&Document::load_mem_with_options(&bytes, load_options(password)).ok()?)))).ok().flatten()
}

#[cfg(test)]
mod open_dest_tests {
    use std::sync::Arc;

    use super::{DestView, inspect};

    /// Three 612×792 pages (objects 3, 4, 5); `catalog` is added to the catalog dictionary and
    /// `extra` become objects 6, 7, ….
    fn pdf(catalog: &str, extra: &[String]) -> Vec<u8> {
        let mut objs =
            vec![format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"), "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string()];
        for _ in 0..3 {
            objs.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_string());
        }
        objs.extend(extra.iter().cloned());
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn open_dest(catalog: &str, extra: &[String]) -> Option<(usize, DestView)> {
        inspect(Arc::new(pdf(catalog, extra)), None).expect("inspects").open_dest
    }

    const XYZ: DestView = DestView::Xyz { left: Some(100.0), top: Some(500.0), zoom: Some(2.0) };

    #[test]
    fn an_explicit_destination_opens_at_its_page_and_position() {
        assert_eq!(open_dest("/OpenAction [5 0 R /XYZ 100 500 2]", &[]), Some((2, XYZ)));
        assert_eq!(open_dest("/OpenAction [4 0 R /FitH 400]", &[]), Some((1, DestView::FitH { top: Some(400.0) })));
        // Indirect, and a zoom of 0 keeps the zoom (Table 149).
        assert_eq!(
            open_dest("/OpenAction 6 0 R", &["[4 0 R /XYZ 0 792 0]".into()]),
            Some((1, DestView::Xyz { left: Some(0.0), top: Some(792.0), zoom: None }))
        );
    }

    #[test]
    fn a_go_to_action_opens_at_its_destination_explicit_or_named() {
        assert_eq!(open_dest("/OpenAction << /S /GoTo /D [5 0 R /XYZ 100 500 2] >>", &[]), Some((2, XYZ)));
        // A name, through the PDF 1.1 catalog /Dests dictionary (§12.3.2.4).
        assert_eq!(open_dest("/OpenAction << /S /GoTo /D /there >> /Dests << /there [5 0 R /XYZ 100 500 2] >>", &[]), Some((2, XYZ)));
        // A byte string, through the /Names /Dests name tree, whose value is a dictionary with /D.
        assert_eq!(
            open_dest(
                "/OpenAction << /S /GoTo /D (there) >> /Names << /Dests 6 0 R >>",
                &["<< /Kids [7 0 R] >>".into(), "<< /Names [(here) [3 0 R /Fit] (there) << /D [5 0 R /XYZ 100 500 2] >>] >>".into()]
            ),
            Some((2, XYZ))
        );
    }

    fn named(catalog: &str, extra: &[String], name: &str) -> Option<(usize, DestView)> {
        super::named_destination(Arc::new(pdf(catalog, extra)), None, name)
    }

    #[test]
    fn a_named_destination_is_looked_up_by_its_name() {
        // A string key of the /Names /Dests name tree, whose value may be a dictionary with /D.
        let tree = "/Names << /Dests 6 0 R >>";
        let nodes = ["<< /Kids [7 0 R] >>".to_string(), "<< /Names [(here) [3 0 R /Fit] (there) << /D [5 0 R /XYZ 100 500 2] >>] >>".to_string()];
        assert_eq!(named(tree, &nodes, "there"), Some((2, XYZ)));
        assert_eq!(named(tree, &nodes, "here"), Some((0, DestView::Fit)));
        // A name key of the PDF 1.1 catalog /Dests dictionary.
        assert_eq!(named("/Dests << /old [4 0 R /FitH 400] >>", &[], "old"), Some((1, DestView::FitH { top: Some(400.0) })));
        // A key written as UTF-16 or in PDFDocEncoding matches the text it reads as.
        assert_eq!(named("/Names << /Dests << /Names [<FEFF0074006800E9> [4 0 R /Fit]] >> >>", &[], "thé"), Some((1, DestView::Fit)));
        assert_eq!(named("/Names << /Dests << /Names [(th\\351) [5 0 R /Fit]] >> >>", &[], "thé"), Some((2, DestView::Fit)));
        // So does a catalog /Dests name written in PDFDocEncoding, as older files have them, but
        // a name written as UTF-8 comes first.
        assert_eq!(named("/Dests << /th#E9 [4 0 R /Fit] >>", &[], "thé"), Some((1, DestView::Fit)));
        assert_eq!(named("/Dests << /th#E9 [4 0 R /Fit] /th#C3#A9 [5 0 R /Fit] >>", &[], "thé"), Some((2, DestView::Fit)));
        // A key whose PDFDocEncoding bytes are also UTF-8 reads as UTF-8 ("é"), yet is found by
        // the text it holds in PDFDocEncoding ("Ã©") too.
        assert_eq!(named("/Dests << /#C3#A9 [4 0 R /Fit] >>", &[], "Ã©"), Some((1, DestView::Fit)));
        assert_eq!(named("/Names << /Dests << /Names [(\\303\\251) [5 0 R /Fit]] >> >>", &[], "Ã©"), Some((2, DestView::Fit)));
        // A name that isn't there, one past the last page, one that names itself, no names at
        // all, and bytes that aren't a PDF.
        assert_eq!(named(tree, &nodes, "missing"), None);
        assert_eq!(named("/Dests << /far [7 /Fit] >>", &[], "far"), None);
        assert_eq!(named("/Dests << /loop /loop >>", &[], "loop"), None);
        assert_eq!(named("", &[], "there"), None);
        assert_eq!(super::named_destination(Arc::new(b"not a pdf".to_vec()), None, "there"), None);
    }

    #[test]
    fn an_open_action_given_as_a_name_or_string_is_looked_up() {
        assert_eq!(open_dest("/OpenAction /there /Dests << /there [4 0 R /Fit] >>", &[]), Some((1, DestView::Fit)));
        assert_eq!(
            open_dest("/OpenAction (there) /Names << /Dests << /Names [(there) [5 0 R /FitV 30]] >> >>", &[]),
            Some((2, DestView::FitV { left: Some(30.0) }))
        );
    }

    #[test]
    fn an_open_action_that_goes_nowhere_here_has_no_destination() {
        for catalog in [
            "",
            "/OpenAction << /S /JavaScript /JS (app.alert(1)) >>",
            // A remote go-to's /D is a page of another file.
            "/OpenAction << /S /GoToR /F (other.pdf) /D [1 /Fit] >>",
            "/OpenAction << /D [4 0 R /Fit] >>",
            // An unknown name, and no name dictionaries at all.
            "/OpenAction << /S /GoTo /D /missing >> /Dests << /there [4 0 R /Fit] >>",
            "/OpenAction /missing",
            // A page number past the end, and a page reference that is no page.
            "/OpenAction [7 /Fit]",
            "/OpenAction [2 0 R /Fit]",
            "/OpenAction 42",
        ] {
            assert_eq!(open_dest(catalog, &[]), None, "{catalog}");
        }
    }

    #[test]
    fn cyclic_and_deep_named_destinations_end() {
        // Names that refer to each other.
        assert_eq!(open_dest("/OpenAction /a /Dests << /a /b /b /a >>", &[]), None);
        assert_eq!(open_dest("/OpenAction /a /Dests << /a << /D /a >> >>", &[]), None);
        // A name tree whose node is its own kid.
        assert_eq!(open_dest("/OpenAction (x) /Names << /Dests 6 0 R >>", &["<< /Kids [6 0 R] >>".into()]), None);
        // A name tree deeper than the depth bound: the leaf past it isn't read.
        let depth = 40;
        let mut nodes: Vec<String> = (0..depth).map(|i| format!("<< /Kids [{} 0 R] >>", 7 + i)).collect();
        nodes.push("<< /Names [(x) [4 0 R /Fit]] >>".into());
        assert_eq!(open_dest("/OpenAction (x) /Names << /Dests 6 0 R >>", &nodes), None);
        // A shallow one is read.
        let shallow = ["<< /Kids [7 0 R] >>".to_string(), "<< /Kids [8 0 R] >>".into(), "<< /Names [(x) [4 0 R /Fit]] >>".into()];
        assert_eq!(open_dest("/OpenAction (x) /Names << /Dests 6 0 R >>", &shallow), Some((1, DestView::Fit)));
    }

    #[test]
    fn a_key_repeated_by_reference_is_charged_each_time_against_the_name_tree_allowance() {
        let big = format!("<{}>", "41".repeat(1 << 20));
        let tree = |repeats: usize| {
            let names = format!("{}(x) [4 0 R /Fit]", "7 0 R [4 0 R /Fit] ".repeat(repeats));
            [format!("<< /Names [{names}] >>"), big.clone()]
        };
        let catalog = "/OpenAction (x) /Names << /Dests 6 0 R >>";
        assert_eq!(open_dest(catalog, &tree(2)), Some((1, DestView::Fit)));
        // 17 MiB of repeats of one reference spend the 16 MiB allowance before the real key.
        assert_eq!(open_dest(catalog, &tree(17)), None);
    }
}

#[cfg(test)]
mod dest_name_tests {
    use std::sync::Arc;

    use super::{DestView, LinkTarget, MAX_DEST_NAME_BYTES, MAX_NAMED_DESTINATIONS, inspect, named_destinations};

    /// Two 612×792 pages (objects 3 and 4); page 1 has the link annotations `links` (objects 5,
    /// 6, …), and `catalog` is added to the catalog dictionary. `extra` follow the links.
    fn pdf(catalog: &str, links: &[String], extra: &[String]) -> Vec<u8> {
        let annots: Vec<String> = (0..links.len()).map(|i| format!("{} 0 R", 5 + i)).collect();
        let mut objs = vec![
            format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{}] >>", annots.join(" ")),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_string(),
        ];
        objs.extend(links.iter().cloned());
        objs.extend(extra.iter().cloned());
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn link(dest: &str) -> String {
        format!("<< /Type /Annot /Subtype /Link /Rect [72 700 120 712] {dest} >>")
    }

    const TREE: &str = "/Names << /Dests << /Names [(equation.2.1) [4 0 R /XYZ 100 500 null] (cite.knuth) << /D [4 0 R /FitH 300] >>] >> >>";

    #[test]
    fn a_link_keeps_the_name_it_resolves_through() {
        let links = [
            link("/Dest (equation.2.1)"),
            link("/A << /S /GoTo /D (cite.knuth) >>"),
            link("/Dest [4 0 R /Fit]"),
            link("/Dest /old"),
            link("/A << /S /URI /URI (https://example.com) >>"),
        ];
        let info = inspect(Arc::new(pdf(&format!("{TREE} /Dests << /old [3 0 R /Fit] >>"), &links, &[])), None).expect("inspects");
        let names: Vec<(Option<&str>, &LinkTarget)> = info.links.iter().map(|l| (l.dest_name.as_deref(), &l.target)).collect();
        assert_eq!(names[0], (Some("equation.2.1"), &LinkTarget::Page(1, DestView::Xyz { left: Some(100.0), top: Some(500.0), zoom: None })));
        assert_eq!(names[1], (Some("cite.knuth"), &LinkTarget::Page(1, DestView::FitH { top: Some(300.0) })));
        assert_eq!(names[2], (None, &LinkTarget::Page(1, DestView::Fit)), "an explicit destination has no name");
        assert_eq!(names[3], (Some("old"), &LinkTarget::Page(0, DestView::Fit)), "a PDF 1.1 name");
        assert_eq!(names[4].0, None);
    }

    #[test]
    fn a_hostile_name_is_followed_but_not_kept() {
        let long = "x".repeat(MAX_DEST_NAME_BYTES + 1);
        let tree = format!("/Names << /Dests << /Names [({long}) [4 0 R /Fit] <FEFF00E9> [4 0 R /Fit] <FFFE41> [4 0 R /Fit]] >> >>");
        let links = [link(&format!("/Dest ({long})")), link("/Dest <FEFF00E9>"), link("/Dest <FFFE41>")];
        let info = inspect(Arc::new(pdf(&tree, &links, &[])), None).expect("inspects");
        // Too long to keep, but the link still goes there.
        assert_eq!((info.links[0].dest_name.as_deref(), &info.links[0].target), (None, &LinkTarget::Page(1, DestView::Fit)));
        // UTF-16 reads as text; bytes that are not UTF-8 read as PDFDocEncoding, never fail.
        assert_eq!(info.links[1].dest_name.as_deref(), Some("é"));
        assert!(info.links[2].dest_name.as_deref().is_some_and(|n| !n.is_empty()), "{:?}", info.links[2].dest_name);
    }

    #[test]
    fn named_destinations_are_listed_in_page_order_once_each() {
        let catalog = format!("{TREE} /Dests << /old [3 0 R /XYZ 0 700 0] /cite.knuth [3 0 R /Fit] >>");
        let found = named_destinations(Arc::new(pdf(&catalog, &[], &[])), None).expect("reads");
        let listed: Vec<(&str, usize)> = found.list.iter().map(|d| (d.name.as_str(), d.page)).collect();
        // Page 1 first; on page 2, the higher one (FitH 300 is lower than XYZ 500) after.
        assert_eq!(listed, [("old", 0), ("equation.2.1", 1), ("cite.knuth", 1)], "the tree's cite.knuth, not /Dests'");
        assert_eq!((found.left_out, found.unresolved), (0, 0));
        assert_eq!(named_destinations(Arc::new(b"not a pdf".to_vec()), None), None);
    }

    #[test]
    fn named_destinations_survive_cycles_missing_pages_and_floods() {
        // A name naming itself, a page that is not one, a dictionary without /D, a tree that is its
        // own kid, and a name too long to list.
        let long = "y".repeat(MAX_DEST_NAME_BYTES + 1);
        let catalog = format!("/Names << /Dests 5 0 R >> /Dests << /loop /loop /gone [99 0 R /Fit] /odd << /X 1 >> /{long} [3 0 R /Fit] >>");
        let tree = ["<< /Kids [5 0 R 6 0 R] >>".to_string(), "<< /Names [(ok) [3 0 R /Fit] (ok) [4 0 R /Fit]] >>".to_string()];
        // The tree is object 5 here (no links), its leaf object 6.
        let found = named_destinations(Arc::new(pdf(&catalog, &[], &tree)), None).expect("reads");
        assert_eq!(found.list.iter().map(|d| (d.name.as_str(), d.page)).collect::<Vec<_>>(), [("ok", 0)]);
        assert_eq!((found.unresolved, found.left_out), (3, 1));
        // More names than the cap: the list stops at it and says how many were left out.
        let many = MAX_NAMED_DESTINATIONS + 5;
        let names: String = (0..many).map(|i| format!("(n{i:06}) [3 0 R /Fit] ")).collect();
        let found = named_destinations(Arc::new(pdf(&format!("/Names << /Dests << /Names [{names}] >> >>"), &[], &[])), None).expect("reads");
        assert_eq!((found.list.len(), found.left_out), (MAX_NAMED_DESTINATIONS, 5));
    }
}
