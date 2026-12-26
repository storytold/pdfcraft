//! Synthetic text layout microbenchmark (storytold/pdfcraft#10475): times
//! `pdfcraft_render::text::layout` on pages of 12 five-letter words a line, drawn in reading order
//! and in the orders some producers use, at several sizes, so how the time grows with the page
//! shows. Run with `cargo run --release -p pdfcraft-render --example layout_bench --locked` on both
//! revisions with the same toolchain and profile, copying this file to the older one if it lacks it.
//! Timings are diagnostic, never a CI deadline.
//!
//! Usage: `layout_bench [SCALE...] [-- SCENARIO...]`: a scale is tens of lines (default 2 and 8),
//! and a scenario one of the names in `SCENARIOS` (default all of them).

use pdfcraft_render::TextGlyph;
use pdfcraft_render::text::layout;
use std::{hint::black_box, process::ExitCode, time::Instant};

const SCENARIOS: [&str; 6] =
    ["in order", "words last to first", "bold words drawn last", "line glyphs shuffled", "table by columns", "superscripts drawn last"];

/// Glyph height (the em box), advance, word gap and line spacing, in points.
const H: f32 = 10.0;
const ADVANCE: f32 = 6.0;
const WORD_GAP: f32 = 3.0;
const LEADING: f32 = 14.0;

/// xorshift64, so every run draws the same page.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

/// A glyph `size` times the body text's size, its box's top-left corner at (`x`, `top`).
fn glyph(text: &str, x: f32, top: f32, size: f32) -> TextGlyph {
    let (x1, bottom) = (x + ADVANCE * size, top + H * size);
    TextGlyph { text: text.into(), rect: [x, top, x1, bottom], quad: [[x, bottom], [x1, bottom], [x1, top], [x, top]], direction: [1.0, 0.0] }
}

/// `lines` lines of 12 five-letter words, as each line's words, each word's glyphs.
fn page(lines: usize) -> Vec<Vec<Vec<TextGlyph>>> {
    let letters: Vec<String> = ('a'..='z').map(String::from).collect();
    (0..lines)
        .map(|l| {
            let top = 20.0 + l as f32 * LEADING;
            (0..12)
                .map(|w| {
                    let x = 20.0 + w as f32 * (5.0 * ADVANCE + WORD_GAP);
                    (0..5).map(|k| glyph(&letters[(l * 7 + w * 3 + k) % 26], x + k as f32 * ADVANCE, top, 1.0)).collect()
                })
                .collect()
        })
        .collect()
}

/// The glyphs of scenario `name` on a page of `lines` lines.
fn scenario(name: &str, lines: usize) -> Vec<TextGlyph> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    match name {
        "in order" => page(lines).into_iter().flatten().flatten().collect(),
        // Right-to-left text drawn a word at a time in logical order: each word left of the one before it.
        "words last to first" => page(lines).into_iter().flat_map(|line| line.into_iter().rev().flatten()).collect(),
        // A producer that draws each font's text in turn: every third word, the bold ones, after the rest of the page.
        "bold words drawn last" => {
            let words: Vec<(usize, Vec<TextGlyph>)> = page(lines).into_iter().flat_map(|line| line.into_iter().enumerate()).collect();
            let (bold, plain): (Vec<_>, Vec<_>) = words.into_iter().partition(|(w, _)| w % 3 == 1);
            plain.into_iter().chain(bold).flat_map(|(_, word)| word).collect()
        }
        // Glyphs placed one by one in an order of the producer's own.
        "line glyphs shuffled" => page(lines)
            .into_iter()
            .flat_map(|line| {
                let mut glyphs: Vec<TextGlyph> = line.into_iter().flatten().collect();
                rng.shuffle(&mut glyphs);
                glyphs
            })
            .collect(),
        // `lines` rows of 9 five-digit cells, drawn a column at a time.
        "table by columns" => (0..9)
            .flat_map(|c| (0..lines).map(move |r| (c, r)))
            .flat_map(|(c, r)| {
                let (x, top) = (20.0 + c as f32 * 60.0, 20.0 + r as f32 * LEADING);
                (0..5).map(move |k| glyph(&((r + c + k) % 10).to_string(), x + k as f32 * ADVANCE, top, 1.0))
            })
            .collect(),
        // A footnote marker raised after each line's last word, drawn after the page's text.
        "superscripts drawn last" => {
            let text = page(lines);
            let markers: Vec<TextGlyph> =
                text.iter().filter_map(|line| line.last()?.last()).map(|last| glyph("1", last.rect[2], last.rect[1] - 0.3 * H, 0.6)).collect();
            text.into_iter().flatten().flatten().chain(markers).collect()
        }
        _ => Vec::new(),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (scales, names) = args.split_at(args.iter().position(|a| a == "--").unwrap_or(args.len()));
    let names: Vec<&str> = names.iter().skip(1).map(String::as_str).collect();
    if let Some(unknown) = names.iter().find(|n| !SCENARIOS.contains(n)) {
        eprintln!("unknown scenario {unknown:?}; the scenarios are {SCENARIOS:?}");
        return ExitCode::FAILURE;
    }
    let scales = match scales.iter().map(|s| s.parse().map_err(|_| s)).collect::<Result<Vec<usize>, _>>() {
        Ok(scales) if !scales.is_empty() => scales,
        Ok(_) => vec![2, 8],
        Err(bad) => {
            eprintln!("{bad:?} is not a scale (a whole number); scenario names go after `--`");
            return ExitCode::FAILURE;
        }
    };
    for name in SCENARIOS.into_iter().filter(|n| names.is_empty() || names.contains(n)) {
        for &scale in &scales {
            let glyphs = scenario(name, 10 * scale);
            let mut times = Vec::new();
            let mut lines = 0;
            for _ in 0..5 {
                let input = glyphs.clone();
                let start = Instant::now();
                let page = black_box(layout(black_box(input)));
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                lines = page.line_of.iter().max().map_or(0, |l| l + 1);
            }
            times.sort_by(f64::total_cmp);
            if let Some(median) = times.get(2) {
                println!("{name:>23}: {:>6} glyphs, {lines:>4} lines read, median {median:>10.3} ms (5 runs)", glyphs.len());
            }
        }
    }
    ExitCode::SUCCESS
}
