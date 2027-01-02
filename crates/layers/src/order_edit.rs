// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Arranging the Layers panel: add, rename and remove a folder, move a layer or folder
//! (ISO 32000-2 §8.11.4.3). Each change is built on a copy of the document, written, read back as
//! the panel would read it, and kept only when the rows are exactly those asked for. Moving never
//! touches a layer's state (`/ON`, `/OFF`, `/Locked`): a lock stops toggling visibility, not
//! arranging. Entries the panel shows no row for stay where they are.

use std::collections::HashSet;

use pdfcraft_cos::{Document, ObjRef, Object, PdfString};

use crate::order::{Dest, MAX_LABEL_CHARS, OrderError, OrderItem, OrderRow, Placed, Raw, load, load_shape, order_rows_counted, prune, scan};
use crate::owners::RefCounts;
use crate::slot::{DictSlot, Shared, Slot};

/// Where a change landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderOutcome {
    /// The row the added, moved or first lifted entry now is.
    pub row: usize,
    /// A folder now directly follows a layer in the same array. Table 99 says an array after a
    /// layer holds that layer's sublayers, so a reader may show the folder under the layer; this
    /// panel shows it as a folder beside it.
    pub after_layer: bool,
}

fn check_label(label: &str) -> Result<(), OrderError> {
    if label.is_empty() {
        return Err(OrderError::EmptyLabel);
    }
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(OrderError::LabelTooLong);
    }
    Ok(())
}

/// The raw spot a destination names: the container's path, the index in it, and the depth the
/// entry there has.
fn spot(rows: &[Placed], root: &mut Raw, dest: Dest) -> Result<(Vec<usize>, usize, usize), OrderError> {
    match dest {
        Dest::End => Ok((Vec::new(), root.items_at(&[]).map_or(0, |v| v.len()), 0)),
        Dest::Before(r) => {
            let p = rows.get(r).ok_or(OrderError::NoSuchRow(r))?;
            let (&i, c) = p.at.split_last().ok_or(OrderError::NoSuchRow(r))?;
            Ok((c.to_vec(), i, p.row.depth))
        }
        Dest::EndOf(f) => {
            let p = rows.get(f).ok_or(OrderError::NoSuchRow(f))?;
            if !matches!(p.row.item, OrderItem::Folder(_)) {
                return Err(OrderError::NotAFolder(f));
            }
            let len = root.items_at(&p.at).map_or(0, |v| v.len());
            Ok((p.at.clone(), len, p.row.depth.saturating_add(1)))
        }
    }
}

fn is_layer(raw: Option<&Raw>, layers: &HashSet<ObjRef>) -> bool {
    matches!(raw, Some(Raw::Item(Object::Ref(r))) if layers.contains(r))
}

/// Whether a folder sits right after a layer at `index` of `container`.
fn follows_layer(root: &mut Raw, layers: &HashSet<ObjRef>, container: &[usize], index: usize) -> bool {
    let Some(items) = root.items_at(container) else { return false };
    let folder = matches!(items.get(index), Some(Raw::Array { label: Some(_), .. }));
    folder && index.checked_sub(1).is_some_and(|i| is_layer(items.get(i), layers))
}

/// Whether the unlabelled array at `index` would be read as the sublayers of the layer before it.
fn adopts(items: &[Raw], layers: &HashSet<ObjRef>, index: usize) -> bool {
    let array = matches!(items.get(index), Some(Raw::Array { label: None, .. }));
    array && index.checked_sub(1).is_some_and(|i| is_layer(items.get(i), layers))
}

/// Whether the unlabelled array at `index` of the array at `container` would be read as the
/// sublayers of the layer before it.
fn adopts_at(root: &mut Raw, layers: &HashSet<ObjRef>, container: &[usize], index: usize) -> bool {
    root.items_at(container).is_some_and(|items| adopts(items, layers, index))
}

fn store(doc: &mut Document, raw: &Raw) -> Result<Object, OrderError> {
    match raw {
        Raw::Item(o) => Ok(o.clone()),
        Raw::Array { link, detach, items, .. } => {
            let array = Object::Array(items.iter().map(|i| store(doc, i)).collect::<Result<_, _>>()?);
            let Some((head, at)) = link else { return Ok(array) };
            if *doc.get(*at) == array {
                return Ok(Object::Ref(*head));
            }
            if *detach {
                return Ok(Object::Ref(doc.add(array)));
            }
            doc.set_existing(*at, array).map_err(|e| OrderError::Damaged(e.to_string()))?;
            Ok(Object::Ref(*head))
        }
    }
}

/// Write `root` as the default configuration's `/Order`.
fn write_order(doc: &mut Document, root: &Raw, counts: &RefCounts) -> Result<(), OrderError> {
    let damaged = |e: crate::LayerError| OrderError::Damaged(e.to_string());
    let value = store(doc, root)?;
    let catalog_ref = doc.root().ok_or(OrderError::NoLayers)?;
    let mut catalog = DictSlot::indirect(doc, catalog_ref);
    let shared = Shared::of_catalog(doc, &catalog.dict, counts);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"), &shared);
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"), &shared);
    let mut order = Slot::open(doc, config.dict.get(b"Order"), &shared);
    order.value = value;
    let order = order.close(doc).map_err(damaged)?;
    config.dict.set("Order", order);
    let config = config.close(doc).map_err(damaged)?;
    ocp.dict.set("D", config);
    let ocp = ocp.close(doc).map_err(damaged)?;
    catalog.dict.set("OCProperties", ocp);
    catalog.close(doc).map_err(damaged)?;
    Ok(())
}

/// Write `root` on a copy and keep it only if the panel then reads `expected`.
fn commit(doc: &mut Document, root: &Raw, expected: &[OrderRow], counts: &RefCounts) -> Result<(), OrderError> {
    // The counts are of `doc` before the change: they only decide whether an array is copied or
    // written in place, and an object the change adds is not held by anything else.
    let mut staged = doc.clone();
    write_order(&mut staged, root, counts)?;
    if order_rows_counted(&staged, counts)? != expected {
        return Err(OrderError::Inexpressible);
    }
    *doc = staged;
    Ok(())
}

fn items(rows: &[Placed]) -> Vec<OrderRow> {
    rows.iter().map(|p| p.row.clone()).collect()
}

/// `rows` as they are read once the `count` rows from `from` are gone.
fn without(rows: &[Placed], from: usize, count: usize) -> Vec<OrderRow> {
    rows.iter().enumerate().filter(|(i, _)| *i < from || *i >= from.saturating_add(count)).map(|(_, p)| p.row.clone()).collect()
}

/// Where `dest` falls in the rows left after the `count` rows from `gone` are taken out.
fn position(rows: &[Placed], dest: Dest, gone: usize, count: usize) -> usize {
    let after = |i: usize| if i >= gone.saturating_add(count) { i.saturating_sub(count) } else { i };
    match dest {
        Dest::End => rows.len().saturating_sub(count),
        Dest::Before(r) => after(r),
        Dest::EndOf(f) => {
            let span = rows.get(f).map_or(0, |p| p.rows);
            let inside = f < gone && gone < f.saturating_add(span);
            after(f).saturating_add(if inside { span.saturating_sub(count) } else { span })
        }
    }
}

fn insert_rows(mut rest: Vec<OrderRow>, at: usize, block: Vec<OrderRow>) -> Vec<OrderRow> {
    let at = at.min(rest.len());
    rest.splice(at..at, block);
    rest
}

/// Add a folder named `label`, empty, at `dest`. A file with no `/Order` first gets one listing
/// every layer, as adding a layer does.
pub fn add_folder(doc: &mut Document, label: &str, dest: Dest) -> Result<OrderOutcome, OrderError> {
    check_label(label)?;
    let counts = RefCounts::of(doc);
    let mut loaded = load(doc, true, &counts)?;
    let rows = scan(&loaded.root, &loaded.layers)?;
    let (container, index, depth) = spot(&rows, &mut loaded.root, dest)?;
    let at = position(&rows, dest, usize::MAX, 0);
    let expected = insert_rows(items(&rows), at, vec![OrderRow { depth, item: OrderItem::Folder(label.to_string()) }]);
    loaded.root.items_at(&container).ok_or(OrderError::Inexpressible)?.insert(index, Raw::folder(label, Vec::new()));
    let after_layer = follows_layer(&mut loaded.root, &loaded.layers, &container, index);
    commit(doc, &loaded.root, &expected, &counts)?;
    Ok(OrderOutcome { row: at, after_layer })
}

/// Rename the folder at `row`.
pub fn rename_folder(doc: &mut Document, row: usize, label: &str) -> Result<OrderOutcome, OrderError> {
    check_label(label)?;
    let counts = RefCounts::of(doc);
    let mut loaded = load(doc, false, &counts)?;
    let rows = scan(&loaded.root, &loaded.layers)?;
    let placed = rows.get(row).ok_or(OrderError::NoSuchRow(row))?;
    if !matches!(placed.row.item, OrderItem::Folder(_)) {
        return Err(OrderError::NotAFolder(row));
    }
    let Some(Raw::Array { items: list, label: slot, .. }) = placed.at.split_last().and_then(|(&i, c)| loaded.root.items_at(c)?.get_mut(i)) else {
        return Err(OrderError::Inexpressible);
    };
    let text = Raw::Item(Object::String(PdfString::text(label)));
    match list.first_mut() {
        Some(first) => *first = text,
        None => list.push(text),
    }
    *slot = Some(label.to_string());
    let mut expected = items(&rows);
    expected[row].item = OrderItem::Folder(label.to_string());
    commit(doc, &loaded.root, &expected, &counts)?;
    Ok(OrderOutcome { row, after_layer: false })
}

/// Remove the folder at `row`: its entries stay, one level up, where the folder was.
pub fn remove_folder(doc: &mut Document, row: usize) -> Result<OrderOutcome, OrderError> {
    let counts = RefCounts::of(doc);
    let mut loaded = load(doc, false, &counts)?;
    let rows = scan(&loaded.root, &loaded.layers)?;
    let placed = rows.get(row).ok_or(OrderError::NoSuchRow(row))?;
    if !matches!(placed.row.item, OrderItem::Folder(_)) {
        return Err(OrderError::NotAFolder(row));
    }
    let (&start, container) = placed.at.split_last().ok_or(OrderError::NoSuchRow(row))?;
    let list = loaded.root.items_at(container).filter(|v| start < v.len()).ok_or(OrderError::Inexpressible)?;
    let Raw::Array { items: inner, .. } = list.remove(start) else { return Err(OrderError::Inexpressible) };
    let kept = inner.len().saturating_sub(1);
    list.splice(start..start, inner.into_iter().skip(1));
    // An array the folder kept apart would become a layer's sublayers.
    if adopts(list, &loaded.layers, start) || adopts(list, &loaded.layers, start.saturating_add(kept)) {
        return Err(OrderError::Inexpressible);
    }
    // A sublayer array left empty goes, and the entries around it meet.
    if let Some((parent, at)) = prune(&mut loaded.root, container)
        && adopts_at(&mut loaded.root, &loaded.layers, &parent, at)
    {
        return Err(OrderError::Inexpressible);
    }
    let mut expected = items(&rows);
    expected.remove(row);
    for later in expected.iter_mut().skip(row).take(placed.rows.saturating_sub(1)) {
        later.depth = later.depth.saturating_sub(1);
    }
    let after_layer = follows_layer(&mut loaded.root, &loaded.layers, container, start);
    commit(doc, &loaded.root, &expected, &counts)?;
    Ok(OrderOutcome { row, after_layer })
}

/// Check `dest` against the entry at `row` (with what it holds), and say whether it names
/// the place the entry already holds: the same array, at an index from its first element to just
/// after its last. Rows can't tell: `C` moved into a folder that already shows it one level down
/// reads the same, yet joins the folder.
fn check_move(rows: &[Placed], root: &mut Raw, row: usize, dest: Dest) -> Result<bool, OrderError> {
    let block = rows.get(row).ok_or(OrderError::NoSuchRow(row))?;
    if let Dest::EndOf(r) = dest
        && rows.get(r).is_some_and(|p| !matches!(p.row.item, OrderItem::Folder(_)))
    {
        return Err(OrderError::NotAFolder(r));
    }
    let (container, index, _) = spot(rows, root, dest)?;
    let (&start, own) = block.at.split_last().ok_or(OrderError::NoSuchRow(row))?;
    if container == own && (start..=block.end.saturating_add(1)).contains(&index) {
        return Ok(true);
    }
    match dest {
        Dest::Before(r) | Dest::EndOf(r) if (row..row.saturating_add(block.rows)).contains(&r) => Err(OrderError::IntoItself),
        _ => Ok(false),
    }
}

/// Move the layer (with its sublayers) or folder (with what is in it) at `row` to `dest`.
pub fn move_entry(doc: &mut Document, row: usize, dest: Dest) -> Result<OrderOutcome, OrderError> {
    let counts = RefCounts::of(doc);
    let mut loaded = load(doc, false, &counts)?;
    let rows = scan(&loaded.root, &loaded.layers)?;
    if check_move(&rows, &mut loaded.root, row, dest)? {
        let after_layer = match rows.get(row).and_then(|b| b.at.split_last()) {
            Some((&start, container)) => follows_layer(&mut loaded.root, &loaded.layers, container, start),
            None => false,
        };
        return Ok(OrderOutcome { row, after_layer });
    }
    let block = rows.get(row).ok_or(OrderError::NoSuchRow(row))?.clone();
    let count = block.rows;
    let (_, _, depth) = spot(&rows, &mut loaded.root, dest)?;
    let (&start, container) = block.at.split_last().ok_or(OrderError::NoSuchRow(row))?;
    let list = loaded.root.items_at(container).filter(|v| block.end < v.len()).ok_or(OrderError::Inexpressible)?;
    let taken: Vec<Raw> = list.drain(start..=block.end).collect();
    // The array that followed the entry, or the one after an emptied array that goes, would
    // become the sublayers of the layer before it.
    let gap = prune(&mut loaded.root, container).unwrap_or((container.to_vec(), start));
    if adopts_at(&mut loaded.root, &loaded.layers, &gap.0, gap.1) {
        return Err(OrderError::Inexpressible);
    }
    let mid = scan(&loaded.root, &loaded.layers)?;
    let shifted = |dest: Dest| match dest {
        Dest::Before(r) if r >= row.saturating_add(count) => Dest::Before(r.saturating_sub(count)),
        Dest::EndOf(f) if f >= row.saturating_add(count) => Dest::EndOf(f.saturating_sub(count)),
        other => other,
    };
    let (container2, index, _) = spot(&mid, &mut loaded.root, shifted(dest))?;
    let list = loaded.root.items_at(&container2).filter(|v| index <= v.len()).ok_or(OrderError::Inexpressible)?;
    let arrived = taken.len();
    list.splice(index..index, taken);
    if adopts(list, &loaded.layers, index.saturating_add(arrived)) {
        return Err(OrderError::Inexpressible);
    }
    let after_layer = follows_layer(&mut loaded.root, &loaded.layers, &container2, index);
    let at = position(&rows, dest, row, count);
    let moved = rows[row..row.saturating_add(count)]
        .iter()
        .map(|p| OrderRow { depth: p.row.depth.saturating_sub(block.row.depth).saturating_add(depth), item: p.row.item.clone() })
        .collect();
    let expected = insert_rows(without(&rows, row, count), at, moved);
    commit(doc, &loaded.root, &expected, &counts)?;
    Ok(OrderOutcome { row: at, after_layer })
}

/// Whether `a` and `b` arrange their layers the same way: the same layers, labels and arrays in
/// the same order. Reads the shape only, so it can't tell who else holds an array.
pub fn same_arrangement(a: &Document, b: &Document) -> bool {
    match (load_shape(a), load_shape(b)) {
        (Ok(x), Ok(y)) => same_raw(&x.root, &y.root),
        _ => false,
    }
}

fn same_raw(a: &Raw, b: &Raw) -> bool {
    match (a, b) {
        (Raw::Item(x), Raw::Item(y)) => x == y,
        (Raw::Array { items: i, label: l, .. }, Raw::Array { items: j, label: m, .. }) => {
            l == m && i.len() == j.len() && i.iter().zip(j).all(|(x, y)| same_raw(x, y))
        }
        _ => false,
    }
}

/// Whether moving the entry at `row` to `dest` would put it where it already is, so the edit is
/// not worth keeping in the undo history. Reads the arrangement only: no scan of the document.
/// Because who else holds an array is not counted, this can answer "no-op" where [`move_entry`]
/// would refuse the same move for a shared array.
pub fn move_is_noop(doc: &Document, row: usize, dest: Dest) -> bool {
    let Ok(mut loaded) = load_shape(doc) else { return false };
    let Ok(rows) = scan(&loaded.root, &loaded.layers) else { return false };
    check_move(&rows, &mut loaded.root, row, dest).unwrap_or(false)
}
