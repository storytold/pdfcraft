//! The Windows borderless-window guard follows the title-bar choice at runtime (#9619): it is
//! dormant while the system frame is chosen and runs when the app's own bar is the frame, in both
//! directions. The guard itself is installed by the desktop app; these tests stand in for it with a
//! counter so they can check when the app asks it to run.

#![cfg(target_os = "windows")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use craft::window::policy::TitleBarPref;
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;

fn harness(initial: TitleBarPref, borderless: Arc<AtomicBool>, calls: Arc<AtomicUsize>) -> Harness<'static, PdfCraftApp> {
    Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::inline_app();
        app.title_bar_choice = initial;
        app.borderless_frame = Some(borderless);
        app.window_frame = Some(Box::new(move || {
            calls.fetch_add(1, Ordering::Relaxed);
        }));
        app
    })
}

#[test]
fn switching_to_the_app_title_bar_starts_the_borderless_guard() {
    let borderless = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut h = harness(TitleBarPref::System, borderless.clone(), calls.clone());

    h.step();
    h.step();
    let before = calls.load(Ordering::Relaxed);
    h.step();
    assert_eq!(calls.load(Ordering::Relaxed), before, "the guard stays off with the system title bar");

    h.state_mut().title_bar_choice = TitleBarPref::Integrated;
    h.step();
    h.step();
    assert!(borderless.load(Ordering::Relaxed), "the app's own bar turns the guard on");
    let after = calls.load(Ordering::Relaxed);
    h.step();
    assert!(calls.load(Ordering::Relaxed) > after, "the guard runs once the app's own bar is chosen");
}

#[test]
fn switching_to_the_system_title_bar_stops_the_borderless_guard() {
    let borderless = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut h = harness(TitleBarPref::Integrated, borderless.clone(), calls.clone());

    h.step();
    h.step();
    let before = calls.load(Ordering::Relaxed);
    h.step();
    assert!(calls.load(Ordering::Relaxed) > before, "the guard runs with the app's own title bar");

    h.state_mut().title_bar_choice = TitleBarPref::System;
    h.step();
    h.step();
    assert!(!borderless.load(Ordering::Relaxed), "the OS title bar turns the guard off");
    let after = calls.load(Ordering::Relaxed);
    h.step();
    assert_eq!(calls.load(Ordering::Relaxed), after, "the guard stays off so the system caption is kept");
}
