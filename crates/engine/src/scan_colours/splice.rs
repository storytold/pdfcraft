//! Keep the unchanged ends of a scanned line intact. Look for letters as
//! connected ink, rather than requiring whitespace between vertical slices.
use super::{ScanDraft, ScanLine};
use crate::FontFamily;
use pdfcraft_cos::{Dict, Object};

#[derive(Clone, Copy, Debug)]
pub(super) struct Face {
    family: FontFamily,
    bold: bool,
    italic: bool,
    em: f64,
    stroke: f64,
}

impl ScanLine {
    // Normalize source and candidate to their ink bounds. Compare coverage
    // and silhouette rather than trusting the name of the invisible OCR font.
    fn choose_face(&self, band: &[bool], cap: usize, slanted: bool, density: f64) -> Face {
        let w = self.w;
        let mut best = f64::INFINITY;
        let mut choice = Face { family: FontFamily::Helvetica, bold: density > 0.42, italic: slanted, em: cap as f64 / 0.72, stroke: 0. };
        let area = |pixels: &[bool], width: usize| {
            let mut l = width;
            let mut r = 0;
            let mut t = pixels.len();
            let mut b = 0;
            for (i, &ink) in pixels.iter().enumerate() {
                if ink {
                    l = l.min(i % width);
                    r = r.max(i % width + 1);
                    t = t.min(i / width);
                    b = b.max(i / width + 1);
                }
            }
            (l, r, t, b)
        };
        let (x0, x1, y0, y1) = area(band, w);
        if x1 <= x0 || y1 <= y0 || self.old.len() > 180 {
            return choice;
        }
        for family in [FontFamily::Helvetica, FontFamily::Times, FontFamily::Courier] {
            for bold in [false, true] {
                for italic in [false, true] {
                    let probe = Face { family, bold, italic, em: 36., stroke: 0. };
                    let Some((stride, alpha)) = typeset(&self.old, probe, 46, 64) else { continue };
                    let bits: Vec<_> = alpha.iter().map(|&v| v > 127).collect();
                    let (l, r, t, b) = area(&bits, stride);
                    if r <= l || b <= t {
                        continue;
                    }
                    let mut diff = 0usize;
                    let mut ink = 0usize;
                    for y in y0..y1 {
                        let row = t + (y - y0) * (b - t) / (y1 - y0);
                        for x in x0..x1 {
                            let col = l + (x - x0) * (r - l) / (x1 - x0);
                            let set = bits[row * stride + col];
                            ink += usize::from(set);
                            diff += usize::from(set != band[y * w + x]);
                        }
                    }
                    let ratio = ink as f64 / (w * cap) as f64;
                    let aspect = (r - l) as f64 / (b - t) as f64 * (y1 - y0) as f64 / (x1 - x0) as f64;
                    let score = diff as f64 / ((x1 - x0) * (y1 - y0)) as f64
                        + 0.6 * (density - ratio).abs()
                        + 0.18 * aspect.ln().abs()
                        + if italic != slanted { 0.055 } else { 0. };
                    if score < best {
                        best = score;
                        let em = 36. * (x1 - x0) as f64 / (r - l) as f64;
                        let vertical = 36. * (y1 - y0) as f64 / (b - t) as f64;
                        choice = Face {
                            family,
                            bold,
                            italic,
                            em: em.clamp(vertical * 0.94, vertical * 1.06),
                            stroke: ((density - ratio) * 0.32).clamp(0., 0.045),
                        };
                    }
                }
            }
        }
        choice
    }
}

struct Piece {
    left: usize,
    right: usize,
    pixels: Vec<usize>,
}

fn parts(mask: &[bool], w: usize) -> Vec<Piece> {
    let mut pending = mask.to_vec();
    let mut pieces = Vec::new();
    for at in 0..pending.len() {
        if !pending[at] {
            continue;
        }
        pending[at] = false;
        let mut pixels = vec![at];
        let mut left = at % w;
        let mut right = left + 1;
        let mut next = 0;
        while next < pixels.len() {
            let i = pixels[next];
            next += 1;
            let x = i % w;
            left = left.min(x);
            right = right.max(x + 1);
            for j in [i.saturating_sub(w), i + w, i.saturating_sub(1), i + 1] {
                if j < pending.len() && pending[j] && (j % w).abs_diff(x) <= 1 {
                    pending[j] = false;
                    pixels.push(j);
                }
            }
        }
        if pixels.len() >= 4 {
            pieces.push(Piece { left, right, pixels });
        }
    }
    pieces.sort_by_key(|p| p.left + p.right);
    pieces
}

// The available text faces are standard PDF fonts. Render only the inserted
// fragment, locally, when its glyphs cannot be obtained from the line.
fn typeset(text: &str, face: Face, baseline: usize, h: usize) -> Option<(usize, Vec<u8>)> {
    if !pdfcraft_fonts::fits_win_ansi(text) {
        return None;
    }
    let Face { family, bold, italic, em, stroke } = face;
    let width = family.width(text, em, bold, italic).ceil() as usize + if italic { (em * 0.09).ceil() as usize } else { 1 };
    if width == 0 || width > 3000 {
        return None;
    }
    let mut font = Dict::new();
    for (key, value) in [("Type", "Font"), ("Subtype", "Type1"), ("Encoding", "WinAnsiEncoding"), ("BaseFont", family.base_font(bold, italic))] {
        font.set(key.as_bytes().to_vec(), Object::name(value));
    }
    let mut fonts = Dict::new();
    fonts.set(b"F".to_vec(), Object::Dict(font));
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    use std::fmt::Write;
    let mut hex = String::new();
    for b in pdfcraft_fonts::win_ansi(text) {
        write!(&mut hex, "{b:02X}").ok()?;
    }
    let stroke = stroke * em;
    let mode = if stroke > 0.1 { 2 } else { 0 };
    let content = format!("q {stroke:.3} w 1 j BT /F {em:.3} Tf {mode} Tr 0 {} Td <{hex}> Tj ET Q", h.saturating_sub(baseline));
    let doc = pdfcraft_create::from_contents(&[(width as f64, h as f64, res, content.into_bytes())]).ok()?;
    let bytes = pdfcraft_cos::write_full(&doc, &Default::default()).ok()?;
    let shot = pdfcraft_render::PageRenderer::new(std::sync::Arc::new(bytes), Default::default()).render(pdfcraft_render::RenderRequest {
        page: 0,
        scale: 1.,
        ..Default::default()
    });
    if shot.error.is_some() || shot.width as usize != width || shot.height as usize != h {
        return None;
    }
    Some((width, shot.rgba.chunks_exact(4).map(|p| 255 - p[0]).collect()))
}

impl ScanLine {
    // A move copies the ink exactly, without matching or re-typesetting glyphs.
    pub(crate) fn for_move(&self) -> Option<ScanDraft> {
        let (dark, mut top, mut bottom, _, _, bleed) = self.ink_band()?;
        // Include antialiased edges and tiny scan marks on isolated lines.
        // Never extend across a neighbouring line.
        let pad = (self.source_height / 12).clamp(1, 5);
        let clear = |a: usize, b: usize| dark[a * self.w..b * self.w].iter().filter(|&&v| v).count() <= pad;
        if clear(top.saturating_sub(pad + 2), top) {
            top = top.saturating_sub(pad);
        }
        if clear(bottom, (bottom + pad + 2).min(self.h)) {
            bottom = (bottom + pad).min(self.h);
        }
        let width = self.w + bleed;
        if width * self.h > 300_000 {
            return None;
        }
        let stride = self.right.len() / self.h;
        let mut rgb = Vec::with_capacity(width * self.h * 3);
        for y in 0..self.h {
            for px in &self.scan[y * self.w..(y + 1) * self.w] {
                rgb.extend(px.map(|v| (v * 255.).round() as u8));
            }
            for px in &self.right[y * stride..y * stride + bleed] {
                rgb.extend_from_slice(px);
            }
        }
        Some(ScanDraft {
            bleed,
            source_height: self.source_height,
            band: [top, bottom],
            rgb,
            width,
            height: self.h,
            source_width: self.w,
            edges: vec![],
        })
    }

    fn ink_band(&self) -> Option<(Vec<bool>, usize, usize, usize, usize, usize)> {
        let (w, h) = (self.w, self.h);
        let dark: Vec<_> = self.scan.iter().map(|p| 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2] < self.threshold).collect();
        let rows: Vec<_> = dark.chunks_exact(w).map(|r| r.iter().filter(|x| **x).count()).collect();
        let core = self.source_height;
        let peak = *rows[..core].iter().max()?;
        if peak < 5 {
            return None;
        }
        let center = (core / 3..core * 2 / 3).max_by_key(|&y| rows[y])?;
        // A sloping line can share rows with the next one, even across a
        // valley with no completely white row. Measure the components crossing
        // the main body and exclude detached neighbouring text.
        let mut stems = Vec::new();
        for part in parts(&dark, w) {
            let t = part.pixels.iter().min()? / w;
            let b = part.pixels.iter().max()? / w + 1;
            if t <= center && b > center && b - t >= core / 6 {
                stems.push((t, b));
            }
        }
        let mut top = (0..center).rev().find(|&y| rows[y] == 0).map_or(0, |y| y + 1);
        let mut bottom = (center..h).find(|&y| rows[y] == 0).unwrap_or(h);
        let mut baseline = (top..bottom).rev().find(|&y| rows[y] * 5 >= peak)? + 1;
        let mut high = (top..baseline).find(|&y| rows[y] * 12 >= peak)?;
        if stems.len() >= 5 {
            stems.sort_by_key(|s| s.1);
            baseline = stems[stems.len() / 2].1;
            bottom = bottom.min(stems.last()?.1);
            stems.sort_by_key(|s| s.0);
            high = stems[stems.len() / 10].0;
            top = top.max(stems[0].0.saturating_sub((baseline - high) / 4));
        }
        let cap = baseline - high;
        if cap < 7 || cap < core / 4 {
            return None;
        }
        let stride = self.right.len() / h;
        let bleed = (0..stride.min(4)).take_while(|&x| (top..bottom).any(|y| self.right[y * stride + x].iter().any(|&v| v < 190))).count();
        Some((dark, top, bottom, baseline, high, bleed))
    }

    pub(super) fn splice(&self, new: &str) -> Option<ScanDraft> {
        let (w, h) = (self.w, self.h);
        if w < 16
            || !(14..=256).contains(&h)
            || self.old == new
            || new.len() > 512
            || self.old.len() > 512
            || new.is_empty()
            || self.old.chars().chain(new.chars()).any(|c| c.is_control() || (c as u32 > 0x250 && !matches!(c, '’' | '–' | '—' | '€')))
        {
            return None;
        }
        let old: Vec<_> = self.old.chars().collect();
        let chars: Vec<_> = new.chars().collect();
        if old.len() < 2 || old.len() > 200 || chars.len() > 240 {
            return None;
        }
        let lead = old.iter().zip(&chars).take_while(|(a, b)| a == b).count();
        let tail = old[lead..].iter().rev().zip(chars[lead..].iter().rev()).take_while(|(a, b)| a == b).count();

        let (dark, top, bottom, baseline, high, bleed) = self.ink_band()?;
        let cap = baseline - high;
        let stride = self.right.len() / h;
        let room = if stride == 0 {
            self.room
        } else {
            (top..bottom)
                .filter_map(|y| self.right[y * stride + bleed..(y + 1) * stride].iter().position(|p| p.iter().any(|&v| v < 190)))
                .min()
                .unwrap_or(stride)
                .saturating_sub(2)
        };
        let band = &dark[top * w..bottom * w];
        let density = band.iter().filter(|x| **x).count() as f64 / (w * cap) as f64;

        let step = (cap / 3).max(3);
        let slope = (0..=step / 3 + 1).min_by_key(|&dx| {
            let mut cost = 0usize;
            for y in high..baseline - step {
                for x in 0..w.saturating_sub(dx) {
                    cost += usize::from(dark[y * w + x + dx] != dark[(y + step) * w + x]);
                }
            }
            cost
        })?;
        let mut chosen = *self.face.get_or_init(|| self.choose_face(band, cap, slope * 8 >= step, density));
        if w > cap * 25 {
            chosen.em = ((cap as f64 * 0.95) / if chosen.family == FontFamily::Times { 0.67 } else { 0.72 }).clamp(chosen.em * 0.8, chosen.em * 1.08);
        }
        let Face { family: face, bold, italic, em, .. } = chosen;
        let widths = |cs: &[char]| {
            let mut pos = vec![0.0];
            for c in cs {
                pos.push(pos.last().copied().unwrap_or(0.) + face.width(&c.to_string(), em, bold, italic));
            }
            pos
        };
        let positions = widths(&old);
        let length = positions[old.len()].max(1.);
        let expected = |i: usize| positions[i] * w as f64 / length;
        // Anchor word boundaries in the scan. OCR can omit punctuation
        // or misread accents, so cumulative font widths alone drift.
        let mut gaps = Vec::new();
        let mut start = 0;
        for x in 0..w {
            if (top..bottom).any(|y| dark[y * w + x]) {
                if start > 0 && x - start >= (em * 0.14).ceil() as usize {
                    gaps.push((start, x));
                }
                start = x + 1;
            }
        }
        let spaces = old.iter().filter(|&&c| c == ' ').count();
        let cuts = |i: usize| -> Option<usize> {
            if i == 0 {
                return Some(0);
            }
            if i == old.len() {
                return Some(w);
            }
            let want = expected(i).round() as usize;
            if old[i - 1] == ' ' || old[i] == ' ' {
                let after = old[i - 1] == ' ';
                let k = old[..i].iter().filter(|&&c| c == ' ').count() - usize::from(after);
                let gap = if gaps.len() == spaces {
                    gaps.get(k)
                } else if gaps.len() == spaces + 1 && k > 0 && gaps[1].0 - gaps[0].1 < (em * 0.5) as usize {
                    // A standalone punctuation mark missed by OCR after the first word.
                    gaps.get(k + 1)
                } else {
                    gaps.iter().min_by_key(|&&(l, r)| (if after { r } else { l }).abs_diff(want))
                };
                if let Some(&(l, r)) = gap {
                    let edge = if after { r - 1 } else { l + 1 };
                    if edge.abs_diff(want) < (em * 0.85) as usize {
                        return Some(edge);
                    }
                }
            }
            let radius = (em * 0.16).ceil() as usize;
            (want.saturating_sub(radius)..(want + radius + 1).min(w))
                .filter(|&x| (top..bottom).all(|y| !dark[y * w + x]))
                .min_by_key(|x| x.abs_diff(want))
        };
        let lead = (0..=lead).rev().find(|&i| cuts(i).is_some())?;
        let tail = (0..=tail).rev().find(|&i| cuts(old.len() - i).is_some())?;
        let add = &chars[lead..chars.len() - tail];
        let a = cuts(lead)? + if lead == old.len() { bleed } else { 0 };
        let b = cuts(old.len() - tail)? + if tail == 0 { bleed } else { 0 };
        if b < a {
            return None;
        }
        // A connected component may be a ligature or a fragment of a
        // different letter. Never infer its identity from position alone.
        let mut advance = vec![0usize];
        let mut generated = None;
        if !add.is_empty() {
            let text: String = add.iter().collect();
            let mut face = chosen;
            if face.bold && density > 0.41 {
                face.stroke = face.stroke.max(0.018);
            }
            let (len, alpha) = typeset(&text, face, baseline.saturating_sub(1), h)?;
            generated = Some((len, alpha));
            advance = widths(add).into_iter().map(|x| x.round() as usize).collect();
            *advance.last_mut()? = len;
        }
        let span = *advance.last()?;
        let width = a + span + w + bleed - b;
        if width < 2 || width > w + room || width * h > 300_000 {
            return None;
        }
        let byte = |p: [f64; 3]| p.map(|v| (v * 255.).round() as u8);
        let mut rgb = Vec::with_capacity(width * h * 3);
        for y in 0..h {
            for x in 0..width {
                let px = if y < top || y >= bottom {
                    if x < w { byte(self.scan[y * w + x]) } else { self.right.get(y * stride + x - w).copied().unwrap_or(byte(self.paper)) }
                } else if x < a {
                    if x < w { byte(self.scan[y * w + x]) } else { self.right[y * stride + x - w] }
                } else if x >= a + span {
                    let src = b + x - a - span;
                    if src >= w { self.right[y * stride + src - w] } else { byte(self.scan[y * w + src]) }
                } else if let Some((len, alpha)) = &generated {
                    let f = alpha[y * len + x - a] as f64 / 255.;
                    byte(std::array::from_fn(|i| self.paper[i] * (1. - f) + self.ink[i] * f))
                } else {
                    byte(self.paper)
                };
                rgb.extend(px);
            }
        }
        let mut edges = Vec::new();
        for i in 0..lead {
            edges.push((expected(i) * a as f64 / expected(lead).max(1.)).round() as usize);
        }
        edges.extend(advance.iter().map(|x| a + x));
        for i in old.len() - tail + 1..=old.len() {
            let base = expected(old.len() - tail);
            let progress = (expected(i) - base) / (w as f64 - base).max(1.);
            edges.push(a + span + (progress * (width - a - span) as f64).round() as usize);
        }
        *edges.last_mut()? = width;
        if edges.windows(2).any(|p| p[1] <= p[0]) {
            return None;
        }
        Some(ScanDraft { bleed, source_height: self.source_height, band: [top, bottom], rgb, width, height: h, source_width: w, edges })
    }
}
