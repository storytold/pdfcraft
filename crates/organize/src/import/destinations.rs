//! Carry catalog destinations (ISO 32000-2 §12.3.2.4) into a new document.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::Range;

use pdfcraft_cos::{MAX_NAMED_DESTINATION_KEY_BYTES, PdfString};

use super::carry::set_name_tree;
use super::{Dict, Document, HashMap, HashSet, ObjRef, Object, OrganizeError, visit_name_tree};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Table {
    Tree,
    Legacy,
}

/// The two destination namespaces are independent: PDF names refer to the legacy dictionary,
/// strings to the name tree. A source's first binding wins within its own table;
/// combining sources uses the first copied target across those sources.
#[derive(Default)]
pub(super) struct Destinations {
    tree: BTreeMap<Vec<u8>, Object>,
    legacy: BTreeMap<Vec<u8>, Object>,
    tree_bytes: usize,
    legacy_bytes: usize,
    over_limit: bool,
}

fn name_limit_error() -> OrganizeError {
    OrganizeError::Invalid("the new PDF’s named destinations exceed the reader’s name limit".into())
}

impl Destinations {
    pub(super) fn collect(&mut self, src: &Document, pages: &HashMap<ObjRef, ObjRef>) -> Result<(), OrganizeError> {
        self.collect_in_order(src, pages, None)
    }

    /// Grouped Combine copies each source together, but destination precedence follows the final page order.
    pub(super) fn collect_ranked(
        &mut self,
        src: &Document,
        pages: &HashMap<ObjRef, ObjRef>,
        positions: &HashMap<ObjRef, usize>,
    ) -> Result<(), OrganizeError> {
        self.collect_in_order(src, pages, Some(positions))
    }

    fn collect_in_order(
        &mut self,
        src: &Document,
        pages: &HashMap<ObjRef, ObjRef>,
        positions: Option<&HashMap<ObjRef, usize>>,
    ) -> Result<(), OrganizeError> {
        if pages.is_empty() {
            return Ok(());
        }
        let mut result = Ok(());
        let scan = visit(src, |table, key, value| {
            let previous = self.entries(table).get(key);
            if result.is_err() || (positions.is_none() && previous.is_some()) {
                return;
            }
            let Some(target) = Target::parse(src, value, |page| pages.contains_key(&page)) else { return };
            let Some(&page) = pages.get(&target.page) else { return };
            if let Some(previous) = previous {
                let previous = previous.as_array().and_then(|parts| parts.first()).and_then(Object::as_ref);
                let earlier = positions.is_some_and(|positions| {
                    previous.and_then(|page| positions.get(&page)).zip(positions.get(&page)).is_some_and(|(old, new)| new < old)
                });
                if earlier && let Some(entry) = self.entries_mut(table).get_mut(key) {
                    // The key was counted when it was first inserted.
                    *entry = target.copied(page);
                }
            } else {
                result = self.insert(table, key, target.copied(page), MAX_NAMED_DESTINATION_KEY_BYTES);
            }
        });
        if scan.is_err() {
            self.over_limit = true;
        }
        scan.and(result)
    }

    fn entries(&self, table: Table) -> &BTreeMap<Vec<u8>, Object> {
        match table {
            Table::Tree => &self.tree,
            Table::Legacy => &self.legacy,
        }
    }

    fn entries_mut(&mut self, table: Table) -> &mut BTreeMap<Vec<u8>, Object> {
        match table {
            Table::Tree => &mut self.tree,
            Table::Legacy => &mut self.legacy,
        }
    }

    fn insert(&mut self, table: Table, key: &[u8], value: Object, budget: usize) -> Result<(), OrganizeError> {
        if self.entries(table).contains_key(key) {
            return Ok(());
        }
        // The reader bounds the raw-key work independently for both catalog
        // tables. Refuse before writing a catalog it cannot completely scan.
        let counter = match table {
            Table::Tree => &mut self.tree_bytes,
            Table::Legacy => &mut self.legacy_bytes,
        };
        let bytes = counter.saturating_add(key.len());
        if bytes > budget {
            self.over_limit = true;
            return Err(name_limit_error());
        }
        *counter = bytes;
        self.entries_mut(table).insert(key.to_vec(), value);
        Ok(())
    }

    pub(super) fn write(self, dst: &mut Document) -> Result<(), OrganizeError> {
        // A streaming Combiner caller may still call finish after an add error.
        if self.over_limit {
            return Err(name_limit_error());
        }
        let mut legacy = Dict::new();
        for (key, value) in self.legacy {
            legacy.set(key, value);
        }
        let names: Vec<_> = self.tree.into_iter().flat_map(|(key, value)| [Object::String(PdfString::literal(key)), value]).collect();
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

/// Visit source bindings in lookup order, before a caller filters out pages or
/// malformed targets. Remember the first raw modern key even if it is not copied.
fn visit(src: &Document, entry: impl FnMut(Table, &[u8], &Object)) -> Result<(), OrganizeError> {
    visit_with_limits(src, entry, MAX_NAMED_DESTINATION_KEY_BYTES, MAX_INDEX_BYTES)
}

fn visit_with_limits(
    src: &Document,
    mut entry: impl FnMut(Table, &[u8], &Object),
    mut key_left: usize,
    mut seen_left: usize,
) -> Result<(), OrganizeError> {
    let Some(root) = src.root() else { return Ok(()) };
    let catalog = src.get(root);
    let Some(catalog) = catalog.as_dict() else { return Ok(()) };
    if let Some(names) = catalog.get(b"Names").map(|v| src.resolve(v))
        && let Some(tree) = names.as_dict().and_then(|d| d.get(b"Dests"))
    {
        let mut seen_names = HashSet::new();
        // As in the renderer, charge raw key visits including duplicates. Also
        // bound the transient set of unique keys independently of the page index.
        let mut exhausted = false;
        visit_name_tree(src, tree, 0, &mut HashSet::new(), &mut |key, value| {
            let (key, valid) = match key {
                Object::String(s) => (s.bytes.as_slice(), true),
                // The renderer tolerates a PDF name here. Reserve this binding
                // without copying the non-string key to the new name tree.
                Object::Name(n) => (n.as_slice(), false),
                _ => return,
            };
            #[cfg(test)]
            VISITS.with(|n| n.set(n.get() + 1));
            if exhausted {
                return;
            }
            let Some(left) = key_left.checked_sub(key.len()) else {
                exhausted = true;
                return;
            };
            key_left = left;
            if seen_names.contains(key) {
                return;
            }
            let Some(left) = seen_left.checked_sub(key.len().saturating_add(size_of::<Vec<u8>>())) else {
                exhausted = true;
                return;
            };
            seen_left = left;
            seen_names.insert(key.to_vec());
            if valid {
                entry(Table::Tree, key, value);
            }
        });
        if exhausted {
            return Err(OrganizeError::Invalid("the source PDF’s named destinations exceed the lookup allowance".into()));
        }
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
    Ok(())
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

/// Remap an established local destination with the reader's tolerant view fallback.
/// Unlike a new catalog binding, a copied link or bookmark already accepts a bare page,
/// unknown mode, or incomplete view. Never carry source objects as view operands.
pub(super) fn copied_view(src: &Document, value: &Object, pages: &HashMap<ObjRef, ObjRef>, staying: &HashSet<ObjRef>) -> Option<Object> {
    let value = src.resolve(value);
    let array = value.as_array()?;
    let page = array.first()?.as_ref()?;
    let page = pages.get(&page).copied().or_else(|| staying.contains(&page).then_some(page))?;
    let mut copied = vec![Object::Ref(page)];
    // Unknown or absent mode means the top of the selected page, as in the reader.
    if let Some(mode) = array.get(1).map(|mode| src.resolve(mode))
        && matches!(mode.as_name(), Some(b"XYZ" | b"Fit" | b"FitH" | b"FitV" | b"FitR" | b"FitB" | b"FitBH" | b"FitBV"))
    {
        copied.push(mode.as_ref().clone());
        // Only four operands can affect the reader. A non-numeric operand is absent.
        copied.extend(array.iter().skip(2).take(4).map(|operand| match src.resolve(operand).as_ref() {
            value @ (Object::Int(_) | Object::Real(_)) => value.clone(),
            _ => Object::Null,
        }));
    }
    Some(Object::Array(copied))
}

/// Split (including its size pass) indexes the source once and retrieves only candidates
/// belonging to copied pages, in source lookup order even when page order differs.
struct DestinationIndex(HashMap<ObjRef, Vec<Indexed>>);

struct Indexed {
    order: usize,
    table: Table,
    key: Vec<u8>,
    target: Target,
}

// Independent of the reader's key limit: this job-local budget charges retained entries,
// keys and parsed views, including candidates that might be dropped later.
const MAX_INDEX_BYTES: usize = 64 << 20;
// Only the fallback for a source too large to index is subject to this limit.
// Size planning and final split output each use a fresh bounded extractor.
// Exhaustion in either phase refuses the entire split; smaller groups or
// separate Extract jobs can still be used.
const MAX_FALLBACK_SCANS: usize = 128;

pub(super) struct SplitDestinations {
    mode: SplitMode,
}

enum SplitMode {
    Whole(DestinationIndex),
    Windowed(Windowed),
}

struct Windowed {
    page_order: HashMap<ObjRef, usize>,
    page_count: usize,
    scan_budget: Cell<usize>,
    index_budget: usize,
    cache: RefCell<Option<(Range<usize>, DestinationIndex)>>,
}

impl SplitDestinations {
    pub(super) fn new(src: &Document) -> Result<Self, OrganizeError> {
        Self::with_budget(src, MAX_INDEX_BYTES, MAX_FALLBACK_SCANS)
    }

    pub(super) fn with_budget(src: &Document, index_budget: usize, scans: usize) -> Result<Self, OrganizeError> {
        let mode = if let Some(full) = DestinationIndex::build(src, index_budget, |_| true)? {
            SplitMode::Whole(full)
        } else {
            SplitMode::Windowed(Windowed::new(
                crate::pages(src)?.into_iter().map(|page| page.obj),
                |page| crate::separation::aliases(src, page),
                index_budget,
                scans,
            ))
        };
        Ok(Self { mode })
    }

    pub(super) fn copied(&self, src: &Document, pages: &HashMap<ObjRef, ObjRef>) -> Result<Destinations, OrganizeError> {
        match &self.mode {
            SplitMode::Whole(full) => full.copied(pages),
            SplitMode::Windowed(windowed) => windowed.copied(src, pages),
        }
    }
}

impl Windowed {
    fn new(pages: impl IntoIterator<Item = ObjRef>, aliases: impl Fn(ObjRef) -> Vec<ObjRef>, index_budget: usize, scans: usize) -> Self {
        let mut page_order = HashMap::new();
        let mut page_count = 0;
        for page in pages {
            if page_order.contains_key(&page) {
                continue;
            }
            // Use the same accepted references as the copier. The reader supplies at most
            // two generations, and even a repeat under another generation has one window slot.
            page_order.insert(page, page_count);
            for alias in aliases(page) {
                page_order.entry(alias).or_insert(page_count);
            }
            page_count += 1;
        }
        Self { page_order, page_count, scan_budget: Cell::new(scans), index_budget, cache: RefCell::new(None) }
    }

    fn scan(&self) -> Result<(), OrganizeError> {
        let next =
            self.scan_budget.get().checked_sub(1).ok_or_else(|| {
                OrganizeError::Invalid("the split exceeded the named-destination work allowance; try smaller groups of pages".into())
            })?;
        self.scan_budget.set(next);
        Ok(())
    }

    fn copied(&self, src: &Document, pages: &HashMap<ObjRef, ObjRef>) -> Result<Destinations, OrganizeError> {
        let mut wanted = pages.keys().filter_map(|obj| self.page_order.get(obj).copied());
        let Some(first) = wanted.next() else { return Ok(Destinations::default()) };
        let (lo, hi) = wanted.fold((first, first), |(lo, hi), n| (lo.min(n), hi.max(n)));
        let mut cache = self.cache.borrow_mut();
        if let Some((window, index)) = &*cache
            && window.contains(&lo)
            && window.contains(&hi)
        {
            return index.copied(pages);
        }

        // At most one page window is retained while building a replacement.
        *cache = None;
        // A sequential split or size-estimate pass can share an index for neighboring
        // pages even when the complete document doesn't fit. Halve on pages dense with
        // destinations; an individual selection can still be collected without an index.
        let mut width = self.page_count.div_ceil(4).max(1);
        while width > hi - lo {
            let start = lo / width * width;
            let window = start..start.saturating_add(width);
            if window.contains(&hi) {
                self.scan()?;
                if let Some(index) =
                    DestinationIndex::build(src, self.index_budget, |page| self.page_order.get(&page).is_some_and(|i| window.contains(i)))?
                {
                    let result = index.copied(pages);
                    *cache = Some((window, index));
                    return result;
                }
            }
            width /= 2;
        }
        self.scan()?;
        let mut out = Destinations::default();
        out.collect(src, pages)?;
        Ok(out)
    }
}

impl DestinationIndex {
    fn build(src: &Document, budget: usize, keep: impl Fn(ObjRef) -> bool) -> Result<Option<Self>, OrganizeError> {
        let mut pages: HashMap<_, Vec<_>> = HashMap::new();
        let (mut order, mut left, mut exhausted) = (0, budget, false);
        visit(src, |table, key, value| {
            if !exhausted && let Some(target) = Target::parse(src, value, &keep) {
                let bytes = key.len().saturating_add(size_of::<Indexed>()).saturating_add(target.view.capacity() * size_of::<Object>());
                let Some(remaining) = left.checked_sub(bytes) else {
                    exhausted = true;
                    return;
                };
                left = remaining;
                pages.entry(target.page).or_default().push(Indexed { order, table, key: key.to_vec(), target });
                order += 1;
            }
        })?;
        Ok((!exhausted).then_some(Self(pages)))
    }

    pub(super) fn copied(&self, pages: &HashMap<ObjRef, ObjRef>) -> Result<Destinations, OrganizeError> {
        let mut entries: Vec<_> = pages.iter().flat_map(|(src, &dst)| self.0.get(src).into_iter().flatten().map(move |d| (d, dst))).collect();
        entries.sort_unstable_by_key(|(d, _)| d.order);
        let mut out = Destinations::default();
        for (dest, page) in entries {
            if !out.entries(dest.table).contains_key(dest.key.as_slice()) {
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
    fn split_can_copy_names_without_admitting_the_whole_source_index() {
        let mut src = Document::new_empty();
        let cover = src.add(Dict::new());
        let index = src.add(Dict::new());
        let make = |page, name: &[u8]| [Object::String(PdfString::literal(name)), Object::Array(vec![Object::Ref(page), Object::name("Fit")])];
        // The later repeated key must not gain a different binding when the
        // earlier page is outside the current index window.
        set_name_tree(&mut src, b"Dests", [make(cover, b"cover"), make(index, b"cover"), make(index, b"index")].concat()).unwrap();

        // For this ordinary two-page catalog, one retained entry fits but two do not.
        let one = super::DestinationIndex::build(&src, usize::MAX, |page| page == cover).unwrap().unwrap();
        assert_eq!(one.0.len(), 1);
        let indexed = &one.0[&cover][0];
        let budget = indexed.key.len() + size_of::<Indexed>() + indexed.target.view.capacity() * size_of::<Object>();
        assert!(super::DestinationIndex::build(&src, budget, |_| true).unwrap().is_none());

        // Test the fallback using the source's physical page-order map; no on-disk fixture or large names are needed.
        let windowed = Windowed::new([cover, index], |page| vec![page], budget, 4);
        let copies = [(cover, ObjRef::new(19, 0))].into();
        assert!(windowed.copied(&src, &copies).unwrap().tree.contains_key(b"cover".as_slice()));
        assert!(windowed.copied(&src, &copies).unwrap().tree.contains_key(b"cover".as_slice()));
        assert_eq!(windowed.scan_budget.get(), 3, "the current window is cached for estimates/final output");
        let copies = [(index, ObjRef::new(20, 0))].into();
        let result = windowed.copied(&src, &copies).unwrap();
        assert!(result.tree.contains_key(b"index".as_slice()));
        assert!(!result.tree.contains_key(b"cover".as_slice()));
        // A selection spanning windows is collected directly against its real output budget.
        let copies = [(cover, ObjRef::new(19, 0)), (index, ObjRef::new(20, 0))].into();
        assert_eq!(windowed.copied(&src, &copies).unwrap().tree.len(), 2);
        // Existing cached windows still work; a new request cannot revive an exhausted scan allowance.
        windowed.scan_budget.set(0);
        assert!(matches!(windowed.copied(&src, &copies), Err(OrganizeError::Invalid(_))));
    }

    #[test]
    fn split_destination_windows_keep_accepted_page_aliases() {
        let mut src = Document::new_empty();
        let cover = src.add(Dict::new());
        let index = src.add(Dict::new());
        // Inject accepted aliases directly instead of constructing a damaged PDF. The named
        // destination and the copy map use that alternate reference for the ordinary cover page.
        let cover_alias = ObjRef::new(cover.num, 1);
        let entry = |key: &[u8], page| [Object::String(PdfString::literal(key)), Object::Array(vec![Object::Ref(page), Object::name("Fit")])];
        set_name_tree(&mut src, b"Dests", [entry(b"cover", cover_alias), entry(b"index", index)].concat()).unwrap();

        let one = DestinationIndex::build(&src, usize::MAX, |page| page == cover_alias).unwrap().unwrap();
        let retained = &one.0[&cover_alias][0];
        let budget = retained.key.len() + size_of::<Indexed>() + retained.target.view.capacity() * size_of::<Object>();
        assert!(DestinationIndex::build(&src, budget, |_| true).unwrap().is_none());
        let windows = Windowed::new([cover, cover_alias, index], |page| if page == cover { vec![cover, cover_alias] } else { vec![page] }, budget, 2);
        let dest = ObjRef::new(19, 0);
        let copies = [(cover, dest), (cover_alias, dest)].into();
        for _ in 0..2 {
            let actual = windows.copied(&src, &copies).unwrap();
            assert_eq!(actual.tree.len(), 1);
            assert_eq!(actual.tree.get(b"cover".as_slice()).unwrap().as_array().unwrap()[0], Object::Ref(dest));
        }
        assert_eq!(windows.scan_budget.get(), 1, "the alias and repeat neither add slots nor trigger another scan");
        assert_eq!(windows.page_count, 2);
    }

    #[test]
    fn source_binding_lookup_refuses_exhausted_raw_key_or_tracking_allowance() {
        let mut src = Document::new_empty();
        let cover = src.add(Dict::new());
        let index = src.add(Dict::new());
        let make = |page, name: &[u8]| [Object::String(PdfString::literal(name)), Object::Array(vec![Object::Ref(page), Object::name("Fit")])];
        set_name_tree(&mut src, b"Dests", [make(cover, b"one"), make(index, b"one"), make(index, b"two")].concat()).unwrap();
        let one_key = size_of::<Vec<u8>>() + b"one".len();
        let inspect = |key_budget, tracking_budget| {
            let mut keys = Vec::new();
            let result = visit_with_limits(&src, |_, key, _| keys.push(key.to_vec()), key_budget, tracking_budget);
            (result, keys)
        };
        // Raw visits charge even duplicate keys; the first-binding set charges
        // distinct keys. Refuse rather than proceeding with an incomplete index.
        for (key_budget, tracking_budget) in [(6, 2 * one_key), (9, one_key)] {
            let (result, keys) = inspect(key_budget, tracking_budget);
            assert!(matches!(result, Err(OrganizeError::Invalid(_))));
            assert_eq!(keys, [b"one".to_vec()]);
        }
        let (result, keys) = inspect(9, 2 * one_key);
        assert!(result.is_ok());
        assert_eq!(keys, [b"one".to_vec(), b"two".to_vec()]);
    }

    #[test]
    fn named_destination_budget_counts_unique_written_keys_in_both_tables() {
        let mut named = Destinations::default();
        // These are normal names tested with a small allowance, not a huge PDF.
        let value = || Object::Array(vec![Object::Ref(ObjRef::new(9, 0)), Object::name("Fit")]);
        named.insert(Table::Tree, b"start", value(), 9).unwrap();
        named.insert(Table::Tree, b"start", value(), 9).unwrap();
        named.insert(Table::Legacy, b"appendix", value(), 9).unwrap();
        named.insert(Table::Legacy, b"appendix", value(), 9).unwrap();
        named.insert(Table::Legacy, b"x", value(), 9).unwrap();
        named.insert(Table::Tree, b"last", value(), 9).unwrap();
        assert_eq!(named.tree_bytes, 9);
        assert_eq!(named.legacy_bytes, 9);
        let error = named.insert(Table::Tree, b"next", value(), 9).unwrap_err();
        assert!(matches!(error, OrganizeError::Invalid(_)));
        assert!(!named.tree.contains_key(b"next".as_slice()));
        assert!(named.write(&mut Document::new_empty()).is_err(), "a refused catalog cannot be written partially");

        let mut legacy = Destinations::default();
        legacy.insert(Table::Legacy, b"start", value(), 5).unwrap();
        assert!(matches!(legacy.insert(Table::Legacy, b"next", value(), 5), Err(OrganizeError::Invalid(_))));
        assert!(!legacy.legacy.contains_key(b"next".as_slice()));
        assert!(legacy.write(&mut Document::new_empty()).is_err(), "a refused legacy catalog cannot be written partially");
    }
}
