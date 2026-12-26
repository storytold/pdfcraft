//! A changed preference reaches `config.toml` without a clean quit: ending the app any time later keeps it.

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use craft::settings::{DiskFiles, Location, OpenOptions, SettingsFiles};
use craft::theme::ModeChoice;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::settings::{PdfCraftSettings, Store, WindowFiles};
use pdfcraft_ui_egui::units::Unit;

type H = Harness<'static, PdfCraftApp>;

/// The window's own files, counting how often the settings are written.
#[derive(Default)]
struct Counted {
    files: WindowFiles,
    writes: AtomicUsize,
}

impl SettingsFiles for Counted {
    fn read_bytes(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        self.files.read_bytes(path)
    }
    fn write(&self, path: &Path, text: &str) -> io::Result<()> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.files.write(path, text)
    }
    fn move_aside(&self, path: &Path) -> io::Result<PathBuf> {
        self.files.move_aside(path)
    }
    fn write_backup(&self, path: &Path, text: &str) -> io::Result<()> {
        self.files.write_backup(path, text)
    }
    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        self.files.create_dir(dir)
    }
    fn check_writable(&self, dir: &Path) -> io::Result<()> {
        self.files.check_writable(dir)
    }
    fn lock(&self, path: &Path) -> Option<Box<dyn Any + Send>> {
        self.files.lock(path)
    }
}

/// A window whose settings are in `dir`, as a launch opens it, once it has nothing left to do.
fn window(dir: &Path) -> H {
    let mut h = just_opened(dir, Arc::default());
    h.run_steps(4);
    leave_alone(&mut h);
    h
}

/// A window whose settings are in `dir` and go through `files`, before it has looked at them once.
fn just_opened(dir: &Path, files: Arc<Counted>) -> H {
    let store = Store::open_with(OpenOptions::new(Location::Dir(dir.into())).files(files)).0;
    Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.apply_settings(store.get());
        app.attach_settings(store);
        app
    })
}

/// Leaves the window alone: runs only the passes the app itself asks for, at the time it asked, as the event loop
/// does, until it asks for none.
fn leave_alone(h: &mut H) {
    for _ in 0..600 {
        let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        if delay > Duration::from_secs(60) {
            return;
        }
        std::thread::sleep(delay);
        h.step();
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
    let files = Arc::new(Counted::default());
    let mut h = just_opened(dir.path(), files.clone());
    leave_alone(&mut h);
    let before = files.writes.load(Ordering::Relaxed);

    set(&mut h, "theme", "dark");
    h.state_mut().units = Unit::Millimetres;
    h.step();
    leave_alone(&mut h);

    let now = saved(dir.path());
    assert_eq!((now.layout.theme, now.behavior.units), (Some(ModeChoice::Dark), Some(Unit::Millimetres)));
    assert_eq!(files.writes.load(Ordering::Relaxed), before + 1, "changes close together are one write");
    h.run_steps(3);
    leave_alone(&mut h);
    assert_eq!(files.writes.load(Ordering::Relaxed), before + 1, "nothing more is written");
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
    leave_alone(&mut second);
    // The first save merges the other window's theme in; the next must not take the theme this window still shows
    // for a change of its own.
    for units in [Unit::Millimetres, Unit::Centimetres] {
        first.state_mut().units = units;
        first.step();
        leave_alone(&mut first);
        let now = saved(dir.path());
        assert_eq!((now.layout.theme, now.behavior.units), (Some(ModeChoice::Dark), Some(units)));
    }
}

#[test]
fn a_window_that_has_not_saved_yet_keeps_what_another_window_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = just_opened(dir.path(), Arc::default());
    let mut second = window(dir.path());
    set(&mut second, "theme", "dark");
    leave_alone(&mut second);

    // The file had no theme when the first window read it, so it shows its default, which is not a change.
    first.state_mut().units = Unit::Millimetres;
    first.step();
    leave_alone(&mut first);
    let now = saved(dir.path());
    assert_eq!((now.layout.theme, now.behavior.units), (Some(ModeChoice::Dark), Some(Unit::Millimetres)));
}

/// `form.pdf` in `dir`.
fn pdf(dir: &Path) -> String {
    let path = dir.join("form.pdf");
    std::fs::write(&path, include_bytes!("../data/form.pdf")).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn files_one_window_stops_keeping_do_not_come_back_from_another() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = pdf(dir.path());
    let mut other = window(dir.path());
    let mut h = window(dir.path());
    for h in [&mut other, &mut h] {
        h.state_mut().reopen_last_session = true;
        h.step();
        leave_alone(h);
    }
    h.state_mut().reopen_last_session = false;
    h.state_mut().recent_limit = 0;
    h.step();
    leave_alone(&mut h);

    // The other window still reopens files and keeps recent ones, and has a new one of each.
    other.state_mut().open_path(&pdf);
    other.run_steps(4);
    leave_alone(&mut other);
    set(&mut other, "theme", "dark");
    leave_alone(&mut other);
    assert!(other.state().settings_snapshot().session.last_session.is_some_and(|s| s.contains("form.pdf")));
    let now = saved(dir.path());
    assert_eq!((now.layout.reopen_last_session, now.recent.recent_limit), (Some(false), Some(0)));
    assert_eq!(now.layout.theme, Some(ModeChoice::Dark), "the other window did save");
    assert_eq!(now.session.last_session, None);
    assert_eq!(now.recent.recent.as_deref(), Some("[]"));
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
    leave_alone(&mut h);
    assert_eq!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark));
}

/// Holds the lock of a save through craft-libs' own files, as another PdfCraft does while it saves.
fn hold_lock(dir: &Path) -> Box<dyn Any + Send> {
    DiskFiles.lock(&dir.join("config.toml")).unwrap()
}

#[test]
fn another_program_waits_for_a_save_of_this_window() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let save = WindowFiles::default().lock(&file).unwrap();
    assert!(DiskFiles.lock(&file).is_none(), "craft-libs' own files take the lock during a save");
    drop(save);
    assert!(DiskFiles.lock(&file).is_some());
}

/// Counts the warnings that a write of the preferences failed.
struct Warnings(AtomicUsize);

impl log::Log for Warnings {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        // Only this test holds a lock through a save and then breaks the file, on its own thread.
        if std::thread::current().name().is_some_and(|name| name.ends_with("a_save_that_fails_at_exit_is_reported"))
            && record.level() == log::Level::Warn
        {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
}

#[test]
fn a_save_that_fails_at_exit_is_reported() {
    static WARNINGS: Warnings = Warnings(AtomicUsize::new(0));
    log::set_logger(&WARNINGS).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    let lock = hold_lock(dir.path());
    set(&mut h, "theme", "dark");
    let app = h.state_mut();
    eframe::App::save(app, &mut NoStorage);
    let before = WARNINGS.0.load(Ordering::Relaxed);
    let file = dir.path().join("config.toml");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    drop(lock);
    eframe::App::on_exit(app, None);
    assert!(WARNINGS.0.load(Ordering::Relaxed) > before);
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
    leave_alone(&mut h);
    assert_eq!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark), "and is made up for");
}

#[test]
fn a_window_in_use_never_saves_past_a_lock_but_its_exit_does() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = window(dir.path());
    let _lock = hold_lock(dir.path());
    set(&mut h, "theme", "dark");
    // Longer than craft-libs' own files wait before they save without the lock.
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
        h.step();
    }
    assert_ne!(saved(dir.path()).layout.theme, Some(ModeChoice::Dark));

    let app = h.state_mut();
    eframe::App::save(app, &mut NoStorage);
    eframe::App::on_exit(app, None);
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
    let pdf = pdf(dir.path());
    let mut h = window(dir.path());
    h.state_mut().open_path(&pdf);
    h.run_steps(4);
    leave_alone(&mut h);
    let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();

    set(&mut h, "zoom", "62.5%");
    assert!(h.state().settings_snapshot().layout.last_views.is_some_and(|views| views.contains("62.5%")));
    leave_alone(&mut h);
    assert_eq!(std::fs::read_to_string(dir.path().join("config.toml")).unwrap(), before);
    // It goes along with the next change.
    set(&mut h, "theme", "dark");
    leave_alone(&mut h);
    assert!(saved(dir.path()).layout.last_views.is_some_and(|views| views.contains("62.5%")));
}
