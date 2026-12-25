//! Print production ▸ Output preview: the command opens the panel on the page (leaving Organize pages), the panel
//! lists the page's inks and reads their coverage under the pointer, with and without overprint simulation, and names
//! what the process plates simulate.

use crate::support::{self, AppHarness as _};
use egui::Pos2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{PdfCraftApp, RightPanel};

#[path = "../../../render/tests/support/synthetic_icc.rs"]
mod synthetic_icc;

/// One 300 x 400 pt page: solid black, and a spot colour ("Gold" at 50%) overprinting it in a 100 x 100 pt square in the
/// middle.
fn fixture() -> Vec<u8> {
    pdf("", &[])
}

/// The fixture's page with more catalog entries in `catalog` and `extra` objects from 5.
fn pdf(catalog: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let content = "0 0 0 1 k 0 0 300 400 re f /GS1 gs /CS0 cs 0.5 scn 100 150 100 100 re f";
    let mut objs: Vec<Vec<u8>> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Resources << /ColorSpace << /CS0 [/Separation /Gold /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.3 1 0] /N 1 >>] >> /ExtGState << /GS1 << /op true >> >> >> >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
    ];
    objs.extend_from_slice(extra);
    write_pdf(&objs)
}

/// A file of `objs`, numbered from 1, the first its catalog.
fn write_pdf(objs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// The fixture printing on the synthetic press, its catalog's output intent.
fn pressed() -> Vec<u8> {
    let profile = synthetic_icc::cmyk_profile("PdfCraft synthetic press", true);
    let mut stream = format!("<< /N 4 /Length {} >>\nstream\n", profile.len()).into_bytes();
    stream.extend_from_slice(&profile);
    stream.extend_from_slice(b"\nendstream");
    pdf("/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /DestOutputProfile 5 0 R >>]", &[stream])
}

fn harness_with(document: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "inks.pdf", None, document.clone()).unwrap();
        app.set_option(&ctx, "zoom", "125").unwrap();
        app
    });
    h.run_steps(6);
    h
}

/// How many elements are labelled `label`.
fn count(h: &Harness<'static, PdfCraftApp>, label: &str) -> usize {
    h.query_all_by_label(label).count()
}

/// Step frames, pointing at `at`, until `ready` (the page separates on a worker).
fn wait(h: &mut Harness<'static, PdfCraftApp>, at: Option<Pos2>, what: &str, ready: impl Fn(&Harness<'static, PdfCraftApp>) -> bool) {
    let ok = support::step_until(h, |h| {
        if let Some(p) = at {
            h.hover_at(p);
        }
        ready(h)
    });
    assert!(ok, "timed out waiting for {what}");
}

/// The middle of the page, inside the spot colour square.
fn middle(h: &Harness<'static, PdfCraftApp>) -> Pos2 {
    h.state().views[0].page_screen_rect(0).unwrap().center()
}

#[test]
fn the_command_opens_the_panel_on_the_page_and_leaves_organize_pages() {
    let mut h = harness_with(fixture());
    assert!(h.execute("page.organize"));
    h.run_steps(4);
    assert!(h.state().views[0].organize, "Organize pages is open");
    assert!(h.execute("prepress.output_preview"));
    h.run_steps(3);
    assert_eq!(support::right(h.state()), Some(RightPanel::OutputPreview));
    assert!(!h.state().views[0].organize, "the panel reads the page, not the Organize pages grid");
}

#[test]
fn opening_the_panel_from_the_menu_or_control_leaves_organize_pages_too() {
    let mut h = harness_with(fixture());
    assert!(h.execute("page.organize"));
    h.run_steps(4);
    assert!(h.state().views[0].organize);
    h.state_mut().set_option(&egui::Context::default(), "panel", "output-preview").unwrap();
    h.run_steps(3);
    assert!(!h.state().views[0].organize, "the panel reads the page, whichever way it opens");
}

#[test]
fn a_separation_does_not_keep_the_view_busy_behind_organize_pages() {
    let mut h = harness_with(fixture());
    assert!(h.execute("prepress.output_preview"));
    // One frame: the page separation starts on a worker; the grid then replaces the page before it is taken.
    h.run_steps(1);
    h.state_mut().views[0].organize = true;
    let idle = support::step_until(&mut h, |h| !h.state().render_pending());
    assert!(idle, "Organize pages shows no page: nothing waits on its separation");
}

/// Switches the open document's screen to one that runs no canvas, with a separation under way.
fn separation_then_screen_without_a_canvas(switch: impl FnOnce(&mut Harness<'static, PdfCraftApp>)) -> bool {
    let mut h = harness_with(fixture());
    assert!(h.execute("prepress.output_preview"));
    h.run_steps(1);
    assert!(h.state().render_pending(), "the page separation is under way");
    switch(&mut h);
    support::step_until(&mut h, |h| !h.state().render_pending())
}

#[test]
fn a_separation_does_not_keep_the_view_busy_behind_ocr_verify() {
    assert!(
        separation_then_screen_without_a_canvas(|h| h.state_mut().ocr_verify.open = true),
        "no page is shown, so nothing waits on the separation"
    );
}

#[test]
fn a_separation_does_not_keep_a_background_tab_busy() {
    let mut h = harness_with(fixture());
    assert!(h.execute("prepress.output_preview"));
    // One frame: the first tab's page separation starts on a worker; another tab then comes to the front.
    h.run_steps(1);
    h.state_mut().open_bytes(&egui::Context::default(), "second.pdf", None, fixture()).unwrap();
    assert_eq!(h.state().active, Some(1), "the second document is in front");
    let idle = support::step_until(&mut h, |h| !h.state().render_pending());
    assert!(idle, "the tab in the background shows no page: nothing waits on its separation");
}

#[test]
fn output_preview_lists_inks_and_reads_coverage_under_the_pointer() {
    let mut h = harness_with(fixture());
    assert!(h.execute("prepress.output_preview"));
    h.run_steps(2);
    assert_eq!(support::right(h.state()), Some(RightPanel::OutputPreview));
    wait(&mut h, None, "the inks", |h| count(h, "Gold") == 1);
    for ink in ["Cyan", "Magenta", "Yellow", "Black"] {
        assert_eq!(count(&h, ink), 1, "{ink}");
    }
    assert_eq!(count(&h, "Simulation: device formulas"), 1, "the document has no output intent");
    // The spot colour overprints the black: both print under the pointer (Black 100%, Gold 50%, 150% in total).
    let p = middle(&h);
    wait(&mut h, Some(p), "the coverage under the pointer", |h| count(h, "Total under the pointer: 150%") == 1);
    assert_eq!(count(&h, "Page maximum: 150%"), 1);
    assert_eq!(count(&h, "Black: 100%"), 1);
    assert_eq!(count(&h, "Gold: 50%"), 1);

    // Without overprint simulation the spot colour knocks the black out: Gold 50% is the total.
    h.get_by_label("Simulate overprinting").click();
    wait(&mut h, Some(p), "the knocked-out square", |h| count(h, "Page maximum: 100%") == 1 && count(h, "Total under the pointer: 50%") == 1);
    assert_eq!(count(&h, "Total under the pointer: 150%"), 0);

    // Switching an ink off leaves it out of the total.
    h.get_by_label("Gold").click();
    wait(&mut h, Some(p), "Gold left out", |h| count(h, "Page maximum: 100%") == 1 && count(h, "Total under the pointer: 0%") == 1);
}

#[test]
fn output_preview_names_the_output_intent_it_simulates() {
    let mut h = harness_with(pressed());
    assert!(h.execute("prepress.output_preview"));
    h.run_steps(2);
    wait(&mut h, None, "the separation", |h| count(h, "Gold") == 1);
    assert_eq!(count(&h, "Simulation: PdfCraft synthetic press"), 1);
    assert_eq!(count(&h, "Simulation: device formulas"), 0);
}

/// A document of `n` identical pages (300 x 400 pt, solid black), each with its own content stream.
fn pages_pdf(n: usize) -> Vec<u8> {
    let content = "0 0 0 1 k 0 0 300 400 re f";
    let kids: String = (0..n).map(|i| format!("{} 0 R ", 3 + 2 * i)).collect();
    let mut objs: Vec<Vec<u8>> =
        vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), format!("<< /Type /Pages /Kids [{kids}] /Count {n} >>").into_bytes()];
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents {} 0 R >>", 4 + 2 * i).into_bytes());
        objs.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes());
    }
    write_pdf(&objs)
}

/// The pages whose separated composite is held as a texture.
fn textured(h: &Harness<'static, PdfCraftApp>) -> Vec<usize> {
    let mut pages: Vec<usize> =
        h.ctx.tex_manager().read().allocated().filter_map(|(_, meta)| meta.name.strip_prefix("output-preview-")?.parse().ok()).collect();
    pages.sort_unstable();
    pages
}

/// Two pages show at once (continuous scroll): the pointer over one keeps both separated, and moving it between
/// them does not drop either.
#[test]
fn the_pointer_over_one_page_keeps_every_visible_page_separated() {
    let mut h = harness_with(pages_pdf(3));
    h.state_mut().set_option(&egui::Context::default(), "zoom", "60").unwrap();
    assert!(h.execute("prepress.output_preview"));
    h.run_steps(3);
    let shown: Vec<usize> = h.state().views[0].visible_page_rects().iter().map(|(p, _)| *p).collect();
    assert!(shown.len() >= 2, "two pages show: {shown:?}");
    let both = [shown[0], shown[1]];
    wait(&mut h, None, "both pages separated", |h| both.iter().all(|p| textured(h).contains(p)));
    for page in [both[0], both[1], both[0]] {
        let p = h.state().views[0].page_screen_rect(page).unwrap().center();
        for _ in 0..15 {
            h.hover_at(p);
            h.step();
            for want in both {
                assert!(textured(&h).contains(&want), "page {want} lost its separation with the pointer on page {page}: {:?}", textured(&h));
            }
        }
    }
}
