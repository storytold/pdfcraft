//! Running headers and footers: the text and pictures a document repeats at the top or bottom of
//! its pages (a letterhead, "Company | Client | Page 3"). Word keeps them in header and footer
//! parts (`w:hdr`/`w:ftr`, ECMA-376 Part 1 §17.10) that every page shows, not as body text that
//! repeats on every page and pushes the body onto extra pages.
//!
//! An item is running when it sits in the top or bottom band of its page and the same item, at
//! the same height, is on at least [`MIN_PAGES`] pages and [`MIN_SHARE`] of them. Digits may
//! differ (page numbers), so `Page 3` and `Page 4` are the same footer. Pages are compared on
//! what they draw only; a Tagged PDF's pagination artifacts are a later, stricter source.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use super::super::layout::{Item, Page, Run};

/// The top band (a fraction of the page height) a running header sits in.
const HEADER_BAND: f64 = 0.16;
/// The bottom band a running footer sits in.
const FOOTER_BAND: f64 = 0.12;
/// An item must repeat on at least this many pages…
const MIN_PAGES: usize = 2;
/// …and on at least this share of them.
const MIN_SHARE: f64 = 0.4;
/// How far (points) the same item may move between pages and still match: a centred page number
/// shifts by half a digit.
const SNAP: f64 = 4.0;
/// At most this many items per page are looked at, so a hostile page stays quick.
const MAX_ITEMS: usize = 4096;

/// Which band an item is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Band {
    Header,
    Footer,
}

/// The running items of a document, per page: which blocks and images belong to the header or
/// footer (`None` for body content).
#[derive(Debug, Default)]
pub(crate) struct Running {
    pub(crate) blocks: Vec<Vec<Option<Band>>>,
    pub(crate) images: Vec<Vec<Option<Band>>>,
}

impl Running {
    /// Whether any page has a running item in `band`.
    #[cfg(test)]
    pub(crate) fn has(&self, band: Band) -> bool {
        self.blocks.iter().chain(&self.images).flatten().any(|b| *b == Some(band))
    }

    /// The page (0-based) whose `band` holds the most running items: the one the part is built
    /// from.
    pub(crate) fn representative(&self, band: Band) -> Option<usize> {
        let count = |i: usize| {
            let n = |v: &Vec<Vec<Option<Band>>>| v.get(i).map_or(0, |items| items.iter().filter(|b| **b == Some(band)).count());
            n(&self.blocks) + n(&self.images)
        };
        (0..self.blocks.len()).filter(|i| count(*i) > 0).max_by_key(|i| (count(*i), std::cmp::Reverse(*i)))
    }
}

/// What makes two items the same running item: its band, its height on the page (snapped), and
/// its content (text with digits folded, or a picture's bytes).
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    band: Band,
    y: i64,
    content: u64,
}

/// The band `rect` is in on a page `height` tall, if any.
fn band(rect: [f64; 4], height: f64) -> Option<Band> {
    if !(height.is_finite() && height > 0.0 && rect.iter().all(|v| v.is_finite())) {
        return None;
    }
    if rect[1] >= height * (1.0 - HEADER_BAND) {
        Some(Band::Header)
    } else if rect[3] <= height * FOOTER_BAND {
        Some(Band::Footer)
    } else {
        None
    }
}

/// `v` snapped to the [`SNAP`] grid (non-finite values snap to 0).
fn snap(v: f64) -> i64 {
    if v.is_finite() { (v / SNAP).round().clamp(-1e9, 1e9) as i64 } else { 0 }
}

fn hash_of(value: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

/// Text with every run of digits folded into one `#`, so page numbers compare equal.
fn fold_digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_digits = false;
    for c in text.trim().chars() {
        if c.is_ascii_digit() {
            if !in_digits {
                out.push('#');
            }
            in_digits = true;
        } else {
            out.push(c);
            in_digits = false;
        }
    }
    out
}

/// Each block's line key: the line it is on in its band, as the text the line reads in order
/// (digits folded, spaces dropped). A footer is the same line on every page however the page
/// splits it into runs, sizes or fonts (a page an edit redrew in a fallback font, a page number
/// set larger than the rest), so the line matches where its blocks don't. Blocks `taken` by a
/// table are on no line.
fn line_keys(p: &Page, taken: &[bool]) -> Vec<Option<Key>> {
    let n = p.blocks.len().min(MAX_ITEMS);
    let mut keys: Vec<Option<Key>> = vec![None; n];
    // Lines: (band, bottom, top, blocks).
    let mut lines: Vec<(Band, f64, f64, Vec<usize>)> = Vec::new();
    for (j, b) in p.blocks.iter().enumerate().take(n) {
        let Some(band) = band(b.rect, p.height).filter(|_| b.rotation.abs() <= 0.1 && !taken.get(j).copied().unwrap_or(false)) else { continue };
        let (lo, hi) = (b.rect[1], b.rect[3]);
        let found = lines.iter_mut().find(|(lb, l0, l1, _)| *lb == band && hi.min(*l1) - lo.max(*l0) > 0.5 * (hi - lo).min(*l1 - *l0));
        match found {
            Some((_, l0, l1, members)) => {
                *l0 = l0.min(lo);
                *l1 = l1.max(hi);
                members.push(j);
            }
            None => lines.push((band, lo, hi, vec![j])),
        }
    }
    for (band, _, _, mut members) in lines {
        members.sort_by(|&a, &b| {
            let x = |j: usize| p.blocks.get(j).map_or(0.0, |b| b.rect[0]);
            x(a).total_cmp(&x(b))
        });
        let text: String =
            members.iter().filter_map(|&j| p.blocks.get(j)).map(|b| fold_digits(&b.text)).collect::<String>().split_whitespace().collect();
        let key = Key { band, y: i64::MIN, content: hash_of(("line", fold_digits(&text))) };
        for j in members {
            if let Some(slot) = keys.get_mut(j) {
                *slot = Some(key.clone());
            }
        }
    }
    keys
}

/// The running headers and footers of `pages`. A document of one page has none.
pub(crate) fn detect(pages: &[Page]) -> Running {
    let mut running = Running {
        blocks: pages.iter().map(|p| vec![None; p.blocks.len()]).collect(),
        images: pages.iter().map(|p| vec![None; p.images.len()]).collect(),
    };
    if pages.len() < MIN_PAGES {
        return running;
    }
    // The text of a table a Tagged PDF declares is the table's, though a table that runs over
    // several pages repeats its header at the top of each: "At least" over p1040's EIC tables is
    // no running header. (A table found from the layout alone may be a row of running text.)
    let taken: Vec<Vec<bool>> = pages
        .iter()
        .map(|p| {
            let banded = || p.blocks.iter().take(MAX_ITEMS).any(|b| band(b.rect, p.height).is_some());
            if p.blocks.iter().any(|b| b.cell.is_some()) && banded() { super::super::layout::tables(&p.blocks, &p.rules).1 } else { Vec::new() }
        })
        .collect();
    // Each item's key, per page; then on how many pages each key is.
    let block_keys: Vec<Vec<Option<Key>>> = pages
        .iter()
        .zip(&taken)
        .map(|(p, taken)| {
            p.blocks
                .iter()
                .take(MAX_ITEMS)
                .enumerate()
                .map(|(j, b)| {
                    let band = band(b.rect, p.height).filter(|_| b.rotation.abs() <= 0.1 && !taken.get(j).copied().unwrap_or(false))?;
                    Some(Key { band, y: snap(b.rect[1]), content: hash_of((fold_digits(&b.text), snap(b.size))) })
                })
                .collect()
        })
        .collect();
    let line_keys: Vec<Vec<Option<Key>>> = pages.iter().zip(&taken).map(|(p, taken)| line_keys(p, taken)).collect();
    let image_keys: Vec<Vec<Option<Key>>> = pages
        .iter()
        .map(|p| {
            p.images
                .iter()
                .take(MAX_ITEMS)
                .map(|im| {
                    let band = band(im.rect, p.height)?;
                    Some(Key { band, y: snap(im.rect[1]), content: hash_of((&*im.bytes, snap(im.rect[2] - im.rect[0]))) })
                })
                .collect()
        })
        .collect();
    let mut pages_with: HashMap<&Key, usize> = HashMap::new();
    for ((blocks, lines), images) in block_keys.iter().zip(&line_keys).zip(&image_keys) {
        let mut seen: Vec<&Key> = blocks.iter().chain(lines).chain(images).flatten().collect();
        seen.sort_by_key(|k| (k.band as u8, k.y, k.content));
        seen.dedup();
        for k in seen {
            *pages_with.entry(k).or_default() += 1;
        }
    }
    let needed = MIN_PAGES.max((pages.len() as f64 * MIN_SHARE).ceil() as usize);
    let is_running = |k: &Option<Key>| k.as_ref().filter(|k| pages_with.get(k).is_some_and(|n| *n >= needed)).map(|k| k.band);
    for (i, keys) in block_keys.iter().enumerate() {
        for (j, k) in keys.iter().enumerate() {
            let line = line_keys.get(i).and_then(|l| l.get(j)).cloned().flatten();
            if let Some(slot) = running.blocks.get_mut(i).and_then(|v| v.get_mut(j)) {
                *slot = is_running(k).or_else(|| is_running(&line));
            }
        }
    }
    for (i, keys) in image_keys.iter().enumerate() {
        for (j, k) in keys.iter().enumerate() {
            if let Some(slot) = running.images.get_mut(i).and_then(|v| v.get_mut(j)) {
                *slot = is_running(k);
            }
        }
    }
    running
}

/// The rules (with their colours) of `page` that go with `band`: all of them for the body
/// (`None`), those in the band for a part.
fn rules_in(page: &Page, band: Option<Band>) -> impl Iterator<Item = ([f64; 4], Option<[f64; 3]>)> + '_ {
    page.rules
        .iter()
        .enumerate()
        .map(|(k, r)| (*r, page.rule_colors.get(k).copied().flatten()))
        .filter(move |(r, _)| band.is_none() || self::band(*r, page.height) == band)
}

/// `page` with only its items in `band` (`Some`) or only its body items (`None`).
pub(crate) fn split(page: &Page, running: &Running, index: usize, band: Option<Band>) -> Page {
    let keep = |marks: Option<&Vec<Option<Band>>>, j: usize| marks.and_then(|m| m.get(j)).copied().flatten() == band;
    Page {
        blocks: page.blocks.iter().enumerate().filter(|(j, _)| keep(running.blocks.get(index), *j)).map(|(_, b)| b.clone()).collect(),
        images: page.images.iter().enumerate().filter(|(j, _)| keep(running.images.get(index), *j)).map(|(_, im)| im.clone()).collect(),
        // Rules and fills stay with the body: they place tables and shade paragraphs there. A
        // part keeps the rules in its band, which border its paragraphs (a line over a footer).
        rules: rules_in(page, band).map(|(r, _)| r).collect(),
        rule_colors: rules_in(page, band).map(|(_, c)| c).collect(),
        fills: if band.is_none() { page.fills.clone() } else { Vec::new() },
        ..page.clone()
    }
}

/// A part's text line no taller than this many times its size is one line of text: only those
/// share a line with other text.
const ONE_LINE: f64 = 1.7;
/// At most this many stretches of a part are matched into lines, so a hostile part stays quick;
/// past it each stretch is a line of its own.
const MAX_STRETCHES: usize = 128;

/// What a header or footer part is made of, in order.
pub(crate) enum Piece<'a> {
    /// A table or a picture, flowed as the body flows it.
    Item(Item<'a>),
    /// One line of text: its stretches from left to right (the runs of each), and its heading
    /// level.
    Line(Vec<Vec<Run<'a>>>, u8),
}

/// The box around `runs`' blocks; `None` when it is not finite.
pub(crate) fn runs_box(runs: &[Run]) -> Option<[f64; 4]> {
    let first = runs.first()?.block.rect;
    let b = runs.iter().fold(first, |a, r| {
        let q = r.block.rect;
        [a[0].min(q[0]), a[1].min(q[1]), a[2].max(q[2]), a[3].max(q[3])]
    });
    b.iter().all(|v| v.is_finite()).then_some(b)
}

/// Whether boxes `a` and `b` share a line: they overlap by more than half the shorter's height.
fn same_line(a: [f64; 4], b: [f64; 4]) -> bool {
    let overlap = a[3].min(b[3]) - a[1].max(b[1]);
    overlap > 0.5 * (a[3] - a[1]).min(b[3] - b[1])
}

/// The items of a header or footer part with its text set line by line, as the page sets it: a
/// paragraph the body flow joined over several lines (two lines set flush right, a title above a
/// date) is a line each, and the paragraphs that share a line (a title at the left, the page
/// number at the right) are its stretches. A line goes where its first stretch was.
pub(crate) fn lines(items: Vec<Item<'_>>) -> Vec<Piece<'_>> {
    /// One stretch of text: its runs, heading level, box, and whether it is one line tall.
    struct Stretch<'a> {
        runs: Vec<Run<'a>>,
        lvl: u8,
        rect: Option<[f64; 4]>,
        one_line: bool,
    }
    enum Slot<'a> {
        Item(Item<'a>),
        Stretch(usize),
    }
    let mut stretches: Vec<Option<Stretch>> = Vec::new();
    let mut slots: Vec<Slot> = Vec::new();
    for it in items {
        let Item::Para(runs, lvl) = it else {
            slots.push(Slot::Item(it));
            continue;
        };
        // The paragraph's runs, a line each: a run goes on the line before when it shares it.
        let mut split: Vec<Vec<Run>> = Vec::new();
        for r in runs {
            match split.last_mut() {
                Some(line) if runs_box(line).is_some_and(|b| same_line(b, r.block.rect)) => line.push(r),
                _ => split.push(vec![r]),
            }
        }
        for line in split {
            let rect = runs_box(&line);
            let size = line.iter().map(|r| r.block.size).fold(0.0, f64::max);
            let one_line = rect.is_some_and(|b| size.is_finite() && size > 0.0 && b[3] - b[1] <= ONE_LINE * size);
            slots.push(Slot::Stretch(stretches.len()));
            stretches.push(Some(Stretch { runs: line, lvl, rect, one_line }));
        }
    }
    // Each stretch's line: the first line before it that it shares, clear of that line's
    // stretches; a line of its own otherwise.
    let mut line_of: Vec<usize> = Vec::with_capacity(stretches.len());
    for (k, s) in stretches.iter().enumerate() {
        let Some(s) = s.as_ref().filter(|s| s.one_line) else {
            line_of.push(k);
            continue;
        };
        let other = |j: usize| stretches.get(j).and_then(Option::as_ref);
        let joins = |j: usize| other(j).is_some_and(|a| a.one_line && matches!((a.rect, s.rect), (Some(a), Some(b)) if same_line(a, b)));
        let clear = |line: usize| {
            line_of
                .iter()
                .enumerate()
                .filter(|(_, l)| **l == line)
                .all(|(j, _)| matches!((other(j).and_then(|a| a.rect), s.rect), (Some(a), Some(b)) if a[2] <= b[0] || b[2] <= a[0]))
        };
        let line =
            if stretches.len() > MAX_STRETCHES { None } else { (0..k).filter(|&j| line_of.get(j) == Some(&j)).find(|&j| joins(j) && clear(j)) };
        line_of.push(line.unwrap_or(k));
    }
    let mut out = Vec::with_capacity(slots.len());
    for slot in slots {
        match slot {
            Slot::Item(it) => out.push(Piece::Item(it)),
            Slot::Stretch(k) => {
                // A line is written once, where its first stretch is; its stretches left to right.
                if line_of.get(k) != Some(&k) {
                    continue;
                }
                let mut members: Vec<Stretch> =
                    line_of.iter().enumerate().filter(|(_, l)| **l == k).filter_map(|(j, _)| stretches.get_mut(j).and_then(Option::take)).collect();
                members.sort_by(|a, b| {
                    let x = |s: &Stretch| s.rect.map_or(f64::INFINITY, |r| r[0]);
                    x(a).total_cmp(&x(b))
                });
                let lvl = members.iter().map(|s| s.lvl).min().unwrap_or(0);
                out.push(Piece::Line(members.into_iter().map(|s| s.runs).collect(), lvl));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Block, Image};

    fn block(text: &str, y: f64) -> Block {
        Block { text: text.into(), rect: [72.0, y, 300.0, y + 10.0], size: 9.0, ..Block::default() }
    }

    fn page(blocks: Vec<Block>, images: Vec<Image>) -> Page {
        Page { width: 612.0, height: 792.0, blocks, images, ..Page::default() }
    }

    fn logo() -> Image {
        Image { ext: "png", bytes: std::sync::Arc::from(&b"logo"[..]), rect: [72.0, 720.0, 540.0, 780.0], size: [468.0, 60.0], rotation: 0.0 }
    }

    #[test]
    fn a_repeated_letterhead_and_numbered_footer_are_running() {
        let pages: Vec<Page> = (1..=3)
            .map(|n| page(vec![block(&format!("Body text on page {n}"), 400.0), block(&format!("ACME | Page {n}"), 30.0)], vec![logo()]))
            .collect();
        let r = detect(&pages);
        for i in 0..3 {
            assert_eq!(r.blocks[i], vec![None, Some(Band::Footer)], "page {i}");
            assert_eq!(r.images[i], vec![Some(Band::Header)], "page {i}");
        }
        assert!(r.has(Band::Header) && r.has(Band::Footer));
        assert_eq!(r.representative(Band::Footer), Some(0));
        let body = split(&pages[1], &r, 1, None);
        assert_eq!(body.blocks.len(), 1);
        assert!(body.images.is_empty());
        assert_eq!(split(&pages[1], &r, 1, Some(Band::Footer)).blocks[0].text, "ACME | Page 2");
    }

    #[test]
    fn a_single_page_and_text_that_does_not_repeat_have_no_running_items() {
        let one = vec![page(vec![block("ACME | Page 1", 30.0)], vec![logo()])];
        assert!(!detect(&one).has(Band::Footer));
        // A different line at the foot of each of five pages, and a footer on only one of them.
        let pages: Vec<Page> = ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"].iter().map(|t| page(vec![block(t, 30.0)], Vec::new())).collect();
        let r = detect(&pages);
        assert!(!r.has(Band::Footer) && !r.has(Band::Header));
    }

    #[test]
    fn hostile_geometry_is_never_running() {
        let bad = Block { rect: [f64::NAN, f64::INFINITY, 0.0, -1.0], ..block("ACME", 0.0) };
        let pages = vec![page(vec![bad.clone()], Vec::new()), page(vec![bad], Vec::new()), Page { height: f64::NAN, ..Page::default() }];
        assert!(!detect(&pages).has(Band::Footer));
        assert_eq!(fold_digits(" Page 12 of 340 "), "Page # of #");
    }

    /// A tagged table over the top of each page repeats the header its rules draw ("At least"
    /// over p1040's EIC tables): that header is the table's, not a running header, while the
    /// page's own header line still is.
    #[test]
    fn a_tagged_tables_repeated_header_is_not_running() {
        let at = |text: &str, r: [f64; 4]| Block { text: text.into(), rect: r, size: 7.0, ..Block::default() };
        let tag = |row: u32, cell: u32| Some(crate::layout::CellTag { table: 1, row, cell, ..crate::layout::CellTag::default() });
        let rules = vec![
            [40.0, 760.0, 200.0, 760.5],
            [100.0, 745.0, 200.0, 745.5],
            [40.0, 730.0, 200.0, 730.5],
            [40.0, 730.0, 40.5, 760.0],
            [100.0, 730.0, 100.5, 760.0],
            [150.0, 730.0, 150.5, 745.0],
            [200.0, 730.0, 200.5, 760.0],
        ];
        let pages: Vec<Page> = (1..=3)
            .map(|n| {
                let blocks = vec![
                    at(&format!("ACME | Page {n}"), [40.0, 775.0, 200.0, 784.0]),
                    at("Amount", [45.0, 735.0, 90.0, 755.0]),
                    at("Your credit is", [110.0, 748.0, 190.0, 757.0]),
                    at("0", [135.0, 733.0, 140.0, 742.0]),
                    at("1", [185.0, 733.0, 190.0, 742.0]),
                    Block { cell: tag(10, 100), ..at(&format!("{n}7,600"), [60.0, 715.0, 90.0, 725.0]) },
                    Block { cell: tag(10, 101), ..at(&format!("{n}2"), [138.0, 715.0, 145.0, 725.0]) },
                    Block { cell: tag(10, 102), ..at(&format!("{n},234"), [178.0, 715.0, 195.0, 725.0]) },
                    Block { cell: tag(11, 103), ..at(&format!("{n}7,650"), [60.0, 702.0, 90.0, 712.0]) },
                    Block { cell: tag(11, 104), ..at(&format!("{n}9"), [141.0, 702.0, 145.0, 712.0]) },
                    Block { cell: tag(11, 105), ..at(&format!("{n},240"), [178.0, 702.0, 195.0, 712.0]) },
                ];
                Page { rules: rules.clone(), ..page(blocks, Vec::new()) }
            })
            .collect();
        let r = detect(&pages);
        for (i, flags) in r.blocks.iter().enumerate() {
            assert_eq!(flags.first(), Some(&Some(Band::Header)), "page {i}: the page's header line");
            assert!(flags.iter().skip(1).all(Option::is_none), "page {i}: the table's text is body text: {flags:?}");
        }
    }

    /// A footer is the same line on every page however a page splits it: most pages draw the
    /// number as a run of its own in a larger size, one page (redrawn by an edit, in another
    /// font, a few points lower) draws the whole line as one run. Every page's footer is running.
    #[test]
    fn a_footer_line_matches_however_its_runs_are_split() {
        let split_footer = |n: u32| {
            let text = Block { size: 8.0, rect: [208.0, 24.0, 398.0, 33.0], ..block("SCI | Erik | P.O. TBC | Page ", 24.0) };
            let number = Block { size: 10.5, rect: [398.5, 23.0, 404.0, 34.6], ..block(&n.to_string(), 23.0) };
            page(vec![block("Body text of the page.", 400.0), text, number], Vec::new())
        };
        let mut pages: Vec<Page> = (1..=4).map(split_footer).collect();
        let redrawn =
            Block { size: 8.0, font: "Helvetica".into(), rect: [206.0, 27.4, 405.8, 36.6], ..block("SCI | Erik | P.O. TBC | Page 5", 27.4) };
        pages.push(page(vec![block("The last page's body.", 400.0), redrawn], Vec::new()));
        let r = detect(&pages);
        assert_eq!(r.blocks[4], [None, Some(Band::Footer)], "the redrawn footer stays in the body");
        assert!(r.blocks[..4].iter().all(|b| b[..] == [None, Some(Band::Footer), Some(Band::Footer)]), "{:?}", r.blocks);
    }
}
