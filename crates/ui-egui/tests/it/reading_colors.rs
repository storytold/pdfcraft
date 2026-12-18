//! Preferences ▸ Reading colours: the app-wide preference (Acrobat's Replace Document Colors),
//! how it survives a restart, and how documents open with it.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pidf_render::ReadingColors;
use pidf_ui_egui::PiDFApp;

/// One valid page (proper xref, so no repair banner covers the dialog): black text on white.
fn pdf() -> Vec<u8> {
    crate::support::fixtures::pdf_pages(1)
}

#[test]
fn pending_pages_use_document_reading_background() {
    use egui::{Color32, Context, RawInput, Rect, Shape, pos2, vec2};

    let custom = ReadingColors::parse("custom", Some("#eeeeee"), Some("#182430"), None, None).unwrap();
    for (colors, expected) in [
        (ReadingColors::default(), Color32::WHITE),
        (ReadingColors::BLACK_ON_WHITE, Color32::WHITE),
        (ReadingColors::WHITE_ON_BLACK, Color32::BLACK),
        (ReadingColors::YELLOW_ON_BLACK, Color32::BLACK),
        (ReadingColors::GREEN_ON_BLACK, Color32::BLACK),
        (custom, Color32::from_rgb(0x18, 0x24, 0x30)),
    ] {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.open_bytes("pending.pdf", None, crate::support::fixtures::pdf_pages(3)).unwrap();
        let id = app.views[0].id;
        // Deliberately differ from the app preference: the document is the source of truth.
        app.session.set_reading_colors(id, colors);
        let ctx = Context::default();
        for page in 0..3 {
            app.views[0].go_to_page(page);
            // Draw the real canvas without finishing the render frame, so no texture can
            // race the assertion or hide the pending-page background.
            let mut output =
                ctx.run_ui(RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))), ..Default::default() }, |ui| {
                    pidf_ui_egui::canvas::document_area(&mut app, 0, ui);
                });
            output.textures_delta.clear();
            let view = &app.views[0];
            assert_eq!(view.raster_memory().page_count, 0, "the page must still be waiting for its raster");
            let rect = view.page_screen_rect(page).expect("target page visible");
            let fill = output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(r) if r.rect == rect && r.stroke.width == 0.0 => Some(r.fill),
                _ => None,
            });
            assert_eq!(fill, Some(expected), "page {page}, reading mode {}", colors.mode_name());
        }
    }
}

/// A small PNG for the Create ▸ Images path, which opens the document it builds.
fn png() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, 8, 4);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[120u8; 8 * 4 * 3]).unwrap();
    }
    out
}

#[test]
fn reading_colours_preference_round_trips() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.open_bytes("doc.pdf", None, pdf()).expect("opens");
        app.set_option("dialog", "preferences").unwrap();
        app
    });
    h.run_steps(4);
    assert_eq!(h.state().reading_colors, ReadingColors::default());
    crate::support::preferences_tab(&mut h, "Customisation");
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("White on black")).scroll_to_me();
    h.run_steps(4);
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("White on black")).click();
    h.run_steps(2);
    assert_eq!(h.state().reading_colors, ReadingColors::WHITE_ON_BLACK);
    // The preference is app-wide: the already open document follows it too.
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.reading_colors(id), Some(ReadingColors::WHITE_ON_BLACK));
    // Closing the dialog keeps everything.
    h.state_mut().set_option("dialog", "none").unwrap();
    h.run_steps(1);

    // The choice survives a restart through the same path the settings file uses.
    let mut restored = PiDFApp::new();
    restored.restore(&h.state().persist());
    assert_eq!(restored.reading_colors, ReadingColors::WHITE_ON_BLACK);
    // A settings file without the field keeps Off.
    let mut fresh = PiDFApp::new();
    fresh.restore(r#"{"theme": "dark"}"#);
    assert_eq!(fresh.reading_colors, ReadingColors::default());
    // A corrupt value fails to deserialize and falls back to Off instead of panicking.
    fresh.restore(r#"{"reading_colors": {"params": {"text": "zzz", "background": [0, 0, 0], "only_black": false, "line_art": true}}}"#);
    assert_eq!(fresh.reading_colors, ReadingColors::default());
    fresh.restore(r#"{"reading_colors": 7}"#);
    assert_eq!(fresh.reading_colors, ReadingColors::default());
}

#[test]
fn reading_presets_follow_appearance_and_do_not_change_the_interface_theme() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 1000.0)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.set_option("dialog", "preferences").unwrap();
        app
    });
    h.run_steps(6);
    // Reading colours are with the theme files and layout presets, in Customisation, not with the
    // interface's own theme in Appearance.
    crate::support::preferences_tab(&mut h, "Customisation");
    assert!(h.query_by_label("Original").is_some());
    assert!(h.query_by_label("Light theme").is_none());
    let theme = h.state().theme_preference;
    let files = h.get_by_label("Theme file").rect();
    let preset = h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("White on black")).rect();
    assert!(files.bottom() < preset.top());
    for (label, expected) in [
        ("White on black", ReadingColors::WHITE_ON_BLACK),
        ("Yellow on black", ReadingColors::YELLOW_ON_BLACK),
        ("Green on black", ReadingColors::GREEN_ON_BLACK),
        ("Black on white", ReadingColors::BLACK_ON_WHITE),
        ("Off", ReadingColors::default()),
    ] {
        h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some(label)).scroll_to_me();
        h.run_steps(4);
        h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some(label)).click();
        h.run_steps(4);
        assert_eq!(h.state().reading_colors, expected);
        assert_eq!(h.state().theme_preference, theme);
        assert_eq!(h.query_by_label("Original").is_some(), expected.params.is_none());
    }
    if let Ok(path) = std::env::var("PIDF_READING_SHOT") {
        h.render().unwrap().save(path).unwrap();
    }
}

#[test]
fn reading_colours_seed_on_open() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.reading_colors = ReadingColors::WHITE_ON_BLACK;
        app.open_bytes("doc.pdf", None, pdf()).expect("opens");
        app
    });
    h.run_steps(4);
    // The document opened with the preference already applied.
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.reading_colors(id), Some(ReadingColors::WHITE_ON_BLACK));
    // Changing the preference applies it to the open document as well.
    h.state_mut().set_reading_colors(ReadingColors::YELLOW_ON_BLACK);
    h.run_steps(1);
    assert_eq!(h.state().session.reading_colors(id), Some(ReadingColors::YELLOW_ON_BLACK));

    // Revisions and the signed version open through their own session calls, bypassing the
    // ordinary open: they seed the new document the same way. A second revision comes from an
    // incremental save.
    {
        let s = &mut h.state_mut().session;
        s.apply(id, pidf_engine::Edit::SetInfo { key: "Title".into(), value: "Second".into() }).unwrap();
        let saved = s.save_bytes(id).unwrap();
        s.mark_saved(id, saved, None).unwrap();
    }
    h.state_mut().open_revision(1);
    let revision = h.state().views.last().unwrap().id;
    assert_ne!(revision, id);
    assert_eq!(h.state().session.reading_colors(revision), Some(ReadingColors::YELLOW_ON_BLACK));
    let len = h.state().session.get(id).unwrap().bytes.len();
    h.state_mut().view_signed_version(len, 1);
    let signed = h.state().views.last().unwrap().id;
    assert_ne!(signed, id);
    assert_eq!(h.state().session.reading_colors(signed), Some(ReadingColors::YELLOW_ON_BLACK));

    // Created documents open through their own session calls too — a comment summary via
    // `open_created`, an image import via `open_created_bytes` — and seed the same way.
    h.state_mut().summarize_comments();
    let summary = h.state().views.last().unwrap().id;
    assert_ne!(summary, signed);
    assert_eq!(h.state().session.reading_colors(summary), Some(ReadingColors::YELLOW_ON_BLACK));
    h.state_mut().create_from_images(vec![("scan.png".into(), png())]);
    let created = h.state().views.last().unwrap().id;
    assert_ne!(created, summary);
    assert_eq!(h.state().session.reading_colors(created), Some(ReadingColors::YELLOW_ON_BLACK));

    // And back off, for every open document.
    h.state_mut().set_reading_colors(ReadingColors::default());
    h.run_steps(1);
    for view in &h.state().views {
        assert_eq!(h.state().session.reading_colors(view.id), Some(ReadingColors::default()));
    }
}

/// The documents' dark mode: the navigation bar's moon and View ▸ Dark mode for documents turn
/// it on and off for every open document, Preferences ▸ Reading colours offers it with its
/// gamma, and the gamma survives turning it off, a restart and a corrupt settings file.
#[test]
fn dark_mode_toggles_from_the_bar_and_menu_and_keeps_its_gamma() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.open_bytes("a.pdf", None, pdf()).expect("opens");
        app.open_bytes("b.pdf", None, pdf()).expect("opens");
        app
    });
    h.run_steps(4);
    let dark = ReadingColors::dark(pidf_render::DARK_GAMMA_DEFAULT);
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Dark mode for documents")).click();
    h.run_steps(2);
    assert_eq!(h.state().reading_colors, dark);
    for v in &h.state().views {
        assert_eq!(h.state().session.reading_colors(v.id), Some(dark), "every open document turns dark");
    }
    // The same button, now pressed, turns it off.
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Show documents in their own colours")).click();
    h.run_steps(2);
    assert_eq!(h.state().reading_colors, ReadingColors::default());

    // The menu command, and the gamma, which is kept while the mode is off.
    assert!(h.state_mut().execute("view.dark_mode"));
    h.state_mut().set_option("dark-gamma", "1.6").unwrap();
    assert_eq!(h.state().reading_colors.dark_gamma(), Some(160));
    assert!(h.state_mut().execute("view.dark_mode"));
    assert_eq!(h.state().reading_colors, ReadingColors::default());
    h.state_mut().set_option("dark-mode", "on").unwrap();
    assert_eq!(h.state().reading_colors, ReadingColors::dark(160), "back on at the same gamma");
    let bad = h.state_mut().set_option("dark-gamma", "4").unwrap_err();
    assert!(bad.contains("0.5") && bad.contains("2.5"), "{bad}");

    // Preferences offer it beside the other presets, with the gamma slider while it is on.
    h.state_mut().set_option("dialog", "preferences").unwrap();
    h.run_steps(4);
    crate::support::preferences_tab(&mut h, "Customisation");
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Dark mode")).scroll_to_me();
    h.run_steps(4);
    assert!(h.query_by(|n| n.role() == Role::Slider && n.label().as_deref() == Some("Gamma")).is_some(), "the gamma slider shows");
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Off")).click();
    h.run_steps(4);
    assert!(h.query_by(|n| n.role() == Role::Slider && n.label().as_deref() == Some("Gamma")).is_none());
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Dark mode")).click();
    h.run_steps(4);
    assert_eq!(h.state().reading_colors, ReadingColors::dark(160));

    // A restart keeps both; a gamma out of range in the file is kept to the range.
    let mut restored = PiDFApp::new();
    restored.restore(&h.state().persist());
    assert_eq!((restored.reading_colors, restored.dark_gamma), (ReadingColors::dark(160), 160));
    let mut fresh = PiDFApp::new();
    fresh.restore(r#"{"dark_gamma": 9000}"#);
    assert_eq!((fresh.reading_colors, fresh.dark_gamma), (ReadingColors::default(), pidf_render::DARK_GAMMA_RANGE.1));
    fresh.restore(
        r#"{"reading_colors": {"params": {"text": [230, 230, 230], "background": [30, 30, 30], "only_black": false, "line_art": true, "gamma": 3}}}"#,
    );
    assert_eq!(fresh.reading_colors.dark_gamma(), Some(pidf_render::DARK_GAMMA_RANGE.0));
    assert_eq!(fresh.dark_gamma, pidf_render::DARK_GAMMA_RANGE.0);
}
