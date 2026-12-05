//! The snapshot taken before applying (what is about to go) and the proof run on the output.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_content::Matrix;
use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full};

use super::extract::extract_page;
use super::geometry::{Finding, check_geometry};
use super::sweep::{Acc, Needle, add_needle, bytes_hits, sweep_doc, walk_strings};
use super::util::{Ctx, count, latin1, sha256, squash, words};
use super::{Excision, Proof, ProofOptions, SURFACES, Status, Surface};
use crate::interp::{Mode, Removed, Scope, process};
use crate::verify::limits::MIN_NEEDLE;
use crate::{Mark, RedactError, Report, page_streams};

pub(super) struct RegionSnap {
    pub(super) page: usize,
    pub(super) region: [f64; 4],
    pub(super) mark: ObjRef,
    pub(super) runs: Vec<(Vec<u8>, String)>,
    /// The runs of one text operator joined, where it split them: `[(sec) (ret)] TJ` reads as
    /// `secret`, which a copy elsewhere in the file holds whole.
    pub(super) joined: Vec<(Vec<u8>, String)>,
    /// The character codes the runs hold (a composite font's codes are several bytes).
    pub(super) codes: usize,
}

pub(super) struct PageSnap {
    pub(super) sha: Option<String>,
    pub(super) text_ops: Option<usize>,
    pub(super) undecodable_ops: usize,
    /// The page's kept boxes and their outside areas ([`crate::outside_areas`]), for the proof.
    pub(super) outside: Vec<(usize, [f64; 4])>,
}

/// What redaction is about to remove, recorded before it does.
pub struct Snapshot {
    regions: Vec<RegionSnap>,
    pages: BTreeMap<usize, PageSnap>,
    needles: Vec<Needle>,
    /// Things that made the "before" side unreadable (reported on the text surface).
    problems: Vec<String>,
    /// The document's page text before redaction (decoded view, code view), for the allowance
    /// of needles added later.
    src: (String, String),
    /// The names of the document (structure redaction never edits), for the name allowance of
    /// needles added later.
    names: BTreeMap<Vec<u8>, usize>,
    /// Digests of the decoded content of the streams this run created to draw the redaction
    /// boxes and labels (see [`Snapshot::set_overlay_streams`]).
    overlay: HashSet<String>,
}

impl std::fmt::Debug for Snapshot {
    // The snapshot holds what is about to be redacted: never print it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot").field("regions", &self.regions.len()).field("needles", &self.needles.len()).finish()
    }
}

impl Snapshot {
    /// Record what redacting the marks on `pages` (0-based; `None` = all) will remove. Call it
    /// before [`apply`](crate::apply); it changes nothing.
    pub fn capture(doc: &Document, pages: Option<&[usize]>) -> Result<Snapshot, RedactError> {
        let all = crate::marks(doc);
        let chosen: Vec<&Mark> = all.iter().filter(|m| pages.is_none_or(|p| p.contains(&m.page))).collect();
        if chosen.is_empty() {
            return Err(RedactError::NothingToApply);
        }
        Snapshot::capture_marks(doc, &chosen)
    }

    pub(crate) fn capture_marks(doc: &Document, chosen: &[&Mark]) -> Result<Snapshot, RedactError> {
        let mut by_page: Vec<usize> = chosen.iter().map(|m| m.page).collect();
        by_page.sort_unstable();
        by_page.dedup();
        let page_list = pdfcraft_model::pages(doc);
        let ctx = Ctx::new(HashSet::new());
        let mut regions: Vec<RegionSnap> = Vec::new();
        let mut pages = BTreeMap::new();
        let mut images = pdfcraft_cos::ImageBudget::new(doc);
        // What was cut, each copy once, however many overlapping marks it lay under: the allowance
        // for what stays is what the source holds less this.
        let (mut cut_text, mut cut_raw) = (String::new(), String::new());
        for &pi in &by_page {
            let page = page_list.get(pi).ok_or(RedactError::Unreadable(pi + 1))?;
            let page_marks: Vec<&&Mark> = chosen.iter().filter(|m| m.page == pi).collect();
            // The areas and kept boxes Apply uses, so what an outside mark removes is recorded too.
            let rects: Vec<[f64; 4]> = page_marks.iter().flat_map(|m| crate::apply_rects(m)).collect();
            let outside = crate::outside_areas(&page_marks.iter().map(|m| **m).collect::<Vec<&Mark>>());
            let (_, data) = page_streams(doc, &page.dict, pi)?;
            let resources = page.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
            // The interpreter's own removal path, on a scratch copy: what it takes out is what
            // has to be gone.
            let mut scratch = doc.clone();
            let mut sink = Report::default();
            let removed: Vec<Removed> = {
                let mut scope =
                    Scope::new(&rects, Mode::Apply, &mut sink, pdfcraft_cos::DecodeBudget::page(), &mut images).with_outside(outside.clone());
                scope.removed = Some(Vec::new());
                process(&mut scratch, &mut scope, &data, &resources, Matrix::IDENTITY);
                scope.removed.take().unwrap_or_default()
            };
            let lines = joined(&removed);
            let mut seen = HashSet::new();
            for line in lines.iter().filter(|l| seen.insert((l.op, l.at, l.raw.clone()))) {
                cut_text.push('\u{1}');
                cut_text.push_str(&squash(&line.text));
                cut_raw.push('\u{1}');
                cut_raw.push_str(&squash(&latin1(&line.raw)));
            }
            let before = extract_page(doc, &page.dict, &ctx, &[]);
            pages.insert(
                pi,
                PageSnap {
                    sha: Some(sha256(&data)),
                    text_ops: before.as_ref().ok().map(|e| e.glyph_ops),
                    undecodable_ops: before.as_ref().map_or(0, |e| e.undecodable_ops),
                    outside,
                },
            );
            let mut k = 0;
            for m in &page_marks {
                for r in crate::apply_rects(m) {
                    let hits: Vec<&Removed> = removed.iter().filter(|x| x.rect == k).collect();
                    let runs = hits.iter().map(|x| (x.raw.clone(), x.text.clone())).collect();
                    let codes = hits.iter().map(|x| x.codes).sum();
                    let joined = lines.iter().filter(|l| l.rect == k && l.pieces > 1).map(|l| (l.raw.clone(), l.text.clone())).collect();
                    regions.push(RegionSnap { page: pi, region: r, mark: m.obj, runs, joined, codes });
                    k += 1;
                }
            }
        }
        // The document's text as the independent extractor reads it, for the allowance of
        // strings that legitimately remain elsewhere.
        let (mut src_text, mut src_raw) = (String::new(), String::new());
        let mut problems = Vec::new();
        for (i, p) in page_list.iter().enumerate() {
            match extract_page(doc, &p.dict, &ctx, &[]) {
                Ok(e) => {
                    src_text.push_str(&e.text);
                    src_raw.push_str(&e.raw);
                }
                Err(()) => {
                    problems.push(format!("page {} of the source can't be read, so strings left on it can't be told from removed ones", i + 1))
                }
            }
        }
        let mut needles: Vec<Needle> = Vec::new();
        for (ri, r) in regions.iter().enumerate() {
            for (raw, text) in r.runs.iter().chain(&r.joined) {
                let raw_s = latin1(raw);
                for (raw_view, whole) in [(false, text.trim().to_string()), (true, raw_s)] {
                    let mut shown: Vec<String> = Vec::new();
                    if !squash(&whole).is_empty() {
                        shown.push(whole.clone());
                        shown.extend(words(&whole).into_iter().filter(|w| *w != whole).map(str::to_string));
                    }
                    for s in shown {
                        add_needle(&mut needles, raw_view, s, Some(ri));
                    }
                }
            }
        }
        for (src, cut, raw) in [(&src_text, &cut_text, false), (&src_raw, &cut_raw, true)] {
            match (super::sweep::key_counts(&needles, src, raw, &ctx), super::sweep::key_counts(&needles, cut, raw, &ctx)) {
                (Some(source), Some(removed)) => {
                    let removed: BTreeMap<usize, usize> = removed.into_iter().collect();
                    for (i, total) in source {
                        if let Some(n) = needles.get_mut(i) {
                            n.allowance = total.saturating_sub(removed.get(&i).copied().unwrap_or(0));
                        }
                    }
                }
                _ => problems.push("the source text allowances could not be counted in full".into()),
            }
        }
        // The names the removed text legitimately sits in (a redacted word that is also a
        // `/Subtype`, a `/Filter`, a `/BaseFont`): names are structure redaction never edits,
        // so the output may hold the input's own matches, and only a surplus is a survivor.
        let names = all_names(doc);
        let name_allow: Vec<Option<usize>> = needles.iter().map(|n| count_name_matches(&names, n, &ctx)).collect();
        if name_allow.iter().any(Option::is_none) {
            problems.push("the name allowances could not be counted in full, so names are swept with none of them allowed".into());
        }
        for (n, allow) in needles.iter_mut().zip(name_allow) {
            n.name_allowance = allow.unwrap_or(0);
        }
        Ok(Snapshot { regions, pages, needles, problems, src: (src_text, src_raw), names, overlay: HashSet::new() })
    }

    /// Tell the proof which streams this run created to draw the redaction boxes and labels
    /// (`created`: references into `doc`, the document after `apply`). Call it before
    /// [`prove`](Snapshot::prove) / [`prove_saved`](Snapshot::prove_saved).
    ///
    /// Those streams paint over the regions on purpose and may show label text, so the proof
    /// leaves them out of the text sweep and the paint check. They are recognised by the digest
    /// of their decoded content (a save renumbers objects, so references would not survive it),
    /// and *only* those: a stream that merely carries a `/PCMark /Redaction` key in the input is
    /// not exempt. Streams that can't be read here are an error; nothing is then exempted.
    pub fn set_overlay_streams(&mut self, doc: &Document, created: &[ObjRef]) -> Result<(), RedactError> {
        let ctx = Ctx::new(HashSet::new());
        let mut digests = HashSet::new();
        for r in created {
            let obj = doc.try_get(r.num).map_err(|_| RedactError::OverlayUnreadable)?;
            let Object::Stream(s) = &*obj else { continue };
            let data = ctx.decode(doc, s).map_err(|_| RedactError::OverlayUnreadable)?;
            digests.insert(sha256(&[data]));
        }
        self.overlay = digests;
        Ok(())
    }

    /// Also look for these strings in the output: text that left the document by another route
    /// than a page's glyphs (a removed annotation's `/Contents` or `/RC`, a form field's value).
    /// Each is searched whole, on every surface. A string that also legitimately remains as page
    /// text is counted on the page-content surfaces only (as for the removed glyph runs).
    /// Strings that are blank or shorter than the minimum needle are ignored.
    pub fn add_removed_strings(&mut self, strings: &[String]) {
        for s in strings {
            let text = s.trim();
            let key = squash(text);
            if key.chars().count() < MIN_NEEDLE {
                continue;
            }
            let known = self.needles.iter().any(|n| !n.raw_view && n.key == key);
            // No owner: a survivor fails the proof through its surface; no region carries it.
            add_needle(&mut self.needles, false, text.to_string(), None);
            if !known {
                let ctx = Ctx::new(HashSet::new());
                let matches = self.needles.last().map(|n| count_name_matches(&self.names, n, &ctx));
                if let Some(n) = self.needles.last_mut() {
                    n.allowance = count(&self.src.0, &n.key);
                    n.name_allowance = matches.flatten().unwrap_or(0);
                }
                if matches == Some(None) {
                    self.problems.push("the name allowances could not be counted in full, so names are swept with none of them allowed".into());
                }
            }
        }
    }

    /// Serialize `doc` the way a save would and sweep the result. The output is re-opened with
    /// `password`, the credentials the caller opened the document with (`None` tries the empty
    /// password): a save of an encrypted document is itself encrypted, and a proof that could
    /// not read its own subject would prove nothing.
    pub fn prove(&self, doc: &Document, password: Option<&str>, opts: &ProofOptions) -> Proof {
        match write_full(doc, &SaveOptions::default()) {
            Ok(bytes) => self.prove_inner(&bytes, Some(doc), password, opts),
            Err(e) => {
                let mut p = self.prove_inner(&[], None, password, opts);
                p.failures.push(format!("the document could not be serialized for the sweep: {e}"));
                p
            }
        }
    }

    /// Sweep an already saved file (for example an incrementally saved one, whose earlier
    /// revision still holds the original content). The file is opened with `password`, the
    /// credentials it is read with.
    pub fn prove_saved(&self, bytes: &[u8], password: Option<&str>, opts: &ProofOptions) -> Proof {
        self.prove_inner(bytes, None, password, opts)
    }

    fn prove_inner(&self, bytes: &[u8], live: Option<&Document>, password: Option<&str>, opts: &ProofOptions) -> Proof {
        let mut acc = Acc::new(Ctx::new(self.overlay.clone()));
        let mut failures: Vec<String> = Vec::new();
        for p in &self.problems {
            acc.problem(Surface::ExtractedText, p.clone());
        }
        // Always the caller's credentials, never unconditionally the empty password: a
        // document whose user password is not empty must be provable with that password, and
        // must fail closed (an unswept output, never a false pass) without it.
        let parsed = if bytes.is_empty() { None } else { Document::open_with_password(Arc::new(bytes.to_vec()), password).ok() };
        match &parsed {
            Some(out) => sweep_doc(&self.needles, out, bytes, 0, "", &mut acc),
            None => {
                let why = "the output could not be read back".to_string();
                for s in SURFACES {
                    acc.problem(s, why.clone());
                }
                failures.push(why);
            }
        }
        if live.is_some_and(|d| !d.full_save_required()) {
            acc.survivor(Surface::Revisions, "the document would be saved as an incremental update, keeping the original revision".into(), None);
        }

        // The non-text content under each region, on the output.
        let (findings, after) = match &parsed {
            Some(out) => self.check_output(out, &acc.ctx),
            None => Default::default(),
        };
        let mut entries = Vec::with_capacity(self.regions.len());
        for (i, r) in self.regions.iter().enumerate() {
            let (entry, failure) = self.entry(i, r, &findings, &after, &acc.failed_needles, opts);
            failures.extend(failure);
            entries.push(entry);
        }
        let surfaces = acc.finish();
        for s in &surfaces {
            if s.survivors > 0 {
                failures.push(format!("{:?}: {} survivor(s) at {}", s.surface, s.survivors, s.locations.join(", ")));
            }
            for p in &s.problems {
                failures.push(format!("{:?} could not be swept: {p}", s.surface));
            }
        }
        Proof { entries, surfaces, failures }
    }

    /// The non-text content under each region of the output (what still paints or shows there),
    /// and per page the digest and glyph-operator count of what `apply` left.
    fn check_output(&self, out: &Document, ctx: &Ctx) -> (HashMap<usize, Vec<Finding>>, PagesAfter) {
        let mut findings: HashMap<usize, Vec<Finding>> = HashMap::new();
        let mut after: PagesAfter = BTreeMap::new();
        let out_pages = pdfcraft_model::pages(out);
        for &pi in self.pages.keys() {
            let idx: Vec<usize> = (0..self.regions.len()).filter(|&i| self.regions.get(i).is_some_and(|r| r.page == pi)).collect();
            let Some(page) = out_pages.get(pi) else {
                for &i in &idx {
                    findings.entry(i).or_default().push(Finding::Missing);
                }
                continue;
            };
            let rects: Vec<[f64; 4]> = idx.iter().filter_map(|&i| self.regions.get(i).map(|r| r.region)).collect();
            let (sha, ops, shown) = page_after(out, &page.dict, ctx, &rects);
            after.insert(pi, (sha, ops));
            match shown {
                Some(shown) => {
                    for (k, n) in shown.into_iter().enumerate() {
                        if let (Some(&i), true) = (idx.get(k), n > 0) {
                            findings.entry(i).or_default().push(Finding::Text(n));
                        }
                    }
                }
                None => {
                    for &i in &idx {
                        findings
                            .entry(i)
                            .or_default()
                            .push(Finding::Unverifiable("the page text can't be placed, so what still shows under the region can't be checked"));
                    }
                }
            }
            let kept = self.pages.get(&pi).map_or(&[][..], |p| p.outside.as_slice());
            for (k, f) in check_geometry(out, &page.dict, &rects, kept, ctx) {
                if let Some(&i) = idx.get(k) {
                    findings.entry(i).or_default().push(f);
                }
            }
        }
        (findings, after)
    }

    /// The manifest entry of region `i`, and why it failed when it did.
    fn entry(
        &self,
        i: usize,
        r: &RegionSnap,
        findings: &HashMap<usize, Vec<Finding>>,
        after: &PagesAfter,
        failed_needles: &HashSet<usize>,
        opts: &ProofOptions,
    ) -> (Excision, Option<String>) {
        let mut failure = None;
        let snap = self.pages.get(&r.page);
        let (sha_after, ops_after) = after.get(&r.page).cloned().unwrap_or((None, None));
        let sha_before = snap.and_then(|s| s.sha.clone());
        let owned: Vec<&Needle> = self.needles.iter().filter(|n| n.owners.contains(&i)).collect();
        let survived = self.needles.iter().enumerate().filter(|(ni, n)| n.owners.contains(&i) && failed_needles.contains(ni)).count();
        let mut detail: Vec<String> = Vec::new();
        let mut status = if r.runs.is_empty() { Status::VerifiedNoTextInRegion } else { Status::Verified };
        let fs = findings.get(&i).map(Vec::as_slice).unwrap_or_default();
        if survived > 0 {
            status = Status::Failed;
            detail.push(format!("{survived} removed string(s) still found"));
        }
        for f in fs {
            match f {
                Finding::Text(n) => detail.push(format!("{n} glyph(s) still show inside the region (placed independently of the redaction)")),
                Finding::Image => detail.push("an image still carries pixels under the region".into()),
                Finding::Path => detail.push("a path still paints inside the region".into()),
                Finding::Shading => detail.push("a shading still paints inside the region".into()),
                Finding::Missing => detail.push("the page is missing from the output".into()),
                Finding::Unverifiable(why) => detail.push((*why).to_string()),
            }
            if !matches!(f, Finding::Unverifiable(_)) {
                status = Status::Failed;
            } else if status != Status::Failed {
                status = Status::Unverifiable;
            }
        }
        if sha_before.is_none() || sha_after.is_none() {
            status = Status::Failed;
            detail.push("the page content can't be read on one side, so it can't be compared".into());
        } else if !r.runs.is_empty() && sha_before == sha_after {
            status = Status::Failed;
            detail.push("glyphs were removed but the page content is unchanged".into());
        }
        if r.runs.is_empty() && snap.is_some_and(|s| s.undecodable_ops > 0) && status != Status::Failed {
            status = Status::Unverifiable;
            detail.push("the page draws text that can't be decoded, so \"no text in the region\" can't be checked".into());
        }
        let ambiguous = owned.iter().filter(|n| n.allowance > 0).count();
        if ambiguous > 0 {
            detail.push(format!("{ambiguous} string(s) also remain in retained content; only a surplus over those copies counts"));
        }
        if matches!(status, Status::Failed | Status::Unverifiable) {
            failure = Some(format!("page {} region {:?}: {}", r.page + 1, r.region, detail.join("; ")));
        }
        let entry = Excision {
            page: r.page,
            region: r.region,
            mark: r.mark,
            status,
            detail: detail.join("; "),
            runs_removed: r.runs.len(),
            codes_removed: r.codes,
            page_sha256_after: sha_after,
            text_ops_before: snap.and_then(|s| s.text_ops),
            text_ops_after: ops_after,
            removed_text: opts.include_plaintext.then(|| r.runs.iter().map(|(_, t)| t.clone()).collect()),
        };
        (entry, failure)
    }
}

/// Per page: the digest of its content in the output and its glyph-operator count.
type PagesAfter = BTreeMap<usize, (Option<String>, Option<usize>)>;

/// Every name of the document (the values, wherever an object holds them), with how often
/// each occurs.
fn all_names(doc: &Document) -> BTreeMap<Vec<u8>, usize> {
    let mut names: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    for num in doc.object_numbers() {
        if let Ok(obj) = doc.try_get(num) {
            walk_strings(&obj, 0, &mut |o| {
                if let Object::Name(n) = o {
                    let seen = names.entry(n.clone()).or_default();
                    *seen = seen.saturating_add(1);
                }
            });
        }
    }
    names
}

/// How many of `names` carry `needle`, by the same search the sweep runs on a name. `None`
/// when the search work ran out: an unknown allowance must not read as "none allowed", so the
/// caller reports that (and sweeps names with no allowance).
fn count_name_matches(names: &BTreeMap<Vec<u8>, usize>, needle: &Needle, ctx: &Ctx) -> Option<usize> {
    if needle.short() {
        return Some(0);
    }
    let mut total = 0usize;
    for (name, seen) in names {
        if !bytes_hits(std::slice::from_ref(needle), name, MIN_NEEDLE, ctx)?.is_empty() {
            total = total.saturating_add(*seen);
        }
    }
    Some(total)
}

/// The page's content digest and glyph-operator count in the output, and per region the glyphs
/// still placed inside it (`None` when the page's text can't be placed). The digest covers the
/// page's content as `apply` left it, the overlay streams included.
pub(super) fn page_after(doc: &Document, page: &Dict, ctx: &Ctx, regions: &[[f64; 4]]) -> (Option<String>, Option<usize>, Option<Vec<usize>>) {
    let sha = page_streams(doc, page, 0).ok().map(|(_, d)| sha256(&d));
    let e = extract_page(doc, page, ctx, regions).ok();
    (sha, e.as_ref().map(|e| e.glyph_ops), e.map(|e| e.shown_in))
}

/// One text operator's removed runs under one region, as a reader takes them: joined.
struct Line {
    rect: usize,
    op: usize,
    at: (usize, usize),
    raw: Vec<u8>,
    text: String,
    pieces: usize,
}

/// The runs of `removed` joined by text operator and region, in the order they were shown.
fn joined(removed: &[Removed]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut found: HashMap<(usize, usize), usize> = HashMap::new();
    for r in removed {
        let line = found.get(&(r.op, r.rect)).copied().and_then(|i| lines.get_mut(i));
        match line {
            Some(l) => {
                l.raw.extend_from_slice(&r.raw);
                l.text.push_str(&r.text);
                l.pieces += 1;
            }
            None => {
                found.insert((r.op, r.rect), lines.len());
                lines.push(Line { rect: r.rect, op: r.op, at: r.at, raw: r.raw.clone(), text: r.text.clone(), pieces: 1 });
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(rect: usize, op: usize, place: usize, text: &str) -> Removed {
        Removed { rect, raw: text.as_bytes().to_vec(), text: text.to_string(), codes: text.len(), op, at: (place, 0) }
    }

    #[test]
    fn a_word_split_across_a_tj_array_is_one_line_for_each_region() {
        let lines = joined(&[run(0, 1, 0, "sec"), run(1, 1, 0, "sec"), run(0, 1, 1, "ret"), run(1, 1, 1, "ret"), run(0, 2, 0, "other")]);
        let shown: Vec<(usize, usize, &str, usize)> = lines.iter().map(|l| (l.rect, l.op, l.text.as_str(), l.pieces)).collect();
        assert_eq!(shown, [(0, 1, "secret", 2), (1, 1, "secret", 2), (0, 2, "other", 1)]);
    }

    #[test]
    fn overlapping_marks_are_one_copy_and_two_copies_stay_two() {
        // Under two marks at once: the same operator, place and bytes, so one copy was cut.
        let both = joined(&[run(0, 1, 0, "word"), run(1, 1, 0, "word")]);
        let mut seen = HashSet::new();
        assert_eq!(both.iter().filter(|l| seen.insert((l.op, l.at, l.raw.clone()))).count(), 1);
        // The same word twice in one array, one under each mark: two copies were cut.
        let apart = joined(&[run(0, 1, 0, "word"), run(1, 1, 2, "word")]);
        let mut seen = HashSet::new();
        assert_eq!(apart.iter().filter(|l| seen.insert((l.op, l.at, l.raw.clone()))).count(), 2);
    }

    #[test]
    fn a_spent_decode_budget_is_told_apart() {
        assert!(!Ctx::new(HashSet::new()).decode_spent());
        assert!(Ctx::with_decode_left(0).decode_spent());
    }
}
