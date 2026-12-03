//! Running headers and footers: the text and pictures a document repeats at the top or bottom of
//! its pages (a letterhead, "Company | Client | Page 3", a book's running heads). Word keeps them
//! in header and footer parts (`w:hdr`/`w:ftr`, ECMA-376 Part 1 §17.10) that its pages show, not
//! as body text that repeats on every page and pushes the body onto extra pages.
//!
//! An item is running when it sits in the top or bottom band of its page and the same item, at
//! the same height, is on at least [`MIN_PAGES`] pages and [`MIN_SHARE`] of them, or of the pages
//! of one parity: a book sets one head on its left-hand pages and another on its right-hand ones
//! (ECMA-376 §17.10.1, even and odd headers). Digits may differ (page numbers), so `Page 3` and
//! `Page 4` are the same footer. A head whose text changes from chapter to chapter is the same
//! item by its place and style instead (see [`head_like`]). Pages are compared on what they draw
//! only; a Tagged PDF's pagination artifacts are a later, stricter source.
//!
//! The pages whose bands hold the same items (digits folded) share one part: a document whose
//! heads change by chapter has a part per chapter, and one whose left-hand and right-hand pages
//! set their heads in different places has even and odd parts ([`Parts::mirrored`]).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use super::super::layout::{Item, Page, Run, body_size};
use super::super::typo::{UPRIGHT, one_line, same_line};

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
/// At most this many of a page's band blocks are compared with the rest of the page to tell
/// whether they are set off from it ([`head_like`]), so a hostile page stays quick. A page's
/// running heads are a line or two at each edge.
const MAX_HEAD_CANDIDATES: usize = 64;
/// At most this many different header (or footer) parts are written, so a hostile document
/// stays small; the pages past them keep their band's text in the body.
const MAX_PARTS: usize = 512;
/// Sizes are compared on a grid of half a point, the step [`body_size`] measures the text size
/// in.
const SIZE_STEP: f64 = 0.5;

/// Which band an item is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Band {
    Header,
    Footer,
}

/// The parts a band's running items make: which page each part is built from, which part each
/// page shows, and whether the left-hand and right-hand pages set their items in different
/// places.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    /// The page (0-based) each part is built from.
    pub(crate) sources: Vec<usize>,
    /// The part each page shows (`None` for a page with no running item in the band).
    pub(crate) of_page: Vec<Option<usize>>,
    /// No odd page lays out its items as an even page does (the head of a left-hand page flush
    /// left, that of a right-hand page flush right): Word shows the part of an even page as an
    /// even header and that of an odd page as a default one (ECMA-376 §17.10.1,
    /// `w:evenAndOddHeaders`, §17.15.1.35).
    pub(crate) mirrored: bool,
}

/// The running items of a document, per page: which blocks and images belong to the header or
/// footer (`None` for body content), and the parts they make.
#[derive(Debug, Default)]
pub(crate) struct Running {
    pub(crate) blocks: Vec<Vec<Option<Band>>>,
    pub(crate) images: Vec<Vec<Option<Band>>>,
    pub(crate) header: Parts,
    pub(crate) footer: Parts,
}

impl Running {
    /// Whether any page has a running item in `band`.
    #[cfg(test)]
    pub(crate) fn has(&self, band: Band) -> bool {
        self.blocks.iter().chain(&self.images).flatten().any(|b| *b == Some(band))
    }

    /// The parts of `band`.
    pub(crate) fn parts(&self, band: Band) -> &Parts {
        match band {
            Band::Header => &self.header,
            Band::Footer => &self.footer,
        }
    }
}

/// What makes two items the same running item: its band, its height on the page (snapped), and
/// its content (text with digits folded, or a picture's bytes), or its place and style.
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

/// A text size on the [`SIZE_STEP`] grid (non-finite values snap to 0).
fn size_step(v: f64) -> i64 {
    if v.is_finite() { (v / SIZE_STEP).round().clamp(-1e9, 1e9) as i64 } else { 0 }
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

/// `text` with the page number `page` folded into one `#` where Word's part writes it as a
/// `PAGE` field (its first run of digits that is the number), its other digits kept: pages whose
/// parts differ only in their page numbers share one part, and pages whose other numbers differ
/// (an invoice's own number) don't, as a part shows one page's digits on every page.
fn fold_page(text: &str, page: usize) -> String {
    let text = text.trim();
    let n = page.to_string();
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let at = text
        .match_indices(n.as_str())
        .map(|(i, _)| i)
        .find(|&i| !digit(text.get(..i).and_then(|t| t.chars().next_back())) && !digit(text.get(i + n.len()..).and_then(|t| t.chars().next())));
    match at {
        Some(i) => format!("{}#{}", text.get(..i).unwrap_or_default(), text.get(i + n.len()..).unwrap_or_default()),
        None => text.to_string(),
    }
}

/// A font's `/BaseFont` without its subset tag ([`crate::clip::without_subset_tag`]).
fn face(base_font: &str) -> &str {
    crate::clip::without_subset_tag(base_font)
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
    for j in 0..n {
        let Some(band) = banded(p, j, taken) else { continue };
        let Some(b) = p.blocks.get(j) else { continue };
        let (lo, hi) = (b.rect[1], b.rect[3]);
        let found = lines.iter_mut().find(|(lb, l0, l1, _)| *lb == band && same_line([0.0, lo, 0.0, hi], [0.0, *l0, 0.0, *l1]));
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

/// The band block `j` of `p` is in, when it is upright and no table (`taken`) holds it.
fn banded(p: &Page, j: usize, taken: &[bool]) -> Option<Band> {
    let b = p.blocks.get(j)?;
    band(b.rect, p.height).filter(|_| b.rotation.abs() <= UPRIGHT && !taken.get(j).copied().unwrap_or(false))
}

/// The style of a document's text: its size ([`body_size`]) and the face most of the text in
/// that size is set in (subset tag dropped, with its weight and slant).
struct BodyStyle<'a> {
    size: f64,
    face: (&'a str, bool, bool),
}

/// The style of the text of `pages`.
fn body_style(pages: &[Page]) -> BodyStyle<'_> {
    let size = body_size(pages);
    let mut chars: HashMap<(&str, bool, bool), usize> = HashMap::new();
    for b in pages.iter().flat_map(|p| p.blocks.iter().take(MAX_ITEMS)).filter(|b| size_step(b.size) == size_step(size)) {
        let n = chars.entry((face(&b.font), b.bold, b.italic)).or_default();
        *n = n.saturating_add(b.text.len());
    }
    let face = chars.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map_or(("", false, false), |(f, _)| f);
    BodyStyle { size, face }
}

/// Whether block `j` of `p`, in `band`, is set as a running head is: one line, set apart from
/// the document's text (`body`) by a smaller size or another face, weight or slant, never larger,
/// and set off from the text on its page by at least a blank line of that text (an em). A
/// running head sits in the margin above or below the text block, in the text size or smaller and
/// commonly in italic, small capitals or another weight, with at least a line's space between
/// them; a page's first or last line of text is a line pitch from the next one and set as the
/// text is, and a page's title is set larger than its text. Such a head is the same item on every
/// page by its place and style, whatever its text says.
fn head_like(p: &Page, j: usize, band: Band, body: &BodyStyle) -> bool {
    let Some(b) = p.blocks.get(j) else { return false };
    let (size, body_size) = (size_step(b.size), size_step(body.size));
    let apart = size < body_size || (face(&b.font), b.bold, b.italic) != body.face;
    if !(b.size.is_finite() && b.size > 0.0 && size <= body_size && apart && one_line(b.rect[3] - b.rect[1], b.size)) {
        return false;
    }
    // The nearest line of text toward the body: below a header, above a footer. A paragraph that
    // starts on the head's line counts by its rows, so its second row is that nearest line; one
    // whose rows are not known counts by its whole box unless it is one line.
    let rows = p.blocks.iter().take(MAX_ITEMS).enumerate().filter(|(k, _)| *k != j).flat_map(|(_, o)| {
        let whole = std::slice::from_ref(&o.rect);
        let rows = if o.row_boxes.is_empty() { whole } else { &o.row_boxes[..] };
        let alone = rows.len() > 1 || one_line(o.rect[3] - o.rect[1], o.size);
        rows.iter().filter(move |r| r.iter().all(|v| v.is_finite()) && !(alone && same_line(**r, b.rect)))
    });
    let gap = rows
        .filter_map(|o| match band {
            Band::Header => (o[1] < b.rect[1]).then(|| b.rect[1] - o[3]),
            Band::Footer => (o[3] > b.rect[3]).then(|| o[1] - b.rect[3]),
        })
        .fold(f64::INFINITY, f64::min);
    gap >= body.size
}

/// Where a head keeps its place while its text changes: its left edge, its centre or its right
/// edge, whichever its alignment holds.
fn anchors(r: [f64; 4]) -> [(u8, i64); 3] {
    [(0, snap(r[0])), (1, snap((r[0] + r[2]) / 2.0)), (2, snap(r[2]))]
}

/// The running headers and footers of `pages`. A document of one page has none.
pub(crate) fn detect(pages: &[Page]) -> Running {
    let mut running = Running {
        blocks: pages.iter().map(|p| vec![None; p.blocks.len()]).collect(),
        images: pages.iter().map(|p| vec![None; p.images.len()]).collect(),
        ..Running::default()
    };
    if pages.len() < MIN_PAGES {
        return running;
    }
    let body = body_style(pages);
    // The text of a table a Tagged PDF declares is the table's, though a table that runs over
    // several pages repeats its header at the top of each: a column heading repeated over a
    // table on every page is no running header. (A table found from the layout alone may be a row of running text.)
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
            (0..p.blocks.len().min(MAX_ITEMS))
                .map(|j| {
                    let band = banded(p, j, taken)?;
                    let b = p.blocks.get(j)?;
                    Some(Key { band, y: snap(b.rect[1]), content: hash_of((fold_digits(&b.text), snap(b.size))) })
                })
                .collect()
        })
        .collect();
    let line_keys: Vec<Vec<Option<Key>>> = pages.iter().zip(&taken).map(|(p, taken)| line_keys(p, taken)).collect();
    // Each head-like block's place keys: its band, height, face, size and one of its anchors.
    let place_keys: Vec<Vec<Vec<Key>>> = pages
        .iter()
        .zip(&taken)
        .map(|(p, taken)| {
            let mut candidates = 0usize;
            (0..p.blocks.len().min(MAX_ITEMS))
                .map(|j| {
                    let (Some(band), Some(b)) = (banded(p, j, taken), p.blocks.get(j)) else { return Vec::new() };
                    candidates += 1;
                    if candidates > MAX_HEAD_CANDIDATES || !head_like(p, j, band, &body) {
                        return Vec::new();
                    }
                    let style = (face(&b.font), size_step(b.size), b.bold, b.italic);
                    anchors(b.rect).iter().map(|a| Key { band, y: snap(b.rect[1]), content: hash_of(("place", style, a)) }).collect()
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
    // On how many pages of each parity (odd pages first, counting from 1) each key is.
    let mut pages_with: HashMap<&Key, [usize; 2]> = HashMap::new();
    for (i, (((blocks, lines), places), images)) in block_keys.iter().zip(&line_keys).zip(&place_keys).zip(&image_keys).enumerate() {
        let mut seen: Vec<&Key> = blocks.iter().chain(lines).chain(images).flatten().chain(places.iter().flatten()).collect();
        seen.sort_by_key(|k| (k.band as u8, k.y, k.content));
        seen.dedup();
        for k in seen {
            if let Some(n) = pages_with.entry(k).or_default().get_mut(i % 2) {
                *n += 1;
            }
        }
    }
    let needed = |n: usize| MIN_PAGES.max((n as f64 * MIN_SHARE).ceil() as usize);
    let (odd, even) = (pages.len().div_ceil(2), pages.len() / 2);
    // An item on enough of all the pages repeats; one on enough of the pages of one side repeats
    // when it is set as a head (`head`), since text on half the pages is weaker evidence.
    let repeats = |k: &Key, head: bool| {
        pages_with.get(k).is_some_and(|&[a, b]| a.saturating_add(b) >= needed(pages.len()) || (head && (a >= needed(odd) || b >= needed(even))))
    };
    let is_running = |k: &Option<Key>, head: bool| k.as_ref().filter(|k| repeats(k, head)).map(|k| k.band);
    // Each running block's place on its page: how the page lays out its band.
    let mut places: Vec<Vec<Option<u64>>> = pages.iter().map(|p| vec![None; p.blocks.len()]).collect();
    for (i, keys) in block_keys.iter().enumerate() {
        for (j, k) in keys.iter().enumerate() {
            let line = line_keys.get(i).and_then(|l| l.get(j)).cloned().flatten();
            // Only a head-like block has place keys.
            let places_of = place_keys.get(i).and_then(|p| p.get(j)).map_or(&[][..], |keys| &keys[..]);
            let head = !places_of.is_empty();
            let place = places_of.iter().find(|k| repeats(k, true));
            let band = is_running(k, head).or_else(|| is_running(&line, head)).or_else(|| place.map(|k| k.band));
            if let Some(slot) = running.blocks.get_mut(i).and_then(|v| v.get_mut(j)) {
                *slot = band;
            }
            let Some(slot) = places.get_mut(i).and_then(|v| v.get_mut(j)).filter(|_| band.is_some()) else { continue };
            // A head whose text changes is placed by the anchor it keeps; one whose text repeats
            // by its left edge.
            let x0 = pages.get(i).and_then(|p| p.blocks.get(j)).map_or(0, |b| snap(b.rect[0]));
            *slot = Some(place.map_or_else(|| hash_of(("at", k.as_ref().map(|k| k.y), x0)), |k| hash_of((k.y, k.content))));
        }
    }
    for (i, keys) in image_keys.iter().enumerate() {
        for (j, k) in keys.iter().enumerate() {
            if let Some(slot) = running.images.get_mut(i).and_then(|v| v.get_mut(j)) {
                *slot = is_running(k, true);
            }
        }
    }
    running.header = group(pages, &mut running, &places, &image_keys, Band::Header);
    running.footer = group(pages, &mut running, &places, &image_keys, Band::Footer);
    running
}

/// The parts of `band`: the pages whose running items in it are the same (page numbers folded,
/// [`fold_page`]) share one. A page past [`MAX_PARTS`] parts keeps its band's items in the body.
fn group(pages: &[Page], running: &mut Running, places: &[Vec<Option<u64>>], image_keys: &[Vec<Option<Key>>], band: Band) -> Parts {
    let mut parts = Parts { of_page: vec![None; pages.len()], ..Parts::default() };
    let mut by_content: HashMap<u64, usize> = HashMap::new();
    // The layouts of the band (where its items are) the odd pages and the even pages have, and on
    // how many pages of the side each is.
    let mut layouts: [HashMap<u64, usize>; 2] = [HashMap::new(), HashMap::new()];
    for (i, p) in pages.iter().enumerate() {
        let marked = |v: &Vec<Vec<Option<Band>>>, j: usize| v.get(i).and_then(|m| m.get(j)).copied().flatten() == Some(band);
        let mut content: Vec<(i64, i64, u64)> = Vec::new();
        let mut layout: Vec<u64> = Vec::new();
        for (j, b) in p.blocks.iter().enumerate().take(MAX_ITEMS) {
            if marked(&running.blocks, j) {
                content.push((snap(b.rect[1]), snap(b.rect[0]), hash_of(fold_page(&b.text, i.saturating_add(1)))));
                layout.extend(places.get(i).and_then(|v| v.get(j)).copied().flatten());
            }
        }
        for (j, k) in image_keys.get(i).into_iter().flatten().enumerate() {
            if let Some(k) = k.as_ref().filter(|_| marked(&running.images, j)) {
                // A part is built from one page: a picture it shares stands where that page has it,
                // so pages that place it elsewhere across or turned have parts of their own.
                let (x, turn) = p.images.get(j).map_or((i64::MIN, 0), |im| (snap(im.rect[0]), snap(im.rotation)));
                content.push((k.y, x, hash_of((k.content, turn))));
                layout.push(hash_of((k.y, k.content)));
            }
        }
        if content.is_empty() {
            continue;
        }
        content.sort_unstable();
        layout.sort_unstable();
        let id = hash_of(&content);
        let next = parts.sources.len();
        let part = match by_content.get(&id) {
            Some(&g) => Some(g),
            None if next < MAX_PARTS => {
                by_content.insert(id, next);
                parts.sources.push(i);
                Some(next)
            }
            None => None,
        };
        if let Some(g) = part {
            if let Some(slot) = parts.of_page.get_mut(i) {
                *slot = Some(g);
            }
            if let Some(l) = layouts.get_mut(i % 2) {
                *l.entry(hash_of(&layout)).or_default() += 1;
            }
        } else {
            // Past the parts a document may have: the items go back to the body.
            for marks in [running.blocks.get_mut(i), running.images.get_mut(i)].into_iter().flatten() {
                marks.iter_mut().filter(|m| **m == Some(band)).for_each(|m| *m = None);
            }
        }
    }
    // The sides are mirrored when each side repeats a layout of its own (on [`MIN_PAGES`] of its
    // pages, as a running item repeats) and no layout is on both.
    let [odd, even] = &layouts;
    let repeats = |side: &HashMap<u64, usize>| side.values().any(|n| *n >= MIN_PAGES);
    parts.mirrored = repeats(odd) && repeats(even) && odd.keys().all(|l| !even.contains_key(l));
    parts
}

/// The rules (with their colours) of `page` that go with `band`: all of them for the body
/// (`None`), those in the band for a part.
fn rules_in(page: &Page, band: Option<Band>) -> impl Iterator<Item = ([f64; 4], Option<[f64; 3]>, f64)> + '_ {
    page.rules
        .iter()
        .enumerate()
        .map(|(k, r)| (*r, page.rule_colors.get(k).copied().flatten(), page.rule_widths.get(k).copied().unwrap_or(f64::NAN)))
        .filter(move |(r, _, _)| band.is_none() || self::band(*r, page.height) == band)
}

/// `page` with only its items in `band` (`Some`) or only its body items (`None`).
pub(crate) fn split(page: &Page, running: &Running, index: usize, band: Option<Band>) -> Page {
    let keep = |marks: Option<&Vec<Option<Band>>>, j: usize| marks.and_then(|m| m.get(j)).copied().flatten() == band;
    Page {
        blocks: page.blocks.iter().enumerate().filter(|(j, _)| keep(running.blocks.get(index), *j)).map(|(_, b)| b.clone()).collect(),
        images: page.images.iter().enumerate().filter(|(j, _)| keep(running.images.get(index), *j)).map(|(_, im)| im.clone()).collect(),
        // Rules and fills stay with the body: they place tables and shade paragraphs there. A
        // part keeps the rules and fills in its band, which border and shade its paragraphs (a
        // line over a footer, a page number set on a coloured band).
        rules: rules_in(page, band).map(|(r, _, _)| r).collect(),
        rule_colors: rules_in(page, band).map(|(_, c, _)| c).collect(),
        // Each kept rule's width with it; a width the page doesn't give stays unknown.
        rule_widths: if band.is_none() { page.rule_widths.clone() } else { rules_in(page, band).map(|(_, _, w)| w).collect() },
        fills: page.fills.iter().filter(|f| band.is_none() || self::band(f.rect, page.height) == band).copied().collect(),
        ..page.clone()
    }
}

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
            let one_line = rect.is_some_and(|b| size.is_finite() && size > 0.0 && one_line(b[3] - b[1], size));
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
        assert_eq!(r.parts(Band::Footer).sources, [0]);
        let body = split(&pages[1], &r, 1, None);
        assert_eq!(body.blocks.len(), 1);
        assert!(body.images.is_empty());
        assert_eq!(split(&pages[1], &r, 1, Some(Band::Footer)).blocks[0].text, "ACME | Page 2");
    }

    /// Headers that differ in a number other than the page's (an invoice's own number) are
    /// running, but each page keeps its own: they don't share a part. Page numbers still do.
    #[test]
    fn a_header_with_each_pages_own_number_is_a_part_of_its_own() {
        let pages: Vec<Page> = [("712", 1), ("883", 2), ("904", 3)]
            .iter()
            .map(|(n, p)| page(vec![block(&format!("Invoice {n} | Page {p}"), 770.0), block("Body text of the invoice.", 400.0)], Vec::new()))
            .collect();
        let r = detect(&pages);
        assert!(r.has(Band::Header));
        assert_eq!(r.parts(Band::Header).sources, [0, 1, 2]);
        let same: Vec<Page> =
            (1..=3).map(|p| page(vec![block(&format!("Invoice 712 | Page {p}"), 770.0), block("Body text.", 400.0)], Vec::new())).collect();
        assert_eq!(detect(&same).parts(Band::Header).sources, [0]);
        assert_eq!(fold_page("Page 12 of 120", 12), "Page # of 120");
    }

    /// A part's rules keep their own widths: a header rule after a thick body rule is as thin
    /// as the page draws it.
    #[test]
    fn a_parts_rules_keep_their_widths() {
        let p = Page {
            rules: vec![[72.0, 400.0, 540.0, 404.0], [72.0, 760.0, 540.0, 761.0]],
            rule_widths: vec![4.0, 1.0],
            ..page(Vec::new(), Vec::new())
        };
        let header = split(&p, &Running::default(), 0, Some(Band::Header));
        assert_eq!((header.rules.len(), header.rule_widths), (1, vec![1.0]));
        assert_eq!(split(&p, &Running::default(), 0, None).rule_widths, [4.0, 1.0]);
    }

    /// A logo on every page, at the left on some and at the right on others, is running, but a
    /// page keeps it where it has it: the two placements are two parts.
    #[test]
    fn a_logo_placed_elsewhere_is_another_part() {
        let at = |x: f64| Image { rect: [x, 740.0, x + 100.0, 780.0], ..logo() };
        let pages: Vec<Page> = [72.0, 440.0, 72.0].iter().map(|x| page(vec![block("Body text.", 400.0)], vec![at(*x)])).collect();
        let r = detect(&pages);
        assert!(r.has(Band::Header));
        assert_eq!(r.parts(Band::Header).sources, [0, 1]);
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

    /// A book's pages, `n` of them, in body text of `size` with a pitch of 1.1 em: even pages set
    /// the book's title and the number in the outer margin's side, odd pages the chapter's title
    /// over the text's left edge and the number at its right, in a smaller italic, an em and more
    /// above the text.
    /// Chapters start on odd pages (`openers`, 1-based), which carry no head.
    fn book(n: usize, size: f64, openers: &[usize]) -> Vec<Page> {
        let (width, height) = (432.0, 648.0);
        let head = 0.75 * size;
        let top = height - 36.0;
        let mut chapter = 0;
        (1..=n)
            .map(|no| {
                let mut blocks = Vec::new();
                if openers.contains(&no) {
                    chapter += 1;
                } else {
                    let at = |text: String, x0: f64, x1: f64| Block {
                        text,
                        rect: [x0, top - head, x1, top],
                        size: head,
                        italic: true,
                        font: "ABCDEF+Serif-Italic".into(),
                        ..Block::default()
                    };
                    let (title, number) = if no % 2 == 0 {
                        (at("The Book of Rules".into(), 262.0, 392.0), at(no.to_string(), 38.0, 48.0))
                    } else {
                        let words = ["Of Rights", "Of the Organisation of the State", "Of Taxes and Budgets"];
                        let title = words.get(chapter % words.len()).copied().unwrap_or("Of Rights");
                        (at(title.into(), 50.0, 50.0 + 4.0 * title.len() as f64), at(no.to_string(), 370.0, 380.0))
                    };
                    blocks.extend([title, number]);
                }
                // The text block: lines at a pitch, its first line in the same place on every page.
                let first = top - head - 2.0 * size - size;
                for k in 0..12 {
                    let y = first - k as f64 * 1.1 * size;
                    let word = |i: usize| ["cedar", "maple", "birch", "alder", "rowan", "hazel", "aspen"][(i + no) % 7];
                    let text = format!("The {} and the {} of the text say something else on every page.", word(k), word(k * 3 + 1));
                    blocks.push(Block { text, rect: [50.0, y, 380.0, y + size], size, font: "ABCDEF+Serif".into(), ..Block::default() });
                }
                Page { width, height, blocks, ..Page::default() }
            })
            .collect()
    }

    /// Heads that change by chapter, and differ between left-hand and right-hand pages, are
    /// running by their place and style, though the chapter's head is on fewer than
    /// [`MIN_SHARE`] of all the pages; the text below them never is.
    #[test]
    fn alternating_heads_that_change_by_chapter_are_running() {
        for (n, size, openers) in [(14, 11.0, &[1, 7][..]), (21, 9.5, &[1, 9, 15][..]), (10, 12.0, &[3][..])] {
            let pages = book(n, size, openers);
            let r = detect(&pages);
            for (i, (p, marks)) in pages.iter().zip(&r.blocks).enumerate() {
                for (b, m) in p.blocks.iter().zip(marks) {
                    let head = b.size < size;
                    assert_eq!(*m, head.then_some(Band::Header), "{n} pages, page {}: {}", i + 1, b.text);
                }
            }
            let parts = r.parts(Band::Header);
            assert!(parts.mirrored, "{n} pages");
            // Every even page shows one part; odd pages a part per chapter, none an even page's.
            let of = |no: usize| parts.of_page[no - 1];
            let evens: Vec<_> = (2..=n).step_by(2).map(of).collect();
            assert!(evens.iter().all(|g| g.is_some() && *g == evens[0]), "{n} pages: {evens:?}");
            let odds: Vec<_> = (1..=n).step_by(2).filter(|no| !openers.contains(no)).map(of).collect();
            assert!(odds.iter().all(|g| g.is_some() && *g != evens[0]), "{n} pages: {odds:?}");
            assert!(openers.iter().all(|&no| of(no).is_none()), "{n} pages: an opening page shows no head");
            let distinct = |v: &[Option<usize>]| v.iter().collect::<std::collections::HashSet<_>>().len();
            let titles: std::collections::HashSet<&str> =
                (1..=n).step_by(2).filter(|no| !openers.contains(no)).filter_map(|no| pages[no - 1].blocks.first()).map(|b| &b.text[..]).collect();
            assert_eq!(distinct(&odds), titles.len(), "{n} pages: a part per chapter");
        }
    }

    /// Text in the band that changes from page to page is no running head when it is a line of
    /// the text (a pitch from the next line, though set apart, or set as the text is) or a title set larger than
    /// the text (in bold, too), though it is in the same place and style on every page.
    #[test]
    fn changing_text_set_as_text_or_as_a_title_is_not_running() {
        for size in [9.0, 11.0, 14.0] {
            let pages: Vec<Page> = (1..=6)
                .map(|no| {
                    let line = |text: String, y: f64, s: f64| Block { text, rect: [50.0, y, 380.0, y + s], size: s, ..Block::default() };
                    let title = line(format!("Part {} of the matter", ["one", "two", "three", "four", "five", "six"][no - 1]), 740.0, 1.6 * size);
                    // A note in a smaller italic, a pitch above the text it belongs to.
                    let note = line(format!("Note on the {}", ["sea", "sky", "sun", "moon", "star", "rain"][no - 1]), 700.0 + 1.2 * size, 0.8 * size);
                    let mut blocks = vec![Block { bold: true, ..title }, Block { italic: true, ..note }];
                    for k in 0..8 {
                        let tree = ["cedar", "maple", "birch", "alder", "rowan", "hazel"][no - 1];
                        let bird = ["wren", "lark", "kite", "rook", "swift", "crane", "heron", "finch"][k];
                        blocks.push(line(format!("Words that differ: the {tree} and the {bird}."), 700.0 - k as f64 * 1.2 * size, size));
                    }
                    // The text's last line, alone at the foot of the page, set as the text is.
                    blocks.push(line(format!("Signed under the {}.", ["oak", "elm", "yew", "ash", "fir", "box"][no - 1]), 40.0, size));
                    page(blocks, Vec::new())
                })
                .collect();
            let r = detect(&pages);
            assert!(!r.has(Band::Header) && !r.has(Band::Footer), "{size}: {:?}", r.blocks);
        }
    }

    /// A page layout that differs between pages only by what some pages add is no mirrored
    /// layout: one side must repeat a layout the other side never has.
    #[test]
    fn heads_in_one_place_on_both_sides_are_not_mirrored() {
        let pages: Vec<Page> = (1..=6)
            .map(|n| page(vec![block("Body text that is on the page.", 400.0), block(&format!("ACME | Page {n}"), 760.0)], Vec::new()))
            .collect();
        let r = detect(&pages);
        let parts = r.parts(Band::Header);
        assert!(r.has(Band::Header) && !parts.mirrored);
        assert!(parts.of_page.iter().all(|g| *g == Some(0)), "{:?}", parts.of_page);
    }
}
