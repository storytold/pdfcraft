//! Reproducible text-layout and same-page pointer-trace probes. See docs/text-selection-benchmark.md.

use pdfcraft_render::text::RegionKind;
use pdfcraft_render::vision::LayoutProvider;
use pdfcraft_render::{PageRenderer, PageText, RenderConfig, RenderRequest, RequestKind};
use std::collections::BTreeSet;
use std::error::Error;
use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "selection_bench/adapter.rs"]
mod adapter;
#[path = "selection_bench/synthetic.rs"]
mod synthetic;

const REGRESSIONS: &[(&str, &[usize])] = &[
    ("PDFBOX-1049-48022.pdf", &[3]),
    ("PDFBOX-1118-SDT1138-021.pdf", &[1]),
    ("PDFBOX-2000-wrongpdf.pdf", &[1, 2, 3]),
    ("PDFBOX-2043-Sample.pdf", &[1]),
    ("PDFBOX-398-7.pdf", &[1]),
    ("PDFBOX-980-prot_dna_long.pdf", &[3]),
];

type Point = [f32; 2];

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "synthetic" => synthetic::run(),
        [mode, seed] if mode == "synthetic-lines" => synthetic::lines(seed.parse()?),
        [mode, dir] if mode == "regressions" => regressions(Path::new(dir), None),
        #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
        [mode, dir, model] if mode == "hybrid" => {
            let start = Instant::now();
            let provider = pdfcraft_render::vision::PpDocLayoutV4::load(Path::new(model))?;
            println!("model\t{}\t{:.3}", provider.revision(), millis(start.elapsed()));
            regressions(Path::new(dir), Some(&provider))
        }
        [mode, file, page] if mode == "inspect" => inspect(Path::new(file), page.parse()?),
        [mode, file, page, rest @ ..] if mode == "trace" => {
            let points = rest
                .chunks(2)
                .map(|p| match p {
                    [x, y] => Ok([x.parse::<f32>()?, y.parse::<f32>()?]),
                    _ => Err("trace requires x/y point pairs".into()),
                })
                .collect::<Result<Vec<Point>, Box<dyn Error>>>()?;
            if points.len() < 2 || !points.iter().flatten().all(|v| v.is_finite()) {
                return Err("trace requires an anchor and at least one finite focus point".into());
            }
            trace(Path::new(file), page.parse()?, &points)
        }
        _ => Err(concat!(
            "usage: selection_bench synthetic | synthetic-lines SEED | regressions DIR | hybrid DIR MODEL (requires layout-model) ",
            "| inspect PDF PAGE | trace PDF PAGE X0 Y0 X1 Y1 [X2 Y2 ...]"
        )
        .into()),
    }
}

fn open(file: &Path) -> Result<PageRenderer, Box<dyn Error>> {
    let renderer = PageRenderer::new(Arc::new(std::fs::read(file)?), RenderConfig::default());
    if renderer.page_count() == 0 {
        return Err(format!("cannot open {}", file.display()).into());
    }
    Ok(renderer)
}

fn text(renderer: &mut PageRenderer, page: usize) -> Result<Arc<PageText>, Box<dyn Error>> {
    let index = page.checked_sub(1).ok_or("page numbers are one-based")?;
    let out = renderer.render(RenderRequest { page: index, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
    out.text.ok_or_else(|| out.error.unwrap_or_else(|| "no text layer".to_owned()).into())
}

fn regressions(dir: &Path, provider: Option<&dyn LayoutProvider>) -> Result<(), Box<dyn Error>> {
    let mut missing = 0;
    for (name, pages) in REGRESSIONS {
        let file = dir.join(name);
        if !file.is_file() {
            println!("missing\t{name}");
            missing += 1;
            continue;
        }
        let mut renderer = open(&file)?;
        for &page in *pages {
            if page > renderer.page_count() {
                println!("no-page\t{name}\t{page}");
                continue;
            }
            let t0 = Instant::now();
            let layer = text(&mut renderer, page)?;
            let extraction = t0.elapsed();
            let plain = layer.plain_text();
            let lines: Vec<_> = plain.lines().collect();
            let order_hash = hash(plain.bytes());
            let mut glyphs: Vec<_> = layer.glyphs.iter().map(|g| (&g.text, g.quad.map(|p| p.map(f32::to_bits)))).collect();
            glyphs.sort_unstable();
            let glyph_hash = hash(
                glyphs
                    .iter()
                    .flat_map(|(s, q)| s.len().to_le_bytes().into_iter().chain(s.bytes()).chain(q.iter().flatten().flat_map(|v| v.to_le_bytes()))),
            );
            println!(
                "page\t{name}\t{page}\t{}\t{}\t{order_hash:016x}\t{glyph_hash:016x}\t{:.3}\t{}",
                glyphs.len(),
                lines.len(),
                millis(extraction),
                layer.truncated,
            );
            let evidence = if let Some(provider) = provider {
                let start = Instant::now();
                match renderer.detect_layout(page - 1, provider) {
                    Ok(regions) => {
                        println!("vision\t{name}\t{page}\t{}\t{:.3}", regions.len(), millis(start.elapsed()));
                        regions
                    }
                    Err(error) => {
                        println!("vision-fallback\t{name}\t{page}\t{:.3}\t{error:?}", millis(start.elapsed()));
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            if !evidence.is_empty() {
                // Which regions the evidence gave a kind of their own, against the native graph.
                let kinds = |graph: pdfcraft_render::PageLayout| {
                    let mut kinds: Vec<String> =
                        graph.regions().iter().filter(|r| r.kind != RegionKind::Text).map(|r| format!("{:?}", r.kind)).collect();
                    kinds.sort();
                    kinds.dedup_by(|a, b| a == b);
                    kinds.join(",")
                };
                println!("fusion	{name}	{page}	{}	{}", kinds(layer.layout_graph()), kinds(layer.layout_graph_with_vision(&evidence)));
            }
            let start = Instant::now();
            let bench = adapter::Selection::with_evidence(&layer, &evidence);
            println!("index\t{name}\t{page}\t{:.3}", millis(start.elapsed()));
            let samples = real_samples(&bench, &layer);
            if !samples.is_empty() {
                println!("pointer\t{name}\t{page}\t{}\t{:.3}", samples.len(), millis(p95(samples)));
            }
            for (check, passed) in annotated_rows(name, page, &layer, &lines) {
                println!("check\t{name}\t{page}\t{check}\t{passed}");
            }
            if let Some((check, passed)) = annotated_drag(name, page, &bench, &layer) {
                println!("check\t{name}\t{page}\t{check}\t{passed}");
            }
        }
    }
    if missing > 0 {
        return Err(format!("{missing} required PDFBox attachments missing").into());
    }
    Ok(())
}

fn annotated_drag(name: &str, page: usize, bench: &adapter::Selection<'_>, layer: &PageText) -> Option<(&'static str, bool)> {
    let (check, from, to, bounds) = match (name, page) {
        ("PDFBOX-1118-SDT1138-021.pdf", 1) => ("magazine-first-column", [80.0, 569.0], [80.0, 738.0], [19.0, 563.0, 154.0, 745.0]),
        ("PDFBOX-398-7.pdf", 1) => ("newspaper-outer-column", [645.0, 163.0], [645.0, 287.0], [608.0, 154.0, 785.0, 294.0]),
        ("PDFBOX-2000-wrongpdf.pdf", 1) => ("article-first-column", [195.0, 307.0], [195.0, 437.0], [71.0, 300.0, 302.0, 443.0]),
        ("PDFBOX-980-prot_dna_long.pdf", 3) => ("table-cross-cell", [55.0, 193.0], [425.0, 193.0], [51.0, 188.0, 449.0, 198.0]),
        _ => return None,
    };
    let [x0, y0, x1, y1] = bounds;
    let anchor = bench.anchor(from);
    let mut passed = true;
    for step in 1u8..=24 {
        let t = f32::from(step) / 24.0;
        let point = [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t];
        let glyphs = anchor.and_then(|a| bench.drag(a, point)).map(|selection| selection.contents(layer).0);
        passed &= glyphs.is_some_and(|glyphs| {
            let in_bounds = glyphs.iter().map(|&i| center(layer.glyphs[i].rect)).all(|[x, y]| (x0..=x1).contains(&x) && (y0..=y1).contains(&y));
            let reaches_end = step != 24
                || (glyphs.len() > 5
                    && glyphs.iter().any(|&i| {
                        let [x, y] = center(layer.glyphs[i].rect);
                        (x - to[0]).abs() <= 12.0 && (y - to[1]).abs() <= 6.0
                    }));
            !glyphs.is_empty() && in_bounds && reaches_end
        });
    }
    Some((check, passed))
}

fn annotated_rows(name: &str, page: usize, layer: &PageText, lines: &[&str]) -> Vec<(&'static str, bool)> {
    if name == "PDFBOX-1049-48022.pdf" && page == 3 {
        let first = line_with(lines, "4. Public Comments on the Teaching");
        let second = line_with(lines, "Physician Proposal in the Proposed Rule");
        return vec![("toc-entry-lines-consecutive", first.zip(second).is_some_and(|(a, b)| a + 1 == b))];
    }
    if name == "PDFBOX-2043-Sample.pdf" && page == 1 {
        // The review identifies the row by its printed ID. The name cell occupies this strip;
        // all of its native glyphs on the same baseline must share the logical row.
        let maintained = layer.find("1111111111").first().is_some_and(|id| {
            let first = id.start;
            let y = center(layer.glyphs[first].rect)[1];
            let row = layer.line_of.get(first);
            let mut cells = layer
                .glyphs
                .iter()
                .enumerate()
                .filter(|(_, g)| {
                    let [gx, gy] = center(g.rect);
                    (233.0..298.0).contains(&gx) && (gy - y).abs() <= 0.1
                })
                .peekable();
            cells.peek().is_some() && cells.all(|(i, _)| layer.line_of.get(i) == row)
        });
        return vec![("commission-row-retains-name-cell", maintained)];
    }
    Vec::new()
}

fn line_with(lines: &[&str], needle: &str) -> Option<usize> {
    lines.iter().position(|line| line.split_whitespace().collect::<Vec<_>>().join(" ").contains(needle))
}

fn real_samples(bench: &adapter::Selection<'_>, layer: &PageText) -> Vec<Duration> {
    let mut samples = Vec::new();
    for start in [0, layer.glyphs.len() / 4, layer.glyphs.len() / 2] {
        let Some(glyph) = layer.glyphs.get(start) else { continue };
        let [x, y] = center(glyph.rect);
        let Some(anchor) = bench.anchor([x, y]) else { continue };
        for delta in 1..=64 {
            let p = black_box([x, y + delta as f32 * 2.0]);
            let t0 = Instant::now();
            black_box(bench.drag(anchor, p));
            samples.push(t0.elapsed());
        }
    }
    samples
}

fn inspect(file: &Path, page: usize) -> Result<(), Box<dyn Error>> {
    let layer = text(&mut open(file)?, page)?;
    let mut lines = Vec::new();
    let mut start = 0;
    while start < layer.glyphs.len() {
        let Some((_, end)) = layer.line_at(start) else { break };
        let end = end + 1;
        let [x0, y0, x1, y1] = layer.glyphs[start..end]
            .iter()
            .map(|g| g.rect)
            .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
            .ok_or("empty line")?;
        lines.push((layer.text_of(start..end), start, end, [x0, y0, x1, y1]));
        start = end;
    }
    for (row, (line, start, end, rect)) in lines.iter().enumerate() {
        println!("line\t{}\t{start}\t{end}\t{rect:.2?}\t{line:?}", row + 1);
    }
    Ok(())
}

fn trace(file: &Path, page: usize, points: &[Point]) -> Result<(), Box<dyn Error>> {
    let layer = text(&mut open(file)?, page)?;
    let bench = adapter::Selection::new(&layer);
    let anchor = bench.anchor(points[0]).ok_or("no glyph at the anchor")?;
    for (&focus, step) in points[1..].iter().zip(1..) {
        let Some(selected) = bench.drag(anchor, focus) else {
            println!("empty\t{step}\t{focus:?}");
            continue;
        };
        let (glyph_ids, clipboard) = selected.contents(&layer);
        let geometry: Vec<_> = glyph_ids.iter().filter_map(|&i| layer.glyphs.get(i)).map(|g| g.quad).collect();
        println!("trace\t{step}\t{focus:?}\t{clipboard:?}\t{geometry:?}");
    }
    Ok(())
}

fn center(rect: [f32; 4]) -> Point {
    [(rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5]
}

fn hash(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn p95(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    samples.get((samples.len() * 95).div_ceil(100).saturating_sub(1)).copied().unwrap_or_default()
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn f1<T: Ord>(expected: &BTreeSet<T>, actual: &BTreeSet<T>) -> f64 {
    if expected.is_empty() && actual.is_empty() {
        return 1.0;
    }
    2.0 * expected.intersection(actual).count() as f64 / (actual.len() + expected.len()) as f64
}
