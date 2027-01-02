//! Edit ▸ Add snapshot hotkey: the dialog that records a chord, what it refuses, and the file it keeps.

use std::path::{Path, PathBuf};

use crate::control::new_app;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use pdfcraft_ui_egui::hotkey::Hotkeys;
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

const PDF: &[u8] = include_bytes!("../data/form.pdf");
const ALT_CMD: Modifiers = Modifiers { alt: true, ..Modifiers::COMMAND };

fn temp_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("pdfcraft-hotkey-it-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// The app with a document open and its hotkeys kept in `dir`.
fn app_in(dir: &Path) -> Harness<'static, PdfCraftApp> {
    let dir = dir.to_path_buf();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, PDF.to_vec()).unwrap();
        app.hotkeys = Hotkeys::load(dir);
        app
    });
    h.run_steps(3);
    crate::support::settle(&mut h);
    h
}

fn recording_in(dir: &Path) -> Harness<'static, PdfCraftApp> {
    let mut h = app_in(dir);
    open(&mut h);
    h
}

fn open(h: &mut Harness<'static, PdfCraftApp>) {
    craft::ui::runtime::commands::fire(&h.ctx, "edit.snapshot_hotkey", craft::ui::runtime::commands::FireSource::Menu);
    h.run_steps(4);
}

fn press(h: &mut Harness<'static, PdfCraftApp>, mods: Modifiers, key: Key) {
    h.key_press_modifiers(mods, key);
    h.run_steps(4);
}

fn shows(h: &Harness<'static, PdfCraftApp>, text: &str) -> bool {
    h.query_all_by_label(text).next().is_some()
}

fn saved(dir: &Path) -> bool {
    dir.join("hotkeys.json").exists()
}

#[test]
fn a_recorded_hotkey_takes_a_snapshot_at_once_and_after_a_restart() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    assert!(shows(&h, "Press the keys you want"));
    press(&mut h, ALT_CMD, Key::S);
    assert!(shows(&h, "Hotkey set"));
    assert!(h.state().quick_tool != QuickTool::Snapshot, "recording a chord doesn't run it");
    press(&mut h, Modifiers::NONE, Key::Escape);
    press(&mut h, ALT_CMD, Key::S);
    assert!(h.state().quick_tool == QuickTool::Snapshot);

    let mut h = app_in(&dir);
    press(&mut h, ALT_CMD, Key::S);
    assert!(h.state().quick_tool == QuickTool::Snapshot);
}

#[test]
fn a_taken_key_is_refused_by_name_and_does_not_run() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    let zoom = h.state().views[0].view.zoom;
    press(&mut h, Modifiers::COMMAND, Key::Num3);
    assert!(shows(&h, "Used by Fit visible"));
    assert_eq!(h.state().views[0].view.zoom, zoom);
    press(&mut h, Modifiers::COMMAND, Key::O);
    assert!(h.query_all_by_role(Role::Label).any(|n| n.value().is_some_and(|v| v.starts_with("Used by Open"))) || shows(&h, "Used by Open…"));
    assert!(!saved(&dir));
}

#[test]
fn the_next_chord_replaces_a_refused_one() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    press(&mut h, Modifiers::COMMAND, Key::Num3);
    press(&mut h, ALT_CMD, Key::S);
    assert!(shows(&h, "Hotkey set"));
    assert!(saved(&dir));
}

#[test]
fn removing_the_hotkey_frees_the_key() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    press(&mut h, ALT_CMD, Key::S);
    h.get_by_role_and_label(Role::Button, "Remove").click();
    h.run_steps(4);
    press(&mut h, Modifiers::NONE, Key::Escape);
    press(&mut h, ALT_CMD, Key::S);
    assert!(h.state().quick_tool != QuickTool::Snapshot);
    assert_eq!(Hotkeys::load(dir).snapshot(), None);
}

#[test]
fn esc_closes_without_recording() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_role(Role::Dialog).is_none());
    assert!(!saved(&dir));
    // The keys are the app's again.
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(3);
    assert!(h.query_by_role(Role::Dialog).is_none());
}

#[test]
fn a_plain_letter_is_refused_and_discard_starts_over() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    press(&mut h, Modifiers::SHIFT, Key::S);
    let refused = if h.ctx.os() == egui::os::OperatingSystem::Mac { "Add ⌘, ⌃ or ⌥" } else { "Add Ctrl or Alt" };
    assert!(shows(&h, refused));
    // Tab reaches the buttons while keys are being recorded.
    press(&mut h, Modifiers::NONE, Key::Tab);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(shows(&h, "Press the keys you want"));
    assert!(!saved(&dir));
    press(&mut h, ALT_CMD, Key::S);
    assert!(shows(&h, "Hotkey set"), "it listens again after Discard");
}

#[test]
fn a_hotkey_that_cannot_be_saved_says_so_and_keeps_the_old_one() {
    let dir = temp_dir();
    let mut h = recording_in(&dir);
    press(&mut h, ALT_CMD, Key::S);
    let old = h.state().hotkeys.snapshot();
    // A folder where the file should be: nothing can be renamed over it.
    std::fs::remove_file(dir.join("hotkeys.json")).unwrap();
    std::fs::create_dir_all(dir.join("hotkeys.json/in-the-way")).unwrap();
    h.get_by_role_and_label(Role::Button, "Record again").click();
    h.run_steps(4);
    press(&mut h, ALT_CMD, Key::Y);
    assert!(shows(&h, "Couldn't save the hotkey"));
    assert_eq!(h.state().hotkeys.snapshot(), old);
}

#[test]
fn a_broken_hotkeys_file_means_no_hotkey() {
    let dir = temp_dir();
    std::fs::write(dir.join("hotkeys.json"), b"{ not json").unwrap();
    assert_eq!(Hotkeys::load(dir.clone()).snapshot(), None);
    std::fs::write(dir.join("hotkeys.json"), br#"{"edit.snapshot": "Cmd+NoSuchKey"}"#).unwrap();
    assert_eq!(Hotkeys::load(dir).snapshot(), None);
}
