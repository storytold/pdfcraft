//! A Tagged PDF's paragraphs: which structure element each marked-content sequence on a page
//! belongs to (ISO 32000-2 §14.7.5.4: the page's `/StructParents` keys the `/ParentTree` to an
//! array indexed by MCID), lifted to its block-level element, the paragraph the author wrote.
//!
//! Writers often split one paragraph over several sequences (one per line or per style run), so
//! the sequence is not the paragraph; the element is. Lines of one element are one paragraph,
//! and lines of two elements never are, whatever their geometry suggests.

use std::collections::HashMap;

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

/// For each MCID on the page's own content, the object number of the block-level structure
/// element it belongs to. Empty for an untagged page, a broken tree, or content in forms (whose
/// MCIDs belong to the form's own `/StructParents`).
pub(crate) fn page_elements(doc: &Document, page: &Dict) -> HashMap<i64, u32> {
    page_structure(doc, page).0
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

/// For each block-level element on the page that is in a table cell, that cell; and for each
/// block-level element the heading level its type gives it (0 for a paragraph, a cell or any
/// other type that is not a heading).
pub(crate) fn page_cells_and_levels(doc: &Document, page: &Dict) -> (HashMap<u32, TableCell>, HashMap<u32, u8>) {
    let (_, cells, levels) = page_structure(doc, page);
    (cells, levels)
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
fn page_structure(doc: &Document, page: &Dict) -> Structure {
    let (mut out, mut cells, mut levels) = (HashMap::new(), HashMap::new(), HashMap::new());
    let Some(key) = page.get(b"StructParents").and_then(|k| doc.resolve(k).as_int()) else { return (out, cells, levels) };
    let Some(root) = doc.trailer().get(b"Root").and_then(|r| doc.dict(r)) else { return (out, cells, levels) };
    let Some(tree) = root.get(b"StructTreeRoot").and_then(|t| doc.dict(t)) else { return (out, cells, levels) };
    let roles = tree.get(b"RoleMap").and_then(|m| doc.dict(m)).unwrap_or_default();
    let Some(parents) = tree.get(b"ParentTree").and_then(|p| doc.dict(p)) else { return (out, cells, levels) };
    let Some(array) = number_tree_get(doc, &parents, key) else { return (out, cells, levels) };
    let Some(array) = doc.resolve(&array).as_array().cloned() else { return (out, cells, levels) };
    let mut blocks: HashMap<ObjRef, Option<ObjRef>> = HashMap::new();
    for (mcid, entry) in array.iter().enumerate().take(MAX_MCIDS) {
        let Some(element) = entry.as_ref() else { continue };
        let block = *blocks.entry(element).or_insert_with(|| {
            let block = block_of(doc, &roles, element);
            if let Some(b) = block {
                if let Some(cell) = cell_of(doc, &roles, b) {
                    cells.insert(b.num, cell);
                }
                let kind = doc.dict(&Object::Ref(b)).and_then(|d| d.get(b"S").and_then(Object::as_name).map(|s| role(&roles, s))).unwrap_or_default();
                levels.insert(b.num, heading_level(&kind));
            }
            block
        });
        if let (Some(block), Ok(mcid)) = (block, i64::try_from(mcid)) {
            out.insert(mcid, block.num);
        }
    }
    (out, cells, levels)
}

/// The table cell `block` is in: the nearest `TH`/`TD` up its `/P` chain (the block itself
/// included), then that cell's `TR` and the row's `Table`. `None` outside a table, or when the
/// chain does not reach a row and a table within the step budget.
fn cell_of(doc: &Document, roles: &Dict, block: ObjRef) -> Option<TableCell> {
    let mut at = Some(block);
    // The cell found so far, its row and table filled in on the way up.
    let (mut cell, mut row): (Option<TableCell>, Option<u32>) = (None, None);
    for _ in 0..MAX_PARENT_STEPS {
        let r = at?;
        let dict = doc.dict(&Object::Ref(r))?;
        let kind = dict.get(b"S").and_then(Object::as_name).map(|s| role(roles, s)).unwrap_or_default();
        match (kind.as_slice(), cell, row) {
            (b"TD" | b"TH", None, _) => {
                let header = kind.as_slice() == b"TH";
                let (row_span, col_span) = (table_span(doc, &dict, b"RowSpan"), table_span(doc, &dict, b"ColSpan"));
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

/// The value a number tree (§7.9.7) holds for `key`, within the node and depth budgets.
fn number_tree_get(doc: &Document, root: &Dict, key: i64) -> Option<Object> {
    let mut stack: Vec<(Dict, usize)> = vec![(root.clone(), 0)];
    let mut visited = 0usize;
    while let Some((node, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_TREE_NODES {
            return None;
        }
        if let Some(limits) = node.get(b"Limits").map(|l| doc.resolve(l)).and_then(|l| l.as_array().cloned()) {
            let bound = |i: usize| limits.get(i).and_then(Object::as_int);
            if let (Some(lo), Some(hi)) = (bound(0), bound(1))
                && (key < lo || key > hi)
            {
                continue;
            }
        }
        if let Some(nums) = node.get(b"Nums").map(|n| doc.resolve(n)).and_then(|n| n.as_array().cloned()) {
            for pair in nums.chunks(2) {
                if let [k, v] = pair
                    && doc.resolve(k).as_int() == Some(key)
                {
                    return Some(v.clone());
                }
            }
        }
        if depth < MAX_TREE_DEPTH
            && let Some(kids) = node.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned())
        {
            stack.extend(kids.iter().filter_map(|kid| doc.dict(kid)).map(|kid| (kid, depth + 1)));
        }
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
/// list item a little further up (a label and a paragraph of one item are one paragraph).
fn block_of(doc: &Document, roles: &Dict, element: ObjRef) -> Option<ObjRef> {
    let mut at = Some(element);
    let mut found: Option<ObjRef> = None;
    let mut since_found = 0usize;
    for _ in 0..MAX_PARENT_STEPS {
        let Some(r) = at else { break };
        let Some(dict) = doc.dict(&Object::Ref(r)) else { break };
        let kind = dict.get(b"S").and_then(Object::as_name).map(|s| role(roles, s)).unwrap_or_default();
        if kind.as_slice() == b"LI" {
            return Some(r);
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
        at = dict.get(b"P").and_then(Object::as_ref);
    }
    found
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
        assert_eq!(block_of(&doc, &roles, a), None);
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
}
