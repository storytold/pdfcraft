//! The PDF Optimizer's Clean Up switch that unembeds substitutable fonts.

use std::path::PathBuf;
use std::sync::Arc;

use craft::host::{ManualJobs, Picked, ScriptedFiles};
use egui::accesskit::Toggled;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_cos::{Document, ObjRef};
use pdfcraft_testkit::Pdf;
use pdfcraft_ui_egui::PdfCraftApp;

use crate::support::AppHarness as _;

const SWITCH: &str = "Unembed fonts a reader can substitute";

/// One page drawing a WinAnsi TrueType font with an embedded stand-in program.
fn fixture() -> Vec<u8> {
    let widths = format!("[{}]", vec!["500"; 95].join(" "));
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>")
        .stream("", "BT /F1 24 Tf 72 700 Td (Searchable words) Tj ET")
        .obj(format!("<< /Type /Font /Subtype /TrueType /BaseFont /KLMNOP+Bookish /FirstChar 32 /LastChar 126 /Widths {widths} /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>"))
        .obj("<< /Type /FontDescriptor /FontName /KLMNOP+Bookish /Flags 32 /FontBBox [0 -200 1000 900] /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 7 0 R >>")
        .stream("", "stand-in font program, never parsed")
        .build()
}

fn programs(bytes: &[u8]) -> usize {
    let doc = Document::open(Arc::new(bytes.to_vec())).expect("the copy opens");
    doc.object_numbers()
        .into_iter()
        .filter_map(|n| doc.get(ObjRef::new(n, doc.generation(n))).as_dict().cloned())
        .filter(|d| d.contains(b"FontFile2"))
        .count()
}

fn harness(files: Arc<ScriptedFiles>, jobs: Arc<ManualJobs>, size: egui::Vec2) -> Harness<'static, PdfCraftApp> {
    let host = crate::support::host_with(jobs, files);
    Harness::builder().with_size(size).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(host);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "fonts.pdf", None, fixture()).unwrap();
            app
        }
    })
}

/// Optimize the open document from the dialog, with the Clean Up switch on or off; the saved copy's bytes.
fn optimized(unembed: bool, shot: Option<&str>) -> Vec<u8> {
    let out = PathBuf::from("/optimized/fonts.pdf");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out.clone()])]));
    let jobs = Arc::new(ManualJobs::new());
    let size = if shot.is_some() { egui::vec2(1920.0, 1080.0) } else { egui::vec2(1200.0, 800.0) };
    let _gpu = shot.map(|_| crate::gpu());
    let mut h = harness(files.clone(), jobs.clone(), size);
    h.run_steps(4);
    assert!(h.execute("optimize.advanced"));
    h.run_steps(2);
    h.get_by_label("Clean Up").click();
    h.run_steps(2);
    assert_eq!(h.get_by_label(SWITCH).accesskit_node().toggled(), Some(Toggled::False), "off until chosen");
    if unembed {
        h.get_by_label(SWITCH).click();
        h.run_steps(2);
        assert_eq!(h.get_by_label(SWITCH).accesskit_node().toggled(), Some(Toggled::True));
    }
    if let (Some(path), Ok(dir)) = (shot, std::env::var("PDFCRAFT_SHOTS")) {
        h.render().unwrap().save(std::path::Path::new(&dir).join(path)).unwrap();
    }
    h.get_by_label("OK").click();
    h.run_steps(3);
    jobs.run_all();
    h.run_steps(4);
    files.file(&out).expect("the copy is saved")
}

#[test]
fn the_clean_up_switch_decides_whether_fonts_are_unembedded() {
    // With PDFCRAFT_SHOTS set, the Clean Up tab is also written out at 1920x1080, switch off and on.
    let shots = std::env::var_os("PDFCRAFT_SHOTS").is_some();
    let kept = optimized(false, shots.then_some("clean-up-off.png"));
    let lean = optimized(true, shots.then_some("clean-up-on.png"));
    assert!(programs(&kept) > 0, "the fixture embeds a program that plain optimizing keeps");
    assert!(programs(&lean) < programs(&kept), "{} !< {}", programs(&lean), programs(&kept));
}
