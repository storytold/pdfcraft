//! A page separation is let go of by the screens and tabs that show no page. The jobs are held, so the separation is
//! under way for exactly as long as the test says, whatever the machine's speed.

use crate::PdfCraftApp;
use craft::host::{AppInfo, Host, ManualJobs, Wake};
use egui_kittest::Harness;
use std::sync::Arc;

fn blank() -> Vec<u8> {
    let mut session = pdfcraft_engine::Session::new();
    let blank = session.create_blank(200.0, 300.0, 1).expect("a blank page");
    blank.as_ref().clone()
}

/// A window on one blank document, with the panel open and its page separation queued but not run.
fn separation_under_way() -> (Harness<'static, PdfCraftApp>, Arc<ManualJobs>) {
    let jobs = Arc::new(ManualJobs::new());
    let queue = jobs.clone();
    let bytes = blank();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(queue.clone()).build();
        let services = crate::AppServices::new(
            Wake::none(),
            craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::EventClipboard::new(|| 0, |_| Ok(0))),
            None,
            None,
            craft::platform::open::FileIntake::new(Wake::none()).0,
            craft::platform::watch::FileWatch::new(Wake::none()).inline(),
        );
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        app.set_option(&cc.egui_ctx, "language", "en").expect("a language");
        app.open_bytes(&egui::Context::default(), "one.pdf", None, bytes.clone()).expect("opens");
        app
    });
    let ctx = h.ctx.clone();
    assert!(h.state_mut().execute(&ctx, "prepress.output_preview"));
    for _ in 0..10 {
        h.run_steps(1);
        if h.state().views[0].session.output_preview.pending() {
            return (h, jobs);
        }
    }
    panic!("the page separation never started");
}

fn pending(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.state().views[0].session.output_preview.pending()
}

#[test]
fn organize_pages_lets_go_of_the_separation() {
    let (mut h, jobs) = separation_under_way();
    assert!(jobs.waiting() > 0, "the separation waits in the held jobs");
    h.state_mut().views[0].organize = true;
    h.run_steps(3);
    assert!(!pending(&h), "Organize pages shows no page: nothing waits on its separation");
}

#[test]
fn ocr_verify_lets_go_of_the_separation() {
    let (mut h, _jobs) = separation_under_way();
    h.state_mut().ocr_verify.open = true;
    h.run_steps(3);
    assert!(!pending(&h), "OCR Verify shows no page: nothing waits on its separation");
}

#[test]
fn a_background_tab_lets_go_of_the_separation() {
    let (mut h, _jobs) = separation_under_way();
    h.state_mut().open_bytes(&egui::Context::default(), "two.pdf", None, blank()).expect("opens");
    assert_eq!(h.state().active, Some(1), "the second document is in front");
    h.run_steps(4);
    assert_eq!(h.state().right(), Some(crate::RightPanel::OutputPreview), "the panel stays open, so the tab is let go as unseen");
    assert!(!pending(&h), "the tab in the background shows no page: nothing waits on its separation");
}
