//! Edit text on a scanned page: an OCR word is invisible text over the scan, so rewriting it must
//! also hide the scanned word. The paper colour around the word becomes the cover drawn over it
//! ([`pdfcraft_edit::BlockStyle::cover`]) and the colour of its ink becomes the new text's.

use std::sync::Arc;
mod splice;

use pdfcraft_edit::TextBlock;
use pdfcraft_render::{PageInfo, PageRenderer, RenderConfig, RenderRequest, Tile};

/// Device pixels per point the word's surroundings are read at.
const SCALE: f32 = 4.0;
/// The most pixels read for one paragraph; a larger area is read at a lower resolution.
const MAX_PIXELS: f32 = 4_000_000.0;
/// How far around the word (points) the paper is read.
const RING: f32 = 4.0;

/// A single, upright line of scanned Latin type. Unknown segmentation never
/// guesses a character. The ordinary PDF writer remains the fallback.
pub struct ScanLine {
    source_height: usize,
    old: String,
    w: usize,
    h: usize,
    room: usize,
    right: Vec<[u8; 3]>,
    face: std::sync::OnceLock<splice::Face>,
    ink: [f64; 3],
    scan: Vec<[f64; 3]>,
    paper: [f64; 3],
    threshold: f64,
}

pub struct ScanDraft {
    pub bleed: usize,
    pub source_height: usize,
    pub band: [usize; 2],
    pub rgb: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub source_width: usize,
    pub edges: Vec<usize>,
}

impl ScanLine {
    pub fn draft(&self, new: &str) -> Option<ScanDraft> {
        self.columns(new).or_else(|| self.splice(new))
    }

    fn columns(&self, new: &str) -> Option<ScanDraft> {
        let w = self.w;
        let h = self.h;
        if new == self.old || new.is_empty() || new.len() > 512 || !(10..=256).contains(&h) || w < 4 {
            return None;
        }
        let old: Vec<char> = self.old.chars().collect();
        let new: Vec<char> = new.chars().collect();
        if old.len() > 160 || !old.iter().chain(&new).all(|c| *c == ' ' || c.is_ascii_punctuation() || c.is_alphanumeric() && (*c as u32) < 0x250) {
            return None;
        }
        let count = old.iter().filter(|c| **c != ' ').count();
        let lum = |p: [f64; 3]| 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2];
        let darkest: Vec<_> = (0..w).map(|x| (0..h).map(|y| lum(self.scan[y * w + x])).fold(1.0, f64::min)).collect();
        let mut runs = Vec::new();
        for factor in [1.0, 0.82, 0.7, 0.6, 1.12] {
            runs.clear();
            let mut start = None;
            for x in 0..=w {
                if x < w && darkest[x] < self.threshold * factor {
                    start.get_or_insert(x);
                } else if let Some(l) = start.take() {
                    runs.push((l, x));
                }
            }
            if runs.len() == count {
                break;
            }
        }
        if runs.len() != count || count < 2 || runs.iter().any(|&(a, b)| b - a < 2 || b - a > 2 * h) {
            return None;
        }
        let mut gaps: Vec<usize> = runs.windows(2).map(|v| v[1].0 - v[0].1).collect();
        gaps.sort_unstable();
        let gap = gaps[gaps.len() / 2].min((h / 6).max(1));
        let mut glyphs = Vec::new();
        let mut j = 0;
        for &c in &old {
            if c == ' ' {
                if j == 0 || j == runs.len() || runs[j].0 - runs[j - 1].1 < 2 {
                    return None;
                }
                glyphs.push(None);
            } else {
                glyphs.push(Some(runs[j]));
                j += 1;
            }
        }
        let lead = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let tail = old[lead..].iter().rev().zip(new[lead..].iter().rev()).take_while(|(a, b)| a == b).count();
        let mut columns: Vec<Option<usize>> = Vec::new();
        let mut edges = vec![0];
        let mut last = None;
        let mut space = false;
        for (i, &c) in new.iter().enumerate() {
            if c == ' ' {
                if i == 0 || i + 1 == new.len() || space {
                    return None;
                }
                space = true;
                edges.push(columns.len());
                continue;
            }
            let source = if i < lead {
                i
            } else if i >= new.len() - tail {
                old.len() - (new.len() - i)
            } else {
                old.iter().position(|&a| a == c)?
            };
            let (left, right) = glyphs[source]?;
            let pad = match last {
                None => runs[0].0,
                Some((prev, end)) if source == prev + 1 + usize::from(space) && (!space || old[source - 1] == ' ') => left.checked_sub(end)?,
                Some(_) if space => (h * 3 / 10).max(gap + 2),
                Some(_) => gap,
            };
            if space {
                *edges.last_mut()? += pad;
            }
            columns.extend(std::iter::repeat_n(None, pad));
            columns.extend((left..right).map(Some));
            edges.push(columns.len());
            last = Some((source, right));
            space = false;
        }
        columns.extend(std::iter::repeat_n(None, w - runs.last()?.1));
        let width = columns.len();
        if width == 0 || width > w + self.room || width * h > 300_000 {
            return None;
        }
        let mut rgb = Vec::with_capacity(width * h * 3);
        for row in self.scan.chunks_exact(w) {
            for x in &columns {
                let px = x.map_or(self.paper, |x| row[x]);
                rgb.extend(px.map(|v| (v * 255.).round() as u8));
            }
        }
        Some(ScanDraft { bleed: 0, source_height: self.source_height, band: [0, self.source_height], rgb, width, height: h, source_width: w, edges })
    }
}

/// The paper and ink colours (RGB 0–1) of invisible paragraph `b` on `page`, or `None` when the
/// paragraph is visible text or the page can't be read.
pub(crate) fn sample(cos: &pdfcraft_cos::Document, info: &PageInfo, page: usize, b: &TextBlock) -> Option<([f64; 3], [f64; 3], Option<ScanLine>)> {
    if !b.invisible {
        return None;
    }
    // The word's box in view space (points, y down).
    let corners = [[b.rect[0], b.rect[1]], [b.rect[2], b.rect[1]], [b.rect[0], b.rect[3]], [b.rect[2], b.rect[3]]]
        .map(|[x, y]| info.user_to_view(x as f32, y as f32));
    let (x0, x1) = corners.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, z), c| (a.min(c[0]), z.max(c[0])));
    let (y0, y1) = corners.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, z), c| (a.min(c[1]), z.max(c[1])));
    let word = [x0, y0, x1, y1];
    let area = [x0 - RING, y0 - RING, x1 + RING, y1 + RING];
    if word.iter().any(|v| !v.is_finite()) || x1 <= x0 || y1 <= y0 {
        return None;
    }
    let pixels = (area[2] - area[0]) * (area[3] - area[1]) * SCALE * SCALE;
    let scale = if pixels > MAX_PIXELS { SCALE * (MAX_PIXELS / pixels).sqrt() } else { SCALE };
    let (page_w, page_h) = (info.width * scale, info.height * scale);
    let clamp = |v: f32, max: f32| v.clamp(0.0, max.max(0.0)).floor() as u32;
    let (tx0, ty0) = (clamp(area[0] * scale, page_w), clamp(area[1] * scale, page_h));
    let (tx1, ty1) = (clamp(area[2] * scale, page_w), clamp(area[3] * scale, page_h));
    if tx1 <= tx0 || ty1 <= ty0 {
        return None;
    }
    let extend = if ty1 - ty0 <= 280 && tx1 - tx0 < 3000 { (page_w as u32).saturating_sub(tx1).min(384) } else { 0 };
    let tile = Tile { x: tx0, y: ty0, w: tx1 - tx0 + extend, h: ty1 - ty0 };
    let mut limit = tx1 + extend;
    let mut width = 0;
    let mut height = 0;
    let mut source_height = 0;
    // A rewritten OCR run can have a narrower vertical box than the
    // original word group. Keep a little extra scan for descenders.
    let sample_end = y1 + ((y1 - y0) * 0.22).min(3.0);
    let mut previous_row = None;
    let mut right = Vec::new();
    // The working file as it is: written out only if the document holds unsaved changes, which
    // it doesn't between edits (each one reopens the file it wrote).
    let bytes = if cos.is_modified() {
        Arc::new(pdfcraft_cos::write_incremental(cos, &pdfcraft_cos::SaveOptions::default()).ok()?)
    } else {
        cos.bytes().clone()
    };
    // The document's true colours, whatever the reading colours are set to.
    let shot = PageRenderer::new(bytes, RenderConfig::default()).render(RenderRequest { page, scale, tile: Some(tile), ..Default::default() });
    if shot.error.is_some() {
        return None;
    }
    let pad = ((y1 - y0) * 0.1).clamp(0.5, 2.0);
    let (mut paper, mut ink) = (Vec::new(), Vec::new());
    for (i, px) in shot.rgba.as_chunks::<4>().0.iter().enumerate() {
        let (col, row) = (i % shot.width.max(1) as usize, i / shot.width.max(1) as usize);
        let x = (tx0 as f32 + col as f32 + 0.5) / scale;
        let y = (ty0 as f32 + row as f32 + 0.5) / scale;
        let rgb = [px[0], px[1], px[2]].map(|c| f64::from(c) / 255.0);
        if x > x1 && y >= y0 && y <= sample_end && extend > 0 {
            right.push([px[0], px[1], px[2]]);
        }
        if x >= x0 && x <= x1 && y >= y0 && y <= sample_end {
            if previous_row != Some(row) {
                height += 1;
                source_height += usize::from(y <= y1);
                previous_row = Some(row);
            }
            if height == 1 {
                width += 1;
            }
            ink.push(rgb);
        } else if x > x1 + 0.5 && y >= y0 && y <= y1 && rgb.iter().any(|c| *c < 0.79) {
            limit = limit.min(tx0 + col as u32);
        } else if tx0 + (col as u32) < tx1 && (x < x0 - pad || x > x1 + pad || y < y0 - pad || y > y1 + pad) {
            paper.push(rgb);
        }
    }
    let scan = if ink.len() <= 300_000 { ink.clone() } else { Vec::new() };
    let luma = |c: &[f64; 3]| 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    let by_luma = |a: &[f64; 3], b: &[f64; 3]| luma(a).total_cmp(&luma(b));
    paper.sort_by(by_luma);
    ink.sort_by(by_luma);
    // The paper is the ring's median, so a table rule or a neighbouring letter in it doesn't count.
    let paper = paper.get(paper.len() / 2).copied().unwrap_or([1.0; 3]);
    // The ink is the average of the word's darkest pixels; a box without any is printed in black.
    let darkest = ink.get(..ink.len().div_ceil(8)).unwrap_or_default();
    let ink = if darkest.is_empty() {
        [0.0; 3]
    } else {
        let sum = darkest.iter().fold([0.0; 3], |s, c| [s[0] + c[0], s[1] + c[1], s[2] + c[2]]);
        sum.map(|v| v / darkest.len() as f64)
    };
    let ink = if luma(&paper) - luma(&ink) < 0.25 { [0.0; 3] } else { ink };
    let sampled = if info.rotation == 0
        && b.rotation.abs() < 0.01
        && b.rows.len() == 1
        && scale >= 2.0
        && source_height > 0
        && width > 0
        && width * height == scan.len()
        && x0 >= 0.0
        && y0 >= 0.0
        && x1 <= info.width
        && y1 <= info.height
        && luma(&paper) > 0.8
        && luma(&paper) - luma(&ink) > 0.35
    {
        Some(ScanLine {
            source_height,
            old: b.editor_text.clone(),
            w: width,
            h: height,
            room: limit.saturating_sub(tx1) as usize,
            scan,
            right,
            ink,
            face: Default::default(),
            paper,
            threshold: (luma(&paper) + luma(&ink)) * 0.5,
        })
    } else {
        None
    };
    Some((paper, ink, sampled))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copies_measured_scan_pixels_and_refuses_missing_or_joined_letters() {
        let mut pixels = vec![[1.0; 3]; 120];
        for y in 1..9 {
            for x in 1..5 {
                pixels[y * 12 + x] = [0.1; 3];
            }
            for x in 7..11 {
                pixels[y * 12 + x] = [0.3; 3];
            }
        }
        let draft = |s: &str, pixels: &Vec<[f64; 3]>| {
            ScanLine {
                source_height: 10,
                old: "AB".into(),
                w: 12,
                h: 10,
                room: 100,
                right: vec![],
                face: Default::default(),
                ink: [0.; 3],
                scan: pixels.clone(),
                paper: [1.; 3],
                threshold: 0.5,
            }
            .draft(s)
        };
        let rgb = draft("BA", &pixels).unwrap().rgb;
        assert_eq!(rgb[13 * 3], 77);
        assert_eq!(rgb[19 * 3], 26);
        assert!(draft("AC", &pixels).is_none());
        let longer = draft("A BA B", &pixels).unwrap();
        assert_eq!(longer.edges.len(), 7);
        assert!(longer.width > longer.source_width);
        assert!(longer.edges.windows(2).all(|pair| pair[0] < pair[1]));
        pixels[17] = [0.0; 3];
        pixels[18] = [0.0; 3];
        assert!(draft("BA", &pixels).is_none());
    }

    #[test]
    fn neighbouring_row_without_a_white_gap_stays_outside_the_replacement() {
        let mut scan = vec![[1.; 3]; 100 * 40];
        for i in 0..8 {
            for y in 7..if i == 7 { 29 } else { 24 } {
                for x in 3..9 {
                    scan[y * 100 + i * 12 + x] = [0.; 3];
                }
            }
        }
        for y in 29..40 {
            scan[y * 100 + 10..y * 100 + 24].fill([0.; 3]);
        }
        let line = ScanLine {
            source_height: 32,
            old: "AAAAAAAA".into(),
            w: 100,
            h: 40,
            room: 100,
            right: vec![],
            face: Default::default(),
            ink: [0.; 3],
            scan,
            paper: [1.; 3],
            threshold: 0.5,
        };
        let draft = line.splice("AAAAAAAA test").unwrap();
        assert_eq!(draft.band[0], 7);
        assert!(draft.band[1] >= 29 && draft.band[1] <= 30);
        assert_eq!(draft.edges.len(), 14);
    }
}
