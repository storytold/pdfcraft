//! Reproducible text-layout and same-page pointer-trace probes. See docs/text-selection-benchmark.md.

use pdfcraft_render::text::{RegionKind, selection::SelectionLayout};
use pdfcraft_render::vision::{LayoutProvider, VisionError, VisionLayout};
use pdfcraft_render::{PageLayout, PageRenderer, PageText, RenderConfig, RenderRequest, RequestKind};
use sha2::{Digest, Sha256};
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
#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
#[path = "selection_bench/vision.rs"]
mod vision;

type Fixture = (&'static str, &'static [usize], &'static str);

const REGRESSIONS: &[Fixture] = &[
    ("PDFBOX-1049-48022.pdf", &[3], "9d5f11f7fc6e3c39e2a40877a2caff6626a59d6718353b6136cdf1a1910caebf"),
    ("PDFBOX-1118-SDT1138-021.pdf", &[1], "b61c6fc82c392f7242fedbb751b41b797e073ebec34c73c3a202c041d9a50c35"),
    ("PDFBOX-2000-wrongpdf.pdf", &[1, 2, 3], "3a84578d2ed6419b2763d7a668bc90d5bcecdd69c25291a1df7ce9dfb303d266"),
    ("PDFBOX-2043-Sample.pdf", &[1], "09f9d04fd9458b0eb304e6989db6caa10ddbb0ef4d4e3143af3d9737d44985ea"),
    ("PDFBOX-398-7.pdf", &[1], "deab0f130b29223ff7ca90c7e1251505c96102203b9ae8f18f69cc705af9b64d"),
    ("PDFBOX-980-prot_dna_long.pdf", &[3], "779a865a3347fd46e5b410657d2c7ac170110a3cf065b639af01ddef424dfb8c"),
];

const REVIEW_FIXTURES: &[Fixture] = &[
    ("PDFBOX-5047-E5ZRPQDP6OYLCMNJ52PGMUTT6EONJQ5D.pdf", &[1], "5b4c459e13ec386e7b0b516c98d8e0832cbb2ceb48d18a4469fa1252c72dad23"),
    ("PDFBOX-5091-single_page.pdf", &[1], "0a5604d96785ff2dd64c65507e3361d337ec251fdd28669583759575f8bd178f"),
    ("polish2.pdf", &[2], "c0dd3f79c285cd3f67a73a379e03da02363d39d300153a504a1bc5286e0746e7"),
    ("issuedFilePDF.pdf", &[1, 2, 3], "17b6a9e5f08f46d77d45faac2663d17ac897cd3bd36c7aaa1df173fd0fc1750c"),
    ("simeiteisi12.4.pdf", &[1], "c349efbbcd0d3c71ae54f36e2246874031879bd346728296587ad2426d561a83"),
];

type Point = [f32; 2];

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::var_os("SELECTION_BENCH_TIMING").is_some() {
        log::set_logger(&BenchTiming).map_err(|_| "cannot initialize the benchmark timing logger")?;
        log::set_max_level(log::LevelFilter::Trace);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "synthetic" => synthetic::run(),
        [mode, seed] if mode == "synthetic-lines" => synthetic::lines(seed.parse()?),
        [mode, dir] if mode == "regressions" => regressions(Path::new(dir), None, false),
        [mode, dir, flag] if mode == "regressions" && flag == "--strict" => regressions(Path::new(dir), None, true),
        [mode, dir] if mode == "corpus" => corpus(Path::new(dir)),
        [mode, file] if mode == "document" => document(Path::new(file), None),
        [mode, file] if mode == "furniture" => furniture(Path::new(file)),
        [mode, file, page] if mode == "layout" => inspect_layout(Path::new(file), page.parse()?),
        [mode, file, page] if mode == "tables" => inspect_tables(Path::new(file), page.parse()?, None),
        #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
        [mode, file, page, model] if mode == "tables" => {
            let provider = pdfcraft_render::vision::PpDocLayoutV4::load(Path::new(model))?;
            inspect_tables(Path::new(file), page.parse()?, Some(&provider))
        }
        #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
        [mode, input, model, rest @ ..] if matches!(mode.as_str(), "hybrid" | "document-hybrid" | "vision-images") => {
            let start = Instant::now();
            let provider = pdfcraft_render::vision::PpDocLayoutV4::load(Path::new(model))?;
            println!("model\t{}\t{:.3}", provider.revision(), millis(start.elapsed()));
            match (mode.as_str(), rest) {
                ("hybrid", []) => regressions(Path::new(input), Some(&provider), false),
                ("hybrid", [flag]) if flag == "--strict" => regressions(Path::new(input), Some(&provider), true),
                ("document-hybrid", []) => document(Path::new(input), Some(&provider)),
                ("document-hybrid", [flag]) if flag == "--ablate" => ablate(Path::new(input), &provider),
                ("vision-images", []) => vision::images(Path::new(input), &provider),
                _ => Err("invalid model benchmark arguments".into()),
            }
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
            "usage: selection_bench synthetic | synthetic-lines SEED | regressions DIR [--strict] ",
            "| hybrid DIR MODEL [--strict] | document PDF | document-hybrid PDF MODEL [--ablate] | layout PDF PAGE ",
            "| tables PDF PAGE [MODEL] | furniture PDF | corpus DIR | vision-images MANIFEST MODEL | inspect PDF PAGE | trace PDF PAGE X0 Y0 X1 Y1 [X2 Y2 ...]"
        )
        .into()),
    }
}

struct BenchTiming;

impl log::Log for BenchTiming {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target() == "pdfcraft::selection::timing"
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            println!("stage\t{}", record.args());
        }
    }

    fn flush(&self) {}
}

/// The evidence the viewer computes for a page: regions and reading order, then table grids when the structure
/// model is configured through `PDFCRAFT_TABLE_MODEL`, as in the app.
fn analyze(renderer: &mut PageRenderer, page: usize, provider: &dyn LayoutProvider) -> Result<VisionLayout, VisionError> {
    #[cfg_attr(not(all(feature = "layout-model", not(target_arch = "wasm32"))), allow(unused_mut))]
    let mut layout = renderer.analyze_layout(page, provider)?;
    #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
    if let Some(tables) = table_model() {
        renderer.analyze_tables(page, &mut layout, tables)?;
    }
    Ok(layout)
}

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
fn table_model() -> Option<&'static pdfcraft_render::vision::TableTransformer> {
    use pdfcraft_render::vision::TableProvider;
    static MODEL: std::sync::OnceLock<Option<pdfcraft_render::vision::TableTransformer>> = std::sync::OnceLock::new();
    MODEL
        .get_or_init(|| {
            let path = std::env::var_os("PDFCRAFT_TABLE_MODEL").filter(|p| !p.is_empty())?;
            let start = Instant::now();
            match pdfcraft_render::vision::TableTransformer::load(Path::new(&path)) {
                Ok(model) => {
                    println!("table-model\t{}\t{:.3}", model.revision(), millis(start.elapsed()));
                    Some(model)
                }
                Err(error) => {
                    println!("table-model-unavailable\t{error}");
                    None
                }
            }
        })
        .as_ref()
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

fn regressions(dir: &Path, provider: Option<&dyn LayoutProvider>, strict: bool) -> Result<(), Box<dyn Error>> {
    let mut failures = 0;
    for (index, (name, pages, expected_hash)) in REGRESSIONS.iter().chain(REVIEW_FIXTURES).enumerate() {
        let file = dir.join(name);
        if !file.is_file() {
            if strict || index < REGRESSIONS.len() {
                println!("missing\t{name}");
                failures += 1;
            }
            continue;
        }
        let bytes = std::fs::read(&file)?;
        let digest = sha256(&bytes);
        if strict && !digest.eq_ignore_ascii_case(expected_hash) {
            println!("hash-mismatch\t{name}\t{digest}");
            failures += 1;
            continue;
        }
        println!("fixture\t{name}\t{digest}");
        let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default());
        for &page in *pages {
            if page > renderer.page_count() {
                println!("no-page\t{name}\t{page}");
                failures += usize::from(strict);
                continue;
            }
            match audit_page(&mut renderer, provider, name, page, true, false) {
                Ok(failed) => failures += if strict { failed } else { 0 },
                Err(error) => {
                    println!("page-error\t{name}\t{page}\t{error}");
                    failures += 1;
                }
            }
        }
    }
    if failures > 0 {
        return Err(format!("{failures} regression failures").into());
    }
    Ok(())
}

fn document(file: &Path, provider: Option<&dyn LayoutProvider>) -> Result<(), Box<dyn Error>> {
    let bytes = std::fs::read(file)?;
    let digest = sha256(&bytes);
    let name = file.file_name().and_then(|n| n.to_str()).ok_or("invalid filename")?;
    let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default());
    let pages = renderer.page_count();
    println!("document\t{name}\t{pages}\t{digest}");
    if pages == 0 {
        return Err("could not read any pages".into());
    }
    let mut failed = 0;
    let emit_text = std::env::var_os("SELECTION_BENCH_TEXT").is_some();
    for page in 1..=pages {
        match audit_page(&mut renderer, provider, name, page, false, emit_text) {
            Ok(errors) => failed += errors,
            Err(error) => {
                println!("page-error\t{name}\t{page}\t{error}");
                failed += 1;
            }
        }
    }
    if failed > 0 { Err(format!("{failed} document check failures").into()) } else { Ok(()) }
}

/// The page furniture (running heads, folios, notices) of every page, by its pages up to two either side, as the
/// viewer leaves it out of a selection across pages. Prints each furniture line and a per-document count.
fn furniture(file: &Path) -> Result<(), Box<dyn Error>> {
    let bytes = Arc::new(std::fs::read(file)?);
    let info = pdfcraft_render::inspect(bytes.clone(), None)?;
    let mut renderer = PageRenderer::new(bytes, RenderConfig::default());
    let name = file.file_name().and_then(|n| n.to_str()).ok_or("invalid filename")?;
    let start = Instant::now();
    let mut pages = Vec::new();
    for (page, size) in info.pages.iter().enumerate() {
        pages.push((renderer.selection_page(page, None)?.0, [size.width, size.height]));
    }
    let (mut lines, mut with) = (0, 0);
    for (page, (text, size)) in pages.iter().enumerate() {
        let near = page.saturating_sub(pdfcraft_render::text::FURNITURE_REACH)..=page + pdfcraft_render::text::FURNITURE_REACH;
        let others: Vec<_> = near.filter(|&q| q != page).filter_map(|q| pages.get(q)).map(|(t, s)| (t, *s)).collect();
        let found = pdfcraft_render::text::furniture(text, *size, &others);
        with += usize::from(!found.is_empty());
        for range in &found {
            lines += 1;
            println!("furniture\t{name}\t{}\t{:?}", page + 1, text.text_of(range.clone()));
        }
    }
    println!("furniture-summary\t{name}\t{}\t{with}\t{lines}\t{:.3}", pages.len(), millis(start.elapsed()));
    Ok(())
}

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
fn ablate(file: &Path, provider: &dyn LayoutProvider) -> Result<(), Box<dyn Error>> {
    let mut renderer = open(file)?;
    let emit_text = std::env::var_os("SELECTION_BENCH_TEXT").is_some();
    for page in 0..renderer.page_count() {
        let geometry = text(&mut renderer, page + 1)?;
        let (native, native_graph) = renderer.selection_page(page, None)?;
        let mut vision = analyze(&mut renderer, page, provider)?;
        let late_graph = geometry.layout_graph_with_vision(&vision.regions);
        let (full, full_graph) = renderer.selection_page(page, Some(&vision))?;
        vision.tables.clear();
        let (hybrid, hybrid_graph) = renderer.selection_page(page, Some(&vision))?;
        vision.successors.clear();
        let (early, early_graph) = renderer.selection_page(page, Some(&vision))?;
        for (arm, layer, graph) in [
            ("geometry", &*geometry, &geometry.layout_graph()),
            ("native", &native, &native_graph),
            ("late", &geometry, &late_graph),
            ("early", &early, &early_graph),
            ("d2ro", &hybrid, &hybrid_graph),
            ("tables", &full, &full_graph),
        ] {
            if layer.truncated || !layer.has_same_glyphs(&native) || !valid_graph(layer, graph) {
                return Err(format!("invalid {arm} ablation snapshot on page {}", page + 1).into());
            }
            let plain = layer.plain_text();
            let typed = graph.regions().iter().filter(|region| region.kind != RegionKind::Text).count();
            println!(
                "ablation\t{arm}\t{}\t{}\t{}\t{:016x}\t{typed}\t{}",
                page + 1,
                plain.lines().count(),
                plain.lines().filter(|line| line.chars().count() > 60).count(),
                hash(plain.bytes()),
                graph.tables().len()
            );
            if emit_text {
                println!("ablation-text\t{arm}\t{}\t{plain:?}", page + 1);
            }
        }
    }
    Ok(())
}

fn corpus(dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut files = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    files.sort_unstable_by_key(|file| file.file_name());
    let mut count = 0;
    let mut pages = 0;
    let mut unavailable = 0;
    let mut integrity_failures = 0;
    let emit_text = std::env::var_os("SELECTION_BENCH_TEXT").is_some();
    for file in files {
        let path = file.path();
        if path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("pdf")) {
            continue;
        }
        count += 1;
        let name = file.file_name();
        let name = name.to_string_lossy();
        let mut renderer = match open(&path) {
            Ok(renderer) => renderer,
            Err(error) => {
                println!("unavailable\t{name}\t{error}");
                unavailable += 1;
                continue;
            }
        };
        println!("file\t{name}\t{}", renderer.page_count());
        for page in 1..=renderer.page_count() {
            pages += 1;
            let start = Instant::now();
            let (layer, graph) = match renderer.selection_page(page - 1, None) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    println!("page-error\t{name}\t{page}\t{error}");
                    unavailable += 1;
                    continue;
                }
            };
            let valid = valid_graph(&layer, &graph);
            let elapsed = millis(start.elapsed());
            let (glyphs, identity) = glyph_identity(&layer);
            println!("corpus-page\t{name}\t{page}\t{glyphs}\t{identity:016x}\t{elapsed:.3}\t{}\t{valid}", layer.truncated);
            if emit_text {
                println!("text\t{name}\t{page}\t{:?}", layer.plain_text());
            }
            integrity_failures += usize::from(!valid);
        }
    }
    println!("corpus-total\t{count}\t{pages}\t{unavailable}\t{integrity_failures}");
    if count == 0 || integrity_failures > 0 {
        return Err("corpus empty or inconsistent".into());
    }
    Ok(())
}

fn valid_graph(layer: &PageText, graph: &PageLayout) -> bool {
    let mut end = 0;
    for (row, line) in graph.lines().iter().enumerate() {
        let range = &line.glyphs;
        if range.start != end
            || range.is_empty()
            || range.end > layer.glyphs.len()
            || graph.row_of(range.start) != Some(row)
            || graph.row_of(range.end - 1) != Some(row)
            || line.region >= graph.regions().len()
        {
            return false;
        }
        end = range.end;
    }
    end == layer.glyphs.len()
}

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn glyph_identity(layer: &PageText) -> (usize, u64) {
    let mut glyphs: Vec<_> = layer.glyphs.iter().map(|g| (&g.text, g.quad.map(|p| p.map(f32::to_bits)))).collect();
    glyphs.sort_unstable();
    let digest = hash(
        glyphs.iter().flat_map(|(s, q)| s.len().to_le_bytes().into_iter().chain(s.bytes()).chain(q.iter().flatten().flat_map(|v| v.to_le_bytes()))),
    );
    (glyphs.len(), digest)
}

fn audit_page(
    renderer: &mut PageRenderer,
    provider: Option<&dyn LayoutProvider>,
    name: &str,
    page: usize,
    annotated: bool,
    emit_text: bool,
) -> Result<usize, Box<dyn Error>> {
    let start = Instant::now();
    let (native, native_graph) = renderer.selection_page(page - 1, None)?;
    let millis_extract = millis(start.elapsed());
    let native_identity = glyph_identity(&native);
    let flows = native_graph.lines().iter().map(|line| line.flow).collect::<BTreeSet<_>>().len();
    println!("graph\t{name}\t{page}\t{}\t{flows}\t{}", native_graph.regions().len(), native_graph.tables().len());
    let mut failed = usize::from(native.truncated);
    let mut layer = native;
    let mut graph = native_graph;
    // The viewer's scheduler runs the model only where layout evidence could change the page.
    let provider = provider.filter(|_| {
        let needed = graph.needs_layout_evidence(&layer);
        if !needed {
            println!("vision-skipped\t{name}\t{page}");
        }
        needed
    });
    if let Some(provider) = provider {
        let start = Instant::now();
        match analyze(renderer, page - 1, provider) {
            Ok(vision) => {
                println!("vision\t{name}\t{page}\t{}\t{:.3}\t{}", vision.regions.len(), millis(start.elapsed()), vision.successors.len());
                let start = Instant::now();
                match renderer.selection_page(page - 1, Some(&vision)) {
                    Ok((fused, fused_graph)) if fused.has_same_glyphs(&layer) && fused.truncated == layer.truncated => {
                        let kinds = |graph: &PageLayout| {
                            graph
                                .regions()
                                .iter()
                                .filter(|r| r.kind != RegionKind::Text)
                                .map(|r| format!("{:?}", r.kind))
                                .collect::<BTreeSet<_>>()
                                .into_iter()
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        let late = layer.layout_graph_with_vision(&vision.regions);
                        println!(
                            "fusion\t{name}\t{page}\t{}\t{}\t{}\t{:.3}",
                            kinds(&graph),
                            kinds(&late),
                            kinds(&fused_graph),
                            millis(start.elapsed())
                        );
                        if fused_graph.preserves_native_tables(&graph) && fused.preserves_native_reading(&layer) {
                            graph = fused_graph;
                            layer = fused;
                        } else {
                            println!("vision-retained-native\t{name}\t{page}\treading-order-or-table-structure");
                        }
                    }
                    Ok(_) => {
                        failed += 1;
                        println!("vision-fallback\t{name}\t{page}\tglyph-or-quad-mismatch");
                    }
                    Err(error) => {
                        failed += 1;
                        println!("vision-fallback\t{name}\t{page}\t{error}");
                    }
                }
            }
            Err(error) => {
                failed += 1;
                println!("vision-fallback\t{name}\t{page}\t{:.3}\t{error:?}", millis(start.elapsed()));
            }
        }
    }
    failed += usize::from(!valid_graph(&layer, &graph));
    let plain = layer.plain_text();
    let lines: Vec<_> = plain.lines().collect();
    let group = |line: &&str| line.chars().count() > 60;
    let (glyphs, glyph_hash) = native_identity;
    let order_hash = hash(plain.bytes());
    println!(
        "page\t{name}\t{page}\t{glyphs}\t{}\t{order_hash:016x}\t{glyph_hash:016x}\t{millis_extract:.3}\t{}\t{}",
        lines.len(),
        layer.truncated,
        lines.iter().copied().filter(group).count(),
    );
    let start = Instant::now();
    let index = SelectionLayout::from_graph(&layer, graph);
    let bench = adapter::Selection::with_layout(&layer, index);
    println!("index\t{name}\t{page}\t{:.3}", millis(start.elapsed()));
    let (samples, invalid) = real_samples(&bench, &layer);
    failed += invalid;
    if invalid != 0 {
        println!("invalid-selection\t{name}\t{page}\t{invalid}");
    }
    if !samples.is_empty() {
        println!("pointer\t{name}\t{page}\t{}\t{:.3}", samples.len(), millis(p95(samples)));
    }
    if annotated {
        for (check, passed) in annotated_rows(name, page, &layer, &lines).into_iter().chain(annotated_drag(name, page, &bench, &layer)) {
            println!("check\t{name}\t{page}\t{check}\t{passed}");
            failed += usize::from(!passed);
        }
    }
    if emit_text {
        println!("text\t{name}\t{page}\t{plain:?}");
    }
    Ok(failed)
}

fn inspect_layout(file: &Path, page: usize) -> Result<(), Box<dyn Error>> {
    let layer = text(&mut open(file)?, page)?;
    let graph = layer.layout_graph();
    for (index, line) in graph.lines().iter().enumerate() {
        println!(
            "line\t{}\t{}\t{}\t{:?}\t{:?}",
            index + 1,
            line.region,
            line.flow,
            graph.regions()[line.region].kind,
            layer.text_of(line.glyphs.clone())
        );
    }
    Ok(())
}

fn inspect_tables(file: &Path, page: usize, provider: Option<&dyn LayoutProvider>) -> Result<(), Box<dyn Error>> {
    let index = page.checked_sub(1).ok_or("page numbers start at 1")?;
    let mut renderer = open(file)?;
    let (native, native_graph) = renderer.selection_page(index, None)?;
    if native.truncated {
        return Err("native extraction truncated".into());
    }
    let (layer, graph) = if let Some(provider) = provider {
        let vision = analyze(&mut renderer, index, provider)?;
        for (id, region) in vision.regions.iter().enumerate().filter(|(_, r)| r.class == pdfcraft_render::vision::LayoutClass::Table) {
            let grid = vision.tables.iter().find(|t| t.region == id).map(|t| (t.rows.len() - 1, t.columns.len() - 1, t.spans.len(), t.bounds()));
            println!("vision-table\t{id}\t{:.3}\t{grid:?}", region.confidence);
        }
        let (fused, graph) = renderer.selection_page(index, Some(&vision))?;
        if fused.truncated || !fused.has_same_glyphs(&native) {
            return Err("hybrid extraction does not preserve the native glyphs".into());
        }
        if graph.preserves_native_tables(&native_graph) && fused.preserves_native_reading(&native) { (fused, graph) } else { (native, native_graph) }
    } else {
        (native, native_graph)
    };
    for glyph in &layer.glyphs {
        println!("glyph\t{:?}\t{:?}", glyph.rect, glyph.text);
    }
    for (table_id, table) in graph.tables().iter().enumerate() {
        let bounds = graph.regions()[table.region].bounds;
        println!("table\t{table_id}\t{}\t{}\t{bounds:?}", table.rows.len(), table.columns);
        for (row_index, row) in table.rows.iter().enumerate() {
            for cell in &row.cells {
                let content = cell.glyphs.iter().map(|range| layer.text_of(range.clone())).collect::<Vec<_>>().join(" ");
                println!("cell\t{table_id}\t{row_index}\t{}\t{}\t{}\t{content:?}", cell.column, cell.row_span, cell.column_span);
            }
        }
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
    if name == "polish2.pdf" {
        return vec![(
            "words-remain-on-their-lines",
            ["panele tematyczne – przewidujemy", "sesja plakatowa obejmie pozostałe", "ostatnim dniu (ponie-", "31 STYCZNIA 2004"]
                .iter()
                .all(|s| line_with(lines, s).is_some()),
        )];
    }
    if name == "simeiteisi12.4.pdf" {
        let dated_rows: Vec<_> = lines
            .iter()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let n = fields.next()?.parse::<usize>().ok()?;
                fields.next()?.contains('/').then_some(n)
            })
            .collect();
        return vec![("list-labels-with-dates", dated_rows.into_iter().eq(1..=10))];
    }
    if name == "issuedFilePDF.pdf" {
        if page == 1 {
            let block = ["1{", "2label:", "\"UserName\"", "3}"];
            let complete = lines
                .windows(block.len())
                .any(|window| window.iter().zip(block).all(|(line, expected)| line.split_whitespace().collect::<String>() == expected));
            return vec![("first-numbered-code-block", complete)];
        }
        let together = lines.iter().any(|line| line.split_whitespace().collect::<String>() == "1{");
        let separate = lines.iter().filter(|line| line.trim().parse::<u32>().is_ok()).count();
        return vec![("numbered-code-opening", together), ("code-line-numbers-attached", separate <= if page == 2 { 10 } else { 4 })];
    }
    if name.starts_with("PDFBOX-5047-") && page == 1 {
        let first = line_with(lines, "Abstract");
        let third = line_with(lines, "to prevent through traditional");
        let case = line_with(lines, "we present a case study developed");
        let next = line_with(lines, "Medical University of Vienna. The case study");
        return vec![
            ("abstract-lines-consecutive", first.zip(third).is_some_and(|(first, third)| third == first + 3)),
            ("case-study-lines-consecutive", case.zip(next).is_some_and(|(case, next)| next == case + 1)),
        ];
    }
    if name == "PDFBOX-5091-single_page.pdf" && page == 1 {
        let header = line_with(lines, "Landkreis");
        let first = line_with(lines, "1 Altlommatzsch 9 ja MEI");
        let rows: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|line| {
                let mut fields = line.split_whitespace();
                fields.next().is_some_and(|id| id.parse::<usize>().is_ok()) && (line.ends_with(" MEI") || line.ends_with(" SOE"))
            })
            .collect();
        return vec![
            ("table-header-before-body", header.zip(first).is_some_and(|(header, first)| header < first)),
            (
                "all-29-table-rows-complete",
                rows.len() == 29
                    && rows.first().is_some_and(|line| line.starts_with("1 "))
                    && rows.last().is_some_and(|line| line.starts_with("33 ")),
            ),
        ];
    }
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

fn real_samples(bench: &adapter::Selection<'_>, layer: &PageText) -> (Vec<Duration>, usize) {
    let mut samples = Vec::new();
    let mut invalid = 0;
    let mut seen = vec![0; layer.glyphs.len()];
    for start in [0, layer.glyphs.len() / 4, layer.glyphs.len() / 2] {
        let Some(glyph) = layer.glyphs.get(start) else { continue };
        let [x, y] = center(glyph.rect);
        let Some(anchor) = bench.anchor([x, y]) else { continue };
        for delta in 1..=64 {
            let p = black_box([x, y + delta as f32 * 2.0]);
            let t0 = Instant::now();
            let selected = black_box(bench.drag(anchor, p));
            samples.push(t0.elapsed());
            if let Some(selected) = selected {
                let step = samples.len();
                invalid += usize::from(!selected.validate(layer, &mut seen, step, anchor));
            }
        }
    }
    (samples, invalid)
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
    let (layer, graph) = open(file)?.selection_page(page.checked_sub(1).ok_or("pages start at 1")?, None)?;
    let bench = adapter::Selection::with_layout(&layer, SelectionLayout::from_graph(&layer, graph));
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
