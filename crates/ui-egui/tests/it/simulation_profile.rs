//! View ▸ Simulation profile: the menu's commands set the active document's simulation profile,
//! from its output intent or a picked ICC file.

use std::fmt::Write as _;
use std::sync::Arc;

use craft::host::{AppInfo, Host, ManualJobs, Picked, ScriptedFiles, Wake};
use craft::platform::clipboard::{Clipboard, EventClipboard};
use craft::platform::open::FileIntake;
use craft::platform::watch::FileWatch;
use craft::ui::runtime::env::WindowKey;
use craft::ui::runtime::toast;
use craft_cms::Builtin;
use egui_kittest::Harness;
use pdfcraft_ui_egui::{AppServices, PdfCraftApp};

use crate::support;
use crate::support::AppHarness as _;

/// A one-page document whose output intent is a grey profile.
fn fixture() -> Vec<u8> {
    let mut hex = String::new();
    for byte in Builtin::SGray.profile().to_bytes().iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    format!(
        "%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R/OutputIntents[<</Type/OutputIntent/S/GTS_PDFX/DestOutputProfile 4 0 R>>]>>endobj\n\
         2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 200 300]>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R>>endobj\n\
         4 0 obj<</N 1/Filter/ASCIIHexDecode/Length {}>>stream\n{hex}>\nendstream endobj\ntrailer<</Root 1 0 R>>\n%%EOF",
        hex.len() + 1
    )
    .into_bytes()
}

#[test]
fn the_menu_commands_set_and_clear_the_documents_simulation_profile() {
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let host = Arc::new(Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).files(files.clone()).build());
    let (intake, _sender) = FileIntake::new(Wake::none());
    let services = AppServices::new(
        Wake::none(),
        Clipboard::new(EventClipboard::new(|| 0, |_| Ok(0))),
        None,
        None,
        intake,
        FileWatch::new(Wake::none()).inline(),
    );
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::with_host(host, services);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "a.pdf", None, fixture()).unwrap();
        jobs.run_all();
        app
    });
    h.run_steps(2);
    let id = h.state().views[0].id;
    let current = |h: &Harness<'_, PdfCraftApp>| h.state().session.simulation_profile(id).map(|p| p.is_output_intent());

    assert_eq!(current(&h), None, "off to begin with");
    assert!(h.execute("view.simulation.output_intent"));
    assert_eq!(current(&h), Some(true));
    h.run_steps(2);
    let notice =
        toast::cards(&h.ctx, &WindowKey::main()).last().map(|card| card.toast.title.as_ref().unwrap_or(&card.toast.message).as_str().to_owned());
    assert!(notice.as_deref().is_some_and(|n| n.contains("(approximate)")), "{notice:?}");
    assert!(h.execute("view.simulation.none"));
    assert_eq!(current(&h), None);

    let dir = std::env::temp_dir().join(format!("pdfcraft-simulation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("press.icc");
    std::fs::write(&good, Builtin::CoatedCmyk.profile().to_bytes().as_slice()).unwrap();
    let bad = dir.join("broken.icc");
    std::fs::write(&bad, b"not a profile").unwrap();

    for (file, expected) in [(&bad, None), (&good, Some(false))] {
        assert!(h.execute("view.simulation.file"));
        h.run_steps(2);
        assert!(files.answer(Picked::Paths(vec![file.clone()])).is_some(), "the profile picker was open");
        h.run_steps(2);
        assert_eq!(current(&h), expected, "{}", file.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
