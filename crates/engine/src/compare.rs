//! Compare files: the text differences between two open documents, a report, and the
//! differences marked as comments in the newer one.

use std::collections::HashMap;
use std::sync::Arc;

use pdfcraft_cos::ObjRef;

pub use pdfcraft_compare::{Change, Comparison, Kind, Side};
// How far Office export reads into form XObjects; `OfficeExport::truncated_pages` lists the pages
// that draw more.
pub use pdfcraft_edit::{MAX_FORM_DEPTH, MAX_FORM_VISITS};

use crate::{DocId, Edit, EditError, Markup, NewAnnotation, NoteIcon, Session, Shape};

/// Most bytes of encoded pictures one Office export prepares, counting each image object once
/// (the Word and PowerPoint writers keep at most 512 MiB of them as well).
pub const MAX_EXPORT_IMAGE_BYTES: usize = 512 << 20;

/// One page of a visual compare ([`Session::compare_visual_pages`]).
#[derive(Clone, Debug, PartialEq)]
pub struct VisualPage {
    /// 0-based page of the newer document.
    pub page: usize,
    /// 0-based page of the older document it was compared with.
    pub old_page: usize,
    /// Where the newer page looks different, as user-space boxes in the newer document.
    pub regions: Vec<[f64; 4]>,
    /// How alike the two renderings look ([`pdfcraft_compare::structural_similarity`]): 1 for
    /// the same picture, lower the more they differ. `None` when the page was not compared: a
    /// render failed or the two pages render at different sizes.
    pub similarity: Option<f64>,
}

/// Acrobat's compare colours: replaced blue, inserted green, deleted red.
pub fn colour(kind: Kind) -> crate::Rgb {
    match kind {
        Kind::Replaced => [0.2, 0.45, 0.95],
        Kind::Inserted => [0.2, 0.75, 0.3],
        Kind::Deleted => [0.9, 0.25, 0.25],
    }
}

/// Merge word boxes into rectangles, keeping each rectangle on a single page. Rectangles are
/// never merged across a page boundary, so a change that spans pages keeps one rectangle per
/// page instead of attaching later-page rectangles to the first page.
fn rects_for_words(words: &[pdfcraft_compare::Word]) -> (Vec<[f64; 4]>, Vec<usize>) {
    let mut out: Vec<[f64; 4]> = Vec::new();
    let mut pages: Vec<usize> = Vec::new();
    for w in words {
        let r = w.rect;
        if let Some(last) = out.last_mut() {
            let last_page = pages.last().copied().unwrap_or(w.page);
            if last_page == w.page
                && (last[1] - r[1]).abs() < (r[3] - r[1]).max(1.0) * 0.5
                && r[0] - last[2] < (r[3] - r[1]).max(4.0) * 2.0
                && r[0] >= last[0] - 1.0
            {
                last[0] = last[0].min(r[0]);
                last[1] = last[1].min(r[1]);
                last[2] = last[2].max(r[2]);
                last[3] = last[3].max(r[3]);
                continue;
            }
        }
        out.push(r);
        pages.push(w.page);
    }
    (out, pages)
}

/// The page of the newer document that goes with page `old_page` of the older one.
fn new_page_of(matching: &[Option<usize>], old_page: usize) -> Option<usize> {
    matching.iter().position(|page| *page == Some(old_page))
}

/// For each page of the older document, the page of the newer one whose comparison reads it: the one
/// it goes with. A page that goes with none was deleted, or has become another: the pages between two
/// that go together are taken in order, and a deleted one is read with the page before it, or with the
/// first. So every older page is read with exactly one newer page.
fn read_with(matching: &[Option<usize>], old_pages: usize) -> Vec<usize> {
    let mut out = vec![0; old_pages];
    let (mut old_from, mut new_from) = (0, 0);
    let pairs = matching.iter().enumerate().filter_map(|(new, old)| old.map(|old| (old, new)));
    for (old_to, new_to) in pairs.chain([(old_pages, matching.len())]) {
        for (k, page) in (old_from..old_to).enumerate() {
            let between = new_to.saturating_sub(new_from);
            out[page] = if between == 0 { new_from.saturating_sub(1) } else { new_from + k.min(between - 1) };
        }
        if let Some(page) = out.get_mut(old_to) {
            *page = new_to;
        }
        (old_from, new_from) = (old_to + 1, new_to + 1);
    }
    out
}

/// The words of two documents and which of their pages go together.
struct Pairing {
    old_words: Vec<pdfcraft_compare::Word>,
    new_words: Vec<pdfcraft_compare::Word>,
    /// For each page of the newer document, the page of the older one it goes with.
    matching: Vec<Option<usize>>,
    /// For each page of the older document, [`read_with`].
    read_with: Vec<usize>,
    /// The crop box of each page of the newer document.
    crops: Vec<[f64; 4]>,
}

impl Pairing {
    fn new(old: &crate::Document, new: &crate::Document) -> Self {
        let (old_words, new_words) = (old.words(), new.words());
        let old_pages = old.info.pages.len();
        let matching = pdfcraft_compare::matching_pages(&old_words, old_pages, &new_words, new.info.pages.len());
        let read_with = read_with(&matching, old_pages);
        let crops = new.info.pages.iter().map(|info| info.crop.map(f64::from)).collect();
        Pairing { old_words, new_words, matching, read_with, crops }
    }

    /// The words on the 0-based `pages` of the newer document and on the pages of the older one read
    /// with them (every page when empty). A selected number past the newer document's last page is the
    /// older document's page with that number.
    fn words_on(&self, pages: &[usize]) -> (Vec<pdfcraft_compare::Word>, Vec<pdfcraft_compare::Word>) {
        if pages.is_empty() {
            return (self.old_words.clone(), self.new_words.clone());
        }
        let count = self.matching.len();
        let mut chosen = vec![false; count.max(self.read_with.len())];
        for &page in pages {
            if let Some(chosen) = chosen.get_mut(page) {
                *chosen = true;
            }
        }
        let is = |page: usize| chosen.get(page).copied().unwrap_or(false);
        let old_is = |page: usize| self.read_with.get(page).is_some_and(|&with| is(with)) || page >= count && is(page);
        let on = |words: &[pdfcraft_compare::Word], wanted: &dyn Fn(usize) -> bool| words.iter().filter(|w| wanted(w.page)).cloned().collect();
        (on(&self.old_words, &old_is), on(&self.new_words, &is))
    }

    /// The differences between `old_words` and `new_words`, each on the pages that go together.
    fn compare(&self, old_words: &[pdfcraft_compare::Word], new_words: &[pdfcraft_compare::Word]) -> Comparison {
        let mut c = pdfcraft_compare::compare(old_words, new_words);
        for ch in &mut c.changes {
            // Deleted text belongs on the page that goes with the old one, where the text was. With
            // none, it stays by the word next to it, or else goes on the page with its number or the
            // newer document's last page, at its top left.
            if ch.new.rects.is_empty() {
                let matched = new_page_of(&self.matching, ch.old.page);
                if let Some(page) = matched.filter(|page| *page != ch.new.page || ch.new.near.is_none()) {
                    (ch.new.page, ch.new.last_page) = (page, page);
                    ch.new.near = ch.old.rects.first().copied();
                } else if ch.new.near.is_none() {
                    let page = ch.old.page.min(self.crops.len().saturating_sub(1));
                    (ch.new.page, ch.new.last_page) = (page, page);
                    ch.new.near = if ch.old.page == page { ch.old.rects.first().copied() } else { None };
                }
                if ch.new.near.is_none() {
                    ch.new.near = self.crops.get(ch.new.page).copied();
                }
            }
            // The same for inserted text in the older document.
            if ch.old.rects.is_empty() {
                let matched = self.matching.get(ch.new.page).copied().flatten();
                if let Some(page) = matched.filter(|page| *page != ch.old.page || ch.old.near.is_none()) {
                    (ch.old.page, ch.old.last_page) = (page, page);
                    ch.old.near = ch.new.rects.first().copied();
                } else if ch.old.near.is_none() {
                    let before = self.matching.iter().take(ch.new.page).rev().find_map(|page| *page).unwrap_or(0);
                    (ch.old.page, ch.old.last_page) = (before, before);
                    ch.old.near = ch.new.rects.first().copied();
                }
            }
        }
        c
    }
}

fn rects_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

/// The first run of `text`'s words at or after `from` that reads as `text` and, for a change
/// with a position, sits where the change was found: on its page and inside its rectangles (or
/// its anchor). `None` when the document holds no such run.
fn find_run(words: &[pdfcraft_compare::Word], text: &str, from: usize, page: usize, rects: &[[f64; 4]], near: Option<[f64; 4]>) -> Option<usize> {
    let wanted: Vec<&str> = text.split_whitespace().collect();
    let count = wanted.len();
    if count == 0 || count > words.len() || from > words.len() - count {
        return None;
    }
    let positional = !rects.is_empty() || near.is_some();
    (from..=words.len() - count).find(|&start| {
        let run = &words[start..start + count];
        run.iter().zip(&wanted).all(|(word, text)| word.text == *text)
            && run[0].page == page
            && (!positional
                || if rects.is_empty() {
                    near.is_some_and(|anchor| rects_overlap(run[0].rect, anchor))
                } else {
                    run.iter().all(|word| rects.iter().any(|rect| rects_overlap(word.rect, *rect)))
                })
    })
}

impl crate::Document {
    /// Standards ▸ Verify PDF/A: the rules the document breaks for `level`.
    ///
    /// The checks read the object graph. A document whose objects could not be read (opened
    /// read-only) was not checked, so it is an error rather than an empty list: no problems found
    /// must not be said of a file nobody looked at (ISO 19005-2 clause 6 rules are about the file's
    /// objects).
    pub fn pdfa_verify(&self, level: pdfcraft_preflight::Level) -> Result<Vec<pdfcraft_preflight::Issue>, EditError> {
        let editor = self.editor.as_ref().ok_or_else(|| {
            let why = self.read_only_reason.as_deref().unwrap_or("its structure could not be read");
            EditError::Invalid(format!("the document's objects could not be read ({why}), so it was not checked for {}", level.label()))
        })?;
        Ok(pdfcraft_preflight::verify(&editor.cos, level))
    }

    /// The standards the document declares (Standards panel).
    pub fn standards(&self) -> pdfcraft_preflight::Declared {
        self.editor.as_ref().map(|e| pdfcraft_preflight::declared(&e.cos)).unwrap_or_default()
    }

    /// The PDF/A level, PDF/UA part and PDF/X the document declares: all three need every font
    /// embedded, so a copy with fonts unembedded may no longer meet them. An output intent that
    /// is not a PDF/X one does not need them.
    pub fn standards_needing_fonts(&self) -> Vec<String> {
        let declared = self.standards();
        let pdfa = declared.pdfa.map(|(part, level)| format!("PDF/A-{part}{}", level.to_lowercase()));
        let pdfua = declared.pdfua.map(|part| format!("PDF/UA-{part}"));
        let pdfx = declared.pdfx.then(|| "PDF/X".to_string());
        [pdfa, pdfua, pdfx].into_iter().flatten().collect()
    }

    /// Every word of the document in reading order, with page and box.
    pub fn words(&self) -> Vec<pdfcraft_compare::Word> {
        let config = pdfcraft_render::RenderConfig { password: self.password.as_deref().map(Arc::from), ..Default::default() };
        let mut r = pdfcraft_render::PageRenderer::new(self.bytes.clone(), config);
        let mut out = Vec::new();
        for (page, info) in self.info.pages.iter().enumerate() {
            let res = r.render(pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
            if let Some(t) = res.text {
                out.extend(crate::js::page_words(&t, info).into_iter().map(|(text, rect)| pdfcraft_compare::Word { text, page, rect }));
            }
        }
        out
    }
}

impl Session {
    /// Compare files: the text differences from document `old` to document `new`. The result
    /// carries both documents' text, so both must allow copying it.
    pub fn compare(&self, old: DocId, new: DocId) -> Result<Comparison, EditError> {
        self.compare_pages(old, new, &[])
    }

    /// [`Session::compare`], restricted to the 0-based `pages` of `new` and the pages of `old` that
    /// go with them (every page when empty): words on other pages take no part in the diff.
    pub fn compare_pages(&self, old: DocId, new: DocId, pages: &[usize]) -> Result<Comparison, EditError> {
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        a.check_copying()?;
        b.check_copying()?;
        let pairing = Pairing::new(a, b);
        let (old_words, new_words) = pairing.words_on(pages);
        Ok(pairing.compare(&old_words, &new_words))
    }

    /// [`Session::compare_pages`] and [`Session::compare_visual_pages`] of the same pages, reading the
    /// documents' text once for both.
    pub fn compare_text_and_looks(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize]) -> Result<(Comparison, Vec<VisualPage>), EditError> {
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        a.check_copying()?;
        b.check_copying()?;
        let pairing = Pairing::new(a, b);
        let (old_words, new_words) = pairing.words_on(pages);
        Ok((pairing.compare(&old_words, &new_words), looks(a, b, &pairing.matching, dpi, pages, true)))
    }

    /// Visual compare: regions where a page of `new` looks different from the page of `old` it goes
    /// with ([`pdfcraft_compare::matching_pages`]), rendered at `dpi`, as (page, user-space box in
    /// `new`). Every page of `new` is compared when `pages` is empty, otherwise only the selected
    /// pages are rendered. A page that goes with none of `old` is not compared.
    pub fn compare_visual(&self, old: DocId, new: DocId, dpi: f32) -> Result<Vec<(usize, [f64; 4])>, EditError> {
        self.compare_visual_on_pages(old, new, dpi, &[])
    }

    /// [`Session::compare_visual`] of the 0-based `pages` of `new` only (every page when empty):
    /// pages not selected are skipped before any of them is rendered.
    pub fn compare_visual_on_pages(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize]) -> Result<Vec<(usize, [f64; 4])>, EditError> {
        let pages = self.looks_of(old, new, dpi, pages, false)?;
        Ok(pages.into_iter().flat_map(|p| p.regions.into_iter().map(move |r| (p.page, r))).collect())
    }

    /// [`Session::compare_visual_on_pages`] page by page, with each page's structural
    /// similarity: one entry for every selected page that goes with one of `old`, in order.
    pub fn compare_visual_pages(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize]) -> Result<Vec<VisualPage>, EditError> {
        self.looks_of(old, new, dpi, pages, true)
    }

    fn looks_of(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize], score: bool) -> Result<Vec<VisualPage>, EditError> {
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        let matching = pdfcraft_compare::matching_pages(&a.words(), a.info.pages.len(), &b.words(), b.info.pages.len());
        Ok(looks(a, b, &matching, dpi, pages, score))
    }

    /// The compare report as a new PDF (not opened).
    pub fn compare_report(&self, old: DocId, new: DocId) -> Result<Arc<Vec<u8>>, EditError> {
        self.compare_report_of(old, new, &[])
    }

    /// [`Session::compare_report`] of the changes on `pages` ([`Session::compare_pages`]).
    pub fn compare_report_of(&self, old: DocId, new: DocId, pages: &[usize]) -> Result<Arc<Vec<u8>>, EditError> {
        let c = self.compare_pages(old, new, pages)?;
        let name = |id| self.get(id).map(|d| d.name.clone()).unwrap_or_default();
        self.create_report("Compare Report", &pdfcraft_compare::report(&c, &name(old), &name(new)))
    }

    /// Mark the differences in `new` as comments: highlights over replaced and inserted text
    /// (blue, green) and a note where text was deleted (red), authored "Compare". One undoable
    /// step; returns how many comments were added.
    pub fn mark_differences(&mut self, old: DocId, new: DocId) -> Result<usize, EditError> {
        self.mark_differences_of(old, new, &[])
    }

    /// [`Session::mark_differences`] of the changes on `pages` ([`Session::compare_pages`]).
    pub fn mark_differences_of(&mut self, old: DocId, new: DocId, pages: &[usize]) -> Result<usize, EditError> {
        let edits = self.pairing(old, new)?.marks(pages);
        self.add_marks(new, edits)
    }

    /// [`Session::mark_differences_of`] one page of `pages` at a time (every page of `new` when empty),
    /// so that words repeated on another page are not taken for the changed ones. One undoable step for
    /// each page marked.
    pub fn mark_differences_by_page(&mut self, old: DocId, new: DocId, pages: &[usize]) -> Result<usize, EditError> {
        let pairing = self.pairing(old, new)?;
        let count = pairing.matching.len();
        let targets: Vec<usize> = if pages.is_empty() {
            (0..count).collect()
        } else {
            // A page only the older document has may be read with one that is selected too.
            let read = |page: &usize| *page >= count && pairing.read_with.get(*page).is_some_and(|with| pages.contains(with));
            pages.iter().copied().filter(|page| !read(page)).collect()
        };
        let mut marked = 0;
        for page in targets {
            let edits = pairing.marks(&[page]);
            marked += self.add_marks(new, edits)?;
        }
        Ok(marked)
    }

    fn pairing(&self, old: DocId, new: DocId) -> Result<Pairing, EditError> {
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        a.check_copying()?;
        b.check_copying()?;
        Ok(Pairing::new(a, b))
    }

    fn add_marks(&mut self, new: DocId, edits: Vec<Edit>) -> Result<usize, EditError> {
        let n = edits.len();
        if n > 0 {
            self.apply(new, Edit::Batch { label: "Mark differences".into(), edits })?;
        }
        Ok(n)
    }
}

/// The visual compare of `pages` of `b` with the pages of `a` they go with, scoring each page's
/// similarity only when `score` is set.
fn looks(a: &crate::Document, b: &crate::Document, matching: &[Option<usize>], dpi: f32, pages: &[usize], score: bool) -> Vec<VisualPage> {
    let renderer = |d: &crate::Document| {
        pdfcraft_render::PageRenderer::new(
            d.bytes.clone(),
            pdfcraft_render::RenderConfig { password: d.password.as_deref().map(Arc::from), ..Default::default() },
        )
    };
    let (mut ra, mut rb) = (renderer(a), renderer(b));
    let scale = dpi.clamp(18.0, 150.0) / 72.0;
    let mut out = Vec::new();
    for ((page, info), old_page) in b.info.pages.iter().enumerate().zip(matching.iter().copied()) {
        let Some(old_page) = old_page.filter(|_| pages.is_empty() || pages.contains(&page)) else { continue };
        let request = |page| pdfcraft_render::RenderRequest { page, scale, ..Default::default() };
        let (x, y) = (ra.render(request(old_page)), rb.render(request(page)));
        let mut entry = VisualPage { page, old_page, regions: Vec::new(), similarity: None };
        if x.error.is_none() && y.error.is_none() {
            let (x, y) = ((&x.rgba[..], x.width, x.height), (&y.rgba[..], y.width, y.height));
            entry.similarity = if score { pdfcraft_compare::structural_similarity(x, y) } else { None };
            let s = y.1 as f32 / info.width.max(1e-3);
            for r in pdfcraft_compare::visual_regions(y, x, 24) {
                let p = info.view_to_user(r[0] as f32 / s, r[1] as f32 / s);
                let q = info.view_to_user(r[2] as f32 / s, r[3] as f32 / s);
                entry.regions.push([p[0].min(q[0]) as f64, p[1].min(q[1]) as f64, p[0].max(q[0]) as f64, p[1].max(q[1]) as f64]);
            }
        }
        out.push(entry);
    }
    out
}

impl Pairing {
    /// The comments that mark the differences on `pages`.
    fn marks(&self, pages: &[usize]) -> Vec<Edit> {
        let (old_words, new_words) = self.words_on(pages);
        let c = self.compare(&old_words, &new_words);
        // `compare` groups consecutive edits into one `Change`, and a change's new-side
        // words are a contiguous run of `new_words` with unchanged words between changes.
        // Track where the next run may start instead of counting only changed words, so
        // unchanged words before a change are not mistaken for its words.
        let mut new_search_from = 0usize;
        let mut old_search_from = 0usize;
        let mut edits = Vec::new();
        for ch in &c.changes {
            let color = colour(ch.kind);
            let contents = match ch.kind {
                Kind::Replaced => format!("Replaced: \"{}\" with \"{}\"", ch.old.text, ch.new.text),
                Kind::Inserted => format!("Inserted: \"{}\"", ch.new.text),
                Kind::Deleted => format!("Deleted: \"{}\"", ch.old.text),
            };
            // `compare` groups consecutive edits into one `Change`, and a change's new-side
            // words are a contiguous run of `new_words` with unchanged words between changes:
            // search on from the previous change's end first, then from the start.
            let new_slice = match find_run(&new_words, &ch.new.text, new_search_from, ch.new.page, &ch.new.rects, ch.new.near)
                .or_else(|| find_run(&new_words, &ch.new.text, 0, ch.new.page, &ch.new.rects, ch.new.near))
            {
                Some(start) => {
                    let count = ch.new.text.split_whitespace().count();
                    new_search_from = (start + count).min(new_words.len());
                    &new_words[start..start + count]
                }
                // The change's words aren't in the document as words (spacing, ligatures): the
                // rectangles the diff found are used as they are.
                None => &new_words[0..0],
            };

            let old_word_count = ch.old.text.split_whitespace().count();
            let mut old_slice = None;
            if old_word_count > 0 && old_word_count <= old_words.len() {
                let found = find_run(&old_words, &ch.old.text, old_search_from, ch.old.page, &ch.old.rects, ch.old.near)
                    .or_else(|| find_run(&old_words, &ch.old.text, 0, ch.old.page, &ch.old.rects, ch.old.near));
                if let Some(start) = found {
                    old_search_from = (start + old_word_count).min(old_words.len());
                    if ch.kind == Kind::Deleted {
                        old_slice = Some(&old_words[start..start + old_word_count]);
                    }
                }
            }

            if ch.kind == Kind::Deleted {
                // The old pages the text was on, each with the box of its first word there when known.
                let mut places: Vec<(usize, Option<[f64; 4]>)> = Vec::new();
                match old_slice {
                    Some(slice) => {
                        for w in slice {
                            if !places.iter().any(|(page, _)| *page == w.page) {
                                places.push((w.page, Some(w.rect)));
                            }
                        }
                    }
                    None => {
                        let span = ch.old.page..=ch.old.last_page.max(ch.old.page);
                        places.extend(span.filter(|page| old_words.iter().any(|w| w.page == *page)).map(|page| (page, None)));
                    }
                }
                let mut notes: Vec<(usize, [f64; 2])> = Vec::new();
                for (old_page, rect) in places {
                    // On the page that goes with the old one, or where the text would be when none does.
                    let (page, near) = match new_page_of(&self.matching, old_page) {
                        Some(page) => (page, rect.or_else(|| new_words.iter().find(|w| w.page == page).map(|w| w.rect))),
                        None => (ch.new.page, ch.new.near),
                    };
                    let Some(r) = near.or_else(|| self.crops.get(page).copied()) else { continue };
                    let at = [r[0], r[3]];
                    if notes.contains(&(page, at)) {
                        continue;
                    }
                    notes.push((page, at));
                    let shape = Shape::Note { at, icon: NoteIcon::Note };
                    let mut style = crate::Style::default_for(&shape);
                    style.color = color;
                    edits.push(Edit::AddAnnotation(NewAnnotation { page, shape, style, contents: contents.clone(), author: "Compare".into() }));
                }
                continue;
            }
            if ch.new.rects.is_empty() {
                let Some(r) = ch.new.near else { continue };
                let shape = Shape::Note { at: [r[0], r[3]], icon: NoteIcon::Note };
                let mut style = crate::Style::default_for(&shape);
                style.color = color;
                edits.push(Edit::AddAnnotation(NewAnnotation { page: ch.new.page, shape, style, contents, author: "Compare".into() }));
                continue;
            }
            // A change can span several pages, and its rectangles keep their own pages. Re-derive
            // the rectangles from the change's words so later-page rectangles are not attached to
            // the first page or lost.
            let (rects, rect_pages) = rects_for_words(new_slice);
            let (rects, rect_pages) =
                if rects.is_empty() { (ch.new.rects.clone(), vec![ch.new.page; ch.new.rects.len()]) } else { (rects, rect_pages) };
            let mut pages_in_order: Vec<usize> = Vec::new();
            for page in &rect_pages {
                if !pages_in_order.contains(page) {
                    pages_in_order.push(*page);
                }
            }
            for page in pages_in_order {
                let rects: Vec<[f64; 4]> = rects.iter().zip(&rect_pages).filter(|(_, p)| **p == page).map(|(r, _)| *r).collect();
                let shape = Shape::TextMarkup {
                    kind: Markup::Highlight,
                    quads: rects.iter().map(|r| [r[0], r[3], r[2], r[3], r[0], r[1], r[2], r[1]]).collect(),
                };
                let mut style = crate::Style::default_for(&shape);
                style.color = color;
                edits.push(Edit::AddAnnotation(NewAnnotation { page, shape, style, contents: contents.clone(), author: "Compare".into() }));
            }
        }
        edits
    }
}

/// Export a PDF ▸ Word, PowerPoint, HTML or RTF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeFormat {
    Docx,
    Pptx,
    Html,
    /// CSS-free HTML that preserves text and inline images but drops colours and layout styling.
    HtmlSimple,
    Rtf,
    Markdown,
}

impl OfficeFormat {
    pub fn extension(self) -> &'static str {
        match self {
            OfficeFormat::Docx => "docx",
            OfficeFormat::Pptx => "pptx",
            OfficeFormat::Html => "html",
            OfficeFormat::HtmlSimple => "html",
            OfficeFormat::Rtf => "rtf",
            OfficeFormat::Markdown => "md",
        }
    }

    pub fn from_extension(ext: &str) -> Option<OfficeFormat> {
        match ext.to_ascii_lowercase().as_str() {
            "docx" => Some(OfficeFormat::Docx),
            "pptx" => Some(OfficeFormat::Pptx),
            "html" | "htm" => Some(OfficeFormat::Html),
            "rtf" => Some(OfficeFormat::Rtf),
            "md" | "markdown" => Some(OfficeFormat::Markdown),
            _ => None,
        }
    }
}

/// A Word, PowerPoint, HTML, RTF or Markdown export ([`crate::Document::export_office_checked`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OfficeExport {
    /// The exported file.
    pub bytes: Vec<u8>,
    /// Pages (0-based) that draw forms nested deeper than [`MAX_FORM_DEPTH`] or more of them
    /// than [`MAX_FORM_VISITS`], or pictures past [`MAX_EXPORT_IMAGE_BYTES`] or past what one export
    /// may decode: export stops reading there to stay bounded on hostile files, so the text and images of those forms, or
    /// those pictures, are missing from `bytes`. RTF also lists the pages that lost a picture to
    /// its own limits (it repeats a picture's data at every placement) or one whose rotation it
    /// couldn't bake in; their other content is kept. A picture no format can encode (a JPX image,
    /// say) is left out of every format without being listed.
    pub truncated_pages: Vec<usize>,
}

/// An image object prepared for Office export: its file extension and encoded bytes, or why it is
/// left out (`Err(true)`: past [`MAX_EXPORT_IMAGE_BYTES`], or what the export may decode;
/// `Err(false)`: it can't be encoded).
type PreparedImage = Result<(&'static str, Arc<[u8]>), bool>;

/// Displayed points per user-space unit on `info`'s page (`/UserUnit`), 1 when the page has no
/// usable size.
pub(crate) fn display_unit(info: &pdfcraft_render::PageInfo) -> f64 {
    let crop_width = f64::from(info.crop[2] - info.crop[0]);
    let display_width = f64::from(if info.rotation.is_multiple_of(180) { info.width } else { info.height });
    if crop_width > 0.0 && crop_width.is_finite() && display_width.is_finite() { display_width / crop_width } else { 1.0 }
}

/// Bold and italic as a font's name says them (`Arial-BoldItalicMT`).
pub(crate) fn weight_and_slant(base_font: &str) -> (bool, bool) {
    let f = base_font.to_ascii_lowercase();
    (f.contains("bold") || f.contains("black") || f.contains("heavy"), f.contains("italic") || f.contains("oblique"))
}

impl crate::Document {
    /// The pages as paragraphs and images (for Word, HTML and RTF export), including what
    /// form XObjects draw.
    pub fn export_pages(&self) -> Vec<pdfcraft_export::Page> {
        self.export_pages_checked(true, MAX_EXPORT_IMAGE_BYTES).0
    }

    /// [`Self::export_pages`], and the pages whose forms were left partly unread or whose
    /// pictures went past `image_budget` bytes ([`OfficeExport::truncated_pages`]). Without
    /// `images` no picture is prepared.
    pub(crate) fn export_pages_checked(&self, images: bool, image_budget: usize) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        let Some(editor) = self.editor.as_ref() else { return (Vec::new(), Vec::new()) };
        self.export_pages_within(images, image_budget, &mut pdfcraft_cos::ImageBudget::new(&editor.cos))
    }

    /// [`Self::export_pages_checked`], its pictures decoded within `image_work`, which is shared
    /// by the whole export: a picture past it is left out like one past `image_budget`.
    pub(crate) fn export_pages_within(
        &self,
        images: bool,
        image_budget: usize,
        image_work: &mut pdfcraft_cos::ImageBudget,
    ) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        let Some(cos) = self.editor.as_ref().map(|e| &e.cos) else { return (Vec::new(), Vec::new()) };
        let mut truncated = Vec::new();
        // Each image object is encoded once and shared by every place that draws it.
        let mut encoded: HashMap<ObjRef, PreparedImage> = HashMap::new();
        let mut masks = pdfcraft_create::Masks::default();
        let mut image_bytes = image_budget;
        let pages = self
            .info
            .pages
            .iter()
            .enumerate()
            .map(|(i, info)| {
                // Export uses the visible page in points, y up. Raw PDF coordinates include
                // CropBox offsets and precede /Rotate and /UserUnit.
                let visible_rect = |r: [f64; 4]| {
                    let a = info.user_to_view(r[0] as f32, r[1] as f32);
                    let b = info.user_to_view(r[2] as f32, r[3] as f32);
                    [a[0].min(b[0]) as f64, (info.height - a[1].max(b[1])) as f64, a[0].max(b[0]) as f64, (info.height - a[1].min(b[1])) as f64]
                };
                let unit = display_unit(info);
                let reading = pdfcraft_edit::reading_blocks_checked(cos, i).unwrap_or_default();
                let forms_unread = reading.truncated;
                let blocks = reading
                    .blocks
                    .into_iter()
                    .filter(|b| !b.text.trim().is_empty())
                    .map(|b| {
                        let (bold, italic) = weight_and_slant(&b.base_font);
                        // `text` is trimmed; the editor text keeps the source's own spaces.
                        let space_around = [b.editor_text.starts_with(char::is_whitespace), b.editor_text.ends_with(char::is_whitespace)];
                        pdfcraft_export::Block {
                            space_around,
                            text: b.text,
                            rect: visible_rect(b.rect),
                            size: b.size * unit,
                            bold,
                            // Or as reading tells it: by the face's name or italic angle, or letters its matrix leans.
                            italic: b.italic || italic,
                            color: b.color,
                            rotation: b.rotation - f64::from(info.rotation),
                        }
                    })
                    .collect();
                let placed = if images { pdfcraft_edit::reading_images(cos, i).unwrap_or_default() } else { Vec::new() };
                let mut over_budget = false;
                let images = placed
                    .iter()
                    .filter_map(|im| {
                        let object = im.object?;
                        let prepared = encoded.entry(object).or_insert_with(|| {
                            let refused = image_work.refused();
                            let (ext, bytes) = pdfcraft_create::image_file_reusing(cos, object, &mut *image_work, &mut masks)
                                .map_err(|_| image_work.refused() > refused)?;
                            image_bytes = image_bytes.checked_sub(bytes.len()).ok_or(true)?;
                            Ok((if ext == "jpg" { "jpg" } else { "png" }, Arc::from(bytes)))
                        });
                        over_budget |= matches!(prepared, Err(true));
                        let (ext, bytes) = prepared.clone().ok()?;
                        Some(pdfcraft_export::Image {
                            ext,
                            bytes,
                            rect: visible_rect(im.rect),
                            size: [im.matrix[0].hypot(im.matrix[1]) * unit, im.matrix[2].hypot(im.matrix[3]) * unit],
                            rotation: im.matrix[1].atan2(im.matrix[0]).to_degrees() - f64::from(info.rotation),
                        })
                    })
                    .collect();
                if forms_unread || over_budget {
                    truncated.push(i);
                }
                // The page colour (Edit a PDF ▸ Background, a producer's page fill) for formats that keep one.
                let background = pdfcraft_edit::page_background(cos, i).ok().flatten();
                // The ruled lines tell a drawn table from text that merely lines up (#5149).
                let rules = pdfcraft_edit::page_rules(cos, i).unwrap_or_default().into_iter().map(visible_rect).collect();
                pdfcraft_export::Page { width: info.width as f64, height: info.height as f64, blocks, images, background, rules }
            })
            .collect();
        (pages, truncated)
    }

    /// The document as a Word, PowerPoint, HTML or RTF file.
    pub fn export_office(&self, format: OfficeFormat) -> Vec<u8> {
        self.export_office_checked(format).bytes
    }

    /// [`Self::export_office`], and the pages whose text it had to leave out
    /// ([`OfficeExport::truncated_pages`]).
    pub fn export_office_checked(&self, format: OfficeFormat) -> OfficeExport {
        // Markdown leaves pictures out.
        let (pages, mut truncated_pages) = self.export_pages_checked(!matches!(format, OfficeFormat::Markdown), MAX_EXPORT_IMAGE_BYTES);
        let title = self.info.title.clone().unwrap_or_else(|| self.name.trim_end_matches(".pdf").to_string());
        // Word and HTML name the document's language (`/Lang`), so spelling is checked in it.
        let language = self.initial_view().language;
        let bytes = match format {
            OfficeFormat::Docx => pdfcraft_export::docx_with_language(&pages, &title, language.as_deref()),
            OfficeFormat::Pptx => pdfcraft_export::pptx(&pages, &title),
            OfficeFormat::Html => pdfcraft_export::html_with_language(&pages, &title, language.as_deref()).into_bytes(),
            OfficeFormat::HtmlSimple => pdfcraft_export::html_simple_with_language(&pages, &title, language.as_deref()).into_bytes(),
            OfficeFormat::Rtf => {
                let (rtf, omitted) = pdfcraft_export::rtf_with_title_checked(&pages, &title);
                truncated_pages.extend(omitted);
                truncated_pages.sort_unstable();
                truncated_pages.dedup();
                rtf.into_bytes()
            }
            OfficeFormat::Markdown => pdfcraft_export::markdown(&pages).into_bytes(),
        };
        OfficeExport { bytes, truncated_pages }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_differences_marks_each_occurrence() {
        let build = |second: &str| -> Vec<u8> {
            let first_text = "Rate 950";
            let second_text = second;
            let c1 = format!("BT /F1 12 Tf 100 700 Td ({first_text}) Tj ET");
            let c2 = format!("BT /F1 12 Tf 100 700 Td ({second_text}) Tj ET");
            let o1 = "<< /Type /Catalog /Pages 2 0 R >>".to_string();
            let o2 = "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string();
            let o3 = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>".to_string();
            let o4 = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>".to_string();
            let o5 = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string();
            let o6 = format!("<< /Length {} >>\nstream\n{}\nendstream", c1.len(), c1);
            let o7 = format!("<< /Length {} >>\nstream\n{}\nendstream", c2.len(), c2);
            let objects = [o1, o2, o3, o4, o5, o6, o7];
            let mut pdf = String::new();
            pdf.push_str("%PDF-1.4\n");
            let mut offsets = Vec::new();
            for obj in &objects {
                offsets.push(pdf.len());
                pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", offsets.len(), obj));
            }
            let xref = pdf.len();
            pdf.push_str("xref\n0 8\n0000000000 65535 f \n");
            for off in offsets {
                pdf.push_str(&format!("{:010} 00000 n \n", off));
            }
            pdf.push_str(&format!("trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", xref));
            pdf.into_bytes()
        };

        let old_bytes = build("Rate 900");
        let new_bytes = build("Rate 950");

        let mut session = Session::new();
        let old = session.open("old.pdf", None, Arc::new(old_bytes), None).unwrap();
        let new = session.open("new.pdf", None, Arc::new(new_bytes), None).unwrap();

        let marked = session.mark_differences_of(old, new, &[]).unwrap();
        assert_eq!(marked, 1);

        let doc = session.get(new).unwrap();
        assert!((0..2).any(|i| doc.comment_props(1, i).is_some()));
        assert!((0..2).all(|i| doc.comment_props(0, i).is_none()));
    }

    /// Sheets with the same title block, where one was inserted: each is compared with itself, by its
    /// look and, when only some pages are chosen, by its text.
    #[test]
    fn pages_after_an_inserted_one_are_compared_with_their_own() {
        let mut session = Session::new();
        let sheet = |name: &str| format!("Northern line renewal Scale 1:200 Sheet {name}");
        let open = |session: &mut Session, names: &[&str]| {
            let text = names.iter().map(|name| sheet(name)).collect::<Vec<_>>().join("\u{c}");
            let bytes = session.create_from_text("t", &text).unwrap();
            session.open("t.pdf", None, bytes, None).unwrap()
        };
        let old = open(&mut session, &["P1", "P2", "P3"]);
        let new = open(&mut session, &["P1", "N", "P2", "P3"]);
        let shown = session.compare_visual_pages(old, new, 72.0, &[]).unwrap();
        assert_eq!(shown.iter().map(|p| (p.page, p.old_page)).collect::<Vec<_>>(), [(0, 0), (2, 1), (3, 2)]);
        assert!(shown.iter().all(|p| p.regions.is_empty()), "{shown:?}");
        assert!(session.compare_pages(old, new, &[2]).unwrap().identical());
        let inserted = session.compare_pages(old, new, &[1]).unwrap();
        assert!(inserted.changes.iter().all(|c| c.kind == Kind::Inserted) && !inserted.identical(), "{:?}", inserted.changes);
    }

    /// The page and place of each note "Mark as comments" adds when `pages` of `new` are compared
    /// with `old`, and the place where `old` has the word `gone`.
    fn notes(old: &str, new: &str, pages: &[usize], gone: &str) -> (Vec<(usize, [f32; 2])>, [f32; 2]) {
        let mut session = Session::new();
        let mut open = |text: &str| {
            let bytes = session.create_from_text("t", text).unwrap();
            session.open("t.pdf", None, bytes, None).unwrap()
        };
        let (old, new) = (open(old), open(new));
        let word = session.get(old).unwrap().words().into_iter().find(|w| w.text == gone).unwrap().rect;
        session.mark_differences_of(old, new, pages).unwrap();
        let marks = session.get(new).unwrap().info.annotations.iter().filter(|a| a.author.as_deref() == Some("Compare"));
        (marks.map(|a| (a.page, [a.rect[0], a.rect[3]])).collect(), [word[0] as f32, word[3] as f32])
    }

    /// A page was inserted before the one that lost text: the note goes on the page that goes with
    /// the old one, where the text was, not on the page that has the old number now.
    #[test]
    fn a_note_for_deleted_text_goes_on_the_page_that_goes_with_the_old_one() {
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1.0 && (a[1] - b[1]).abs() < 1.0;
        let (old, new) = ("alpha keep obsolete\u{c}beta other", "inserted cover\u{c}alpha keep\u{c}beta other");
        for pages in [&[1][..], &[]] {
            let (marks, place) = notes(old, new, pages, "obsolete");
            assert!(marks.iter().any(|(page, at)| *page == 1 && near(*at, place)), "{pages:?}: {marks:?}, the text was at {place:?}");
            assert!(marks.iter().all(|(page, _)| *page == 1 || pages.is_empty()), "{pages:?}: {marks:?}");
        }
        // The page lost all its text.
        let (marks, place) = notes("alpha\u{c}beta", "cover\u{c}alpha\u{c}", &[2], "beta");
        assert!(matches!(marks[..], [(2, at)] if near(at, place)), "{marks:?}, the text was at {place:?}");
    }

    /// The same places in the comparison itself, which the panel goes to.
    #[test]
    fn deleted_text_points_to_the_page_that_goes_with_the_old_one_when_that_page_is_blank() {
        let mut session = Session::new();
        let mut open = |text: &str| {
            let bytes = session.create_from_text("t", text).unwrap();
            session.open("t.pdf", None, bytes, None).unwrap()
        };
        let (old, new) = (open("alpha\u{c}beta"), open("cover\u{c}alpha\u{c}"));
        assert_eq!(session.get(new).unwrap().info.pages.len(), 3);
        let changes = session.compare_pages(old, new, &[2]).unwrap().changes;
        let beta = session.get(old).unwrap().words()[1].rect;
        assert_eq!(changes.iter().map(|c| (c.kind, c.new.page, c.new.near)).collect::<Vec<_>>(), [(Kind::Deleted, 2, Some(beta))]);
    }

    /// Every older page is read with exactly one newer page: the one it goes with, the one in its place,
    /// or the one before it.
    #[test]
    fn every_older_page_is_read_with_one_newer_page() {
        for (matching, old_pages, want) in [
            (vec![Some(0), Some(2)], 3, vec![0, 0, 1]),
            (vec![Some(1)], 3, vec![0, 0, 0]),
            (vec![None, Some(1)], 2, vec![0, 1]),
            (vec![Some(0), None, Some(3)], 4, vec![0, 1, 1, 2]),
            (vec![None, None, Some(1)], 2, vec![0, 2]),
            (vec![None], 2, vec![0, 0]),
        ] {
            assert_eq!(super::read_with(&matching, old_pages), want, "{matching:?}");
        }
    }

    /// A page deleted from the middle is found with every page of the newer file named, and marked once
    /// page by page, where it would be.
    #[test]
    fn a_deleted_page_is_found_with_a_choice_of_pages() {
        let text = ["alpha one two", "gone three four", "beta five six"].map(String::from);
        let mut session = Session::new();
        let mut open = |text: String| {
            let bytes = session.create_from_text("t", &text).unwrap();
            session.open("t.pdf", None, bytes, None).unwrap()
        };
        let (old, new) = (open(text.join("\u{c}")), open([text[0].clone(), text[2].clone()].join("\u{c}")));
        for (pages, found) in [(&[][..], true), (&[0, 1], true), (&[0], true), (&[1], false), (&[2], false)] {
            let changes = session.compare_pages(old, new, pages).unwrap().changes;
            let gone = changes.iter().any(|c| c.kind == Kind::Deleted && c.old.text == "gone three four" && c.old.page == 1);
            assert_eq!(gone, found, "{pages:?}: {changes:?}");
        }
        assert_eq!(session.mark_differences_by_page(old, new, &[]).unwrap(), 1);
        let marks = session.get(new).unwrap().info.annotations.iter().filter(|a| a.author.as_deref() == Some("Compare"));
        assert_eq!(marks.map(|a| a.page).collect::<Vec<_>>(), [0]);
    }

    /// Without a choice of pages too, a change on one side points to the page of the other document that
    /// goes with its own, not to the one the word next to it is on or the one with the same number.
    #[test]
    fn a_change_on_one_side_points_to_the_page_that_goes_with_its_own() {
        let changes = |old: &str, new: &str| {
            let mut session = Session::new();
            let mut open = |text: &str| {
                let bytes = session.create_from_text("t", text).unwrap();
                session.open("t.pdf", None, bytes, None).unwrap()
            };
            let (old, new) = (open(old), open(new));
            session.compare(old, new).unwrap().changes
        };
        let found = changes("alpha\u{c}beta", "cover\u{c}alpha\u{c}");
        let deleted = found.iter().find(|c| c.kind == Kind::Deleted).unwrap();
        assert_eq!((deleted.old.page, deleted.new.page), (1, 2), "{found:?}");
        let found = changes("alpha one two\u{c}beta three four", "cover sheet\u{c}alpha one two five\u{c}beta three four");
        let inserted = found.iter().find(|c| c.new.text == "five").unwrap();
        // The word next to it is on the next page.
        assert_eq!((inserted.old.page, inserted.new.page), (0, 1), "{found:?}");
    }

    /// Two deleted pages go with none of the newer file: one note, where they would be.
    #[test]
    fn deleted_pages_get_one_note_where_they_would_be() {
        let old = "alpha one two\u{c}beta three four\u{c}gamma five six\u{c}delta seven eight\u{c}epsilon nine ten";
        let (marks, place) = notes(old, "alpha one two\u{c}delta seven eight\u{c}epsilon nine ten", &[], "delta");
        assert!(matches!(marks[..], [(1, _)]), "{marks:?}, delta is at {place:?}");
    }
}
