//! Edit text on a scanned page: an OCR word is invisible text over the scan, so rewriting it must
//! also hide the scanned word. The paper colour around the word becomes the cover drawn over it
//! ([`pdfcraft_edit::BlockStyle::cover`]) and the colour of its ink becomes the new text's.

use std::sync::Arc;

use pdfcraft_edit::TextBlock;
use pdfcraft_render::{PageInfo, PageRenderer, RenderConfig, RenderRequest, Tile};

/// Device pixels per point the word's surroundings are read at.
const SCALE: f32 = 3.0;
/// The most pixels read for one paragraph; a larger area is read at a lower resolution.
const MAX_PIXELS: f32 = 4_000_000.0;
/// How far around the word (points) the paper is read.
const RING: f32 = 4.0;

/// The paper and ink colours (RGB 0–1) of invisible paragraph `b` on `page`, or `None` when the
/// paragraph is visible text or the page can't be read.
pub(crate) fn sample(cos: &pdfcraft_cos::Document, info: &PageInfo, page: usize, b: &TextBlock) -> Option<([f64; 3], [f64; 3])> {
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
    let tile = Tile { x: tx0, y: ty0, w: tx1 - tx0, h: ty1 - ty0 };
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
    let width = shot.width.max(1) as usize;
    for (i, px) in shot.rgba.as_chunks::<4>().0.iter().enumerate() {
        let (col, row) = (i % width, i / width);
        let x = (tx0 as f32 + col as f32 + 0.5) / scale;
        let y = (ty0 as f32 + row as f32 + 0.5) / scale;
        let rgb = [px[0], px[1], px[2]].map(|c| f64::from(c) / 255.0);
        if x >= x0 && x <= x1 && y >= y0 && y <= y1 {
            ink.push(rgb);
        } else if x < x0 - pad || x > x1 + pad || y < y0 - pad || y > y1 + pad {
            paper.push(Pixel { at: i, rgb });
        }
    }
    ink.sort_by(|a, b| luma(a).total_cmp(&luma(b)));
    // A patch of paper is at least as long as the word is tall.
    let stroke = ((y1 - y0) * scale).ceil().max(1.0) as usize;
    let paper = paper_colour(&mut paper, width, stroke);
    // The ink is the average of the word's darkest pixels; a box without any is printed in black.
    let darkest = ink.get(..ink.len().div_ceil(8)).unwrap_or_default();
    let ink = if darkest.is_empty() {
        [0.0; 3]
    } else {
        let sum = darkest.iter().fold([0.0; 3], |s, c| [s[0] + c[0], s[1] + c[1], s[2] + c[2]]);
        sum.map(|v| v / darkest.len() as f64)
    };
    let ink = if luma(&paper) - luma(&ink) < 0.25 { [0.0; 3] } else { ink };
    Some((paper, ink))
}

fn luma(c: &[f64; 3]) -> f64 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

/// A pixel of the ring read around a word: its index in the tile, row by row, and its colour.
#[derive(Clone, Copy, Debug)]
struct Pixel {
    at: usize,
    rgb: [f64; 3],
}

/// The shades the ring's light pixels are sorted into to find the paper's.
const SHADES: usize = 32;

/// The paper's colour among the pixels of the ring around a word, in a tile `width` pixels wide.
/// Of the ring's light pixels, those at least as light as the midpoint between its darkest and its
/// lightest, the paper is the shade most of them have, and its colour the median of that shade: a
/// rule's halo runs through every shade from ink to paper, the paper sits in one. So a table rule
/// or a neighbouring letter in the ring doesn't count, however much of the ring they fill: in a
/// tight title-block cell the rules and their halo are more than half of it (#8501). The light end
/// of the range is the ring's lightest patch, not its lightest pixel: a few white specks on grey
/// paper, or on the dark grey field a word sits on, are no shade of their own and leave the paper
/// its grey, while the sliver of paper between a word and the faded rules of a tight cell is a
/// patch, however little of the ring it is, and is read as the paper (review of #8512). A patch
/// is a piece of the ring joined side to side and at least `stroke` pixels: the sliver runs the
/// length of the word, a speck does not. White for an empty ring.
fn paper_colour(ring: &mut [Pixel], width: usize, stroke: usize) -> [f64; 3] {
    ring.sort_by(|a, b| luma(&a.rgb).total_cmp(&luma(&b.rgb)));
    let (Some(darkest), Some(top)) = (ring.first(), ring.last()) else { return [1.0; 3] };
    let lightest = lightest_patch(ring, width, stroke).unwrap_or(top);
    let mid = (luma(&darkest.rgb) + luma(&lightest.rgb)) / 2.0;
    let light = ring.get(ring.partition_point(|p| luma(&p.rgb) < mid)..).unwrap_or_default();
    let shade = |p: &Pixel| ((luma(&p.rgb) * SHADES as f64).floor() as usize).min(SHADES - 1);
    let mut counts = [0usize; SHADES];
    for p in light {
        if let Some(n) = counts.get_mut(shade(p)) {
            *n += 1;
        }
    }
    // The fullest shade, the lighter one when two are as full.
    let Some(fullest) = counts.iter().enumerate().max_by_key(|(i, n)| (**n, *i)).map(|(i, _)| i) else { return [1.0; 3] };
    let of_shade: Vec<[f64; 3]> = light.iter().filter(|p| shade(p) == fullest).map(|p| p.rgb).collect();
    of_shade.get(of_shade.len() / 2).copied().unwrap_or([1.0; 3])
}

/// The darkest pixel of the lightest patch of `ring` (sorted dark to light): the pixels are laid
/// on the tile from the light end down until a piece of `stroke` of them joined side to side is
/// complete, and that pixel is the patch's darkest. When no `stroke` pixels of the ring ever join,
/// as in a ring the page's edges cut into pieces smaller than a stroke, the largest piece is the
/// patch, so that a lone speck doesn't set the light end. `None` for an empty ring.
fn lightest_patch(ring: &[Pixel], width: usize, stroke: usize) -> Option<&Pixel> {
    // The tile's pixels, each the index in `ring` of the pixel laid there, or none yet; the pieces
    // are a forest over the ring's indices, each piece's size kept at its root.
    let extent = ring.iter().map(|p| p.at + 1).max()?;
    let mut laid = vec![usize::MAX; extent];
    let mut parent: Vec<usize> = (0..ring.len()).collect();
    let mut size = vec![1usize; ring.len()];
    // The largest piece so far: its size and the pixel that completed it.
    let mut largest: Option<(usize, usize)> = None;
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while let Some(&p) = parent.get(i).filter(|&&p| p != i) {
            let grand = parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = parent.get_mut(i) {
                *slot = grand;
            }
            i = grand;
        }
        i
    }
    for (i, p) in ring.iter().enumerate().rev() {
        if let Some(slot) = laid.get_mut(p.at) {
            *slot = i;
        }
        let col = p.at % width;
        let beside = [(col > 0).then(|| p.at - 1), (col + 1 < width).then(|| p.at + 1), p.at.checked_sub(width), Some(p.at + width)];
        for j in beside.into_iter().flatten().filter_map(|at| laid.get(at).copied()).filter(|&j| j != usize::MAX) {
            let (a, b) = (root(&mut parent, i), root(&mut parent, j));
            if a != b {
                let joined = size.get(a).copied().unwrap_or(0);
                if let (Some(slot), Some(n)) = (parent.get_mut(a), size.get_mut(b)) {
                    *slot = b;
                    *n += joined;
                }
            }
        }
        let r = root(&mut parent, i);
        let n = size.get(r).copied().unwrap_or(0);
        if n >= stroke {
            return Some(p);
        }
        if largest.is_none_or(|(most, _)| n > most) {
            largest = Some((n, i));
        }
    }
    largest.and_then(|(_, i)| ring.get(i))
}

#[cfg(test)]
mod tests {
    use super::{Pixel, paper_colour};

    /// The ring's pixels laid row by row on a tile `width` wide.
    fn laid(width: usize, cells: impl IntoIterator<Item = f64>) -> (Vec<Pixel>, usize) {
        (cells.into_iter().enumerate().map(|(at, v)| Pixel { at, rgb: [v; 3] }).collect(), width)
    }

    /// `n` pixels of `base`, every `step`th one from the third a speck of `speck`: never two
    /// side by side.
    fn speckled(n: usize, base: f64, speck: f64, step: usize) -> impl Iterator<Item = f64> {
        (0..n).map(move |i| if i % step == 3 { speck } else { base })
    }

    /// The paper read from `cells` laid on a tile `width` wide; a patch is five pixels or more.
    fn paper(width: usize, cells: impl IntoIterator<Item = f64>) -> [f64; 3] {
        let (mut ring, width) = laid(width, cells);
        paper_colour(&mut ring, width, 5)
    }

    #[test]
    fn the_paper_is_the_fullest_light_shade_of_the_ring() {
        let pixels = |n: usize, v: f64| std::iter::repeat_n(v, n);
        // A rule's halo: a pixel of every shade from the ink to the paper.
        let halo = |n: usize| (0..n).map(move |i| 0.2 + 0.78 * i as f64 / n as f64);
        // A tight cell: the rules are most of the ring, their halo more than the paper, which is
        // a tenth of it, one row along the word.
        let ring = pixels(60, 0.1).chain(halo(30)).chain(pixels(10, 1.0));
        assert_eq!(paper(10, ring), [1.0; 3], "white paper, not the halo and not the rule");
        // Grey paper, a little noisy, with a few white specks and a letter in the ring stays grey.
        let noisy = (0..80).map(|i| 0.78 + 0.02 * (i % 3) as f64);
        let ring =
            pixels(5, 0.05).chain(halo(8)).chain(noisy).chain(pixels(1, 1.0)).chain(pixels(3, 0.8)).chain(pixels(1, 1.0)).chain(pixels(2, 0.8));
        let grey = paper(10, ring);
        assert!((0.78..=0.82).contains(&grey[0]), "{grey:?}");
        // Paper alone, and nothing.
        assert_eq!(paper(10, pixels(20, 0.95)), [0.95; 3]);
        assert_eq!(paper_colour(&mut [], 10, 5), [1.0; 3]);
        // A ring smaller than a stroke (the page's edges cut it short): its largest piece is the
        // patch, and a white speck in it is still no shade of the paper (review of #8512, fifth
        // round).
        let (mut ring, width) = laid(10, pixels(19, 0.784).chain(pixels(1, 1.0)));
        assert_eq!(paper_colour(&mut ring, width, 50), [0.784; 3]);
    }

    #[test]
    fn a_speck_is_no_shade_of_the_paper_but_a_sliver_is() {
        let pixels = |n: usize, v: f64| std::iter::repeat_n(v, n);
        // Grey paper with one white speck and no ink in the ring at all stays grey: the speck is
        // not the light end of the paper's range (found in review of #8512).
        assert_eq!(paper(10, pixels(99, 0.784).chain(pixels(1, 1.0))), [0.784; 3]);
        // A ring that is rule nearly all round, 97% of it, the paper a sliver of 3% along one
        // side of the word: its paper is the little light it has (review of #8512 again).
        assert_eq!(paper(20, pixels(194, 0.1).chain(pixels(6, 0.9))), [0.9; 3]);
        // A dark grey field (luma 0.4) with white specks over 3% of it is paper, not rule all
        // round: the field keeps its grey, the specks don't make it white (third round).
        assert_eq!(paper(20, speckled(200, 0.4, 1.0, 33)), [0.4; 3]);
        // The rules of a tight cell on a faded scan, 97% of the ring at luma 0.35, with the same
        // 3% sliver of paper at 0.9: the sliver is a patch and the paper, the rule's shade is not
        // a field the word sits on (fourth round). By shade alone this ring and the field above
        // are the same; the sliver's pixels sit together, the specks apart.
        assert_eq!(paper(20, pixels(194, 0.35).chain(pixels(6, 0.9))), [0.9; 3]);
        // And the same scan with the paper a sliver along two sides, not one.
        let two_sides = (0..200).map(|i| if i % 20 == 0 || i >= 196 { 0.9 } else { 0.35 });
        assert_eq!(paper(20, two_sides), [0.9; 3]);
        // White specks on the same ring, apart from each other, are specks on a field, and the
        // field is the paper: there is no patch of paper in the ring to read.
        assert_eq!(paper(20, speckled(200, 0.35, 1.0, 33)), [0.35; 3]);
    }
}
