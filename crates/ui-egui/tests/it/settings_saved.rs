//! A changed preference reaches `config.toml` without a clean quit: ending the app any time later keeps it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use craft::settings::{Location, OpenOptions};
use craft::theme::ModeChoice;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::settings::{PdfCraftSettings, Store, WindowFiles};
use pdfcraft_ui_egui::units::Unit;

type H = Harness<'static, PdfCraftApp>;

/// A window whose settings are in `dir`, as a launch opens it, once it has nothing left to do.
fn window(dir: &Path) -> H {
    let store = Store::open_with(OpenOptions::new(Location::Dir(dir.into())).files(Arc::new(WindowFiles::default()))).0;
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.apply_settings(store.get());
        app.attach_settings(store);
        app
    });
    h.run_steps(4);
    leave_alone(&mut h, dir);
    h
}

/// Leaves the window alone: runs only the passes the app itself asks for, at the time it asked, as the event loop
/// does, until it asks for none. Returns each text `config.toml` had after a pass.
fn leave_alone(h: &mut H, dir: &Path) -> Vec<String> {
    let mut texts = Vec::new();
    for _ in 0..600 {
        let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        if delay > Duration::from_secs(60) {
            return texts;
        }
        std::thread::sleep(delay);
        h.step();
        let text = std::fs::read_to_string(dir.join("config.toml")).unwrap_or_default();
        if texts.last() != Some(&text) {
            texts.push(text);
        }
    }
    panic!("a window left alone keeps asking for passes: {:?}", h.ctx.repaint_causes());
}

/// What the next launch would read.
fn saved(dir: &Path) -> PdfCraftSettings {
    Store::read(&OpenOptions::new(Location::Dir(dir.into()))).0
}

fn set(h: &mut H, key: &str, value: &str) {
    let ctx = h.ctx.clone();
    h.state_mut().set_option(&ctx, key, value).unwrap();
    h.step();
}

#[test]
fn changes_are_saved_together_while_the_window_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap_or_default();

    set(&mut h, "theme", "dark");
    h.state_mut().units = Unit::Millimetres;
    h.step();
    let texts = leave_alone(&mut h, dir.path());

    let now = saved(dir.path());
    assert_eq!((now.layout.theme, now.behavior.units), (Some(ModeChoice::Dark), Some(Unit::Millimetres)));
    let writes = texts.iter().filter(|text| **text != before).count();
    assert_eq!(writes, 1, "changes close together are one write");
    assert!(leave_alone(&mut h, dir.path()).len() <= 1, "nothing more is written");
}

#[test]
fn closing_preferences_saves_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    h.state_mut().open_preferences();
    h.run_steps(3);
    let row = "Invert middle-button drag";
    h.get_by_role_and_label(Role::CheckBox, row).scroll_to_me();
    h.run_steps(3);
    h.get_by_role_and_label(Role::CheckBox, row).click();
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::CheckBox, row).is_none(), "Escape closes the window");
    assert_eq!(saved(dir.path()).layout.invert_middle_drag, Some(true));
}

#[test]
fn a_window_keeps_what_another_window_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = window(dir.path());
    let mut second = window(dir.path());

    set(&mut second, "theme", "dark");
    leave_alone(&mut second, dir.path());
    // The first save merges the other window's theme in; the next must not take the theme this window still shows
    // for a change of its own.
    for units in [Unit::Millimetres, Unit::Centimetres] {
        first.state_mut().units = units;
        first.step();
        leave_alone(&mut first, dir.path());
        let now = saved(dir.path());
        assert_eq!((now.layout.theme, now.behavior.units), (Some(ModeChoice::Dark), Some(units)));
    }
}

#[test]
fn a_save_that_failed_is_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    // Nothing can be written over a folder, whoever runs the test.
    let file = dir.path().join("config.toml");
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir(&file).unwrap();

    set(&mut h, "theme", "dark");
    std::thread::sleep(Duration::from_millis(600));
    h.run_steps(2);
    std::thread::sleep(Duration::from_millis(600));
    h.run_steps(2);
    assert_eq!(h.state().settings_snapshot().layout.theme, Some(ModeChoice::Dark), "the change stays in the app");

    std::fs::remove_dir(&file).unwrap();
    leave_alone(&mut h, dir.path());
    assert_eq!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark));
}

/// Holds the lock a save takes, as another PdfCraft does while it saves.
fn hold_lock(dir: &Path) -> std::fs::File {
    let lock = std::fs::File::create(dir.join(".config.toml.lock")).unwrap();
    lock.lock().unwrap();
    lock
}

#[test]
fn a_window_does_not_wait_for_another_that_is_saving() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    let lock = hold_lock(dir.path());
    set(&mut h, "theme", "dark");
    h.state_mut().open_preferences();
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_ne!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark), "the save went ahead of the other window's");
    drop(lock);
    leave_alone(&mut h, dir.path());
    assert_eq!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark), "and is made up for");
}

#[test]
fn a_lock_that_is_never_let_go_does_not_stop_saves() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    let _lock = hold_lock(dir.path());
    set(&mut h, "theme", "dark");
    leave_alone(&mut h, dir.path());
    assert_eq!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark));
}

#[test]
fn quitting_while_another_window_saves_keeps_the_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    let lock = hold_lock(dir.path());
    set(&mut h, "theme", "dark");
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(lock);
    });
    let app = h.state_mut();
    eframe::App::save(app, &mut NoStorage);
    eframe::App::on_exit(app, None);
    holder.join().unwrap();
    assert_eq!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark));
}

/// The storage eframe hands to a save; the preferences do not go there.
struct NoStorage;

impl eframe::Storage for NoStorage {
    fn get_string(&self, _key: &str) -> Option<String> {
        None
    }
    fn set_string(&mut self, _key: &str, _value: String) {}
    fn remove_string(&mut self, _key: &str) {}
    fn flush(&mut self) {}
}

#[test]
fn turning_pages_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("form.pdf");
    std::fs::write(&pdf, include_bytes!("../data/form.pdf")).unwrap();
    let mut h = window(dir.path());
    h.state_mut().open_path(pdf.to_str().unwrap());
    h.run_steps(4);
    leave_alone(&mut h, dir.path());
    let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();

    set(&mut h, "zoom", "62.5%");
    assert!(h.state().settings_snapshot().layout.last_views.is_some_and(|views| views.contains("62.5%")));
    leave_alone(&mut h, dir.path());
    assert_eq!(std::fs::read_to_string(dir.path().join("config.toml")).unwrap(), before);
    // It goes along with the next change.
    set(&mut h, "theme", "dark");
    leave_alone(&mut h, dir.path());
    assert!(saved(dir.path()).layout.last_views.is_some_and(|views| views.contains("62.5%")));
}
