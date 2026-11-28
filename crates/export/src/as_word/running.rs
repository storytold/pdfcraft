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

use super::super::layout::Page;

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

/// The running headers and footers of `pages`. A document of one page has none.
pub(crate) fn detect(pages: &[Page]) -> Running {
    let mut running = Running {
        blocks: pages.iter().map(|p| vec![None; p.blocks.len()]).collect(),
        images: pages.iter().map(|p| vec![None; p.images.len()]).collect(),
    };
    if pages.len() < MIN_PAGES {
        return running;
    }
    // Each item's key, per page; then on how many pages each key is.
    let block_keys: Vec<Vec<Option<Key>>> = pages
        .iter()
        .map(|p| {
            p.blocks
                .iter()
                .take(MAX_ITEMS)
                .map(|b| {
                    let band = band(b.rect, p.height).filter(|_| b.rotation.abs() <= 0.1)?;
                    Some(Key { band, y: snap(b.rect[1]), content: hash_of((fold_digits(&b.text), snap(b.size))) })
                })
                .collect()
        })
        .collect();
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
    for page in block_keys.iter().zip(&image_keys) {
        let mut seen: Vec<&Key> = page.0.iter().chain(page.1).flatten().collect();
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
            if let Some(slot) = running.blocks.get_mut(i).and_then(|v| v.get_mut(j)) {
                *slot = is_running(k);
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

/// `page` with only its items in `band` (`Some`) or only its body items (`None`).
pub(crate) fn split(page: &Page, running: &Running, index: usize, band: Option<Band>) -> Page {
    let keep = |marks: Option<&Vec<Option<Band>>>, j: usize| marks.and_then(|m| m.get(j)).copied().flatten() == band;
    Page {
        blocks: page.blocks.iter().enumerate().filter(|(j, _)| keep(running.blocks.get(index), *j)).map(|(_, b)| b.clone()).collect(),
        images: page.images.iter().enumerate().filter(|(j, _)| keep(running.images.get(index), *j)).map(|(_, im)| im.clone()).collect(),
        // Rules and fills stay with the body: they place tables and shade paragraphs there.
        rules: if band.is_none() { page.rules.clone() } else { Vec::new() },
        fills: if band.is_none() { page.fills.clone() } else { Vec::new() },
        ..page.clone()
    }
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
}
