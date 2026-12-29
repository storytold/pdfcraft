use super::carry::{Mark, add_outline, collect_attachments, kept_bookmarks, set_attachments, source_outline, write_outline_level};
use super::destinations::{Destinations, SplitDestinations};
use super::tags::Tags;
use super::{Dict, Document, FieldConflicts, HashMap, HashSet, ObjRef, Object, OrganizeError, import_pages_mapped, rebuild};

/// A new document containing copies of `pages` from `src` (Extract Pages / Split).
/// Document information (title, author…) is carried over, and so is the print standard the
/// source declares (PDF/X: its output intents and identification, #263), and the bookmarks that
/// go to the copied pages, along with their named destinations.
pub fn extract_pages(src: &Document, pages: &[usize]) -> Result<Document, OrganizeError> {
    extract_using(src, pages, |copies| {
        let mut destinations = Destinations::default();
        destinations.collect(src, copies)?;
        Ok(destinations)
    })
}

/// Copies several independent selections from one source without rereading the destination
/// catalog for each selection. Use this for Split and for its per-page size estimates.
pub struct Extractor<'a> {
    src: &'a Document,
    destinations: SplitDestinations,
}

impl<'a> Extractor<'a> {
    /// Share a bounded named-destination index for this extraction job.
    pub fn new(src: &'a Document) -> Result<Self, OrganizeError> {
        Ok(Self { src, destinations: SplitDestinations::new(src)? })
    }

    /// Copy the selected pages, their applicable names and the other extractable document data.
    pub fn extract(&self, pages: &[usize]) -> Result<Document, OrganizeError> {
        extract_using(self.src, pages, |copies| self.destinations.copied(self.src, copies))
    }
}

fn extract_using(
    src: &Document,
    pages: &[usize],
    destinations: impl FnOnce(&HashMap<ObjRef, ObjRef>) -> Result<Destinations, OrganizeError>,
) -> Result<Document, OrganizeError> {
    let mut out = Document::new_empty();
    let mut labels = Vec::new();
    let mut has_labels = false;
    crate::labels::collect_page_labels(src, pages, 0, &mut labels, &mut has_labels)?;
    // One source: nothing to deduplicate. Its fields keep their names (a source with two
    // same-named field roots stays one field, as it was), so Extract and Split never rename.
    let imported = import_pages_mapped(&mut out, src, pages, 0, FieldConflicts::Merge, true)?;
    crate::labels::finish_page_labels(&mut out, &labels, has_labels)?;
    destinations(&imported.page_map)?.write(&mut out)?;
    // The bookmarks of these pages come along, mapped to the copies (#4020).
    let outline = kept_bookmarks(source_outline(src, imported.page_map));
    if !outline.is_empty() {
        let root = crate::outline::container(&mut out, &[])?;
        if let Some((first, last, _)) = write_outline_level(&mut out, root, &outline)? {
            out.update_dict(root, |d| {
                d.set(b"First".to_vec(), Object::Ref(first));
                d.set(b"Last".to_vec(), Object::Ref(last));
            })?;
            let top = crate::outline::children(&out, root);
            crate::outline::relink_and_recount(&mut out, root, &top)?;
        }
    }
    for key in crate::INFO_KEYS {
        if let Some(v) = crate::info(src, key) {
            crate::set_info(&mut out, key, &v)?;
        }
    }
    // After the title: the XMP packet repeats it.
    crate::pdfx::carry(&mut out, Some(src), &crate::pdfx::PrintStandard::of(src), imported.objects, None)?;
    // The pages share their source's resource dictionary, so the part would otherwise carry every
    // XObject the source lists — images and all (#204). Keep only what these pages draw.
    crate::prune::prune_unused_xobjects(&mut out)?;
    Ok(out)
}

/// How to split a document.
#[derive(Clone, Debug, PartialEq)]
pub enum SplitBy {
    /// Every `n` pages.
    PageCount(usize),
    /// Before each of these 0-based page indices (e.g. `[3, 7]` → 0–2, 3–6, 7–end).
    Before(Vec<usize>),
}

/// The page ranges (0-based, end-exclusive) a split produces.
pub fn split_ranges(page_count: usize, by: &SplitBy) -> Vec<std::ops::Range<usize>> {
    let mut cuts: Vec<usize> = match by {
        SplitBy::PageCount(n) => (1..).map(|i| i * (*n).max(1)).take_while(|c| *c < page_count).collect(),
        SplitBy::Before(v) => v.iter().copied().filter(|c| *c > 0 && *c < page_count).collect(),
    };
    cuts.sort_unstable();
    cuts.dedup();
    let mut ranges = Vec::new();
    let mut start = 0;
    for c in cuts.into_iter().chain(std::iter::once(page_count)) {
        if c > start {
            ranges.push(start..c);
            start = c;
        }
    }
    ranges
}

/// Split a document into several new documents.
pub fn split(src: &Document, by: &SplitBy) -> Result<Vec<Document>, OrganizeError> {
    let n = crate::page_count(src)?;
    let ranges = split_ranges(n, by);
    if ranges.is_empty() {
        return Ok(Vec::new());
    }
    let extractor = Extractor::new(src)?;
    ranges.into_iter().map(|r| extractor.extract(&r.collect::<Vec<_>>())).collect()
}

/// What combining produced, beyond the document: the fields renamed to keep colliding names
/// separate (old fully-qualified name → new one), in order across all sources.
pub struct CombineOutcome {
    /// The combined document.
    pub doc: Document,
    /// Every field renamed while combining.
    pub renamed_fields: Vec<(String, String)>,
}

/// Combine whole documents, in order, into a new document. Each source gets a top-level
/// bookmark (its `title`) pointing to its first page, like Acrobat's Combine Files.
/// The source's own bookmarks are nested (collapsed) under its entry, and its document-level
/// attachments are carried over. When every source declares the same print standard (PDF/X
/// with the same output intent), so does the result.
pub fn combine(sources: &[(&str, &Document)]) -> Result<Document, OrganizeError> {
    combine_with(sources, FieldConflicts::Rename).map(|o| o.doc)
}

/// [`combine`] reporting what the conflict resolution renamed.
pub fn combine_with(sources: &[(&str, &Document)], conflicts: FieldConflicts) -> Result<CombineOutcome, OrganizeError> {
    let all: Vec<(&str, &Document, Option<&[usize]>)> = sources.iter().map(|(t, d)| (*t, *d, None)).collect();
    combine_selected_with(&all, conflicts)
}

/// Combine Files with chosen pages: each source contributes `pages` (0-based, in that order;
/// `None` for all of them). A source whose pages are not all used brings only the bookmarks that
/// lead to its copied pages (and those above them), and none of its attachments.
pub fn combine_selected(sources: &[(&str, &Document, Option<&[usize]>)]) -> Result<Document, OrganizeError> {
    combine_selected_with(sources, FieldConflicts::Rename).map(|o| o.doc)
}

/// [`combine_selected`] reporting what the conflict resolution renamed.
pub fn combine_selected_with(sources: &[(&str, &Document, Option<&[usize]>)], conflicts: FieldConflicts) -> Result<CombineOutcome, OrganizeError> {
    let mut combiner = Combiner::with_field_conflicts(conflicts);
    for (title, src, chosen) in sources {
        combiner.add(title, src, *chosen)?;
    }
    combiner.finish_with_renames()
}

/// Combine Files one source at a time, with the same result as [`combine_selected`]. [`Combiner::add`]
/// copies a source's pages into the result and keeps only what the rest of the combine needs: its
/// bookmarks (read and mapped to the copied pages), its attachments (copied), and its document only
/// when it declares output intents. So each source can be dropped as soon as it is added, and a long
/// list holds one source at a time rather than all of them.
pub struct Combiner {
    out: Document,
    marks: Vec<Mark>,
    attachments: Vec<(Vec<u8>, Object)>,
    destinations: Destinations,
    labels: Vec<crate::LabelRange>,
    has_labels: bool,
    /// The first source's print standard, and what its pages brought along.
    standard: Option<Standard>,
    /// Whether every source so far declares the first source's print standard.
    agreed: bool,
    /// How colliding field names are resolved as each source is added.
    field_conflicts: FieldConflicts,
    /// What adding sources renamed (old → new fully-qualified field name), in order.
    renamed_fields: Vec<(String, String)>,
    /// The sources' structure trees, carried as each source is added (#7025).
    tags: Tags,
}

/// The first source's print standard (see [`Combiner`]).
struct Standard {
    declared: crate::pdfx::PrintStandard,
    /// The source objects the copied pages brought along, and their copies.
    objects: HashMap<ObjRef, ObjRef>,
    /// The source itself, kept only for its output intents, which are copied from it.
    source: Option<Document>,
}

impl Default for Combiner {
    fn default() -> Self {
        Self::new()
    }
}

impl Combiner {
    /// A combine with no sources yet, renaming colliding field names as sources are added.
    pub fn new() -> Self {
        Self::with_field_conflicts(FieldConflicts::Rename)
    }

    /// [`Combiner::new`] resolving colliding field names as `conflicts` says.
    pub fn with_field_conflicts(field_conflicts: FieldConflicts) -> Self {
        Self {
            out: Document::new_empty(),
            marks: Vec::new(),
            attachments: Vec::new(),
            destinations: Destinations::default(),
            labels: Vec::new(),
            has_labels: false,
            standard: None,
            agreed: true,
            field_conflicts,
            renamed_fields: Vec::new(),
            tags: Tags::default(),
        }
    }

    /// What adding sources has renamed so far (old → new fully-qualified field name).
    pub fn renamed_fields(&self) -> &[(String, String)] {
        &self.renamed_fields
    }

    /// Add `src`'s `pages` (0-based, in that order; `None` for all of them) after the pages added so far,
    /// under a bookmark titled `title`. `src` need not outlive the call.
    ///
    /// After an error the builder may hold part of `src` (its pages can be copied before the
    /// error is found), so a builder whose `add` failed must be discarded, not added to or finished.
    /// The combined name tree cannot exceed the reader's destination-key allowance.
    pub fn add(&mut self, title: &str, src: &Document, pages: Option<&[usize]>) -> Result<(), OrganizeError> {
        let n = crate::page_count(src)?;
        let pages: Vec<usize> = match pages {
            Some(p) => {
                if let Some(bad) = p.iter().find(|i| **i >= n) {
                    return Err(OrganizeError::NoSuchPage(*bad));
                }
                p.to_vec()
            }
            None => (0..n).collect(),
        };
        let at = crate::page_count(&self.out)?;
        let mut labels = self.labels.clone();
        let mut has_labels = self.has_labels;
        crate::labels::collect_page_labels(src, &pages, at, &mut labels, &mut has_labels)?;
        let imported = import_pages_mapped(&mut self.out, src, &pages, at, self.field_conflicts, true)?;
        self.labels = labels;
        self.has_labels = has_labels;
        self.renamed_fields.extend(imported.renamed_fields);
        self.destinations.collect(src, &imported.page_map)?;
        let whole = pages.iter().collect::<HashSet<_>>().len() == n;
        self.tags.add(&mut self.out, src, &imported.page_map, &imported.objects, whole)?;
        if !pages.iter().copied().eq(0..n) {
            // The tags keep the source's order and tag a page listed twice only once: pages
            // reordered or repeated no longer follow them.
            self.tags.drop_claim();
        }
        if let Some(first) = imported.pages.first() {
            let outline = source_outline(src, imported.page_map);
            self.marks.push(Mark { title: title.to_string(), page: *first, outline });
        }
        // Attachments belong to the whole file: they come along with all of its pages, not with a
        // selection of them.
        if whole {
            collect_attachments(&mut self.out, src, &mut self.attachments)?;
        }
        let declared = crate::pdfx::PrintStandard::of(src);
        match self.standard.as_ref().map(|first| first.declared.same_as(&declared)) {
            Some(same) => self.agreed &= same,
            None => {
                let source = declared.declares_output_intents().then(|| src.clone());
                self.standard = Some(Standard { declared, objects: imported.objects, source });
            }
        }
        Ok(())
    }

    /// The combined document: the pages as added, the print standard of the first source when every
    /// source declares the same one, shared resources stored once, then the bookmarks and attachments.
    pub fn finish(self) -> Result<Document, OrganizeError> {
        self.finish_with_renames().map(|o| o.doc)
    }

    /// [`Combiner::finish`] reporting what the combine renamed.
    pub fn finish_with_renames(self) -> Result<CombineOutcome, OrganizeError> {
        let Combiner { mut out, marks, attachments, destinations, labels, has_labels, standard, agreed, renamed_fields, tags, .. } = self;
        let ua = tags.finish(&mut out, None)?;
        match standard.filter(|_| agreed) {
            Some(first) => crate::pdfx::carry(&mut out, first.source.as_ref(), &first.declared, first.objects, ua.as_ref())?,
            None => identify_ua(&mut out, ua.as_ref())?,
        }
        // Sources often share fonts, images and profiles (or are the same file): store them once.
        let all: Vec<ObjRef> = out.object_numbers().into_iter().map(|n| ObjRef::new(n, out.generation(n))).collect();
        crate::dedupe::dedupe_resources(&mut out, &all, false);
        crate::labels::finish_page_labels(&mut out, &labels, has_labels)?;
        add_outline(&mut out, &marks)?;
        set_attachments(&mut out, attachments)?;
        destinations.write(&mut out)?;
        Ok(CombineOutcome { doc: out, renamed_fields })
    }
}

/// Without a print standard the sources agree on, the PDF/UA identification `ua` the combined tags
/// still meet (see `tags`), declared in XMP metadata of its own.
fn identify_ua(out: &mut Document, ua: Option<&crate::pdfx::UaId>) -> Result<(), OrganizeError> {
    match ua {
        Some(_) => crate::pdfx::carry(out, None, &crate::pdfx::PrintStandard::default(), HashMap::new(), ua),
        None => Ok(()),
    }
}

/// One run of pages for [`combine_grouped`]: the file it comes from (`group`: runs with the same
/// group are one file split around, and give the same document), its title, the document, and
/// its pages (0-based, in that order; `None` for all of them).
pub type Run<'a> = (usize, &'a str, &'a Document, Option<&'a [usize]>);

/// Combine Files where a file's pages may be split into several runs with other files' pages
/// between them. Each file (group) is copied once, all its pages together, then the pages are put
/// in the runs' order: its links between its own pages and its form fields stay whole across its
/// runs, its attachments come along when its runs use all of its pages, and it gets one top-level
/// bookmark (the title of its first run) at its first page, its own bookmarks nested. Otherwise as [`combine_selected`] (print standard, shared resources).
pub fn combine_grouped(runs: &[Run<'_>]) -> Result<Document, OrganizeError> {
    combine_grouped_with(runs, FieldConflicts::Rename).map(|o| o.doc)
}

/// [`combine_grouped`] reporting what the conflict resolution renamed.
pub fn combine_grouped_with(runs: &[Run<'_>], conflicts: FieldConflicts) -> Result<CombineOutcome, OrganizeError> {
    // Each file's pages, in the order its runs list them, and each run's place in that list.
    struct File<'a> {
        title: &'a str,
        src: &'a Document,
        pages: Vec<usize>,
    }
    let mut files: Vec<(usize, File<'_>)> = Vec::new();
    let mut slices: Vec<(usize, usize, usize)> = Vec::with_capacity(runs.len());
    for (group, title, src, chosen) in runs {
        let at = match files.iter().position(|(g, _)| g == group) {
            Some(at) => at,
            None => {
                files.push((*group, File { title, src, pages: Vec::new() }));
                files.len() - 1
            }
        };
        let Some((_, file)) = files.get_mut(at) else { continue };
        let n = crate::page_count(file.src)?;
        let pages: Vec<usize> = match chosen {
            Some(p) => {
                if let Some(bad) = p.iter().find(|i| **i >= n) {
                    return Err(OrganizeError::NoSuchPage(*bad));
                }
                p.to_vec()
            }
            None => (0..n).collect(),
        };
        slices.push((at, file.pages.len(), pages.len()));
        file.pages.extend(pages);
    }
    // Before copying each file as a group, assign its copies their eventual run positions.
    let mut positions_by_file = vec![Vec::new(); files.len()];
    let mut next = 0;
    for &(file, _, len) in &slices {
        positions_by_file[file].extend(next..next + len);
        next += len;
    }
    let mut positions = HashMap::new();
    let mut out = Document::new_empty();
    let mut marks = Vec::new();
    let mut attachments = Vec::new();
    let mut destinations = Destinations::default();
    let mut copies: Vec<Vec<ObjRef>> = Vec::with_capacity(files.len());
    let mut renamed_fields = Vec::new();
    let mut standard: Option<(crate::pdfx::PrintStandard, &Document, HashMap<ObjRef, ObjRef>)> = None;
    let mut agreed = true;
    let mut tags = Tags::default();
    for ((_, file), ranks) in files.iter().zip(positions_by_file) {
        let at = crate::page_count(&out)?;
        let imported = import_pages_mapped(&mut out, file.src, &file.pages, at, conflicts, true)?;
        positions.extend(imported.pages.iter().copied().zip(ranks));
        copies.push(imported.pages.clone());
        renamed_fields.extend(imported.renamed_fields);
        destinations.collect_ranked(file.src, &imported.page_map, &positions)?;
        let n = crate::page_count(file.src)?;
        let whole = file.pages.iter().collect::<HashSet<_>>().len() == n;
        tags.add(&mut out, file.src, &imported.page_map, &imported.objects, whole)?;
        if !file.pages.iter().copied().eq(0..n) {
            // The tags keep the file's order and tag a page listed twice only once: its runs'
            // pages, reordered or repeated, no longer follow them.
            tags.drop_claim();
        }
        if let Some(first) = imported.pages.first() {
            marks.push(Mark { title: file.title.to_string(), page: *first, outline: source_outline(file.src, imported.page_map) });
        }
        // Attachments come along with all of a file's pages, not with a selection of them.
        if whole {
            collect_attachments(&mut out, file.src, &mut attachments)?;
        }
        let declared = crate::pdfx::PrintStandard::of(file.src);
        match &standard {
            None => standard = Some((declared, file.src, imported.objects)),
            Some((first, _, _)) => agreed &= first.same_as(&declared),
        }
    }
    // The pages in the runs' order. A file's first run comes before its others, and its pages
    // were copied in run order, so its bookmark (its first copied page) is its first page shown.
    let mut order: Vec<(ObjRef, Dict)> = Vec::new();
    let mut labels = Vec::new();
    let mut has_labels = false;
    // Split tags only where the visible runs differ from file order. Adjacent runs of one
    // file remain one logical unit, including when an empty run lies between them.
    let mut runs_of: Vec<usize> = slices.iter().filter(|(_, _, len)| *len > 0).map(|(file, _, _)| *file).collect();
    runs_of.dedup();
    let mut run_of_page = (!runs_of.windows(2).all(|w| matches!(w, [a, b] if a < b))).then(HashMap::new);
    let mut last_file = None;
    let mut index = 0usize;
    for (file, start, len) in slices {
        let end = start.saturating_add(len);
        let at = order.len();
        let run = copies.get(file).and_then(|c| c.get(start..end)).unwrap_or_default();
        if let Some(by_page) = &mut run_of_page
            && !run.is_empty()
        {
            if last_file != Some(file) {
                index = index.saturating_add(1);
                last_file = Some(file);
            }
            by_page.extend(run.iter().map(|page| (*page, index)));
        }
        order.extend(run.iter().map(|r| (*r, Dict::new())));
        if let Some((_, f)) = files.get(file)
            && let Some(pages) = f.pages.get(start..end)
        {
            crate::labels::collect_page_labels(f.src, pages, at, &mut labels, &mut has_labels)?;
        }
    }
    rebuild(&mut out, &order)?;
    let ua = tags.finish(&mut out, run_of_page.as_ref())?;
    match standard.filter(|_| agreed) {
        Some((declared, src, objects)) => crate::pdfx::carry(&mut out, Some(src), &declared, objects, ua.as_ref())?,
        None => identify_ua(&mut out, ua.as_ref())?,
    }
    let all: Vec<ObjRef> = out.object_numbers().into_iter().map(|n| ObjRef::new(n, out.generation(n))).collect();
    crate::dedupe::dedupe_resources(&mut out, &all, false);
    crate::labels::finish_page_labels(&mut out, &labels, has_labels)?;
    add_outline(&mut out, &marks)?;
    set_attachments(&mut out, attachments)?;
    destinations.write(&mut out)?;
    Ok(CombineOutcome { doc: out, renamed_fields })
}
