//! The page rasters and text layers the viewer draws, and the requests that produce them.
//!
//! The engine's RenderPool is a polling pipeline: the viewer states the work it wants
//! (set_queue, most urgent first) and collects finished pages with try_recv. A result is only
//! delivered while its request is still in the latest queue, so every request the viewer has not
//! received yet is listed again on each frame.

use std::collections::HashMap;
use std::sync::Arc;

use pdfcraft_render::{PageText, RenderPool, RenderRequest, RenderedPage, RequestKind};

use crate::text::tr;

/// The tag bit that marks a thumbnail request (low detail, never a final picture).
pub const THUMB_TAG: u64 = 1 << 61;
/// The tag bits that carry the view turn a raster is wanted for.
const TURN_MASK: u64 = 0b11;

/// What a raster is for: a page at the viewer's zoom, or a thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Purpose {
    Page,
    Thumbnail,
}

/// Identifies a raster: what was drawn, at which scale, and how it was turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RasterKey {
    pub page: usize,
    /// The scale in device pixels per point, as bits (so the key is exact).
    pub scale: u32,
    /// The view rotation, in quarter turns clockwise.
    pub quarter_turns: u8,
    pub purpose: Purpose,
}

impl RasterKey {
    pub fn new(page: usize, scale: f32, quarter_turns: u8, purpose: Purpose) -> RasterKey {
        RasterKey { page, scale: scale.to_bits(), quarter_turns: quarter_turns % 4, purpose }
    }

    pub fn scale(&self) -> f32 {
        f32::from_bits(self.scale)
    }

    /// The tag of the request that renders this raster: the turn it is wanted for, in the low
    /// bits, so a picture that arrives after the user turned the view is turned the way it was
    /// asked for.
    pub fn tag(&self) -> u64 {
        u64::from(self.quarter_turns) | if self.purpose == Purpose::Thumbnail { THUMB_TAG } else { 0 }
    }
}

/// A finished raster: straight (not premultiplied) RGBA8, row-major, top-left origin.
#[derive(Debug)]
pub struct Raster {
    pub page: usize,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

impl Raster {
    /// The raster of a finished request, turned by quarter_turns; None when the request failed
    /// or its buffer does not match its size.
    pub fn from_rendered(done: &RenderedPage, quarter_turns: u8) -> Option<Raster> {
        let (width, height) = (done.width, done.height);
        if width == 0 || height == 0 {
            return None;
        }
        let needed = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        let source = &done.rgba;
        if source.len() < needed {
            return None;
        }
        let straight = straight_alpha(&source[..needed]);
        let (width, height, rgba) = turn(straight, width, height, quarter_turns % 4);
        Some(Raster { page: done.request.page, width, height, rgba })
    }

    pub fn bytes(&self) -> usize {
        self.rgba.len()
    }
}

/// Premultiplied RGBA bytes as straight RGBA bytes. A page is drawn on an opaque background, so
/// this is a copy for every page whose alpha is fully opaque and a division only where it is not.
fn straight_alpha(premultiplied: &[u8]) -> Vec<u8> {
    let mut out = premultiplied.to_vec();
    if out.as_chunks::<4>().0.iter().all(|px| px[3] == 255) {
        return out;
    }
    for px in out.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 || a == 255 {
            continue;
        }
        for channel in &mut px[..3] {
            *channel = ((u32::from(*channel) * 255 + a / 2) / a).min(255) as u8;
        }
    }
    out
}

/// Turns a width x height RGBA buffer clockwise by quarter_turns quarter turns.
fn turn(rgba: Vec<u8>, width: u32, height: u32, quarter_turns: u8) -> (u32, u32, Arc<[u8]>) {
    if quarter_turns == 0 {
        return (width, height, rgba.into());
    }
    let (w, h) = (width as usize, height as usize);
    let (out_w, out_h) = if quarter_turns % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0_u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            // Where this pixel lands after the turn.
            let (nx, ny) = match quarter_turns {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (y, w - 1 - x),
            };
            let from = (y * w + x) * 4;
            let to = (ny * out_w + nx) * 4;
            out[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
        }
    }
    (out_w as u32, out_h as u32, out.into())
}

/// How much raster memory the cache holds before it drops what is out of view.
pub const RASTER_BUDGET_BYTES: usize = 768 * 1024 * 1024;
/// How many text layers are kept; the viewer reads text a few pages around the view.
pub const MAX_TEXT_PAGES: usize = 48;
/// How many rasters are kept even when they are out of view, so scrolling back is instant.
const KEPT_OUT_OF_VIEW: usize = 64;

/// The rasters and text layers of one open document.
#[derive(Default)]
pub struct RenderCache {
    rasters: HashMap<RasterKey, Arc<Raster>>,
    /// Page text layers by page, for selection, search and links.
    text: HashMap<usize, Arc<PageText>>,
    /// Why a page could not be drawn, by page.
    errors: HashMap<usize, String>,
    /// Raster keys in arrival order, the oldest first, for eviction.
    arrival: Vec<RasterKey>,
    bytes: usize,
    /// How many results have arrived; the viewer repaints when this changes.
    pub arrivals: u64,
}

impl RenderCache {
    pub fn new() -> RenderCache {
        RenderCache::default()
    }

    pub fn raster(&self, key: &RasterKey) -> Option<&Arc<Raster>> {
        self.rasters.get(key)
    }

    pub fn text(&self, page: usize) -> Option<&Arc<PageText>> {
        self.text.get(&page)
    }

    pub fn error(&self, page: usize) -> Option<&str> {
        self.errors.get(&page).map(String::as_str)
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Forgets everything: the document changed, so every picture and text layer is stale.
    pub fn clear(&mut self) {
        self.rasters.clear();
        self.text.clear();
        self.errors.clear();
        self.arrival.clear();
        self.bytes = 0;
    }

    fn insert_raster(&mut self, key: RasterKey, raster: Arc<Raster>) {
        self.bytes += raster.bytes();
        if self.rasters.insert(key, raster).is_none() {
            self.arrival.push(key);
        }
    }

    /// Drops the rasters keep does not want, oldest first, until the cache is within its budget.
    /// Text layers beyond MAX_TEXT_PAGES are dropped the same way.
    pub fn trim(&mut self, keep: impl Fn(&RasterKey) -> bool) {
        let mut dropped = Vec::new();
        let mut kept = Vec::with_capacity(self.arrival.len());
        for &key in &self.arrival {
            let over_budget = self.bytes > RASTER_BUDGET_BYTES;
            let wanted = keep(&key);
            let stale = !self.rasters.contains_key(&key);
            if stale || (!wanted && (over_budget || kept.len() >= KEPT_OUT_OF_VIEW)) {
                dropped.push(key);
            } else {
                kept.push(key);
            }
        }
        for key in dropped {
            if let Some(raster) = self.rasters.remove(&key) {
                self.bytes = self.bytes.saturating_sub(raster.bytes());
            }
        }
        self.arrival = kept;
        while self.text.len() > MAX_TEXT_PAGES {
            let Some(&page) = self.text.keys().min() else { break };
            self.text.remove(&page);
        }
    }

    /// Collects everything the pool has finished. Returns whether anything arrived.
    pub fn collect(&mut self, pool: &RenderPool) -> bool {
        let mut arrived = false;
        while let Some(done) = pool.try_recv() {
            arrived = true;
            self.arrivals += 1;
            let request = done.request;
            match request.kind {
                RequestKind::Text => {
                    if let Some(text) = done.text.clone() {
                        self.text.insert(request.page, text);
                    }
                }
                RequestKind::Pixels => {
                    let turns = (request.tag & TURN_MASK) as u8;
                    let purpose = if request.tag & THUMB_TAG != 0 { Purpose::Thumbnail } else { Purpose::Page };
                    let key = RasterKey::new(request.page, request.scale, turns, purpose);
                    match Raster::from_rendered(&done, turns) {
                        Some(raster) => {
                            self.errors.remove(&request.page);
                            self.insert_raster(key, Arc::new(raster));
                        }
                        None => {
                            let why = done.error.clone().unwrap_or_else(|| tr("the page could not be drawn").to_string());
                            self.errors.insert(request.page, why);
                        }
                    }
                }
            }
        }
        arrived
    }
}

/// The requests to hand the pool: every wanted picture and text layer not in the cache yet, in
/// the order given (most urgent first).
pub fn requests_for(cache: &RenderCache, wanted: &[RasterKey], text_pages: &[usize]) -> Vec<RenderRequest> {
    let mut queue = Vec::with_capacity(wanted.len() + text_pages.len());
    for key in wanted {
        if cache.raster(key).is_none() {
            queue.push(RenderRequest {
                page: key.page,
                kind: RequestKind::Pixels,
                tile: None,
                scale: key.scale(),
                tag: key.tag(),
                preview: key.purpose == Purpose::Thumbnail,
            });
        }
    }
    for &page in text_pages {
        if cache.text(page).is_none() {
            queue.push(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..RenderRequest::default() });
        }
    }
    queue
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        bytes
    }

    #[test]
    fn straight_alpha_keeps_opaque_pixels_and_divides_the_rest() {
        let opaque = straight_alpha(&[10, 20, 30, 255]);
        assert_eq!(opaque, [10, 20, 30, 255]);
        // Half transparent white premultiplied is half white.
        let half = straight_alpha(&[128, 128, 128, 128]);
        assert_eq!(half, [255, 255, 255, 128]);
        assert_eq!(straight_alpha(&[0, 0, 0, 0]), [0, 0, 0, 0]);
    }

    #[test]
    fn a_quarter_turn_moves_the_top_left_pixel_to_the_top_right() {
        let (width, height, turned) = turn(opaque(3, 2), 3, 2, 1);
        assert_eq!((width, height), (2, 3));
        // Old (0,0) is now at (1,0); old (0,1) at (0,0); old (2,0) at (1,2).
        assert_eq!(&turned[0..4], &[0, 1, 7, 255]);
        assert_eq!(&turned[4..8], &[0, 0, 7, 255]);
        assert_eq!(&turned[(2 * 2 + 1) * 4..(2 * 2 + 1) * 4 + 4], &[2, 0, 7, 255]);
    }

    #[test]
    fn four_quarter_turns_give_the_picture_back() {
        let start = opaque(5, 3);
        let mut current = start.clone();
        for _ in 0..4 {
            let (_, _, next) = turn(current, 5, 3, 1);
            current = next.to_vec();
            let (width, height) = if current.len() == 5 * 3 * 4 { (5, 3) } else { (3, 5) };
            current = turn(current, width, height, 0).2.to_vec();
        }
        assert_eq!(current, start);
    }

    #[test]
    fn a_key_round_trips_through_its_request_tag() {
        let page = RasterKey::new(3, 1.5, 2, Purpose::Page);
        let thumb = RasterKey::new(3, 0.25, 3, Purpose::Thumbnail);
        assert_eq!(page.tag() & TURN_MASK, 2);
        assert_eq!(thumb.tag() & TURN_MASK, 3);
        assert_eq!(page.tag() & THUMB_TAG, 0);
        assert_ne!(thumb.tag() & THUMB_TAG, 0);
        assert_eq!(page.scale(), 1.5);
    }

    #[test]
    fn only_the_missing_pictures_are_requested() {
        let cache = RenderCache::new();
        let keys = [RasterKey::new(0, 1.0, 0, Purpose::Page), RasterKey::new(1, 1.0, 0, Purpose::Page)];
        let queue = requests_for(&cache, &keys, &[0, 1]);
        assert_eq!(queue.len(), 4);
        assert_eq!(queue[0].kind, RequestKind::Pixels);
        assert_eq!(queue[2].kind, RequestKind::Text);
    }
}
