//! Page-local layout roles from the PDF structure parent tree (ISO 32000-2 §14.7).
//! The interpreter exposes the MCID but currently has no stream-entry callback, so
//! structure lookup is limited to pages where the drawing context is unambiguous.

use std::collections::{HashMap, HashSet};

use craft_pdf::syntax::object::{Array, Dict, MaybeRef, Name, Object, ObjectIdentifier, Stream};
use craft_pdf::syntax::page::Page;

use super::graph::Zone;
use super::{Pdf, RegionKind};

const MAX_TREE_NODES: usize = 4096;
const MAX_PARENT_DEPTH: usize = 32;
const MAX_MCID: usize = 65_536;
const TAG_ZONE_BASE: usize = crate::vision::MAX_REGIONS;
pub(super) const RULE_ZONE_BASE: usize = TAG_ZONE_BASE + MAX_MCID;
/// Zones of recognized tables follow those of ruled grids (one per horizontal rule at most).
pub(super) const MODEL_TABLE_ZONE_BASE: usize = RULE_ZONE_BASE + super::ruled::MAX_RULES + 1;
const MAX_TABLE_ROWS: usize = 512;
const MAX_TABLE_COLUMNS: usize = 64;
const MAX_TABLE_ENTRIES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CellAddress {
    pub row: usize,
    pub column: usize,
    pub row_span: usize,
    pub column_span: usize,
    pub header: bool,
    pub grid_size: Option<[usize; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tag {
    pub zone: Zone,
    pub cell: Option<CellAddress>,
}

type Table = HashMap<ObjectIdentifier, CellAddress>;

struct Tables<'a> {
    pdf: &'a Pdf,
    classes: Dict<'a>,
    layouts: HashMap<ObjectIdentifier, Option<Table>>,
    budget: usize,
}

/// Page-local table declarations that matter even when a cell contributes no glyphs.
pub(super) type DeclaredCells = HashMap<usize, Vec<CellAddress>>;

pub(super) fn page_zones(pdf: &Pdf, page: &Page<'_>, declared: &mut DeclaredCells) -> HashMap<i32, Tag> {
    let Some(parent_id) = page.raw().get::<i32>(b"StructParents").filter(|&id| id >= 0) else { return HashMap::new() };
    let Some(catalog) = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()) else { return HashMap::new() };
    let Some(root) = catalog.get::<Dict<'_>>(b"StructTreeRoot") else { return HashMap::new() };
    let Some(tree) = root.get::<Dict<'_>>(b"ParentTree") else { return HashMap::new() };
    let Some(resources) = page_resources(page) else { return HashMap::new() };
    // Marked content in Forms and tiling patterns has a namespace of its own, and the interpreter does not say which
    // stream a sequence was drawn from: a page drawing such marks keeps its tags out of layout.
    if foreign_marks(&resources, 0, &mut (MAX_SCOPE_STREAMS, MAX_SCOPE_BYTES), &mut HashSet::new()) {
        return HashMap::new();
    }
    let Some(parents) = parent_entry(pdf, tree, parent_id) else { return HashMap::new() };
    let page_id = page.raw().obj_id();
    let roles = root.get::<Dict<'_>>(b"RoleMap").unwrap_or_default();
    let mut groups = HashMap::new();
    let mut out = HashMap::new();
    let mut resolved = HashMap::new();
    let mut tables =
        Tables { pdf, classes: root.get::<Dict<'_>>(b"ClassMap").unwrap_or_default(), layouts: HashMap::new(), budget: MAX_TABLE_ENTRIES };
    for (mcid, parent) in parents.raw_iter().enumerate() {
        if mcid == MAX_MCID {
            return HashMap::new();
        }
        let Some(reference) = parent.as_obj_ref() else { continue };
        let result = resolved.entry(ObjectIdentifier::from(reference)).or_insert_with(|| {
            let first = pdf.xref().get::<Dict<'_>>(reference.into())?;
            structural_role(first, page_id, &roles, &mut tables)
        });
        if let Some((id, kind, cell)) = *result {
            let next = TAG_ZONE_BASE + groups.len();
            let zone = *groups.entry(id).or_insert(Zone { id: next, kind, body: false });
            out.insert(mcid as i32, Tag { zone, cell });
        }
    }
    for (id, table) in tables.layouts {
        let (Some(zone), Some(table)) = (groups.get(&id), table) else { continue };
        for cell in table.into_values() {
            if cell.grid_size.is_some() && (cell.header || cell.row_span > 1 || cell.column_span > 1) {
                declared.entry(zone.id).or_default().push(cell);
            }
        }
    }
    out
}

/// Form XObjects and tiling patterns a page's tag check opens at most, and their decoded bytes.
const MAX_SCOPE_STREAMS: usize = 256;
const MAX_SCOPE_BYTES: usize = 4 << 20;
/// Forms drawn within forms, followed this deep at most.
const MAX_SCOPE_DEPTH: usize = 8;

/// Whether the Form XObjects or tiling patterns of `resources`, or those they draw in turn, mark content with an MCID:
/// in their content or in a property list of their resources. A stream that cannot be read within the bounds counts
/// as marked. Images and shadings draw no marked content.
fn foreign_marks(resources: &Dict<'_>, depth: usize, budget: &mut (usize, usize), seen: &mut HashSet<ObjectIdentifier>) -> bool {
    if depth > MAX_SCOPE_DEPTH {
        return true;
    }
    for kind in [b"XObject".as_slice(), b"Pattern"] {
        let Some(objects) = resources.get::<Dict<'_>>(kind) else { continue };
        for key in objects.keys() {
            let Some(stream) = objects.get::<Stream<'_>>(key.as_ref()) else { continue };
            let dict = stream.dict();
            if dict.get::<Name<'_>>(b"Subtype").is_some_and(|name| name.as_ref() == b"Image") || dict.obj_id().is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            let Some(streams) = budget.0.checked_sub(1) else { return true };
            // The decoder skips unknown filters. Bytes left encoded cannot
            // establish that a Form has no MCID of its own.
            if let Some(key) = [b"F".as_slice(), b"Filter"].into_iter().find(|k| dict.contains_key(k)) {
                let known = stream.filters().len();
                let declared = dict.get::<Array<'_>>(key).map_or(1, |a| a.raw_iter().take(known + 1).count());
                if known != declared {
                    return true;
                }
            }
            let Ok(content) = stream.decoded_within(budget.1) else { return true };
            // Unfiltered streams are returned as-is, even above the decoder's limit.
            let Some(bytes) = budget.1.checked_sub(content.len()) else { return true };
            *budget = (streams, bytes);
            let inner = dict.get::<Dict<'_>>(b"Resources");
            let properties = inner.as_ref().and_then(|r| r.get::<Dict<'_>>(b"Properties"));
            if has_marked_content(&content, properties.as_ref()) || inner.is_some_and(|r| foreign_marks(&r, depth + 1, budget, seen)) {
                return true;
            }
        }
    }
    false
}

// Only BDC can start a sequence with an MCID. Skip comments, strings and
// operands with the existing COS lexer. Leave opaque inline images conservative.
fn has_marked_content(content: &[u8], properties: Option<&Dict<'_>>) -> bool {
    use craft_pdf::cos::Object as Operand;
    if !content.windows(3).any(|w| w == b"BDC") {
        return false;
    }
    let mut lexer = craft_pdf::cos::Lexer::new(content, 0);
    let mut operand = None;
    loop {
        lexer.skip_ws();
        if lexer.pos == content.len() {
            return false;
        }
        match lexer.token() {
            b"BI" => return true,
            b"" => {
                let Ok(object) = lexer.object() else { return true };
                operand = Some(object);
            }
            b"BDC" => {
                // The last operand is a property list or its resource name. An
                // unresolved list cannot rule out a collision with the page.
                let marked = match operand.take() {
                    Some(Operand::Dict(dict)) => dict.get(b"MCID").is_some(),
                    Some(Operand::Name(name)) => properties.and_then(|p| p.get::<Dict<'_>>(&name)).is_none_or(|d| d.contains_key(b"MCID")),
                    _ => true,
                };
                if marked {
                    return true;
                }
            }
            _ => operand = None,
        }
    }
}

fn page_resources<'a>(page: &Page<'a>) -> Option<Dict<'a>> {
    let mut node = page.raw().clone();
    for _ in 0..MAX_PARENT_DEPTH {
        if let Some(resources) = node.get::<Dict<'_>>(b"Resources") {
            return Some(resources);
        }
        node = node.get::<Dict<'_>>(b"Parent")?;
    }
    None
}

fn parent_entry<'a>(pdf: &'a Pdf, root: Dict<'a>, expected: i32) -> Option<Array<'a>> {
    let mut stack = vec![root];
    let mut result = None;
    let mut budget = MAX_MCID;
    let mut seen = HashSet::new();
    for _ in 0..MAX_TREE_NODES {
        let Some(node) = stack.pop() else { return result };
        if node.obj_id().is_some_and(|id| !seen.insert(id)) {
            return None;
        }
        if let Some(limits) = node.get::<Array<'_>>(b"Limits") {
            let mut limits = limits.iter::<i32>();
            if let (Some(first), Some(last)) = (limits.next(), limits.next())
                && (expected < first || expected > last)
            {
                continue;
            }
        }
        if let Some(nums) = node.get::<Array<'_>>(b"Nums") {
            let mut nums = nums.raw_iter();
            while let Some(key) = nums.next() {
                budget = budget.checked_sub(1)?;
                let value = nums.next()?;
                let MaybeRef::NotRef(key) = key else { return None };
                if key.into_i32() == Some(expected) {
                    if result.is_some() {
                        return None;
                    }
                    let parents = match value {
                        MaybeRef::Ref(reference) => pdf.xref().get::<Array<'a>>(reference.into())?,
                        MaybeRef::NotRef(array) => array.into_array()?,
                    };
                    result = Some(parents);
                }
            }
        }
        if let Some(kids) = node.get::<Array<'_>>(b"Kids") {
            for kid in kids.raw_iter() {
                if stack.len() == MAX_TREE_NODES {
                    return None;
                }
                stack.push(pdf.xref().get::<Dict<'a>>(kid.as_obj_ref()?.into())?);
            }
        }
    }
    None
}

fn structural_role(
    mut node: Dict<'_>,
    page_id: Option<ObjectIdentifier>,
    roles: &Dict<'_>,
    tables: &mut Tables<'_>,
) -> Option<(ObjectIdentifier, RegionKind, Option<CellAddress>)> {
    let mut seen = HashSet::new();
    let mut best = None;
    let mut cell = None;
    for _ in 0..MAX_PARENT_DEPTH {
        let id = node.obj_id()?;
        if !seen.insert(id) || node.get_ref(b"Pg").is_some_and(|r| Some(r.into()) != page_id) {
            return None;
        }
        if let Some(role) = mapped_role(&node, roles) {
            if matches!(role.as_ref(), b"TD" | b"TH") {
                cell.get_or_insert(id);
            }
            let kind = match role.as_ref() {
                b"Title" => Some(RegionKind::Title),
                b"H" | b"H1" | b"H2" | b"H3" | b"H4" | b"H5" | b"H6" => Some(RegionKind::Heading),
                b"L" => Some(RegionKind::List),
                b"TOC" => Some(RegionKind::Contents),
                b"Table" => Some(RegionKind::Table),
                b"Caption" => Some(RegionKind::Caption),
                b"Note" | b"FENote" => Some(RegionKind::Footnote),
                b"Formula" => Some(RegionKind::Formula),
                _ => None,
            };
            // An enclosing table owns text inside its cells, including headings and lists.
            let table_found = best.is_some_and(|(_, kind, _)| kind == RegionKind::Table);
            // A direct table caption belongs to its own region. A caption within a cell stays in that cell.
            if kind == Some(RegionKind::Table) && cell.is_none() && best.is_some_and(|(_, k, _)| k == RegionKind::Caption) {
                return best;
            }
            if kind == Some(RegionKind::Table) && !table_found || best.is_none() {
                best = kind.map(|kind| {
                    let cell = cell.filter(|_| kind == RegionKind::Table).and_then(|cell| {
                        tables
                            .layouts
                            .entry(id)
                            .or_insert_with(|| read_table(tables.pdf, &node, roles, &tables.classes, page_id, &mut tables.budget))
                            .as_ref()?
                            .get(&cell)
                            .copied()
                    });
                    (id, kind, cell)
                });
            }
        }
        let Some(parent) = node.get_raw::<Dict<'_>>(b"P") else { return best };
        if !matches!(parent, MaybeRef::Ref(_)) {
            return None;
        }
        node = node.get::<Dict<'_>>(b"P")?;
    }
    None
}

fn mapped_role<'a>(node: &Dict<'a>, roles: &Dict<'a>) -> Option<Name<'a>> {
    let mut role = node.get::<Name<'a>>(b"S")?;
    for _ in 0..8 {
        match roles.get::<Name<'a>>(role.as_ref()) {
            Some(alias) => role = alias,
            None => return Some(role),
        }
    }
    None
}

fn children<'a>(pdf: &'a Pdf, parent: &Dict<'a>, limit: usize, budget: &mut usize) -> Option<Vec<Dict<'a>>> {
    if let Some(list) = parent.get::<Array<'a>>(b"K") {
        let mut children = Vec::new();
        for object in list.raw_iter() {
            *budget = budget.checked_sub(1)?;
            if children.len() == limit {
                return None;
            }
            children.push(pdf.xref().get::<Dict<'a>>(object.as_obj_ref()?.into())?);
        }
        return Some(children);
    }
    *budget = budget.checked_sub(1)?;
    let child = parent.get::<Dict<'a>>(b"K")?;
    (limit > 0).then(|| vec![child])
}

// ISO 32000-1 §14.7.5. Resolve each property independently, in array order. Revision
// numbers in either array are not attribute objects. Direct attributes override classes.
fn table_spans(cell: &Dict<'_>, classes: &Dict<'_>, budget: &mut usize) -> Option<(usize, usize)> {
    fn bounded<'a>(dict: &Dict<'a>, key: &[u8]) -> Option<Option<Array<'a>>> {
        let list = dict.get::<Array<'a>>(key);
        list.as_ref().is_none_or(|a| a.raw_iter().nth(32).is_none()).then_some(list)
    }
    let (mut rows, mut columns) = (1, 1);
    let mut apply = |dict: &Dict<'_>, key: &[u8], budget: &mut usize| -> Option<()> {
        let single = dict.get::<Dict<'_>>(key);
        let array = bounded(dict, key)?;
        let entries = array.iter().flat_map(|a| a.iter::<Object<'_>>()).filter_map(Object::into_dict);
        for attrs in single.into_iter().chain(entries).filter(is_table_attributes) {
            *budget = budget.checked_sub(1)?;
            rows = attrs.get::<i32>(b"RowSpan").unwrap_or(rows);
            columns = attrs.get::<i32>(b"ColSpan").unwrap_or(columns);
        }
        Some(())
    };
    let names = bounded(cell, b"C")?;
    let list = names.iter().flat_map(|a| a.iter::<Object<'_>>()).filter_map(Object::into_name);
    for name in cell.get::<Name<'_>>(b"C").into_iter().chain(list) {
        *budget = budget.checked_sub(1)?;
        apply(classes, name.as_ref(), budget)?;
    }
    apply(cell, b"A", budget)?;
    (rows > 0 && columns > 0).then_some((rows as usize, columns as usize))
}

// A marked-content reference can override the cell's page. Only pad a
// complete page-local grid, sharing the table traversal budget with /K.
fn local_content(cell: &Dict<'_>, page: Option<ObjectIdentifier>, budget: &mut usize) -> bool {
    let local = |item: Object<'_>| match item {
        Object::Number(_) => true,
        Object::Dict(d) => !d.contains_key(b"Pg") || d.get_ref(b"Pg").map(ObjectIdentifier::from) == page,
        _ => false,
    };
    match cell.get::<Object<'_>>(b"K") {
        Some(Object::Array(items)) => items.iter::<Object<'_>>().all(|item| {
            let Some(left) = budget.checked_sub(1) else { return false };
            *budget = left;
            local(item)
        }),
        Some(item) => local(item),
        None => !cell.contains_key(b"K"),
    }
}

fn read_table(
    pdf: &Pdf,
    table: &Dict<'_>,
    roles: &Dict<'_>,
    classes: &Dict<'_>,
    page_id: Option<ObjectIdentifier>,
    budget: &mut usize,
) -> Option<Table> {
    let mut rows = Vec::new();
    let children_of_table = children(pdf, table, MAX_TABLE_ROWS + 1, budget)?;
    let mut caption = false;
    for (i, child) in children_of_table.iter().enumerate() {
        match mapped_role(child, roles)?.as_ref() {
            b"Caption" if !caption && (i == 0 || i + 1 == children_of_table.len()) => caption = true,
            b"TR" => rows.push(child.clone()),
            b"THead" | b"TBody" | b"TFoot" => {
                let section = children(pdf, child, MAX_TABLE_ROWS.checked_sub(rows.len())?, budget)?;
                rows.extend(section);
            }
            _ => return None,
        }
        if rows.len() > MAX_TABLE_ROWS {
            return None;
        }
    }
    let mut cells = HashMap::new();
    let mut page_local = page_id.is_some();
    // For each column, the first row not still occupied by an earlier spanning cell.
    let mut until = [0; MAX_TABLE_COLUMNS];
    for (row, node) in rows.iter().enumerate() {
        if mapped_role(node, roles)?.as_ref() != b"TR" {
            return None;
        }
        let mut column = 0;
        let children = children(pdf, node, MAX_TABLE_COLUMNS, budget)?;
        for cell in children {
            // An empty cell has no marked content and need not name a page.
            // A cell with content on an unknown or different page still prevents padding.
            if cell.contains_key(b"Pg") || cell.contains_key(b"K") {
                page_local = page_local && cell.get_ref(b"Pg").map(ObjectIdentifier::from) == page_id && local_content(&cell, page_id, budget);
            }
            let header = match mapped_role(&cell, roles)?.as_ref() {
                b"TH" => true,
                b"TD" => false,
                _ => return None,
            };
            while until.get(column).is_some_and(|&end| end > row) {
                column += 1;
            }
            let (row_span, column_span) = table_spans(&cell, classes, budget)?;
            let row_end = row.checked_add(row_span)?;
            let column_end = column.checked_add(column_span)?;
            let occupancy = until.get_mut(column..column_end)?;
            if row_end > rows.len() || occupancy.iter().any(|&end| end > row) {
                return None;
            }
            occupancy.fill(row_end);
            let tagged = CellAddress { row, column, row_span, column_span, header, grid_size: None };
            if cells.insert(cell.obj_id()?, tagged).is_some() {
                return None;
            }
            column = column_end;
        }
    }
    if page_local {
        let columns = until.iter().rposition(|&end| end != 0)? + 1;
        for cell in cells.values_mut() {
            cell.grid_size = Some([rows.len(), columns]);
        }
    }
    Some(cells)
}

fn is_table_attributes(attributes: &Dict<'_>) -> bool {
    attributes.get::<Name<'_>>(b"O").is_some_and(|owner| owner.as_ref() == b"Table")
}
