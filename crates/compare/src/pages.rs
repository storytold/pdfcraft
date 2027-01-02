//! Which page of the older document each page of the newer one goes with, so that a page inserted or
//! deleted does not set every later page against the wrong one.

use std::collections::HashMap;

use crate::Word;

/// The smallest share of words two pages must have in common to be matched by their text.
const MIN_COMMON: f64 = 0.4;
/// How much that share counts next to the words few pages have. On drawings with the same title
/// block, only a sheet number may tell the sheets apart.
const COMMON_WEIGHT: f64 = 0.2;
/// The most work matching may take: page pairs, and words read over all of them. Past it, pages go
/// by their numbers.
const MAX_PAIRS: usize = 1 << 24;
const MAX_WORDS_READ: usize = 2_000_000_000;
/// Two sums of likenesses closer than this are the same.
const TIE: f64 = 1e-9;

/// For each page of `new`, the page of `old` to compare it with (0-based), or `None` when it has
/// none. Pages keep their order and are used once. They are matched by their words; where the words
/// do not tell, as on scans, pages go by position. When going by page number matches the text as
/// well as anything else, the page numbers win.
pub fn matching_pages(old: &[Word], old_pages: usize, new: &[Word], new_pages: usize) -> Vec<Option<usize>> {
    let by_number = || (0..new_pages).map(|page| (page < old_pages).then_some(page)).collect();
    let mut ids = HashMap::new();
    let (a, b) = (page_words(old, old_pages, &mut ids), page_words(new, new_pages, &mut ids));

    // The pages with the same words at the start and at the end go together.
    let same = |(x, y): &(&Vec<usize>, &Vec<usize>)| !x.is_empty() && x == y;
    let first = a.iter().zip(&b).take_while(same).count();
    let (a_rest, b_rest) = (a.get(first..).unwrap_or_default(), b.get(first..).unwrap_or_default());
    let last = a_rest.iter().rev().zip(b_rest.iter().rev()).take_while(same).count();
    let a_middle = a_rest.get(..a_rest.len() - last).unwrap_or_default();
    let b_middle = b_rest.get(..b_rest.len() - last).unwrap_or_default();

    let words = |pages: &[Vec<usize>]| pages.iter().map(Vec::len).sum::<usize>();
    let read = words(a_middle).saturating_mul(b_middle.len()).saturating_add(words(b_middle).saturating_mul(a_middle.len()));
    if a_middle.len().saturating_mul(b_middle.len()) > MAX_PAIRS || read > MAX_WORDS_READ {
        return by_number();
    }
    let weights = weights(&a, &b, ids.len());
    let like = |x: &Vec<usize>, y: &Vec<usize>| likeness(x, y, &weights, (total(x, &weights), total(y, &weights)));
    let mut pairs: Vec<(usize, usize)> = (0..first).map(|page| (page, page)).collect();
    let (middle, middle_sum) = best_pairs(a_middle, b_middle, &weights);
    // The end was set apart before going by page number was tried, so that is weighed here for all
    // the pages after the common start.
    let end_sum: f64 = a_rest.iter().rev().take(last).map(|page| like(page, page)).sum();
    let numbered: Vec<f64> = a_rest.iter().zip(b_rest).map(|(x, y)| like(x, y)).collect();
    if numbered.iter().sum::<f64>() + TIE >= middle_sum + end_sum {
        pairs.extend(numbered.iter().enumerate().filter(|(_, like)| **like > 0.0).map(|(page, _)| (first + page, first + page)));
    } else {
        pairs.extend(middle.into_iter().map(|(x, y)| (first + x, first + y)));
        pairs.extend((0..last).rev().map(|back| (old_pages - 1 - back, new_pages - 1 - back)));
    }
    if pairs.is_empty() {
        return by_number();
    }

    // Between two matched pages, the others go by position. Pages with other text are not
    // compared when their number differs: some were inserted or deleted, and which is unknown.
    let mut out = vec![None; new_pages];
    let (mut old_from, mut new_from) = (0, 0);
    for (old_to, new_to) in pairs.into_iter().chain([(old_pages, new_pages)]) {
        let same_number = old_to - old_from == new_to - new_from;
        for (old_page, new_page) in (old_from..old_to).zip(new_from..new_to) {
            if same_number || a[old_page].is_empty() || b[new_page].is_empty() {
                out[new_page] = Some(old_page);
            }
        }
        if let Some(page) = out.get_mut(new_to) {
            *page = Some(old_to);
        }
        (old_from, new_from) = (old_to + 1, new_to + 1);
    }
    out
}

/// Each page's words as numbers, sorted. The same word has the same number in both documents.
fn page_words<'a>(words: &'a [Word], pages: usize, ids: &mut HashMap<&'a str, usize>) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new(); pages];
    for word in words {
        let next = ids.len();
        if let Some(page) = out.get_mut(word.page) {
            page.push(*ids.entry(word.text.as_str()).or_insert(next));
        }
    }
    for page in &mut out {
        page.sort_unstable();
    }
    out
}

/// How much each word tells pages apart: nothing when every page with text has it, the most when
/// one page has it.
fn weights(a: &[Vec<usize>], b: &[Vec<usize>], words: usize) -> Vec<f64> {
    let mut found_on = vec![0usize; words];
    let mut pages = 0usize;
    for page in a.iter().chain(b).filter(|page| !page.is_empty()) {
        pages += 1;
        for same in page.chunk_by(|x, y| x == y) {
            found_on[same[0]] += 1;
        }
    }
    found_on.into_iter().map(|n| (pages as f64 / n.max(1) as f64).ln()).collect()
}

/// How well two pages match, from 0 (not at all) to `1 + COMMON_WEIGHT` (the same words).
/// `totals` are the weights of all the words of each.
fn likeness(a: &[usize], b: &[usize], weights: &[f64], totals: (f64, f64)) -> f64 {
    let (mut i, mut j, mut common, mut weight) = (0, 0, 0usize, 0.0);
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        if x == y {
            common += 1;
            weight += weights[*x];
        }
        i += usize::from(x <= y);
        j += usize::from(y <= x);
    }
    let share = 2.0 * common as f64 / (a.len() + b.len()).max(1) as f64;
    if share < MIN_COMMON {
        return 0.0;
    }
    let total = totals.0 + totals.1;
    let rare = if total > 0.0 { 2.0 * weight / total } else { share };
    COMMON_WEIGHT * share + rare
}

/// The weights of all the words of a page.
fn total(page: &[usize], weights: &[f64]) -> f64 {
    page.iter().map(|w| weights[*w]).sum()
}

/// The pairs of pages, in order in both documents, whose likeness adds up to the most, and that sum.
fn best_pairs(a: &[Vec<usize>], b: &[Vec<usize>], weights: &[f64]) -> (Vec<(usize, usize)>, f64) {
    #[derive(Clone, Copy)]
    enum Step {
        Pair,
        SkipOld,
        SkipNew,
    }
    let b_totals: Vec<f64> = b.iter().map(|page| total(page, weights)).collect();
    let width = b.len();
    let mut steps = Vec::with_capacity(a.len() * width);
    // The best sum for the pages of `a` so far and the first `y` pages of `b`.
    let mut above = vec![0.0; width + 1];
    let mut by_number = Vec::new();
    let mut by_number_sum = 0.0;
    for (x, page) in a.iter().enumerate() {
        let a_total = total(page, weights);
        let mut row = vec![0.0; width + 1];
        for (y, other) in b.iter().enumerate() {
            let like = likeness(page, other, weights, (a_total, b_totals[y]));
            if x == y && like > 0.0 {
                by_number.push((x, y));
                by_number_sum += like;
            }
            let (sum, step) = if above[y + 1] >= row[y] { (above[y + 1], Step::SkipOld) } else { (row[y], Step::SkipNew) };
            let paired = above[y] + like;
            let (sum, step) = if like > 0.0 && paired >= sum { (paired, Step::Pair) } else { (sum, step) };
            row[y + 1] = sum;
            steps.push(step);
        }
        above = row;
    }
    if by_number_sum + TIE >= above[width] {
        return (by_number, by_number_sum);
    }
    let mut pairs = Vec::new();
    let (mut x, mut y) = (a.len(), width);
    while x > 0 && y > 0 {
        match steps[(x - 1) * width + y - 1] {
            Step::Pair => {
                (x, y) = (x - 1, y - 1);
                pairs.push((x, y));
            }
            Step::SkipOld => x -= 1,
            Step::SkipNew => y -= 1,
        }
    }
    pairs.reverse();
    (pairs, above[width])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words of a document with these pages.
    fn words(pages: &[String]) -> Vec<Word> {
        let word = |page, text: &str| Word { text: text.into(), page, rect: [0.0; 4] };
        pages.iter().enumerate().flat_map(|(page, text)| text.split_whitespace().map(move |t| word(page, t))).collect()
    }

    /// The older page (from 1) each newer page is compared with, 0 for none.
    fn matched(old: &[String], new: &[String]) -> Vec<usize> {
        matching_pages(&words(old), old.len(), &words(new), new.len()).into_iter().map(|p| p.map_or(0, |p| p + 1)).collect()
    }

    /// A drawing whose sheets have the same title block: only the sheet number differs.
    fn sheets(names: &[&str]) -> Vec<String> {
        let block = "Northern line renewal Client Rail Works Drawn by AB Checked by CD Scale 1:200 Date 2026-03-01 Index A Sheet";
        names.iter().map(|name| format!("{block} {name}")).collect()
    }

    #[test]
    fn sheets_with_the_same_title_block_follow_an_inserted_or_deleted_sheet() {
        let old = sheets(&["P1", "P2", "P3", "P4"]);
        let new = |names: &[&str]| matched(&old, &sheets(names));
        assert_eq!(new(&["N", "P1", "P2", "P3", "P4"]), [0, 1, 2, 3, 4], "at the start");
        assert_eq!(new(&["P1", "P2", "N", "P3", "P4"]), [1, 2, 0, 3, 4], "in the middle");
        assert_eq!(new(&["P1", "P2", "P3", "P4", "N"]), [1, 2, 3, 4, 0], "at the end");
        assert_eq!(new(&["P1", "N", "P2", "P3", "M", "P4"]), [1, 0, 2, 3, 0, 4], "two of them");
        assert_eq!(new(&["P1", "P3", "P4"]), [1, 3, 4], "one deleted");
        assert_eq!(new(&["N", "P1", "P2", "P3"]), [0, 1, 2, 3], "one inserted and another deleted");
    }

    /// A new issue changes the date and the index on every sheet, and the inserted cover has no
    /// title block.
    #[test]
    fn a_new_issue_of_every_sheet_still_follows_an_inserted_cover() {
        let old = sheets(&["P1", "P2", "P3"]);
        let mut new: Vec<String> = old.iter().map(|s| s.replace("2026-03-01", "2026-05-20").replace("Index A", "Index B")).collect();
        new.insert(0, "List of the drawings in this issue".into());
        assert_eq!(matched(&old, &new), [0, 1, 2, 3]);
    }

    #[test]
    fn pages_that_already_correspond_keep_their_numbers() {
        let old = sheets(&["P1", "P2", "P3", "P4"]);
        assert_eq!(matched(&old, &old), [1, 2, 3, 4]);
        // Every sheet changed, one of them entirely.
        let mut new: Vec<String> = old.iter().map(|s| s.replace("Index A", "Index B")).collect();
        new[2] = "Nothing here is as it was".into();
        assert_eq!(matched(&old, &new), [1, 2, 3, 4]);
        // Pages that all read the same.
        let same = sheets(&["P", "P", "P"]);
        assert_eq!(matched(&same, &sheets(&["P", "P", "P", "P"])), [1, 2, 3, 0]);
        let new_issue: Vec<String> = sheets(&["P", "P", "P", "P"]).iter().map(|s| s.replace("Index A", "Index B")).collect();
        assert_eq!(matched(&same, &new_issue), [1, 2, 3, 0], "each older sheet would do for each newer one");
        // The same before a page of its own, and before a last page that reads as another one does.
        let before_last = |mut pages: Vec<String>| {
            pages.push("Contents of the set".into());
            pages
        };
        assert_eq!(matched(&before_last(same.clone()), &before_last(new_issue)), [1, 2, 3, 0, 4]);
        let named = |names: &[&str]| names.iter().map(|n| format!("{n}1 {n}2")).collect::<Vec<_>>();
        assert_eq!(matched(&named(&["a", "b"]), &named(&["x", "b", "b"])), [1, 2, 0]);
        // No page has anything to do with the other document's.
        let other: Vec<String> = ["one two", "three four", "five six"].map(String::from).to_vec();
        assert_eq!(matched(&other, &sheets(&["P1", "P2"])), [1, 2]);
    }

    /// Where one page was rewritten and another inserted, nothing says which is which.
    #[test]
    fn pages_with_other_text_between_matched_ones_are_left_out_unless_their_number_is_the_same() {
        let pages = |names: &[&str]| names.iter().map(|name| format!("{name}1 {name}2 {name}3")).collect::<Vec<_>>();
        let old = pages(&["a", "b", "c"]);
        assert_eq!(matched(&old, &pages(&["a", "x", "c"])), [1, 2, 3]);
        assert_eq!(matched(&old, &pages(&["a", "x", "y", "c"])), [1, 0, 0, 3]);
    }

    #[test]
    fn pages_without_text_go_by_position() {
        let blank = |n| vec![String::new(); n];
        assert_eq!(matched(&blank(3), &blank(4)), [1, 2, 3, 0]);
        assert_eq!(matched(&blank(3), &blank(2)), [1, 2]);
        assert_eq!(matched(&blank(0), &blank(2)), [0, 0]);
        // After a page inserted before them, they follow the page with text they come after.
        let old = [sheets(&["P1"]), blank(2), sheets(&["P2"])].concat();
        let new = [sheets(&["N", "P1"]), blank(2), sheets(&["P2"])].concat();
        assert_eq!(matched(&old, &new), [0, 1, 2, 3, 4]);
        // A scan more among them: the first ones stay together, as before.
        let new = [sheets(&["P1"]), blank(3), sheets(&["P2"])].concat();
        assert_eq!(matched(&old, &new), [1, 2, 3, 0, 4]);
    }

    #[test]
    fn a_long_document_changed_on_every_page_follows_its_insertions() {
        let page = |n: usize, index: &str| {
            let own: Vec<String> = (0..20).map(|k| format!("item{}", n * 7 + k)).collect();
            format!("{} {index} P{n} {}", sheets(&[""]).concat(), own.join(" "))
        };
        let old: Vec<String> = (0..300).map(|n| page(n, "first")).collect();
        let mut new: Vec<String> = (0..300).map(|n| page(n, "second")).collect();
        new.insert(200, sheets(&["N"]).concat());
        new.insert(20, sheets(&["M"]).concat());
        let expected: Vec<usize> = (1..=20).chain([0]).chain(21..=200).chain([0]).chain(201..=300).collect();
        assert_eq!(matched(&old, &new), expected);
    }
}
