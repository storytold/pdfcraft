//! A layout table as plain blocks: a table used only to place content (label and value pairs, a
//! letterhead grid) is read as a data table, with headers and cell navigation it doesn't have. One
//! edit turns the table, its row groups and rows into Div elements and its cells into P elements
//! (Div when a cell holds tags of its own), keeping the content, its order and everything inside
//! the cells, and drops the Table attributes (summary, scope, spans) they no longer have (#4105).

use std::collections::{HashMap, HashSet, VecDeque};

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object};

use crate::alt;

/// The most structure elements one table may have: past it the edit is refused.
const MAX_ELEMENTS: usize = 100_000;
/// The deepest nesting of direct (inline) elements followed.
const MAX_DEPTH: usize = 256;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum LayoutTableError {
    #[error("object {0} is not a reachable indirect structure tag")]
    NotATag(ObjRef),
    #[error("the structure tree has more than {limit} tags, the most PdfCraft reads, and object {0} is not among them", limit = alt::MAX_STRUCTURE_ELEMENTS)]
    PastLimit(ObjRef),
    #[error("the tag is not a table")]
    NotATable,
    #[error("the table has too many tags, or tags nested too deeply")]
    TooLarge,
    #[error(transparent)]
    Cos(#[from] CosError),
}

/// What a table part becomes; `None` for anything else (which keeps its type and contents).
fn block_type(ty: &[u8], has_tags: bool, root: bool) -> Option<&'static str> {
    match ty {
        b"Table" if root => Some("Div"),
        b"THead" | b"TBody" | b"TFoot" | b"TR" => Some("Div"),
        b"TH" | b"TD" | b"Caption" => Some(if has_tags { "Div" } else { "P" }),
        _ => None,
    }
}

struct Retag<'a> {
    doc: &'a Document,
    role_map: Dict,
    /// Indirect elements under the table still to look at.
    queue: Vec<ObjRef>,
    /// Indirect arrays of children already walked whose walk did not hit an in-progress ancestor,
    /// mapped to the extra nesting depth reached inside them: one listed again is not walked again,
    /// so a shared array costs one walk instead of one per listing (#10460), while still enforcing
    /// `MAX_DEPTH` on its descendants.
    arrays: HashMap<ObjRef, usize>,
    /// Indirect arrays currently being walked (for cycle termination).
    active: HashSet<ObjRef>,
    /// Total items visited in uncached indirect array walks (bounds repeated cyclic walks).
    array_visits: usize,
    /// The converted copy of each shared array that changes: every listing in the table refers to
    /// it, and the array itself stays as written for whatever else lists it (a data table).
    copies: &'a HashMap<ObjRef, ObjRef>,
    /// Indirect arrays listed again, and the arrays those list.
    shared: HashSet<ObjRef>,
    /// The shared arrays still to convert on their own.
    unconverted: Vec<ObjRef>,
    /// The arrays the shared array now being converted lists; `None` while the table is walked.
    links: Option<Vec<ObjRef>>,
    /// How many elements changed.
    changed: usize,
}

impl Retag<'_> {
    fn standard(&self, d: &Dict) -> Option<Vec<u8>> {
        Some(alt::standard(self.doc, &self.role_map, d.name(b"S")?))
    }

    /// Whether children `k` include structure elements (indirect or direct, also in an indirect
    /// array of children). Breadth-first so each indirect array is looked at once, at its
    /// shallowest depth: a tag reachable within `MAX_DEPTH` is found even if the array was first
    /// listed deeper.
    fn has_tags(&self, k: &Object) -> bool {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back((k.clone(), 0usize));
        while let Some((obj, depth)) = queue.pop_front() {
            if depth > MAX_DEPTH {
                continue;
            }
            match obj {
                Object::Array(items) => {
                    for i in items {
                        queue.push_back((i, depth + 1));
                    }
                }
                Object::Ref(r) => match &*self.doc.get(r) {
                    Object::Dict(d) if d.contains(b"S") => return true,
                    array @ Object::Array(_) if seen.insert(r) => queue.push_back((array.clone(), depth + 1)),
                    _ => {}
                },
                Object::Dict(d) if d.contains(b"S") => return true,
                _ => {}
            }
        }
        false
    }

    /// Element `d` as a block when it is a part of the table (`root`: the table itself), with its
    /// direct children converted the same way and its indirect ones queued; `None` otherwise.
    /// Also returns the deepest nesting reached inside `d` and whether that walk hit an in-progress
    /// array cycle.
    fn convert(&mut self, d: &Dict, root: bool, depth: usize) -> Result<(Option<Dict>, usize, bool), LayoutTableError> {
        if depth > MAX_DEPTH {
            return Err(LayoutTableError::TooLarge);
        }
        let Some(ty) = self.standard(d) else { return Ok((None, depth, false)) };
        // As written: a single child is often a reference to it, which must stay one.
        let kids = d.get(b"K").cloned();
        let has_tags = kids.as_ref().is_some_and(|k| self.has_tags(k));
        let Some(block) = block_type(&ty, has_tags, root) else { return Ok((None, depth, false)) };
        let mut out = d.clone();
        out.set(b"S".to_vec(), Object::name(block));
        self.drop_table_attributes(&mut out);
        let mut max_depth = depth;
        let mut cycled = false;
        if let Some(kids) = kids {
            let (kids, kids_depth, kids_cycled) = self.convert_kids(&kids, depth + 1)?;
            max_depth = kids_depth;
            cycled = kids_cycled;
            out.set(b"K".to_vec(), kids);
        }
        self.changed = self.changed.saturating_add(1);
        Ok((Some(out), max_depth, cycled))
    }

    /// The indirect array `r` listed again: a reference to its copy, or to itself without one. It
    /// is converted on its own later.
    fn share(&mut self, r: ObjRef) -> Object {
        if self.shared.insert(r) {
            self.unconverted.push(r);
        }
        Object::Ref(self.copies.get(&r).copied().unwrap_or(r))
    }

    /// Children `k` with direct table parts converted and indirect elements queued (references
    /// stay references; an indirect array of children is written out only when a direct table
    /// part in it changed, and a shared one as a reference to its copy). Also returns the deepest
    /// nesting reached inside `k` and whether that walk hit an in-progress array cycle.
    fn convert_kids(&mut self, k: &Object, depth: usize) -> Result<(Object, usize, bool), LayoutTableError> {
        if depth > MAX_DEPTH {
            return Err(LayoutTableError::TooLarge);
        }
        match k {
            Object::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                let mut max_depth = depth;
                let mut cycled = false;
                for i in items {
                    let (item, d, c) = self.convert_kids(i, depth)?;
                    max_depth = max_depth.max(d);
                    cycled |= c;
                    out.push(item);
                }
                Ok((Object::Array(out), max_depth, cycled))
            }
            Object::Ref(r) => match &*self.doc.get(*r) {
                Object::Dict(d) if d.contains(b"S") => {
                    self.queue.push(*r);
                    Ok((k.clone(), depth, false))
                }
                Object::Array(_) if self.links.is_some() => {
                    self.links.iter_mut().for_each(|links| links.push(*r));
                    Ok((self.share(*r), depth, false))
                }
                array @ Object::Array(_) => {
                    let child_depth = depth + 1;
                    if let Some(&sub) = self.arrays.get(r) {
                        let reached = child_depth.saturating_add(sub);
                        if reached > MAX_DEPTH {
                            return Err(LayoutTableError::TooLarge);
                        }
                        return Ok((self.share(*r), reached, false));
                    }
                    if child_depth > MAX_DEPTH {
                        return Err(LayoutTableError::TooLarge);
                    }
                    if !self.active.insert(*r) {
                        return Ok((self.share(*r), child_depth, true));
                    }
                    let width = match array {
                        Object::Array(items) => items.len(),
                        _ => 0,
                    };
                    self.array_visits = self.array_visits.saturating_add(width.max(1));
                    if self.array_visits > MAX_ELEMENTS {
                        self.active.remove(r);
                        return Err(LayoutTableError::TooLarge);
                    }
                    let walked = self.convert_kids(array, child_depth);
                    self.active.remove(r);
                    let (converted, reached, cycled) = walked?;
                    if !cycled {
                        self.arrays.insert(*r, reached - child_depth);
                    }
                    let out = match self.copies.get(r) {
                        Some(copy) => Object::Ref(*copy),
                        None if converted == *array => k.clone(),
                        None => converted,
                    };
                    Ok((out, reached, cycled))
                }
                _ => Ok((k.clone(), depth, false)),
            },
            Object::Dict(d) if d.contains(b"S") => match self.convert(d, false, depth)? {
                (Some(block), max_depth, cycled) => Ok((Object::Dict(block), max_depth, cycled)),
                (None, max_depth, cycled) => Ok((k.clone(), max_depth, cycled)),
            },
            _ => Ok((k.clone(), depth, false)),
        }
    }

    /// Remove the Table attribute objects (`/O /Table`) from `d`'s `/A`, keeping the others and
    /// their revision numbers; an `/A` left empty goes.
    fn drop_table_attributes(&self, d: &mut Dict) {
        let Some(a) = d.get(b"A").cloned() else { return };
        let is_table = |o: &Object| self.doc.resolve(o).as_dict().is_some_and(|x| x.name(b"O") == Some(b"Table"));
        let resolved = self.doc.resolve(&a);
        let Object::Array(items) = &*resolved else {
            if is_table(&a) {
                d.remove(b"A");
            }
            return;
        };
        let mut kept = Vec::with_capacity(items.len());
        let mut dropping = false;
        for item in items {
            match item {
                // A revision number goes with the attribute object before it.
                Object::Int(_) if dropping => {}
                _ => {
                    dropping = is_table(item);
                    if !dropping {
                        kept.push(item.clone());
                    }
                }
            }
        }
        if kept.is_empty() {
            d.remove(b"A");
        } else if kept.len() != items.len() {
            d.set(b"A".to_vec(), Object::Array(kept));
        }
    }
}

/// What a conversion writes.
struct Plan {
    /// The elements that change, as blocks.
    updates: Vec<(ObjRef, Dict)>,
    /// The shared arrays (see [`Retag::shared`]), converted.
    shared: Vec<SharedArray>,
    /// How many elements change.
    changed: usize,
}

struct SharedArray {
    array: ObjRef,
    converted: Object,
    /// Whether converting it changed anything.
    changed: bool,
    /// The arrays it lists.
    links: Vec<ObjRef>,
}

/// The conversion of table `table` (`dict`), with its shared arrays referred to by their `copies`.
fn plan(doc: &Document, role_map: &Dict, table: ObjRef, dict: &Dict, copies: &HashMap<ObjRef, ObjRef>) -> Result<Plan, LayoutTableError> {
    let mut retag = Retag {
        doc,
        role_map: role_map.clone(),
        queue: Vec::new(),
        arrays: HashMap::new(),
        active: HashSet::new(),
        array_visits: 0,
        copies,
        shared: HashSet::new(),
        unconverted: Vec::new(),
        links: None,
        changed: 0,
    };
    if retag.standard(dict).as_deref() != Some(b"Table".as_slice()) {
        return Err(LayoutTableError::NotATable);
    }
    let mut updates: Vec<(ObjRef, Dict)> = Vec::new();
    let mut seen = HashSet::new();
    if let (Some(block), _, _) = retag.convert(dict, true, 0)? {
        seen.insert(table);
        updates.push((table, block));
    }
    while let Some(r) = retag.queue.pop() {
        if !seen.insert(r) {
            continue;
        }
        if seen.len() > MAX_ELEMENTS {
            return Err(LayoutTableError::TooLarge);
        }
        let Some(d) = retag.doc.get(r).as_dict().cloned() else { continue };
        if let (Some(block), _, _) = retag.convert(&d, false, 0)? {
            updates.push((r, block));
        }
    }
    // The parts in shared arrays were counted when the table was walked.
    let changed = retag.changed;
    let mut shared = Vec::new();
    while let Some(array) = retag.unconverted.pop() {
        let written = retag.doc.get(array);
        retag.links = Some(Vec::new());
        let (converted, _, _) = retag.convert_kids(&written, 0)?;
        let links = retag.links.take().unwrap_or_default();
        shared.push(SharedArray { array, changed: converted != *written, converted, links });
    }
    Ok(Plan { updates, shared, changed })
}

/// The shared arrays that need a copy: those that change, and those that lead to one that does.
fn arrays_to_copy(shared: &[SharedArray]) -> HashSet<ObjRef> {
    let mut listed_by: HashMap<ObjRef, Vec<ObjRef>> = HashMap::new();
    for s in shared {
        for link in &s.links {
            listed_by.entry(*link).or_default().push(s.array);
        }
    }
    let mut out = HashSet::new();
    let mut queue: Vec<ObjRef> = shared.iter().filter(|s| s.changed).map(|s| s.array).collect();
    while let Some(array) = queue.pop() {
        if out.insert(array) {
            queue.extend(listed_by.remove(&array).unwrap_or_default());
        }
    }
    out
}

/// Turn layout table `table` (a reachable indirect tag whose type is Table after the role map) into
/// Div and P elements as the module documentation says; returns how many elements changed. Tables
/// nested in its cells stay tables.
pub fn layout_table_to_blocks(doc: &mut Document, table: ObjRef) -> Result<usize, LayoutTableError> {
    let walked = alt::elements(doc);
    let truncated = walked.truncated;
    let Some(element) = walked.list.into_iter().find(|e| e.object == table) else {
        return Err(if truncated { LayoutTableError::PastLimit(table) } else { LayoutTableError::NotATag(table) });
    };
    let role_map = alt::tree_root(doc).and_then(|r| r.get(b"RoleMap").map(|o| doc.resolve(o))).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    // Read everything first, then write: a refused table changes nothing.
    let mut copies = HashMap::new();
    let mut planned = plan(doc, &role_map, table, &element.dict, &copies)?;
    let to_copy = arrays_to_copy(&planned.shared);
    if !to_copy.is_empty() {
        // The copies need their numbers before anything can refer to them, each other included.
        // Given in the order the arrays were converted, so the same table always makes the same file.
        for s in planned.shared.iter().filter(|s| to_copy.contains(&s.array)) {
            copies.insert(s.array, doc.add(Object::Null));
        }
        planned = plan(doc, &role_map, table, &element.dict, &copies)?;
    }
    for (r, block) in planned.updates {
        doc.update_dict(r, |d| *d = block)?;
    }
    for s in planned.shared {
        if let Some(copy) = copies.get(&s.array) {
            doc.set(*copy, s.converted);
        }
    }
    Ok(planned.changed)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pdfcraft_cos::{Document, ObjRef, Object};

    use super::*;

    /// A tagged document: the catalog (1), the structure tree root (2, `root` its other entries)
    /// over the Document element (3), then `objects` from 4 on.
    fn doc(root: &str, objects: &[&str]) -> Document {
        let mut bodies = vec!["<< /Type /Catalog /StructTreeRoot 2 0 R >>".to_string(), format!("<< /Type /StructTreeRoot /K 3 0 R {root} >>")];
        bodies.extend(objects.iter().map(|s| s.to_string()));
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
        out.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", bodies.len() + 1).as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    fn r(n: u32) -> ObjRef {
        ObjRef::new(n, 0)
    }

    fn dict(doc: &Document, n: u32) -> Dict {
        doc.get(r(n)).as_dict().cloned().unwrap()
    }

    fn ty(doc: &Document, n: u32) -> Vec<u8> {
        dict(doc, n).name(b"S").unwrap().to_vec()
    }

    #[test]
    fn a_label_and_value_table_becomes_divs_and_paragraphs() {
        let mut d = doc(
            "",
            &[
                "<< /S /Document /K [4 0 R] >>",
                // 4: the table, with a layout attribute and a summary (revision 1).
                "<< /S /Table /K [5 0 R 8 0 R] /A [ << /O /Layout /Placement /Block >> << /O /Table /Summary (s) >> 1 ] >>",
                "<< /S /TR /K [6 0 R 7 0 R] >>",
                "<< /S /TH /K 0 /A << /O /Table /Scope /Row >> >>",
                "<< /S /TD /K 1 >>",
                "<< /S /TR /K [9 0 R 10 0 R] >>",
                "<< /S /TD /K 2 >>",
                "<< /S /TD /K 3 /A [ << /O /Table /ColSpan 1 >> << /O /Layout /TextAlign /End >> ] >>",
            ],
        );
        let before: Vec<ObjRef> = crate::tags(&d).iter().map(|t| t.object).collect();
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(7));
        for (n, want) in [(4, "Div"), (5, "Div"), (6, "P"), (7, "P"), (8, "Div"), (9, "P"), (10, "P")] {
            assert_eq!(ty(&d, n), want.as_bytes(), "object {n}");
        }
        // The content and the order stay; Table attributes go, layout ones stay.
        assert_eq!(crate::tags(&d).iter().map(|t| t.object).collect::<Vec<_>>(), before);
        assert_eq!(dict(&d, 6).get(b"K"), Some(&Object::Int(0)));
        assert_eq!(dict(&d, 6).get(b"A"), None);
        let Some(Object::Array(a)) = dict(&d, 4).get(b"A").cloned() else { panic!("{:?}", dict(&d, 4)) };
        assert_eq!(a.len(), 1, "the summary and its revision number go: {a:?}");
        assert_eq!(a[0].as_dict().and_then(|x| x.name(b"O")), Some(&b"Layout"[..]));
        let Some(Object::Array(a)) = dict(&d, 10).get(b"A").cloned() else { panic!() };
        assert_eq!(a.len(), 1);
    }

    #[test]
    fn what_the_cells_hold_stays_and_a_table_in_a_cell_stays_a_table() {
        let mut d = doc(
            "",
            &[
                "<< /S /Document /K [4 0 R] >>",
                "<< /S /Table /K [5 0 R] >>",
                "<< /S /TR /K [6 0 R 7 0 R] >>",
                // 6: a cell holding a paragraph; 7: a cell holding a table of its own.
                "<< /S /TD /K [8 0 R] >>",
                "<< /S /TD /K [9 0 R] >>",
                "<< /S /P /K 0 >>",
                "<< /S /Table /K [10 0 R] >>",
                "<< /S /TR /K [11 0 R] >>",
                "<< /S /TD /K 1 >>",
            ],
        );
        layout_table_to_blocks(&mut d, r(4)).unwrap();
        for (n, want) in [(4, "Div"), (5, "Div"), (6, "Div"), (7, "Div"), (8, "P"), (9, "Table"), (10, "TR"), (11, "TD")] {
            assert_eq!(ty(&d, n), want.as_bytes(), "object {n}");
        }
    }

    #[test]
    fn direct_rows_and_cells_are_converted_in_place() {
        let mut d = doc(
            "/RoleMap << /Grid /Table /Row /TR >>",
            &[
                "<< /S /Document /K [4 0 R] >>",
                "<< /S /Grid /K [ << /S /Row /K [ << /S /TD /K 0 >> << /S /TD /K [5 0 R] >> ] >> ] >>",
                "<< /S /Span /K 1 >>",
            ],
        );
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(4));
        let table = dict(&d, 4);
        assert_eq!(table.name(b"S"), Some(&b"Div"[..]), "the role map makes /Grid a table");
        let Some(Object::Array(rows)) = table.get(b"K").cloned() else { panic!() };
        let row = rows[0].as_dict().unwrap();
        assert_eq!(row.name(b"S"), Some(&b"Div"[..]));
        let Some(Object::Array(cells)) = row.get(b"K").cloned() else { panic!() };
        assert_eq!(cells[0].as_dict().and_then(|c| c.name(b"S")), Some(&b"P"[..]));
        assert_eq!(cells[1].as_dict().and_then(|c| c.name(b"S")), Some(&b"Div"[..]), "it holds a Span tag");
        assert_eq!(ty(&d, 5), b"Span");
    }

    #[test]
    fn only_a_reachable_table_is_changed() {
        let mut d = doc("", &["<< /S /Document /K [4 0 R] >>", "<< /S /P /K 0 >>", "<< /S /Table >>"]);
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::NotATable));
        assert_eq!(layout_table_to_blocks(&mut d, r(5)), Err(LayoutTableError::NotATag(r(5))), "not in the structure tree");
        assert_eq!(layout_table_to_blocks(&mut d, ObjRef::new(4, 1)), Err(LayoutTableError::NotATag(ObjRef::new(4, 1))));
        assert_eq!(ty(&d, 5), b"Table");
    }

    #[test]
    fn a_single_child_written_as_a_reference_stays_its_own_object() {
        // /K 5 0 R: the table's one row, the row's one cell; 8: a row whose cells are an indirect
        // array (object 9) holding a direct cell and a reference.
        let mut d = doc(
            "",
            &[
                "<< /S /Document /K [4 0 R 7 0 R] >>",
                "<< /S /Table /K 5 0 R >>",
                "<< /S /TR /K 6 0 R >>",
                "<< /S /TD /K 0 >>",
                "<< /S /Table /K 8 0 R >>",
                "<< /S /TR /K 9 0 R >>",
                "[ << /S /TD /K 1 >> 10 0 R ]",
                "<< /S /TD /K 2 >>",
            ],
        );
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(3));
        assert_eq!(dict(&d, 4).get(b"K"), Some(&Object::Ref(r(5))), "the row stays a reference");
        assert_eq!(dict(&d, 5).get(b"K"), Some(&Object::Ref(r(6))));
        for (n, want) in [(4, "Div"), (5, "Div"), (6, "P")] {
            assert_eq!(ty(&d, n), want.as_bytes(), "object {n}");
        }
        assert!(crate::tags(&d).iter().any(|t| t.object == r(6)), "the cell is still listed");
        assert_eq!(layout_table_to_blocks(&mut d, r(7)), Ok(4));
        let Some(Object::Array(cells)) = dict(&d, 8).get(b"K").cloned() else { panic!("{:?}", dict(&d, 8)) };
        assert_eq!(cells[0].as_dict().and_then(|c| c.name(b"S")), Some(&b"P"[..]));
        assert_eq!(cells[1], Object::Ref(r(10)));
        assert_eq!(ty(&d, 10), b"P");
    }

    #[test]
    fn rows_that_point_at_each_other_end() {
        // A row listed twice and a cell that lists its own row: each is converted once.
        let mut d =
            doc("", &["<< /S /Document /K [4 0 R] >>", "<< /S /Table /K [5 0 R 5 0 R] >>", "<< /S /TR /K [6 0 R] >>", "<< /S /TD /K [5 0 R] >>"]);
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(3));
        assert_eq!((ty(&d, 5), ty(&d, 6)), (b"Div".to_vec(), b"Div".to_vec()));
    }

    #[test]
    fn children_arrays_listed_twice_at_every_level_are_walked_once() {
        // #10460: an array that lists itself twice, and a chain of 64 arrays each listing the
        // next twice above a row: walked once per listing, either took about 2^depth steps.
        let mut d = doc("", &["<< /S /Document /K [4 0 R] >>", "<< /S /Table /K 5 0 R >>", "[5 0 R 5 0 R]"]);
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(1));
        assert_eq!(&*d.get(r(5)), &Object::Array(vec![Object::Ref(r(5)), Object::Ref(r(5))]), "the array is kept as written");

        let levels = 64u32;
        let mut objects = vec!["<< /S /Document /K [4 0 R] >>".to_string(), "<< /S /Table /K 5 0 R >>".to_string()];
        objects.extend((5..5 + levels).map(|n| format!("[{0} 0 R {0} 0 R]", n + 1)));
        let row = 5 + levels;
        objects.push(format!("<< /S /TR /K [{} 0 R] >>", row + 1));
        objects.push("<< /S /TD /K 0 >>".to_string());
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(3));
        for (n, want) in [(4, "Div"), (row, "Div"), (row + 1, "P")] {
            assert_eq!(ty(&d, n), want.as_bytes(), "object {n}");
        }

        // Combined shape: 64-array doubled chain ending in a self-reference. Without a visit
        // budget, `cycled` propagates up every ancestor and prevents caching, causing 2^64 walks.
        let mut objects = vec!["<< /S /Document /K [4 0 R] >>".to_string(), "<< /S /Table /K 5 0 R >>".to_string()];
        objects.extend((5..5 + levels).map(|n| format!("[{0} 0 R {0} 0 R]", n + 1)));
        objects.push(format!("[{0} 0 R]", 5 + levels));
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));

        // A cyclic array with many integers listed repeatedly: charging each uncached walk by its
        // element count stops repeated walks under MAX_ELEMENTS.
        let parent = (0..200).map(|_| "6 0 R").collect::<Vec<_>>().join(" ");
        let cyclic_ints = format!("[6 0 R {}]", (0..512).map(|_| "0").collect::<Vec<_>>().join(" "));
        let mut d = doc("", &["<< /S /Document /K [4 0 R] >>", "<< /S /Table /K 5 0 R >>", &format!("[{parent}]"), &cyclic_ints]);
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));
    }

    /// The types of the direct elements in `o`, also in indirect arrays, each of those read once.
    fn direct_types(doc: &Document, o: &Object, seen: &mut HashSet<ObjRef>, out: &mut Vec<Vec<u8>>) {
        match o {
            Object::Array(items) => items.iter().for_each(|i| direct_types(doc, i, seen, out)),
            Object::Ref(r) => {
                if let array @ Object::Array(_) = &*doc.get(*r)
                    && seen.insert(*r)
                {
                    direct_types(doc, array, seen, out);
                }
            }
            Object::Dict(d) => {
                out.extend(d.name(b"S").map(<[u8]>::to_vec));
                if let Some(k) = d.get(b"K") {
                    direct_types(doc, k, seen, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn direct_parts_in_a_shared_array_are_converted_at_every_listing() {
        let row = "<< /S /TR /K [ << /S /TD /K 0 >> ] >>";
        for (shape, arrays) in [
            ("listed twice", [format!("[{row}]"), "[]".to_string()]),
            ("listed twice through another array", ["[6 0 R 6 0 R]".to_string(), format!("[{row}]")]),
            ("listing itself", [format!("[{row} 5 0 R]"), "[]".to_string()]),
            ("listing each other", ["[6 0 R]".to_string(), format!("[{row} 5 0 R]")]),
        ] {
            let mut d = doc("", &["<< /S /Document /K [4 0 R] >>", "<< /S /Table /K [5 0 R 5 0 R] >>", &arrays[0], &arrays[1]]);
            layout_table_to_blocks(&mut d, r(4)).unwrap();
            let mut types = Vec::new();
            direct_types(&d, dict(&d, 4).get(b"K").unwrap(), &mut HashSet::new(), &mut types);
            assert!(types.iter().any(|t| t == b"Div") && types.iter().any(|t| t == b"P"), "{shape}: the row and cell are kept as blocks");
            assert!(!types.iter().any(|t| t == b"TR" || t == b"TD"), "{shape}: no listing keeps a table part");
        }
    }

    #[test]
    fn a_shared_array_of_rows_stays_as_written_for_another_table() {
        // Table 4 lists the rows in array 5 twice; data table 6 lists them too.
        let rows = "[<< /S /TR /K [<< /S /TD /K 0 >>] >>]";
        let cell = |table: &str| format!("<< /S /TR /K [<< /S /TD /K {table} >>] >>");
        for (shape, objects) in [
            ("beside the layout table", ["[4 0 R 6 0 R]", "[5 0 R 5 0 R]", rows, ""]),
            ("in a cell of the layout table", ["[4 0 R]", "[5 0 R 5 0 R 7 0 R]", rows, &cell("6 0 R")]),
            ("through a second shared array", ["[4 0 R 6 0 R]", "[7 0 R 7 0 R]", rows, "[5 0 R 5 0 R]"]),
            ("in a cell of the shared row", ["[4 0 R]", "[5 0 R 5 0 R]", &format!("[{}]", cell("<< /S /Table /K 7 0 R >>")), rows]),
        ] {
            let [top, kids, shared, other] = objects;
            let mut d = doc(
                "",
                &[
                    &format!("<< /S /Document /K {top} >>"),
                    &format!("<< /S /Table /K {kids} >>"),
                    shared,
                    "<< /S /Table /K 5 0 R >>",
                    if other.is_empty() { "[]" } else { other },
                ],
            );
            let before: Vec<Object> = [5, 6].map(|n| (*d.get(r(n))).clone()).to_vec();
            layout_table_to_blocks(&mut d, r(4)).unwrap();
            let after: Vec<Object> = [5, 6].map(|n| (*d.get(r(n))).clone()).to_vec();
            assert_eq!(after, before, "{shape}: the other table and the rows it lists are not changed");
            let mut types = Vec::new();
            direct_types(&d, dict(&d, 4).get(b"K").unwrap(), &mut HashSet::new(), &mut types);
            assert!(types.iter().any(|t| t == b"Div"), "{shape}: the layout table's own rows are converted");
            let nested = types.iter().any(|t| t == b"Table");
            assert_eq!(types.iter().any(|t| t == b"TR"), nested, "{shape}: only a table in a cell keeps its rows");
        }
    }

    #[test]
    fn converting_the_same_table_twice_writes_the_same_file() {
        // Six shared arrays of rows, each of which gets a copy.
        let kids: String = (5..11).map(|n| format!("{n} 0 R {n} 0 R ")).collect();
        let mut objects = vec!["<< /S /Document /K [4 0 R] >>".to_string(), format!("<< /S /Table /K [{kids}] >>")];
        objects.extend((5..11).map(|n| format!("[<< /S /TR /K [<< /S /TD /K {n} >>] >>]")));
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        let convert = || {
            let mut d = doc("", &objects);
            layout_table_to_blocks(&mut d, r(4)).unwrap();
            d.object_numbers().into_iter().map(|n| (n, (*d.get(r(n))).clone())).collect::<Vec<_>>()
        };
        let first = convert();
        assert!(first.len() > objects.len() + 2, "the shared arrays get copies");
        for _ in 0..8 {
            assert_eq!(convert(), first);
        }
    }

    #[test]
    fn shared_array_revisited_shallower_still_finds_a_tag_and_keeps_depth_limit() {
        // Cell /K [A1 R A128 R]: A1..A128 reaches A128 at depth 255 in has_tags (its Span child is
        // at 257 > MAX_DEPTH), while the second listing reaches A128 at depth 1 (Span at 3).
        let span = 7u32;
        let first = 8u32;
        let last = first + 127;
        let mut objects = vec![
            "<< /S /Document /K [4 0 R] >>".to_string(),
            "<< /S /Table /K [5 0 R] >>".to_string(),
            "<< /S /TR /K [6 0 R] >>".to_string(),
            format!("<< /S /TD /K [{first} 0 R {last} 0 R] >>"),
            "<< /S /Span /K 0 >>".to_string(),
        ];
        for n in first..last {
            objects.push(format!("[{} 0 R]", n + 1));
        }
        objects.push(format!("[{span} 0 R]"));
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Ok(3));
        assert_eq!(ty(&d, 6), b"Div", "the cell holds a Span reachable within MAX_DEPTH");

        // Table /K [A R B1 R]: A is already in `arrays` when B255 reaches it at depth 256, so the
        // skipped listing still enforces MAX_DEPTH.
        let empty = 5u32;
        let b_first = 6u32;
        let b_last = b_first + 254;
        let mut objects =
            vec!["<< /S /Document /K [4 0 R] >>".to_string(), format!("<< /S /Table /K [{empty} 0 R {b_first} 0 R] >>"), "[]".to_string()];
        for n in b_first..b_last {
            objects.push(format!("[{} 0 R]", n + 1));
        }
        objects.push(format!("[{empty} 0 R]"));
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));

        // Table /K [A R B1 R] where A = [C R], C = [], and B1..B254 ends at A: A itself is at
        // depth 255 (within MAX_DEPTH), but its descendant C would be at depth 257 > MAX_DEPTH.
        let a = 5u32;
        let c = 6u32;
        let b_first = 7u32;
        let b_last = b_first + 253;
        let mut objects = vec![
            "<< /S /Document /K [4 0 R] >>".to_string(),
            format!("<< /S /Table /K [{a} 0 R {b_first} 0 R] >>"),
            format!("[{c} 0 R]"),
            "[]".to_string(),
        ];
        for n in b_first..b_last {
            objects.push(format!("[{} 0 R]", n + 1));
        }
        objects.push(format!("[{a} 0 R]"));
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));

        // K=[Y, F], Y=[X, Q], X=[Y], Q holds 100 nested arrays, F reaches X at depth 200.
        // Walking Y cuts the cycle at Y, so X must not be cached with a short height of 1; when F
        // reaches X, the true path through X -> Y -> Q exceeds MAX_DEPTH.
        let y = 5u32;
        let x = 6u32;
        let q_first = 7u32;
        let q_last = q_first + 99;
        let f_first = q_last + 1;
        let f_last = f_first + 199;
        let mut objects = vec![
            "<< /S /Document /K [4 0 R] >>".to_string(),
            format!("<< /S /Table /K [{y} 0 R {f_first} 0 R] >>"),
            format!("[{x} 0 R {q_first} 0 R]"),
            format!("[{y} 0 R]"),
        ];
        for n in q_first..q_last {
            objects.push(format!("[{} 0 R]", n + 1));
        }
        objects.push("[]".to_string());
        for n in f_first..f_last {
            objects.push(format!("[{} 0 R]", n + 1));
        }
        objects.push(format!("[{x} 0 R]"));
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));

        // Same cycle shape, but X wraps the back-edge in a direct structure element: the cycle
        // flag must propagate through `convert` so X is not cached with a short height.
        let mut direct_objects = objects.clone();
        direct_objects[3] = format!("[<< /S /TR /K {y} 0 R >>]");
        let mut d = doc("", &direct_objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));
        assert_eq!(ty(&d, 4), b"Table", "refused table must stay unchanged");

        // Table /K [A R D1 R], A = [B R C R], B = [A R], C = [], D1..D253 ending at B:
        // B hits active A during the first walk so B is not cached with a depth omitting C, and
        // reaching B at depth 255 through D1..D253 still hits MAX_DEPTH.
        let a = 5u32;
        let b = 6u32;
        let c = 7u32;
        let d_first = 8u32;
        let d_last = d_first + 252;
        let mut objects = vec![
            "<< /S /Document /K [4 0 R] >>".to_string(),
            format!("<< /S /Table /K [{a} 0 R {d_first} 0 R] >>"),
            format!("[{b} 0 R {c} 0 R]"),
            format!("[{a} 0 R]"),
            "[]".to_string(),
        ];
        for n in d_first..d_last {
            objects.push(format!("[{} 0 R]", n + 1));
        }
        objects.push(format!("[{b} 0 R]"));
        let mut d = doc("", &objects.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(layout_table_to_blocks(&mut d, r(4)), Err(LayoutTableError::TooLarge));
        assert_eq!(ty(&d, 4), b"Table", "refused table must stay unchanged");
    }
}
