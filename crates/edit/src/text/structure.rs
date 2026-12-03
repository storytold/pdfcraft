//! A Tagged PDF's paragraphs: which structure element each marked-content sequence on a page
//! belongs to (ISO 32000-2 §14.7.5.4: the page's `/StructParents` keys the `/ParentTree` to an
//! array indexed by MCID), lifted to its block-level element, the paragraph the author wrote.
//!
//! Writers often split one paragraph over several sequences (one per line or per style run), so
//! the sequence is not the paragraph; the element is. Lines of one element are one paragraph,
//! and lines of two elements never are, whatever their geometry suggests.

use std::collections::HashMap;
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most number-tree nodes visited, and how deep the tree may go.
const MAX_TREE_NODES: usize = 4096;
const MAX_TREE_DEPTH: usize = 32;
/// Most parent steps from a marked element to its block, and role-map steps for one name.
const MAX_PARENT_STEPS: usize = 32;
const MAX_ROLE_STEPS: usize = 8;
/// Most MCIDs read for one page.
const MAX_MCIDS: usize = 65_536;

/// The standard structure types that are paragraphs: block-level elements whose content reads as
/// one run of text (ISO 32000-2 §14.8.4.3 and §14.8.4.4; PDF 1.7's `TOCI` and `Note` too).
const BLOCKS: &[&[u8]] =
    &[b"P", b"H", b"H1", b"H2", b"H3", b"H4", b"H5", b"H6", b"Title", b"LI", b"TD", b"TH", b"Caption", b"BlockQuote", b"Note", b"TOCI"];

/// The standard types a role map ends at (no further mapping is followed from one of these).
const STANDARD: &[&[u8]] = &[
    b"Document",
    b"DocumentFragment",
    b"Part",
    b"Art",
    b"Sect",
    b"Div",
    b"Aside",
    b"NonStruct",
    b"Private",
    b"BlockQuote",
    b"Caption",
    b"TOC",
    b"TOCI",
    b"Index",
    b"P",
    b"H",
    b"H1",
    b"H2",
    b"H3",
    b"H4",
    b"H5",
    b"H6",
    b"Title",
    b"FENote",
    b"Note",
    b"Sub",
    b"Lbl",
    b"Span",
    b"Em",
    b"Strong",
    b"Link",
    b"Annot",
    b"Form",
    b"Ruby",
    b"RB",
    b"RT",
    b"RP",
    b"Warichu",
    b"WT",
    b"WP",
    b"L",
    b"LI",
    b"LBody",
    b"Table",
    b"TR",
    b"TH",
    b"TD",
    b"THead",
    b"TBody",
    b"TFoot",
    b"Figure",
    b"Formula",
    b"Quote",
    b"Code",
    b"Reference",
    b"BibEntry",
    b"Artifact",
];

/// Most structure objects one [`StructureCache`] keeps; past them, objects are read from the
/// document each time they are needed, as without a cache.
const MAX_CACHED_OBJECTS: usize = 1 << 16;

/// The structure tree of one document as a run of its pages reads it: each object the walks
/// resolve (number-tree nodes, structure elements) read from the document once, and the last
/// page's walk, which reading a page's lines and then its blocks both ask for.
///
/// Every page's walk reads the parent-tree leaf that holds its MCIDs, which in a long document
/// holds hundreds of kilobytes of direct arrays, and the elements up from its content, which
/// share their ancestors with every other page's. The document's own object cache is bounded and
/// a large tree outgrows it, so without this each page would read those again, and reading a
/// document's pages would take time in its page count times the size of its tree.
///
/// It borrows the document, so the document can't change while it holds what it read.
pub struct StructureCache<'d> {
    doc: &'d Document,
    objects: HashMap<ObjRef, Arc<Object>>,
    last: Option<(i64, Structure)>,
    /// Objects read from the document (tests only).
    #[cfg(test)]
    reads: usize,
}

impl<'d> StructureCache<'d> {
    /// An empty cache for `doc`.
    pub fn new(doc: &'d Document) -> Self {
        Self {
            doc,
            objects: HashMap::new(),
            last: None,
            #[cfg(test)]
            reads: 0,
        }
    }

    /// The document it reads.
    pub fn document(&self) -> &'d Document {
        self.doc
    }

    /// `o` resolved ([`Document::resolve`]), an indirect object read from the document only the
    /// first time.
    fn resolve(&mut self, o: &Object) -> Arc<Object> {
        let Object::Ref(r) = o else { return Arc::new(o.clone()) };
        if let Some(held) = self.objects.get(r) {
            return held.clone();
        }
        #[cfg(test)]
        {
            self.reads = self.reads.saturating_add(1);
        }
        let held = self.doc.resolve(o);
        if self.objects.len() < MAX_CACHED_OBJECTS {
            self.objects.insert(*r, held.clone());
        }
        held
    }

    /// `f` of `o` resolved: a direct object is borrowed as it is, not copied (a number-tree
    /// leaf's direct `/Nums` can be very large).
    fn with<R>(&mut self, o: &Object, f: impl FnOnce(&Object) -> R) -> R {
        match o {
            Object::Ref(_) => f(&self.resolve(o)),
            direct => f(direct),
        }
    }

    /// `o` resolved when it is a reference, `None` when it is direct: a caller reads a direct
    /// object where it is, `held.as_deref().unwrap_or(o)`, without copying it.
    fn held(&mut self, o: &Object) -> Option<Arc<Object>> {
        matches!(o, Object::Ref(_)).then(|| self.resolve(o))
    }

    /// The dictionary `o` resolves to.
    fn dict(&mut self, o: &Object) -> Option<Dict> {
        self.with(o, |o| o.as_dict().cloned())
    }

    /// [`page_structure`] of `page`, the last page's walk again when `page` is keyed as it was.
    fn page_structure(&mut self, page: &Dict) -> Structure {
        let key = page.get(b"StructParents").and_then(|k| self.with(k, Object::as_int));
        if let (Some(key), Some((last, structure))) = (key, &self.last)
            && key == *last
        {
            return structure.clone();
        }
        let structure = page_structure(self, page);
        if let Some(key) = key {
            self.last = Some((key, structure.clone()));
        }
        structure
    }

    /// For each MCID on the page's own content, the object number of the block-level structure
    /// element it belongs to. Empty for an untagged page, a broken tree, or content in forms
    /// (whose MCIDs belong to the form's own `/StructParents`).
    pub(crate) fn page_elements(&mut self, page: &Dict) -> HashMap<i64, u32> {
        self.page_structure(page).0
    }

    /// For each block-level element on the page that is in a table cell, that cell; and for
    /// each block-level element the heading level its type gives it (0 for a paragraph, a cell
    /// or any other type that is not a heading).
    pub(crate) fn page_cells_and_levels(&mut self, page: &Dict) -> (HashMap<u32, TableCell>, HashMap<u32, u8>) {
        let (_, cells, levels) = self.page_structure(page);
        (cells, levels)
    }
}

/// [`StructureCache::page_elements`] of `page`, read afresh.
pub(crate) fn page_elements(doc: &Document, page: &Dict) -> HashMap<i64, u32> {
    StructureCache::new(doc).page_elements(page)
}

/// Where a block-level element sits in a table (ISO 32000-2 §14.8.4.8.2: `Table` > `TR` >
/// `TH`/`TD`, `THead`/`TBody`/`TFoot` between), by object number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TableCell {
    /// The `Table` element.
    pub table: u32,
    /// The `TR` element.
    pub row: u32,
    /// The `TH` or `TD` element.
    pub cell: u32,
    /// The cell is a `TH`.
    pub header: bool,
    /// How many rows and columns the cell spans (its `/RowSpan` and `/ColSpan` table attributes,
    /// ISO 32000-2 §14.8.5.7), each at least 1 and at most [`MAX_SPAN`].
    pub row_span: u32,
    pub col_span: u32,
}

/// The most rows or columns one cell is read to span.
pub const MAX_SPAN: u32 = 256;

/// The `key` table attribute (`/RowSpan`, `/ColSpan`) of structure element `dict`: its `/A` is an
/// attribute dictionary or an array of them (with revision numbers between), and the table
/// attributes are the ones owned by `/Table`. 1 when absent or not a positive number.
fn table_span(doc: &Document, dict: &Dict, key: &[u8]) -> u32 {
    let Some(a) = dict.get(b"A").map(|a| doc.resolve(a)) else { return 1 };
    let owned = |d: &Dict| d.get(b"O").and_then(Object::as_name).is_some_and(|o| o == b"Table");
    let value = |d: &Dict| d.get(key).and_then(|v| doc.resolve(v).as_int());
    let found = match a.as_array() {
        Some(items) => items.iter().take(64).filter_map(|i| doc.dict(i)).filter(|d| owned(d)).find_map(|d| value(&d)),
        None => doc.dict(&a).filter(|d| owned(d)).and_then(|d| value(&d)),
    };
    found.filter(|n| *n >= 1).map_or(1, |n| u32::try_from(n).unwrap_or(MAX_SPAN).min(MAX_SPAN))
}

/// [`StructureCache::page_cells_and_levels`] of `page`, read afresh.
#[cfg(test)]
pub(crate) fn page_cells_and_levels(doc: &Document, page: &Dict) -> (HashMap<u32, TableCell>, HashMap<u32, u8>) {
    StructureCache::new(doc).page_cells_and_levels(page)
}

/// The heading level a block-level element's type gives it: 1 to 6 for `H1` to `H6`, 1 for `H`,
/// 0 for any other type (ISO 32000-2 §14.8.4.3.2).
fn heading_level(kind: &[u8]) -> u8 {
    match kind {
        b"H" | b"H1" | b"Title" => 1,
        [b'H', d @ b'2'..=b'6'] => d - b'0',
        _ => 0,
    }
}

/// What one walk of a page's structure gives: [`page_elements`], each block-level element's
/// table cell, and each one's [`heading_level`].
type Structure = (HashMap<i64, u32>, HashMap<u32, TableCell>, HashMap<u32, u8>);

/// [`page_elements`], the elements' table cells and their heading levels in one walk.
fn page_structure(cache: &mut StructureCache, page: &Dict) -> Structure {
    let (mut out, mut cells, mut levels) = (HashMap::new(), HashMap::new(), HashMap::new());
    let doc = cache.doc;
    let Some(key) = page.get(b"StructParents").and_then(|k| cache.with(k, Object::as_int)) else { return (out, cells, levels) };
    // The catalog and the structure tree root are read where they are, not copied: the parent
    // tree in them can hold every page's MCID arrays, and this runs for every page.
    let Some(root) = doc.trailer().get(b"Root").cloned() else { return (out, cells, levels) };
    let root_held = cache.held(&root);
    let Some(tree) = root_held.as_deref().unwrap_or(&root).as_dict().and_then(|r| r.get(b"StructTreeRoot")) else { return (out, cells, levels) };
    let tree_held = cache.held(tree);
    let Some(tree) = tree_held.as_deref().unwrap_or(tree).as_dict() else { return (out, cells, levels) };
    let roles = tree.get(b"RoleMap").and_then(|m| cache.dict(m)).unwrap_or_default();
    let Some(parents) = tree.get(b"ParentTree") else { return (out, cells, levels) };
    let Some(array) = number_tree_get(cache, parents, key) else { return (out, cells, levels) };
    let Some(array) = cache.with(&array, |a| a.as_array().cloned()) else { return (out, cells, levels) };
    let mut blocks: HashMap<ObjRef, Option<ObjRef>> = HashMap::new();
    for (mcid, entry) in array.iter().enumerate().take(MAX_MCIDS) {
        let Some(element) = entry.as_ref() else { continue };
        let block = match blocks.get(&element) {
            Some(block) => *block,
            None => {
                let block = block_of(cache, &roles, element);
                if let Some(b) = block {
                    if let Some(cell) = cell_of(cache, &roles, b) {
                        cells.insert(b.num, cell);
                    }
                    let held = cache.resolve(&Object::Ref(b));
                    let kind = held.as_dict().and_then(|d| d.get(b"S").and_then(Object::as_name).map(|s| role(&roles, s))).unwrap_or_default();
                    levels.insert(b.num, heading_level(&kind));
                }
                blocks.insert(element, block);
                block
            }
        };
        if let (Some(block), Ok(mcid)) = (block, i64::try_from(mcid)) {
            out.insert(mcid, block.num);
        }
    }
    (out, cells, levels)
}

/// The table cell `block` is in: the nearest `TH`/`TD` up its `/P` chain (the block itself
/// included), then that cell's `TR` and the row's `Table`. `None` outside a table, or when the
/// chain does not reach a row and a table within the step budget.
fn cell_of(cache: &mut StructureCache, roles: &Dict, block: ObjRef) -> Option<TableCell> {
    let mut at = Some(block);
    // The cell found so far, its row and table filled in on the way up.
    let (mut cell, mut row): (Option<TableCell>, Option<u32>) = (None, None);
    for _ in 0..MAX_PARENT_STEPS {
        let r = at?;
        let held = cache.resolve(&Object::Ref(r));
        let dict = held.as_dict()?;
        let kind = dict.get(b"S").and_then(Object::as_name).map(|s| role(roles, s)).unwrap_or_default();
        match (kind.as_slice(), cell, row) {
            (b"TD" | b"TH", None, _) => {
                let header = kind.as_slice() == b"TH";
                let (row_span, col_span) = (table_span(cache.doc, dict, b"RowSpan"), table_span(cache.doc, dict, b"ColSpan"));
                cell = Some(TableCell { table: 0, row: 0, cell: r.num, header, row_span, col_span });
            }
            (b"TR", Some(_), None) => row = Some(r.num),
            (b"Table", Some(cell), Some(row)) => return Some(TableCell { table: r.num, row, ..cell }),
            // A row or table out of order: the tags don't describe a table here.
            (b"TR" | b"Table", _, _) => return None,
            _ => {}
        }
        at = dict.get(b"P").and_then(Object::as_ref);
    }
    None
}

/// The value a number tree (§7.9.7) rooted at `root` holds for `key`, within the node and depth
/// budgets.
///
/// Nodes are borrowed as the document holds them, never copied: a leaf's `/Nums` is commonly
/// hundreds of kilobytes of direct arrays (an MCID array per page), and the tree is looked up for
/// every page. A node's kids are read one at a time, each counted against the node budget before
/// it is read, so a node with very many kids reads no more of them than the budget allows.
fn number_tree_get(cache: &mut StructureCache, root: &Object, key: i64) -> Option<Object> {
    let mut stack: Vec<(Object, usize)> = Vec::new();
    let mut visited = 1usize;
    if let Some(found) = number_tree_node(cache, root, key, 0, visited, &mut stack) {
        return Some(found);
    }
    while let Some((node, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_TREE_NODES {
            return None;
        }
        if let Some(found) = number_tree_node(cache, &node, key, depth, visited, &mut stack) {
            return Some(found);
        }
    }
    None
}

/// One node of [`number_tree_get`]'s walk, `depth` down, the `visited`th: the value it holds for
/// `key`, or `None` with its kids that may hold it pushed on `stack` (no more than the node budget
/// has left).
fn number_tree_node(
    cache: &mut StructureCache,
    node: &Object,
    key: i64,
    depth: usize,
    visited: usize,
    stack: &mut Vec<(Object, usize)>,
) -> Option<Object> {
    let held = cache.held(node);
    let node = held.as_deref().unwrap_or(node).as_dict()?;
    if let Some(limits) = node.get(b"Limits") {
        let outside = cache.with(limits, |limits| {
            let limits = limits.as_array().map_or(&[][..], Vec::as_slice);
            let bound = |i: usize| limits.get(i).and_then(Object::as_int);
            matches!((bound(0), bound(1)), (Some(lo), Some(hi)) if key < lo || key > hi)
        });
        if outside {
            return None;
        }
    }
    if let Some(nums) = node.get(b"Nums") {
        let doc = cache.doc;
        let found = cache.with(nums, |nums| {
            let nums = nums.as_array().map_or(&[][..], Vec::as_slice);
            // Keys are commonly direct numbers; an indirect one is resolved.
            nums.chunks(2).find_map(|pair| match pair {
                [k, v] if k.as_int().or_else(|| k.as_ref().and_then(|_| doc.resolve(k).as_int())) == Some(key) => Some(v.clone()),
                _ => None,
            })
        });
        if found.is_some() {
            return found;
        }
    }
    if depth < MAX_TREE_DEPTH
        && let Some(kids) = node.get(b"Kids")
    {
        let room = MAX_TREE_NODES.saturating_sub(visited.saturating_add(stack.len()));
        cache.with(kids, |kids| {
            let kids = kids.as_array().map_or(&[][..], Vec::as_slice);
            stack.extend(kids.iter().take(room).map(|kid| (kid.clone(), depth + 1)));
        });
    }
    None
}

/// The standard type `name` maps to through the role map (§14.8.6), or `name` itself.
fn role(roles: &Dict, name: &[u8]) -> Vec<u8> {
    let mut name = name.to_vec();
    for _ in 0..MAX_ROLE_STEPS {
        if STANDARD.contains(&name.as_slice()) {
            break;
        }
        match roles.get(&name).and_then(Object::as_name) {
            Some(next) if next != name.as_slice() => name = next.to_vec(),
            _ => break,
        }
    }
    name
}

/// The block-level element `element` is in: the nearest of [`BLOCKS`] up its `/P` chain, or the
/// list item a little further up (a label and a paragraph of one item are one paragraph). An item
/// claims only its first paragraph, the one its label goes with: a second paragraph of the item
/// is a paragraph of its own.
fn block_of(cache: &mut StructureCache, roles: &Dict, element: ObjRef) -> Option<ObjRef> {
    let mut at = Some(element);
    let mut found: Option<ObjRef> = None;
    let mut since_found = 0usize;
    // The element before this one on the way up.
    let mut below: Option<ObjRef> = None;
    for _ in 0..MAX_PARENT_STEPS {
        let Some(r) = at else { break };
        let held = cache.resolve(&Object::Ref(r));
        let Some(dict) = held.as_dict() else { break };
        let kind = dict.get(b"S").and_then(Object::as_name).map(|s| role(roles, s)).unwrap_or_default();
        if kind.as_slice() == b"LI" {
            // The paragraph found is the first thing in its part of the item (the item's body, or
            // the item itself), past the label.
            let first = |cache: &mut StructureCache, container: ObjRef, from: &Dict| match first_kid(cache, roles, from) {
                Some(kid) => kid == Some(container),
                None => true,
            };
            return match (found, below) {
                (Some(p), Some(b)) if b != p => {
                    let held = cache.resolve(&Object::Ref(b));
                    let body = held.as_dict().cloned().unwrap_or_default();
                    if first(cache, p, &body) { Some(r) } else { found }
                }
                (Some(p), _) if !first(cache, p, dict) => found,
                _ => Some(r),
            };
        }
        if found.is_some() {
            since_found += 1;
            // Only an item just above the paragraph (LI > LBody > P) claims it.
            if since_found >= 2 || !matches!(kind.as_slice(), b"LBody" | b"Div" | b"Span") {
                break;
            }
        } else if BLOCKS.contains(&kind.as_slice()) {
            found = Some(r);
        } else if kind.as_slice() == b"Lbl" || kind.as_slice() == b"LBody" {
            // A label or body outside a paragraph: its item, if it has one, is the paragraph.
            found = None;
        }
        below = Some(r);
        at = dict.get(b"P").and_then(Object::as_ref);
    }
    found
}

/// The first kid of structure element `dict` (its `/K`) past any label: `Some(Some(r))` for a
/// structure element `r`, `Some(None)` for content (a marked-content sequence or an object),
/// `None` when it has no kids that can be read.
fn first_kid(cache: &mut StructureCache, roles: &Dict, dict: &Dict) -> Option<Option<ObjRef>> {
    let kids = dict.get(b"K")?;
    let held = cache.held(kids);
    let kids = held.as_deref().unwrap_or(kids);
    let kids = match kids {
        Object::Array(items) => items.as_slice(),
        single => std::slice::from_ref(single),
    };
    for kid in kids.iter().take(MAX_PARENT_STEPS) {
        let Some(r) = kid.as_ref() else { return Some(None) };
        let held = cache.resolve(kid);
        let Some(element) = held.as_dict().filter(|d| d.get(b"S").is_some()) else { return Some(None) };
        let kind = element.get(b"S").and_then(Object::as_name).map(|s| role(roles, s)).unwrap_or_default();
        if kind.as_slice() != b"Lbl" {
            return Some(Some(r));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: &str) -> Object {
        Object::Name(n.as_bytes().to_vec())
    }

    fn dict(entries: Vec<(&str, Object)>) -> Dict {
        entries.into_iter().map(|(k, v)| (k.as_bytes().to_vec(), v)).collect()
    }

    /// A tagged document: Document > [Standard (role P), L > LI > (Lbl, LBody > P), Span outside
    /// any block]. MCIDs 0 and 1 are the paragraph's two lines, 2 the label, 3 the item's text,
    /// 4 the stray span.
    fn tagged() -> (Document, Dict) {
        let mut doc = Document::new_empty();
        let root = doc.add(Object::Null);
        let el = |doc: &mut Document, s: &str, parent: ObjRef| doc.add(Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(parent))])));
        let document = el(&mut doc, "Document", root);
        let para = el(&mut doc, "Standard", document);
        let list = el(&mut doc, "L", document);
        let item = el(&mut doc, "LI", list);
        let label = el(&mut doc, "Lbl", item);
        let body = el(&mut doc, "LBody", item);
        let inner = el(&mut doc, "P", body);
        let span = el(&mut doc, "Span", document);
        let parents = Object::Array([para, para, label, inner, span].into_iter().map(Object::Ref).collect());
        // The page's array sits in a kid of the number tree, past a kid whose limits exclude it.
        let other =
            dict(vec![("Limits", Object::Array(vec![Object::Int(5), Object::Int(9)])), ("Nums", Object::Array(vec![Object::Int(5), Object::Null]))]);
        let ours =
            dict(vec![("Limits", Object::Array(vec![Object::Int(0), Object::Int(0)])), ("Nums", Object::Array(vec![Object::Int(0), parents]))]);
        let tree = dict(vec![("Kids", Object::Array(vec![Object::Dict(other), Object::Dict(ours)]))]);
        let roles = dict(vec![("Standard", name("P"))]);
        let struct_root = dict(vec![("Type", name("StructTreeRoot")), ("ParentTree", Object::Dict(tree)), ("RoleMap", Object::Dict(roles))]);
        doc.set(root, Object::Dict(struct_root));
        let catalog = doc.add(Object::Dict(dict(vec![("Type", name("Catalog")), ("StructTreeRoot", Object::Ref(root))])));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        (doc, dict(vec![("StructParents", Object::Int(0))]))
    }

    #[test]
    fn lines_of_one_paragraph_share_it_and_a_label_joins_its_item() {
        let (doc, page) = tagged();
        let m = page_elements(&doc, &page);
        assert_eq!(m.get(&0), m.get(&1), "two sequences of one paragraph");
        assert!(m.contains_key(&0));
        assert_eq!(m.get(&2), m.get(&3), "the bullet and the item's text are one paragraph");
        assert_ne!(m.get(&0), m.get(&2));
        assert_eq!(m.get(&4), None, "a span in no block belongs to no paragraph");
    }

    /// An item's body with two paragraphs: the label joins the first, and the second stays a
    /// paragraph of its own.
    #[test]
    fn a_second_paragraph_of_a_list_item_is_its_own() {
        let mut doc = Document::new_empty();
        let root = doc.add(Object::Null);
        let el = |doc: &mut Document, s: &str, parent: ObjRef| doc.add(Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(parent))])));
        let document = el(&mut doc, "Document", root);
        let list = el(&mut doc, "L", document);
        let item = el(&mut doc, "LI", list);
        let label = el(&mut doc, "Lbl", item);
        let body = el(&mut doc, "LBody", item);
        let first = el(&mut doc, "P", body);
        let second = el(&mut doc, "P", body);
        let kids = |doc: &mut Document, at: ObjRef, s: &str, parent: ObjRef, kids: Vec<ObjRef>| {
            let k = Object::Array(kids.into_iter().map(Object::Ref).collect());
            doc.set(at, Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(parent)), ("K", k)])));
        };
        kids(&mut doc, item, "LI", list, vec![label, body]);
        kids(&mut doc, body, "LBody", item, vec![first, second]);
        let parents = Object::Array([label, first, second].into_iter().map(Object::Ref).collect());
        let tree = dict(vec![("Nums", Object::Array(vec![Object::Int(0), parents]))]);
        doc.set(root, Object::Dict(dict(vec![("Type", name("StructTreeRoot")), ("ParentTree", Object::Dict(tree))])));
        let catalog = doc.add(Object::Dict(dict(vec![("Type", name("Catalog")), ("StructTreeRoot", Object::Ref(root))])));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        let m = page_elements(&doc, &dict(vec![("StructParents", Object::Int(0))]));
        assert_eq!(m.get(&0), m.get(&1), "the label goes with the first paragraph");
        assert_eq!(m.get(&2), Some(&second.num), "the second paragraph is its own");
    }

    #[test]
    fn untagged_pages_and_broken_trees_map_nothing() {
        let (doc, _) = tagged();
        assert!(page_elements(&doc, &Dict::new()).is_empty());
        assert!(page_elements(&doc, &dict(vec![("StructParents", Object::Int(7))])).is_empty());
        assert!(page_elements(&Document::new_empty(), &dict(vec![("StructParents", Object::Int(0))])).is_empty());
    }

    #[test]
    fn a_cyclic_parent_chain_and_role_map_stay_bounded() {
        let mut doc = Document::new_empty();
        let a = doc.add(Object::Null);
        let b = doc.add(Object::Dict(dict(vec![("S", name("X")), ("P", Object::Ref(a))])));
        doc.set(a, Object::Dict(dict(vec![("S", name("Y")), ("P", Object::Ref(b))])));
        let roles = dict(vec![("X", name("Y")), ("Y", name("X"))]);
        assert_eq!(block_of(&mut StructureCache::new(&doc), &roles, a), None);
        assert_eq!(role(&roles, b"X").len(), 1);
    }

    /// Document > Table > TBody > TR > [TH (MCID 0), TD > P (MCID 1)], and a P outside the table
    /// (MCID 2). A TR outside a Table is not a table.
    #[test]
    fn heading_types_give_heading_levels() {
        for (kind, level) in [(&b"H1"[..], 1), (b"H", 1), (b"Title", 1), (b"H2", 2), (b"H6", 6), (b"H7", 0), (b"P", 0), (b"TD", 0), (b"", 0)] {
            assert_eq!(heading_level(kind), level, "{}", String::from_utf8_lossy(kind));
        }
    }

    #[test]
    fn table_cells_name_their_row_and_table() {
        let mut doc = Document::new_empty();
        let root = doc.add(Object::Null);
        let el = |doc: &mut Document, s: &str, parent: ObjRef| doc.add(Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(parent))])));
        let document = el(&mut doc, "Document", root);
        let table = el(&mut doc, "Table", document);
        let body = el(&mut doc, "TBody", table);
        let row = el(&mut doc, "TR", body);
        let head = el(&mut doc, "TH", row);
        let cell = el(&mut doc, "TD", row);
        let inner = el(&mut doc, "P", cell);
        let outside = el(&mut doc, "P", document);
        let stray_row = el(&mut doc, "TR", document);
        let stray = el(&mut doc, "TD", stray_row);
        let parents = Object::Array([head, inner, outside, stray].into_iter().map(Object::Ref).collect());
        let tree = dict(vec![("Nums", Object::Array(vec![Object::Int(0), parents]))]);
        doc.set(root, Object::Dict(dict(vec![("Type", name("StructTreeRoot")), ("ParentTree", Object::Dict(tree))])));
        let catalog = doc.add(Object::Dict(dict(vec![("Type", name("Catalog")), ("StructTreeRoot", Object::Ref(root))])));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        // The header spans two rows (one attribute dictionary); the cell three columns (an array
        // of attribute dictionaries, a revision number and another owner's attributes between).
        let with_attrs = |doc: &mut Document, at: ObjRef, s: &str, a: Object| {
            doc.set(at, Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(row)), ("A", a)])));
        };
        with_attrs(&mut doc, head, "TH", Object::Dict(dict(vec![("O", name("Table")), ("RowSpan", Object::Int(2))])));
        let layout = Object::Dict(dict(vec![("O", name("Layout")), ("ColSpan", Object::Int(9))]));
        let table_attrs = Object::Dict(dict(vec![("O", name("Table")), ("ColSpan", Object::Int(3))]));
        with_attrs(&mut doc, cell, "TD", Object::Array(vec![layout, Object::Int(0), table_attrs]));
        let page = dict(vec![("StructParents", Object::Int(0))]);
        let cells = page_cells_and_levels(&doc, &page).0;
        let at = |cell: ObjRef, header, row_span, col_span| TableCell { table: table.num, row: row.num, cell: cell.num, header, row_span, col_span };
        assert_eq!(cells.get(&head.num), Some(&at(head, true, 2, 1)));
        assert_eq!(cells.get(&inner.num), Some(&at(cell, false, 1, 3)));
        assert_eq!(cells.get(&outside.num), None);
        assert_eq!(cells.get(&stray.num), None, "a row in no table");
        assert_eq!(page_elements(&doc, &page).len(), 4);
    }

    /// A long document's pages share their structure: each page's paragraph is under the same
    /// deep chain of sections, and its MCIDs are in one of a few parent-tree leaves. Reading every
    /// page through one cache reads each object once, however many pages there are; reading each
    /// page afresh reads the leaves and the chain again for every page.
    #[test]
    fn reading_every_page_reads_each_structure_object_once() {
        const PAGES: i64 = 96;
        const PER_LEAF: i64 = 8;
        const DEPTH: usize = 12;
        let mut doc = Document::new_empty();
        let root = doc.add(Object::Null);
        let el = |doc: &mut Document, s: &str, parent: ObjRef| doc.add(Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(parent))])));
        let mut parent = el(&mut doc, "Document", root);
        for _ in 0..DEPTH {
            parent = el(&mut doc, "Div", parent);
        }
        let paragraphs: Vec<ObjRef> = (0..PAGES).map(|_| el(&mut doc, "P", parent)).collect();
        let leaves: Vec<Object> = paragraphs
            .chunks(PER_LEAF as usize)
            .zip((0..).step_by(PER_LEAF as usize))
            .map(|(chunk, first): (&[ObjRef], i64)| {
                let nums = chunk.iter().zip(first..).flat_map(|(p, key)| [Object::Int(key), Object::Array(vec![Object::Ref(*p); 4])]).collect();
                let limits = Object::Array(vec![Object::Int(first), Object::Int(first + PER_LEAF - 1)]);
                Object::Ref(doc.add(Object::Dict(dict(vec![("Limits", limits), ("Nums", Object::Array(nums))]))))
            })
            .collect();
        let tree = doc.add(Object::Dict(dict(vec![("Kids", Object::Array(leaves))])));
        doc.set(root, Object::Dict(dict(vec![("Type", name("StructTreeRoot")), ("ParentTree", Object::Ref(tree))])));
        let catalog = doc.add(Object::Dict(dict(vec![("Type", name("Catalog")), ("StructTreeRoot", Object::Ref(root))])));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        let objects = PAGES as usize + DEPTH + 4 + (PAGES / PER_LEAF) as usize;

        let mut cache = StructureCache::new(&doc);
        for (key, paragraph) in (0..PAGES).zip(&paragraphs) {
            let page = dict(vec![("StructParents", Object::Int(key))]);
            let elements = cache.page_elements(&page);
            assert_eq!(elements, page_elements(&doc, &page), "page {key} reads as it does alone");
            assert_eq!(elements.get(&3), Some(&paragraph.num));
            assert_eq!(cache.page_cells_and_levels(&page), page_cells_and_levels(&doc, &page));
        }
        assert!(cache.reads <= objects, "{} objects read for {objects} in the document", cache.reads);
    }

    /// A parent-tree node with more kids than the walk may visit has them read one at a time,
    /// each counted before it is read: the walk reads no more nodes than its budget, however wide
    /// the node.
    #[test]
    fn a_wide_number_tree_is_read_within_the_node_budget() {
        let mut doc = Document::new_empty();
        let root = doc.add(Object::Null);
        let kids: Vec<Object> = (0..MAX_TREE_NODES * 2).map(|_| Object::Ref(doc.add(Object::Dict(Dict::new())))).collect();
        let tree = doc.add(Object::Dict(dict(vec![("Kids", Object::Array(kids))])));
        doc.set(root, Object::Dict(dict(vec![("Type", name("StructTreeRoot")), ("ParentTree", Object::Ref(tree))])));
        let catalog = doc.add(Object::Dict(dict(vec![("Type", name("Catalog")), ("StructTreeRoot", Object::Ref(root))])));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        let mut cache = StructureCache::new(&doc);
        assert!(cache.page_elements(&dict(vec![("StructParents", Object::Int(0))])).is_empty());
        assert!(cache.reads <= MAX_TREE_NODES + 4, "{} objects read", cache.reads);
    }

    /// Every page reads its MCIDs from the one parent-tree leaf where the document holds it, not
    /// from a copy of it: a copy for each page took time in the square of the page count.
    #[test]
    fn every_page_reads_the_parent_tree_in_place() {
        const PAGES: i64 = 4000;
        const MCIDS: usize = 200;
        let mut doc = Document::new_empty();
        let root = doc.add(Object::Null);
        let el = |doc: &mut Document, s: &str, parent: ObjRef| doc.add(Object::Dict(dict(vec![("S", name(s)), ("P", Object::Ref(parent))])));
        let document = el(&mut doc, "Document", root);
        let para = el(&mut doc, "P", document);
        let nums = (0..PAGES).flat_map(|key| [Object::Int(key), Object::Array(vec![Object::Ref(para); MCIDS])]).collect();
        let tree = doc.add(Object::Dict(dict(vec![("Nums", Object::Array(nums))])));
        doc.set(root, Object::Dict(dict(vec![("Type", name("StructTreeRoot")), ("ParentTree", Object::Ref(tree))])));
        let catalog = doc.add(Object::Dict(dict(vec![("Type", name("Catalog")), ("StructTreeRoot", Object::Ref(root))])));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        let mut cache = StructureCache::new(&doc);
        let start = std::time::Instant::now();
        for key in 0..PAGES {
            assert_eq!(cache.page_elements(&dict(vec![("StructParents", Object::Int(key))])).len(), MCIDS);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(3), "{PAGES} pages took {:?}", start.elapsed());
    }
}
