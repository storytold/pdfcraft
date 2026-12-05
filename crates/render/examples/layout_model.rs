//! Standalone smoke test for the native page-to-model bridge.

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, fs, path::PathBuf, sync::Arc, time::Instant};

    use pdfcraft_render::{
        PageRenderer, RenderConfig, RenderRequest, RequestKind,
        vision::{LayoutProvider, PpDocLayoutV4},
    };

    const USAGE: &str = "layout_model <inference.onnx> <document.pdf|--synthetic> [zero-based page] [runs]";
    let mut args = env::args_os().skip(1);
    let model_path = PathBuf::from(args.next().ok_or(USAGE)?);
    let pdf_path = PathBuf::from(args.next().ok_or(USAGE)?);
    let page = args.next().map(|arg| arg.to_string_lossy().parse::<usize>()).transpose()?.unwrap_or(0);
    let runs = args.next().map(|arg| arg.to_string_lossy().parse::<usize>()).transpose()?.unwrap_or(1);
    if args.next().is_some() || !(1..=100).contains(&runs) {
        return Err(USAGE.into());
    }
    let start = Instant::now();
    let detector = PpDocLayoutV4::load(&model_path)?;
    println!("revision {} model_load_ms {}", detector.revision(), start.elapsed().as_millis());
    let pdf = if pdf_path.as_os_str() == "--synthetic" { synthetic() } else { fs::read(pdf_path)? };
    let mut renderer = PageRenderer::new(Arc::new(pdf), RenderConfig::default());
    for run in 0..runs {
        let start = Instant::now();
        let regions = renderer.detect_layout(page, &detector)?;
        println!("run {} render_and_detect_ms {} regions {}", run + 1, start.elapsed().as_millis(), regions.len());
        if run == 0 {
            for region in &regions {
                println!("{:?} {:.3} {:?}", region.class, region.confidence, region.quad);
            }
            let native = renderer.render(RenderRequest { page, kind: RequestKind::Text, ..RenderRequest::default() });
            let text = native.text.ok_or_else(|| native.error.unwrap_or_else(|| "could not extract native glyphs".to_owned()))?;
            let fallback = text.layout_graph();
            let fused = text.layout_graph_with_vision(&regions);
            // The two graphs need not have the same regions in the same order: compare the kind each gives a native
            // line, found by the line's first glyph.
            let kind = |graph: &pdfcraft_render::PageLayout, glyph: usize| {
                graph.row_of(glyph).and_then(|row| graph.lines().get(row)).and_then(|line| graph.regions().get(line.region)).map(|region| region.kind)
            };
            let labels_changed = fallback.lines().iter().filter(|line| kind(&fallback, line.glyphs.start) != kind(&fused, line.glyphs.start)).count();
            let order_changed = (0..text.glyphs.len()).filter(|&glyph| fallback.successor(glyph) != fused.successor(glyph)).count();
            println!(
                "fallback_regions {} fused_regions {} line_labels_changed {} glyph_successors_changed {}",
                fallback.regions().len(),
                fused.regions().len(),
                labels_changed,
                order_changed,
            );
        }
    }
    Ok(())
}

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
fn synthetic() -> Vec<u8> {
    use std::fmt::Write as _;

    let mut contents = String::from("BT /F1 28 Tf 64 935 Td (Document layout evidence) Tj ET\n");
    for (x, line) in [(60, "Left column contains an example."), (350, "The right side carries more text.")] {
        for row in 0..20 {
            let _ = writeln!(contents, "BT /F1 14 Tf {x} {} Td ({line}) Tj ET", 870 - row * 24);
        }
    }
    pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 700 1000] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>")
        .stream("", contents)
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .build()
}

#[cfg(not(all(feature = "layout-model", not(target_arch = "wasm32"))))]
fn main() {
    eprintln!("This example requires a native build with the layout-model feature.");
    std::process::exit(2);
}
