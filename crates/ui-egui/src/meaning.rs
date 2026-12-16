//! Search by meaning: a page's passages are ranked by how close they are in meaning to a question,
//! not by matching its letters (the Search panel's Meaning mode, `panels/search_meaning.rs`).
//!
//! The desktop app supplies the [`Embedder`] and the [`Explainer`] (models running on this
//! computer), so this crate has no network or model code. Without them (the web build, tests that
//! do not set them) the mode is not offered.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pdfcraft_render::PageText;

/// Turns texts into vectors that are close when the texts mean similar things. The flag says whether the texts are
/// questions (true) or passages to search (false). Blocking; it runs on a worker thread.
pub type Embedder = Arc<dyn Fn(&[String], bool) -> Result<Vec<Vec<f32>>, String> + Send + Sync>;

/// Answers a question in a sentence or two from the best passages, given as (where each is from, such as "page 3" or
/// "lease.pdf, page 3"; its text), citing them. Blocking; it runs on a worker thread.
pub type Explainer = Arc<dyn Fn(&str, &[(String, String)]) -> Result<String, String> + Send + Sync>;

/// The answer reads this many of the best passages.
pub const EXPLAIN_PASSAGES: usize = 3;
/// A paragraph longer than this (chars) is split at the next line end, so a result stays short enough to point at.
const PASSAGE_CHARS: usize = 600;
/// At most this many passages per page: a page of tiny text would otherwise flood the index.
const MAX_PASSAGES_PER_PAGE: usize = 200;
/// Passages sent to the embedder in one call.
const BATCH: usize = 64;
/// At most this many results.
pub const MAX_RESULTS: usize = 20;
/// Results scoring below this share of the best one are left out: past it they are the rest of the document, not
/// answers.
const KEEP_OF_BEST: f32 = 0.85;

/// A page's passages, as glyph ranges: its paragraphs (lines separated by a gap of more than half a line), with
/// paragraphs longer than [`PASSAGE_CHARS`] split at line ends.
pub fn passages(text: &PageText) -> Vec<Range<usize>> {
    let n = text.glyphs.len();
    let mut out = Vec::new();
    let (mut start, mut chars) = (0usize, 0usize);
    for i in 0..n {
        chars = chars.saturating_add(text.glyphs.get(i).map_or(0, |g| g.text.chars().count()));
        let line_ends = i + 1 == n || text.line_of.get(i) != text.line_of.get(i + 1);
        // NaN coordinates compare false: no gap. A jump upward (next column) breaks the paragraph too.
        let gap = match (text.glyphs.get(i), text.glyphs.get(i + 1)) {
            (Some(a), Some(b)) => {
                let half = 0.5 * (a.rect[3] - a.rect[1]).abs();
                b.rect[1] - a.rect[3] > half || a.rect[1] - b.rect[3] > half
            }
            _ => true,
        };
        if line_ends && (gap || chars >= PASSAGE_CHARS) {
            out.push(start..i + 1);
            (start, chars) = (i + 1, 0);
            if out.len() == MAX_PASSAGES_PER_PAGE {
                return out;
            }
        }
    }
    if start < n {
        out.push(start..n);
    }
    out
}

/// A page's text and its passages with their vectors.
pub struct IndexedPage {
    pub text: Arc<PageText>,
    pub passages: Vec<(Range<usize>, Vec<f32>)>,
}

/// Index `pages` (page number, its text) with `embed`, sending passages of several pages per call. Stops with an
/// error once `cancel` is set.
pub fn index(embed: &Embedder, pages: Vec<(usize, Arc<PageText>)>, cancel: &AtomicBool) -> Result<Vec<(usize, IndexedPage)>, String> {
    index_with_progress(embed, pages, cancel, None, None)
}

/// Like [`index`], reporting the total unique passages to embed (`total`) and the count embedded so far (`done`).
/// Identical passages across pages (such as running headers and footers) are embedded once and reused.
pub fn index_with_progress(
    embed: &Embedder,
    pages: Vec<(usize, Arc<PageText>)>,
    cancel: &AtomicBool,
    done: Option<&AtomicUsize>,
    total: Option<&AtomicUsize>,
) -> Result<Vec<(usize, IndexedPage)>, String> {
    let mut out: Vec<(usize, IndexedPage)> = pages.into_iter().map(|(p, text)| (p, IndexedPage { text, passages: Vec::new() })).collect();
    // Deduplicate identical passage text (running headers/footers) and skip symbol/whitespace-only noise.
    let mut unique: Vec<String> = Vec::new();
    let mut index_by_text: HashMap<String, usize> = HashMap::new();
    let mut owners: Vec<Vec<(usize, Range<usize>)>> = Vec::new();
    for (slot, (_, page)) in out.iter().enumerate() {
        for range in passages(&page.text) {
            let text = page.text.text_of(range.clone());
            let trimmed = text.trim();
            if !trimmed.chars().any(char::is_alphanumeric) {
                continue;
            }
            if let Some(&id) = index_by_text.get(trimmed) {
                owners[id].push((slot, range));
            } else {
                let id = unique.len();
                let owned = trimmed.to_owned();
                index_by_text.insert(owned.clone(), id);
                unique.push(owned);
                owners.push(vec![(slot, range)]);
            }
        }
    }
    if let Some(total) = total {
        total.fetch_add(unique.len(), Ordering::Relaxed);
    }
    for (base, chunk) in unique.chunks(BATCH).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let vectors = embed(chunk, false)?;
        if vectors.len() != chunk.len() {
            return Err(crate::i18n::fmt(
                tl!("The search model gave {got} answers for {want} passages."),
                &[("got", &vectors.len().to_string()), ("want", &chunk.len().to_string())],
            ));
        }
        let offset = base * BATCH;
        for (i, v) in vectors.into_iter().enumerate() {
            if let Some(targets) = owners.get(offset + i)
                && let Some(((last_slot, last_range), rest)) = targets.split_last()
            {
                for (slot, range) in rest {
                    if let Some((_, page)) = out.get_mut(*slot) {
                        page.passages.push((range.clone(), v.clone()));
                    }
                }
                if let Some((_, page)) = out.get_mut(*last_slot) {
                    page.passages.push((last_range.clone(), v));
                }
            }
        }
        if let Some(done) = done {
            done.fetch_add(chunk.len(), Ordering::Relaxed);
        }
    }
    Ok(out)
}

/// The error of a search stopped by a newer one.
pub const CANCELLED: &str = "cancelled";

/// Cosine similarity; 0 for vectors of different lengths, zero vectors and non-finite results.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let s = dot / (na.sqrt() * nb.sqrt());
    if s.is_finite() { s } else { 0.0 }
}

/// Cosine similarity using a precomputed `na_sqrt = sqrt(dot(a, a))`.
fn cosine_with_norm(a: &[f32], na_sqrt: f32, b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let (mut dot, mut nb) = (0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        nb += y * y;
    }
    let s = dot / (na_sqrt * nb.sqrt());
    if s.is_finite() { s } else { 0.0 }
}

/// The passages closest to `query`, best first, as (page key, glyph range): the key is whatever names a page, such as
/// (document, page). Ties keep key order. Nothing when no passage is closer than unrelated (cosine ≤ 0).
pub fn rank<'a, K: Ord + Clone>(query: &[f32], pages: impl Iterator<Item = (K, &'a IndexedPage)>) -> Vec<(K, Range<usize>)> {
    let q_norm = query.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !q_norm.is_finite() || q_norm == 0.0 {
        return Vec::new();
    }
    let mut scored: Vec<(f32, K, Range<usize>)> =
        pages.flat_map(|(k, page)| page.passages.iter().map(move |(r, v)| (cosine_with_norm(query, q_norm, v), k.clone(), r.clone()))).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.start.cmp(&b.2.start)));
    let best = scored.first().map_or(0.0, |s| s.0);
    if best <= 0.0 {
        return Vec::new();
    }
    scored.into_iter().take(MAX_RESULTS).take_while(|s| s.0 >= best * KEEP_OF_BEST).map(|(_, k, r)| (k, r)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_render::TextGlyph;

    /// Lines 12 points apart, with a paragraph gap before each line index in `breaks`.
    fn page(lines: &[&str], breaks: &[usize]) -> PageText {
        let mut text = PageText::default();
        for (l, line) in lines.iter().enumerate() {
            let y = l as f32 * 12.0 + breaks.iter().filter(|&&b| b <= l).count() as f32 * 12.0;
            for (k, c) in line.chars().enumerate() {
                let x = k as f32 * 5.0;
                let quad = [[x, y + 10.0], [x + 5.0, y + 10.0], [x + 5.0, y], [x, y]];
                text.glyphs.push(TextGlyph { text: c.to_string(), rect: [x, y, x + 5.0, y + 10.0], quad, direction: [1.0, 0.0] });
                text.line_of.push(l as u32);
                text.space_before.push(false);
            }
        }
        text
    }

    #[test]
    fn paragraphs_are_passages_and_long_ones_are_split() {
        let t = page(&["Pets. No cats", "without consent.", "Repairs. The landlord", "fixes the heating."], &[2]);
        let p = passages(&t);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(t.text_of(p[0].clone()).starts_with("Pets") && t.text_of(p[1].clone()).starts_with("Repairs"));
        let long = "x".repeat(PASSAGE_CHARS);
        let t = page(&[&long, &long, &long], &[]);
        assert!(passages(&t).len() > 1, "a paragraph past the limit is split at line ends");
        assert!(passages(&PageText::default()).is_empty());

        // A second column starting near the top of the page breaks the paragraph even though y decreases.
        let mut two_col = page(&["Bottom of column one."], &[]);
        two_col.glyphs[0].rect = [20.0, 700.0, 25.0, 710.0];
        for g in &mut two_col.glyphs {
            g.rect[1] = 700.0;
            g.rect[3] = 710.0;
        }
        let col2 = page(&["Top of column two."], &[]);
        for (k, mut g) in col2.glyphs.into_iter().enumerate() {
            g.rect = [300.0 + k as f32 * 5.0, 20.0, 305.0 + k as f32 * 5.0, 30.0];
            two_col.glyphs.push(g);
            two_col.line_of.push(1);
            two_col.space_before.push(false);
        }
        assert_eq!(passages(&two_col).len(), 2, "column transition starts a new passage");
    }

    #[test]
    fn indexing_batches_across_pages_and_checks_the_model() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let embed: Embedder = Arc::new(move |texts, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            Ok(texts.iter().map(|t| vec![t.len() as f32]).collect())
        });
        let pages: Vec<_> = (0..3).map(|p| (p, Arc::new(page(&["a"], &[])))).collect();
        let ix = index(&embed, pages.clone(), &AtomicBool::new(false)).unwrap();
        assert!(ix.iter().all(|(_, p)| p.passages.len() == 1));
        assert_eq!(calls.load(Ordering::Relaxed), 1, "three short pages go in one call");
        let wrong: Embedder = Arc::new(|_, _| Ok(Vec::new()));
        assert!(index(&wrong, pages.clone(), &AtomicBool::new(false)).is_err());
        assert_eq!(index(&embed, pages, &AtomicBool::new(true)).err().as_deref(), Some(CANCELLED));
    }

    #[test]
    fn indexing_deduplicates_repeated_passages_and_skips_symbol_noise() {
        let embedded_count = Arc::new(AtomicUsize::new(0));
        let counter = embedded_count.clone();
        let embed: Embedder = Arc::new(move |texts, _| {
            counter.fetch_add(texts.len(), Ordering::Relaxed);
            Ok(texts.iter().map(|t| vec![t.len() as f32]).collect())
        });
        let p0 = Arc::new(page(&["Running header", "---", "Clause one."], &[1, 2]));
        let p1 = Arc::new(page(&["Running header", "•", "Clause two."], &[1, 2]));
        let (done, total) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let ix = index_with_progress(&embed, vec![(0, p0), (1, p1)], &AtomicBool::new(false), Some(&done), Some(&total)).unwrap();
        // "Running header" is embedded once (not twice), and "---" / "•" are skipped as non-alphanumeric noise.
        assert_eq!(embedded_count.load(Ordering::Relaxed), 3);
        assert_eq!((done.load(Ordering::Relaxed), total.load(Ordering::Relaxed)), (3, 3));
        assert_eq!(ix[0].1.passages.len(), 2);
        assert_eq!(ix[1].1.passages.len(), 2);
    }

    #[test]
    fn ranking_keeps_the_close_passages_best_first() {
        let indexed = |vs: Vec<Vec<f32>>| IndexedPage {
            text: Arc::new(PageText::default()),
            passages: vs.into_iter().enumerate().map(|(i, v)| (i..i + 1, v)).collect(),
        };
        let a = indexed(vec![vec![0.0, 1.0], vec![0.9, 0.1]]);
        let b = indexed(vec![vec![1.0, 0.0]]);
        let r = rank(&[1.0, 0.0], [(("a", 0), &a), (("b", 4), &b)].into_iter());
        assert_eq!(r.first(), Some(&(("b", 4), 0..1)), "the closest passage of either document comes first");
        assert!(r.len() == 2 && !r.contains(&(("a", 0), 0..1)), "an unrelated passage is left out: {r:?}");
        let unrelated = indexed(vec![vec![0.0, 1.0]]);
        assert!(rank(&[1.0, 0.0], [(0, &unrelated)].into_iter()).is_empty());
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine(&[f32::NAN], &[1.0]), 0.0);
    }
}
