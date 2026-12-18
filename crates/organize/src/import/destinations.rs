//! Carry catalog destinations (ISO 32000-2 §12.3.2.4) into a new document.

use std::collections::BTreeMap;

use pdfcraft_cos::{MAX_NAMED_DESTINATION_KEY_BYTES, PdfString};

use super::carry::set_name_tree;
use super::{Dict, Document, HashMap, HashSet, ObjRef, Object, OrganizeError, visit_name_tree};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Table {
    Tree,
    Legacy,
}

/// Collect into one lookup namespace even though the retained entries are written in their
/// original table formats. The first copied target wins across input documents.
#[derive(Default)]
pub(super) struct Destinations {
    entries: BTreeMap<Vec<u8>, (Table, Object)>,
    tree_bytes: usize,
    over_limit: bool,
}

fn name_limit_error() -> OrganizeError {
    OrganizeError::Invalid("the new PDF’s named destinations exceed the reader’s name limit".into())
}

impl Destinations {
    pub(super) fn collect(&mut self, src: &Document, pages: &HashMap<ObjRef, ObjRef>) -> Result<(), OrganizeError> {
        if pages.is_empty() {
            return Ok(());
        }
        let mut result = Ok(());
        visit(src, |table, key, value| {
            if result.is_ok()
                && !self.entries.contains_key(key)
                && let Some(target) = Target::parse(src, value, |page| pages.contains_key(&page))
                && let Some(&page) = pages.get(&target.page)
            {
                result = self.insert(table, key, target.copied(page), MAX_NAMED_DESTINATION_KEY_BYTES);
            }
        });
        result
    }

    fn insert(&mut self, table: Table, key: &[u8], value: Object, budget: usize) -> Result<(), OrganizeError> {
        if self.entries.contains_key(key) {
            return Ok(());
        }
        if table == Table::Tree {
            // The reader charges each raw tree key once. Refuse before writing rather
            // than silently exceeding the reader's catalog index budget.
            let bytes = self.tree_bytes.saturating_add(key.len());
            if bytes > budget {
                self.over_limit = true;
                return Err(name_limit_error());
            }
            self.tree_bytes = bytes;
        }
        self.entries.insert(key.to_vec(), (table, value));
        Ok(())
    }

    pub(super) fn write(self, dst: &mut Document) -> Result<(), OrganizeError> {
        // A streaming Combiner caller may still call finish after an add error.
        if self.over_limit {
            return Err(name_limit_error());
        }
        let mut legacy = Dict::new();
        let mut names = Vec::new();
        for (key, (table, value)) in self.entries {
            match table {
                Table::Legacy => legacy.set(key, value),
                Table::Tree => names.extend([Object::String(PdfString::literal(key)), value]),
            }
        }
        if !legacy.is_empty() {
            let root = dst.root().ok_or(OrganizeError::NoPageTree)?;
            let legacy = dst.add(legacy);
            dst.update_dict(root, |d| d.set(b"Dests".to_vec(), Object::Ref(legacy)))?;
        }
        if !names.is_empty() {
            set_name_tree(dst, b"Dests", names)?;
        }
        Ok(())
    }
}

/// Read the tree before the legacy dictionary, matching the reader's precedence within one
/// source. Processing complete sources in order then makes the first copied target win.
fn visit(src: &Document, mut entry: impl FnMut(Table, &[u8], &Object)) {
    let Some(root) = src.root() else { return };
    let catalog = src.get(root);
    let Some(catalog) = catalog.as_dict() else { return };
    if let Some(names) = catalog.get(b"Names").map(|v| src.resolve(v))
        && let Some(tree) = names.as_dict().and_then(|d| d.get(b"Dests"))
    {
        visit_name_tree(src, tree, 0, &mut HashSet::new(), &mut |key, value| {
            #[cfg(test)]
            VISITS.with(|n| n.set(n.get() + 1));
            entry(Table::Tree, key, value);
        });
    }
    if let Some(legacy) = catalog.get(b"Dests").map(|v| src.resolve(v))
        && let Some(legacy) = legacy.as_dict()
    {
        for (key, value) in legacy.iter() {
            #[cfg(test)]
            VISITS.with(|n| n.set(n.get() + 1));
            entry(Table::Legacy, key, value);
        }
    }
}

/// A source page and a resolved destination view; none of the operands contains a source reference.
struct Target {
    page: ObjRef,
    view: Vec<Object>,
}

impl Target {
    fn parse(src: &Document, value: &Object, keep: impl FnOnce(ObjRef) -> bool) -> Option<Self> {
        let value = src.resolve(value);
        let value = match value.as_dict() {
            Some(dict) => src.resolve(dict.get(b"D")?),
            None => value,
        };
        let [page, mode, operands @ ..] = value.as_array()?.as_slice() else { return None };
        let page = page.as_ref().filter(|r| keep(*r))?;
        let mode = src.resolve(mode);
        if operands.len() > 4 || !matches!(mode.as_name()?, b"XYZ" | b"Fit" | b"FitH" | b"FitV" | b"FitR" | b"FitB" | b"FitBH" | b"FitBV") {
            return None;
        }
        let mut view = vec![mode.as_ref().clone()];
        for operand in operands {
            let operand = src.resolve(operand);
            match operand.as_ref() {
                Object::Int(_) | Object::Real(_) | Object::Null => view.push(operand.as_ref().clone()),
                _ => return None,
            }
        }
        Some(Self { page, view })
    }

    fn copied(&self, page: ObjRef) -> Object {
        Object::Array(std::iter::once(Object::Ref(page)).chain(self.view.iter().cloned()).collect())
    }
}

/// Split (including its size pass) indexes the source once and retrieves only candidates
/// belonging to copied pages, in source lookup order even when page order differs.
pub(super) struct DestinationIndex(HashMap<ObjRef, Vec<Indexed>>);

struct Indexed {
    order: usize,
    table: Table,
    key: Vec<u8>,
    target: Target,
}

// Independent of the reader's key limit: this job-local budget charges retained entries,
// keys and parsed views, including candidates that might be dropped later.
const MAX_INDEX_BYTES: usize = 64 << 20;

impl DestinationIndex {
    pub(super) fn new(src: &Document) -> Result<Self, OrganizeError> {
        let mut pages: HashMap<_, Vec<_>> = HashMap::new();
        let (mut order, mut left, mut exhausted) = (0, MAX_INDEX_BYTES, false);
        visit(src, |table, key, value| {
            if !exhausted && let Some(target) = Target::parse(src, value, |_| true) {
                let bytes = key.len().saturating_add(size_of::<Indexed>()).saturating_add(target.view.capacity() * size_of::<Object>());
                let Some(remaining) = left.checked_sub(bytes) else {
                    exhausted = true;
                    return;
                };
                left = remaining;
                pages.entry(target.page).or_default().push(Indexed { order, table, key: key.to_vec(), target });
                order += 1;
            }
        });
        if exhausted {
            return Err(OrganizeError::Invalid("the source PDF has too many named destinations to plan a split".into()));
        }
        Ok(Self(pages))
    }

    pub(super) fn copied(&self, pages: &HashMap<ObjRef, ObjRef>) -> Result<Destinations, OrganizeError> {
        let mut entries: Vec<_> = pages.iter().flat_map(|(src, &dst)| self.0.get(src).into_iter().flatten().map(move |d| (d, dst))).collect();
        entries.sort_unstable_by_key(|(d, _)| d.order);
        let mut out = Destinations::default();
        for (dest, page) in entries {
            if !out.entries.contains_key(dest.key.as_slice()) {
                out.insert(dest.table, &dest.key, dest.target.copied(page), MAX_NAMED_DESTINATION_KEY_BYTES)?;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
thread_local! {
    static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_visits() -> usize {
    VISITS.with(|n| n.replace(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_destination_budget_counts_unique_written_tree_keys() {
        let mut named = Destinations::default();
        // These are normal names tested with a small allowance, not a huge PDF.
        let value = || Object::Array(vec![Object::Ref(ObjRef::new(9, 0)), Object::name("Fit")]);
        named.insert(Table::Tree, b"start", value(), 9).unwrap();
        named.insert(Table::Tree, b"start", value(), 9).unwrap();
        named.insert(Table::Legacy, b"appendix", value(), 9).unwrap();
        named.insert(Table::Tree, b"last", value(), 9).unwrap();
        assert_eq!(named.tree_bytes, 9);
        let error = named.insert(Table::Tree, b"next", value(), 9).unwrap_err();
        assert!(matches!(error, OrganizeError::Invalid(_)));
        assert!(!named.entries.contains_key(b"next".as_slice()));
        assert!(named.write(&mut Document::new_empty()).is_err(), "a refused catalog cannot be written partially");
    }
}
