//! Preferences ▸ Appearance ▸ Interface font: the fonts PiDF ships, then the fonts installed on
//! this device, from font folders built here out of the fonts the repository owns (Inter,
//! JetBrains Mono, Dancing Script in `assets/fonts/`; no font file is added). Inter and JetBrains
//! Mono are shipped faces too, so the device section offers Dancing Script alone.

use std::path::{Path, PathBuf};

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pidf_ui_egui::PiDFApp;
use pidf_ui_egui::theme::UiFont;

/// A font folder for one test, removed when it ends.
struct Fonts(PathBuf);

impl Fonts {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("pidf-installed-fonts-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        for name in ["Inter-Regular.ttf", "JetBrainsMono-Regular.ttf", "DancingScript.ttf"] {
            std::fs::copy(assets.join(name), dir.join(name)).unwrap();
        }
        Self(dir)
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn harness(dirs: Vec<PathBuf>, setup: impl FnOnce(&mut PiDFApp) + 'static) -> Harness<'static, PiDFApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.font_dirs = Some(dirs);
        app.run_inline = true;
        setup(&mut app);
        app
    });
    h.run_steps(4);
    h
}

fn open_font_list(h: &mut Harness<'static, PiDFApp>) {
    h.state_mut().set_option("dialog", "preferences").unwrap();
    h.run_steps(4);
    crate::support::preferences_tab(h, "Appearance");
    h.get_by_role_and_label(Role::ComboBox, "Interface font").click();
    h.run_steps(4);
}

/// The list's rows and headings, top to bottom.
fn list(h: &Harness<'static, PiDFApp>) -> Vec<String> {
    let names: Vec<String> =
        UiFont::offered().iter().map(|f| f.label().to_owned()).chain(["Fonts on this device".to_owned(), "Dancing Script".to_owned()]).collect();
    // A row is a button named after its font; the caption is a label, whose text is its value.
    let text = |n: &egui_kittest::kittest::AccessKitNode<'_>| -> Option<String> { if n.role() == Role::Label { n.value() } else { n.label() } };
    let mut rows: Vec<(f32, String)> = h
        .query_all_by(|n| n.role() != Role::ComboBox && text(n).is_some_and(|l| names.contains(&l)))
        .filter_map(|n| text(&n.accesskit_node()).map(|l| (n.rect().top(), l)))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, l)| l).collect()
}

fn faces_in(h: &Harness<'static, PiDFApp>) -> bool {
    h.ctx.fonts(|f| f.definitions().families.get(&egui::FontFamily::Proportional).and_then(|s| s.first()).is_some_and(|n| n == "installed-regular"))
}

/// The shipped fonts first, in their usual order; then a line, "Fonts on this device" and the
/// installed families, those with a shipped font's name left out. Picking one draws the
/// interface in it and saves its name; a restart brings it back.
#[test]
fn installed_fonts_follow_the_shipped_ones_and_a_pick_is_drawn_saved_and_restored() {
    let fonts = Fonts::new("pick");
    let mut h = harness(vec![fonts.0.clone()], |_| {});
    open_font_list(&mut h);
    let mut expected: Vec<String> = UiFont::offered().iter().map(|f| f.label().to_owned()).collect();
    expected.extend(["Fonts on this device".to_owned(), "Dancing Script".to_owned()]);
    assert_eq!(list(&h), expected);
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Dancing Script")).click();
    h.run_steps(6);
    assert_eq!(h.state().ui_font, UiFont::Installed("Dancing Script".into()));
    assert!(faces_in(&h), "the interface is drawn in it");
    let saved = h.state().persist();
    assert!(saved.contains(r#""ui_font":"installed:Dancing Script""#), "{saved}");
    // Restarted on the same machine.
    let dirs = vec![fonts.0.clone()];
    let h2 = {
        let mut h2 = harness(dirs, move |app| app.restore(&saved));
        h2.run_steps(6);
        h2
    };
    assert_eq!(h2.state().ui_font, UiFont::Installed("Dancing Script".into()));
    assert!(faces_in(&h2), "drawn again after the restart");
    // Back to a shipped one: the installed faces go.
    let mut h = h;
    h.state_mut().set_option("ui-font", "hack").unwrap();
    h.run_steps(4);
    assert!(!faces_in(&h));
}

/// A saved family this machine doesn't have (a settings file from another computer): Inter is
/// drawn, a notice says so, and the name stays saved until another font is picked.
#[test]
fn a_saved_font_that_is_not_installed_draws_inter_and_keeps_its_name() {
    let fonts = Fonts::new("missing");
    let mut h = harness(vec![fonts.0.clone()], |app| app.restore(r#"{"ui_font": "installed:Font From Elsewhere"}"#));
    h.run_steps(4);
    assert_eq!(h.state().ui_font, UiFont::Installed("Font From Elsewhere".into()));
    assert!(!faces_in(&h), "Inter, not a missing font");
    let notice = h.state().toast.as_ref().map(|(t, _)| t.clone()).unwrap_or_default();
    assert!(notice.contains("Font From Elsewhere") && notice.contains("isn't installed"), "{notice}");
    assert!(h.state().persist().contains("installed:Font From Elsewhere"), "the name is kept");
    h.state_mut().set_option("dialog", "preferences").unwrap();
    h.run_steps(4);
    crate::support::preferences_tab(&mut h, "Appearance");
    h.get_by_label_contains("isn't installed on this device, so Inter is used");
    assert_eq!(
        h.get_by_role_and_label(Role::ComboBox, "Interface font").accesskit_node().value().as_deref(),
        Some("Font From Elsewhere (not installed)")
    );
}

/// With no installed font to offer (the web build, `PIDF_SYSTEM_FONTS=0`, or none found), the
/// list is the shipped fonts with no line or caption under them.
#[test]
fn without_installed_fonts_there_is_no_device_section() {
    let mut h = harness(Vec::new(), |_| {});
    open_font_list(&mut h);
    let shipped: Vec<String> = UiFont::offered().iter().map(|f| f.label().to_owned()).collect();
    assert_eq!(list(&h), shipped);
    assert!(h.query_by_label("Fonts on this device").is_none());
    assert!(h.query_by_label("Scanning fonts…").is_none());
}

/// `PIDF_SYSTEM_FONTS=0` (published screenshots) leaves the device section out even with fonts
/// to find. Checked when the test runs with it; `cargo xtask screenshots` sets it.
#[test]
fn installed_fonts_switched_off_leave_the_section_out() {
    if std::env::var_os("PIDF_SYSTEM_FONTS").is_none_or(|v| v != "0") {
        eprintln!("skipping: run with PIDF_SYSTEM_FONTS=0 to check it");
        return;
    }
    let fonts = Fonts::new("off");
    let mut h = harness(vec![fonts.0.clone()], |_| {});
    open_font_list(&mut h);
    assert!(h.query_by_label("Fonts on this device").is_none());
    assert!(h.query_by_label("Dancing Script").is_none());
}

/// The filter at the top of the list narrows it, shipped and installed alike.
#[test]
fn the_filter_narrows_the_list() {
    let fonts = Fonts::new("filter");
    let mut h = harness(vec![fonts.0.clone()], |_| {});
    open_font_list(&mut h);
    let filter = h.get_by_role_and_label(Role::TextInput, "Filter fonts");
    assert!(filter.accesskit_node().is_focused(), "typing goes to the filter as the list opens");
    h.event(egui::Event::Text("danc".into()));
    h.run_steps(4);
    assert_eq!(list(&h), ["Fonts on this device", "Dancing Script"]);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("hack".into()));
    h.run_steps(4);
    assert_eq!(list(&h), ["Hack"], "nothing installed matches: no device section");
}

/// The control channel's `ui-font` takes an installed family by name, or as `installed:<name>`,
/// and refuses an unknown one saying where the choices are.
#[test]
fn the_control_channel_picks_an_installed_font() {
    let fonts = Fonts::new("control");
    let mut h = harness(vec![fonts.0.clone()], |_| {});
    open_font_list(&mut h);
    h.state_mut().set_option("ui-font", "Dancing Script").unwrap();
    assert_eq!(h.state().ui_font, UiFont::Installed("Dancing Script".into()));
    h.state_mut().set_option("ui-font", "inter").unwrap();
    h.state_mut().set_option("ui-font", "installed:dancing script").unwrap();
    assert_eq!(h.state().ui_font, UiFont::Installed("Dancing Script".into()), "the family's own spelling");
    let e = h.state_mut().set_option("ui-font", "Comic Something").unwrap_err();
    assert!(e.contains("must be one of") && e.contains("Interface font lists them"), "{e}");
}

/// Every widget of the Preferences dialog lies within it: no setting is cut off at the dialog's
/// right edge, and the dialog fits the window. In the smallest window (`whole: false`) the
/// dialog is as wide as the window and a row wider than that scrolls sideways
/// (`preferences_layout.rs` checks it can be reached): only the dialog is checked.
fn fits(h: &Harness<'static, PiDFApp>, whole: bool) -> Result<(), String> {
    let card = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("dialog").with("card"))).ok_or("no dialog")?;
    let window = h.ctx.content_rect();
    if card.right() > window.right() + 0.5 || card.left() < window.left() - 0.5 {
        return Err(format!("the dialog {card:?} is wider than the window {window:?}"));
    }
    if !whole {
        return Ok(());
    }
    // The dialog's own widgets: the layer under the tree's root that holds its OK button.
    let mut layer = h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("OK")).accesskit_node();
    while let Some(parent) = layer.parent() {
        if parent.parent().is_none() {
            break;
        }
        layer = parent;
    }
    let mut over = Vec::new();
    let mut pending = vec![layer];
    while let Some(node) = pending.pop() {
        if let Some(b) = node.bounding_box()
            && b.x1 as f32 > card.right() + 0.5
            && b.x0 as f32 > card.left()
        {
            over.push(format!("{:?} {:?}", node.label().or(node.value()), b));
        }
        pending.extend(node.children());
    }
    if over.is_empty() { Ok(()) } else { Err(format!("past the dialog's edge {card:?}: {over:?}")) }
}

/// 11(a): after the font or the text size changes, Preferences grows to fit its settings, within
/// the window: every shipped font and a very long installed family name, every text size, in
/// English and German, in a large window and the smallest.
#[test]
fn preferences_fit_their_settings_after_the_font_or_text_size_changes() {
    let long = "A Remarkably Long Installed Font Family Name That Goes On And On Extended Condensed";
    let mut fonts: Vec<String> = UiFont::offered().iter().map(UiFont::saved).collect();
    fonts.push(format!("installed:{long}"));
    let [min_w, min_h] = pidf_ui_egui::MIN_WINDOW_SIZE;
    for (language, size) in [("en", egui::vec2(1200.0, 900.0)), ("de", egui::vec2(1200.0, 900.0)), ("de", egui::vec2(min_w, min_h))] {
        if language != "en" && crate::support::skip_without_catalogs("preferences_fit_their_settings_after_the_font_or_text_size_changes") {
            continue;
        }
        let mut h = Harness::builder().with_size(size).build_eframe(move |_cc| {
            let mut app = PiDFApp::new();
            app.set_option("language", language).unwrap();
            app.font_dirs = Some(Vec::new());
            app.run_inline = true;
            app.set_option("dialog", "preferences").unwrap();
            app
        });
        h.run_steps(8);
        crate::support::preferences_tab_at(&mut h, 1);
        for font in &fonts {
            let restored = format!(r#"{{"ui_font": "{font}"}}"#);
            h.state_mut().restore(&restored);
            for text_size in pidf_ui_egui::theme::TEXT_SIZES {
                h.state_mut().text_size = text_size;
                h.run_steps(10);
                for tab in 0..7 {
                    crate::support::preferences_tab_at(&mut h, tab);
                    h.run_steps(8);
                    if let Err(e) = fits(&h, size.x > min_w) {
                        panic!("{language} {size:?} {font} {text_size}% tab {tab}: {e}");
                    }
                }
            }
        }
    }
}

/// The dialog can be resized with the grip at its corner, and keeps the size the user gave it.
#[test]
fn preferences_resize_from_the_corner() {
    let mut h = harness(Vec::new(), |app| app.set_option("dialog", "preferences").unwrap());
    h.run_steps(8);
    let card = |h: &Harness<'static, PiDFApp>| h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("dialog").with("card"))).unwrap();
    let before = card(&h);
    let grip = before.right_bottom() - egui::vec2(10.0, 10.0);
    h.hover_at(grip);
    h.run_steps(1);
    h.drag_at(grip);
    h.run_steps(1);
    h.hover_at(grip - egui::vec2(60.0, 40.0));
    h.run_steps(1);
    h.drop_at(grip - egui::vec2(60.0, 40.0));
    h.run_steps(6);
    let after = card(&h);
    assert!(after.width() < before.width() - 60.0, "narrower: {before:?} -> {after:?}");
    assert!(after.height() < before.height() - 40.0, "shorter: {before:?} -> {after:?}");
    h.run_steps(10);
    assert_eq!(card(&h), after, "the size stays");
}
