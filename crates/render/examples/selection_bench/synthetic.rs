//! Generated glyphs and annotations share only an input typesetting recipe.
use super::{BTreeSet, Duration, Error, Instant, Point, adapter, black_box, center, f1, millis, p95};
use pdfcraft_render::{PageText, TextGlyph, text::layout};
use std::collections::BTreeMap;

const ROWS: usize = 14;
const DEVELOPMENT_SEEDS: &[u64] = &[11, 67, 151, 223, 1733, 4219, 8069, 12161];
const HELD_OUT_SEEDS: &[u64] = &[107, 181, 523, 1091, 2999, 5693, 9437, 15259];
type Identity = (String, [u32; 4]);

#[derive(Default)]
struct Results {
    /// Print each layer's lines and each trace's final selection (`synthetic-lines SEED`).
    verbose: bool,
    traces: u32,
    selection_f1: f64,
    contaminated: u32,
    selection_duplicates: u32,
    successors: usize,
    correct_successors: usize,
    lost: usize,
    added: usize,
    samples: Vec<Duration>,
    /// Building each generated layer's text layout ([`arrange`]).
    layout: Vec<Duration>,
    /// Building the selection index over a laid-out layer ([`index`]).
    index: Vec<Duration>,
}

pub(super) fn run() -> Result<(), Box<dyn Error>> {
    for (name, seeds) in [("development", DEVELOPMENT_SEEDS), ("held-out", HELD_OUT_SEEDS)] {
        let mut results = Results::default();
        for &seed in seeds {
            run_columns(seed, &mut results)?;
            run_table(seed, &mut results)?;
        }
        let macro_f1 = results.selection_f1 / f64::from(results.traces);
        let order = results.correct_successors as f64 / results.successors as f64;
        println!(
            concat!(
                "synthetic\t{}\ttraces={}\tmacro-f1={:.6}\tcontaminated={}\tduplicate-selections={}",
                "\tsuccessors={}/{}\taccuracy={:.6}\tglyphs-lost={}\tglyphs-added={}",
                "\tpointer-p95-ms={:.3}\tlayout-p95-ms={:.3}\tindex-p95-ms={:.3}",
            ),
            name,
            results.traces,
            macro_f1,
            results.contaminated,
            results.selection_duplicates,
            results.correct_successors,
            results.successors,
            order,
            results.lost,
            results.added,
            millis(p95(results.samples)),
            millis(p95(results.layout)),
            millis(p95(results.index)),
        );
    }
    Ok(())
}

/// One seed's layers and traces, printed for diagnosis.
pub(super) fn lines(seed: u64) -> Result<(), Box<dyn Error>> {
    let mut results = Results { verbose: true, ..Results::default() };
    run_columns(seed, &mut results)?;
    run_table(seed, &mut results)
}

fn run_columns(seed: u64, results: &mut Results) -> Result<(), Box<dyn Error>> {
    let mut random = Random(seed);
    let size = 6.0 + random.below(12) as f32;
    let leading = size * (1.2 + random.below(7) as f32 / 10.0);
    let gutter = size * (0.62 + random.below(18) as f32 / 20.0);
    let y = 40.0 + size;
    let width = size * 0.52 * 29.0;
    let left_x = 40.0;
    let right_x = left_x + width + gutter;
    let mut left = Vec::new();
    let mut right = Vec::new();
    for (column, x, cells) in [('L', left_x, &mut left), ('R', right_x, &mut right)] {
        for row in 0..ROWS {
            let label = format!("{column}{row:02}");
            let mut line = format!("{label} native geometry row sxylp");
            let shorten = usize::try_from(random.below(4))?;
            line.truncate(line.len().saturating_sub(shorten));
            cells.push(typeset(&line, x, y + leading * row as f32, size));
        }
    }
    let heading = typeset("HDR This heading spans the two body columns", left_x, 20.0, size * 1.4);
    let raw: Vec<_> = std::iter::once(&heading).chain(left.iter()).chain(right.iter()).flatten().cloned().collect();
    let expected = ids(&raw);
    let layer = arrange(raw, &mut random, results);
    let labels: Vec<_> = std::iter::once(&heading).chain(left.iter()).chain(right.iter()).filter_map(|line| line.first()).map(identity).collect();
    compare_layout(&layer, &expected, &labels, results);
    let left_first = center(edge(&left, 0, true)?.rect);
    let left_last = center(edge(&left, ROWS - 1, false)?.rect);
    let right_last = center(edge(&right, ROWS - 1, false)?.rect);
    let left_all = ids(left.iter().flatten());
    let both = ids(left.iter().chain(&right).flatten());
    let head_in_gutter = [left_x + width + gutter * 0.35, left_last[1]];
    let column_path = [left_first, [head_in_gutter[0], left_first[1]], head_in_gutter];
    let backward = [left_last, [left_first[0], left_last[1]], left_first];
    let across = [left_first, left_last, right_last];
    let bench = index(&layer, results);
    compare_trace("left-gutter", seed, &layer, &bench, &column_path, &left_all, results);
    compare_trace("left-reverse", seed, &layer, &bench, &backward, &left_all, results);
    compare_trace("cross-column", seed, &layer, &bench, &across, &both, results);
    Ok(())
}

fn run_table(seed: u64, results: &mut Results) -> Result<(), Box<dyn Error>> {
    let mut random = Random(seed);
    let size = 8.0 + random.below(8) as f32;
    let leading = size * 1.6;
    let mut rows = Vec::new();
    let mut labels = Vec::new();
    for row in 0..ROWS {
        let names = [format!("C{row:02}"), format!("N{row:02}"), format!("P{row:02}")];
        let mut glyphs = Vec::new();
        for (x, label) in [40.0, 130.0, 220.0].into_iter().zip(names) {
            let cell = typeset(&label, x, 40.0 + row as f32 * leading, size);
            if let Some(first) = cell.first() {
                labels.push(identity(first));
            }
            glyphs.extend(cell);
        }
        rows.push(glyphs);
    }
    let raw: Vec<_> = rows.iter().flatten().cloned().collect();
    let expected = ids(&raw);
    let layer = arrange(raw, &mut random, results);
    compare_layout(&layer, &expected, &labels, results);
    let first = center(edge(&rows, 3, true)?.rect);
    let last = center(edge(&rows, 6, false)?.rect);
    let row_end = center(edge(&rows, 3, false)?.rect);
    let expected_rows = ids(rows[3..=6].iter().flatten());
    let bench = index(&layer, results);
    compare_trace("table-rows", seed, &layer, &bench, &[first, row_end, last], &expected_rows, results);
    Ok(())
}

fn edge(rows: &[Vec<TextGlyph>], row: usize, first: bool) -> Result<&TextGlyph, Box<dyn Error>> {
    let cell = rows.get(row).ok_or("missing generated row")?;
    if first { cell.first() } else { cell.last() }.ok_or_else(|| "empty generated row".into())
}

fn compare_layout(layer: &PageText, expected: &BTreeSet<Identity>, labels: &[Identity], results: &mut Results) {
    if results.verbose {
        for (row, line) in layer.plain_text().lines().enumerate() {
            println!("line	{row}	{line:?}");
        }
    }
    let actual = ids(&layer.glyphs);
    results.lost += expected.difference(&actual).count();
    results.added += actual.difference(expected).count() + layer.glyphs.len().saturating_sub(actual.len());
    let order: BTreeMap<_, _> = layer.glyphs.iter().map(identity).enumerate().map(|(i, glyph)| (glyph, i)).collect();
    let mut seen: Vec<_> = labels.iter().enumerate().filter_map(|(i, label)| Some((*order.get(label)?, i))).collect();
    seen.sort_unstable();
    let successors: BTreeSet<_> = seen.windows(2).map(|p| (p[0].1, p[1].1)).collect();
    results.successors += labels.len().saturating_sub(1);
    results.correct_successors += (1..labels.len()).filter(|&i| successors.contains(&(i - 1, i))).count();
}

fn compare_trace(
    case: &str,
    seed: u64,
    layer: &PageText,
    bench: &adapter::Selection<'_>,
    waypoints: &[Point],
    expected: &BTreeSet<Identity>,
    results: &mut Results,
) {
    let Some(&first) = waypoints.first() else { return };
    let anchor = bench.anchor(first);
    let mut final_selection = BTreeSet::new();
    let mut forbidden = false;
    let mut duplicated = false;
    for segment in waypoints.windows(2) {
        let (a, b) = (segment[0], segment[1]);
        for sample in 1u8..=16 {
            let t = f32::from(sample) / 16.0;
            let point = black_box([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            let t0 = Instant::now();
            let sel = black_box(anchor.and_then(|anchor| bench.drag(anchor, point)));
            results.samples.push(t0.elapsed());
            let Some(sel) = sel else { continue };
            let (glyphs, _) = bench.contents(sel);
            final_selection = ids(glyphs.iter().filter_map(|&i| layer.glyphs.get(i)));
            forbidden |= !final_selection.is_subset(expected);
            duplicated |= glyphs.len() != final_selection.len();
        }
    }
    let score = f1(expected, &final_selection);
    if results.verbose {
        let extra: String = final_selection.difference(expected).map(|(text, _)| text.as_str()).collect();
        let missing: String = expected.difference(&final_selection).map(|(text, _)| text.as_str()).collect();
        println!("trace	{case}	extra={extra:?}	missing={missing:?}");
    }
    results.traces += 1;
    results.selection_f1 += score;
    results.contaminated += u32::from(forbidden);
    results.selection_duplicates += u32::from(duplicated);
    println!("case\t{case}\tseed={seed}\tf1={score:.6}\tcontamination={forbidden}\tduplicates={duplicated}");
}

fn arrange(mut raw: Vec<TextGlyph>, random: &mut Random, results: &mut Results) -> PageText {
    for i in (1..raw.len()).rev() {
        let j = random.below(i as u64 + 1) as usize;
        raw.swap(i, j);
    }
    let start = Instant::now();
    let layer = layout(raw);
    results.layout.push(start.elapsed());
    layer
}

/// The selection index over `layer`, timed.
fn index<'a>(layer: &'a PageText, results: &mut Results) -> adapter::Selection<'a> {
    let start = Instant::now();
    let bench = adapter::Selection::new(layer);
    results.index.push(start.elapsed());
    bench
}

fn typeset(text: &str, x: f32, y: f32, size: f32) -> Vec<TextGlyph> {
    let advance = size * 0.52;
    text.chars()
        .enumerate()
        .filter(|&(_, c)| c != ' ')
        .map(|(i, c)| {
            let x0 = x + i as f32 * advance;
            let x1 = x0 + advance * 0.92;
            let y1 = y + size;
            TextGlyph { text: c.to_string(), rect: [x0, y, x1, y1], quad: [[x0, y], [x1, y], [x1, y1], [x0, y1]], direction: [1.0, 0.0] }
        })
        .collect()
}

fn ids<'a>(glyphs: impl IntoIterator<Item = &'a TextGlyph>) -> BTreeSet<Identity> {
    glyphs.into_iter().map(identity).collect()
}

fn identity(glyph: &TextGlyph) -> Identity {
    (glyph.text.clone(), glyph.rect.map(f32::to_bits))
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}
