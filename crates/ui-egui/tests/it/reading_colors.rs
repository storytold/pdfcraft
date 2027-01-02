//! Preferences ▸ Reading colours: the app-wide preference (Acrobat's Replace Document Colors),
//! how it survives a restart, and how documents open with it.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use pdfcraft_render::ReadingColors;
use pdfcraft_ui_egui::PdfCraftApp;

/// One valid page (proper xref, so no repair banner covers the dialog): black text on white.
fn pdf() -> Vec<u8> {
    crate::support::fixtures::pdf_pages(1)
}

/// Draws the real canvas until `page` is in view, as the view glides to a page far away. Returns the fill behind that
/// page and how many pictures are there: no job runs meanwhile, so no picture can race the caller or hide the
/// background of a page that waits for one.
fn page_background(app: &mut PdfCraftApp, ctx: &egui::Context, page: usize) -> (Option<egui::Color32>, usize) {
    use egui::{Color32, RawInput, Rect, Shape, pos2, vec2};

    fn find_fill(shape: &Shape, rect: Rect) -> Option<Color32> {
        match shape {
            Shape::Rect(r) if r.rect == rect && r.stroke.width == 0.0 => Some(r.fill),
            Shape::Mesh(mesh) if !mesh.vertices.is_empty() => {
                let bounds = mesh.calc_bounds();
                let matches = (bounds.min.x - rect.min.x).abs() <= 2.0
                    && (bounds.min.y - rect.min.y).abs() <= 2.0
                    && (bounds.max.x - rect.max.x).abs() <= 2.0
                    && (bounds.max.y - rect.max.y).abs() <= 2.0;
                matches.then(|| mesh.vertices.iter().find(|v| v.color.a() == 255).map(|v| v.color)).flatten()
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|child| find_fill(child, rect)),
            _ => None,
        }
    }
    app.views[0].go_to_page(page);
    for _ in 0..200 {
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))), ..Default::default() };
        <PdfCraftApp as eframe::App>::raw_input_hook(app, ctx, &mut raw);
        let mut textures = usize::MAX;
        let mut output = ctx.run_ui(raw, |ui| {
            let rect = ui.max_rect();
            textures = pdfcraft_ui_egui::canvas::document_area_at(app, 0, rect, ui).expect("the page view runs").textures.entries;
        });
        output.textures_delta.clear();
        if let Some(rect) = app.views[0].page_screen_rect(page) {
            return (output.shapes.iter().find_map(|s| find_fill(&s.shape, rect)), textures);
        }
    }
    panic!("page {page} never came into view");
}

#[test]
fn pending_pages_use_document_reading_background() {
    use craft::theme::ModeChoice::{Dark, Light};
    use egui::{Color32, Context};

    let custom = ReadingColors::parse("custom", Some("#eeeeee"), Some("#182430"), None, None).unwrap();
    for (mode, colors, expected) in [
        (Light, ReadingColors::default(), Color32::WHITE),
        (Light, ReadingColors::BLACK_ON_WHITE, Color32::WHITE),
        (Dark, ReadingColors::BLACK_ON_WHITE, Color32::WHITE),
        (Light, ReadingColors::WHITE_ON_BLACK, Color32::BLACK),
        (Dark, ReadingColors::YELLOW_ON_BLACK, Color32::BLACK),
        (Light, ReadingColors::GREEN_ON_BLACK, Color32::BLACK),
        (Dark, custom, Color32::from_rgb(0x18, 0x24, 0x30)),
    ] {
        let (mut app, _jobs) = crate::control::app_with_manual_jobs();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.set_theme_preference(mode);
        app.open_bytes(&egui::Context::default(), "pending.pdf", None, crate::support::fixtures::pdf_pages(3)).unwrap();
        let id = app.views[0].id;
        // Deliberately differ from the app preference: the document is the source of truth.
        app.session.set_reading_colors(id, colors);
        // The page view runs on the framework's runtime, which knows its commands' scopes.
        let ctx = Context::default();
        crate::support::install_runtime(&ctx);
        for page in 0..3 {
            let (fill, textures) = page_background(&mut app, &ctx, page);
            assert_eq!(textures, 0, "the page must still be waiting for its picture");
            assert_eq!(fill, Some(expected), "page {page}, reading mode {}", colors.mode_name());
        }
    }
}

/// #12029: opening a document in the dark theme flashed white until its first page was drawn.
#[test]
fn a_document_opens_dark_in_the_dark_theme() {
    use egui::{Color32, Context};

    let (mut app, jobs) = crate::control::app_with_manual_jobs();
    app.set_theme_preference(craft::theme::ModeChoice::Dark);
    app.open_bytes(&egui::Context::default(), "dark.pdf", None, crate::support::fixtures::pdf_pages(40)).unwrap();
    let ctx = Context::default();
    crate::support::install_runtime(&ctx);
    let (fill, textures) = page_background(&mut app, &ctx, 0);
    let fill = fill.expect("the page's place is filled");
    assert_eq!(textures, 0, "the page must still be waiting for its picture");
    assert!(fill.r().max(fill.g()).max(fill.b()) < 128, "{fill:?} is a flash");
    // Once the first page is there, a page still to come waits on white, as most pages are.
    for _ in 0..3 {
        jobs.run_all();
        page_background(&mut app, &ctx, 0);
    }
    assert_eq!(page_background(&mut app, &ctx, 0).0, Some(Color32::WHITE), "the first page is drawn");
    assert_eq!(page_background(&mut app, &ctx, 39).0, Some(Color32::WHITE));
}

/// Picks `option` in the Appearance page's Reading colours row, a select whose options show once it is opened.
fn pick_reading_colours(h: &mut Harness<'static, PdfCraftApp>, option: &str) {
    crate::support::preferences_page(h, "Appearance");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Reading colours").scroll_to_me();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Reading colours").click();
    h.run_steps(3);
    h.get_all_by_label(option).last().unwrap_or_else(|| panic!("the {option:?} option is on screen")).click();
    h.run_steps(3);
}

/// A small PNG for the Create ▸ Images path, which opens the document it builds.
fn png() -> Vec<u8> {
    let img = craft_image_codecs::Image::from_u8(8, 4, craft_image_codecs::ChannelLayout::Rgb, vec![120u8; 8 * 4 * 3]).unwrap();
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
}

/// Whether the box called `label` shows as ticked. Preferences holds a pick until OK, so the app's own colours do not
/// tell.
fn ticked(h: &Harness<'_, PdfCraftApp>, label: &str) -> bool {
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

#[test]
fn reading_colours_preference_round_trips() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf()).expect("opens");
            app.set_option(&egui::Context::default(), "dialog", "preferences").unwrap();
            app
        }
    });
    h.run_steps(4);
    assert_eq!(h.state().reading_colors, ReadingColors::default());
    for preset in ["Off", "White on black"] {
        pick_reading_colours(&mut h, preset);
        pick_reading_colours(&mut h, "Custom");
        let label = "Only change the colour of black text or line art";
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).scroll_to_me();
        h.run_steps(2);
        let before = ticked(&h, label);
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).click();
        h.run_steps(3);
        assert_ne!(ticked(&h, label), before, "custom controls are editable starting from {preset}");
    }
    pick_reading_colours(&mut h, "White on black");
    assert_eq!(h.state().reading_colors, ReadingColors::default(), "the row waits for OK");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(h.state().reading_colors, ReadingColors::WHITE_ON_BLACK);
    // The preference is app-wide: the already open document follows it too.
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.reading_colors(id), Some(ReadingColors::WHITE_ON_BLACK));
    // Closing the dialog keeps everything.
    h.set_option("dialog", "none").unwrap();
    h.run_steps(1);

    // The choice survives a restart through the same path the settings file uses.
    let mut restored = crate::control::new_app();
    restored.apply_settings(&h.state().settings_snapshot());
    assert_eq!(restored.reading_colors, ReadingColors::WHITE_ON_BLACK);
    // A settings file without the field keeps Off.
    let restore = |app: &mut PdfCraftApp, json: &str| app.apply_settings(&pdfcraft_ui_egui::settings::import_json(json).0);
    let mut fresh = crate::control::new_app();
    restore(&mut fresh, r#"{"theme": "dark"}"#);
    assert_eq!(fresh.reading_colors, ReadingColors::default());
    // A corrupt value falls back to Off instead of panicking.
    restore(&mut fresh, r#"{"reading_colors": {"params": {"text": "zzz", "background": [0, 0, 0], "only_black": false, "line_art": true}}}"#);
    assert_eq!(fresh.reading_colors, ReadingColors::default());
    restore(&mut fresh, r#"{"reading_colors": 7}"#);
    assert_eq!(fresh.reading_colors, ReadingColors::default());
}

/// Preferences open over a fresh app.
fn preferences(app: PdfCraftApp) -> Harness<'static, PdfCraftApp> {
    let mut app = Some(app);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app.take().expect("built once");
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.set_option(&egui::Context::default(), "dialog", "preferences").unwrap();
        app
    });
    h.run_steps(4);
    h
}

/// Presses Apply, which leaves Preferences open.
fn apply(h: &mut Harness<'static, PdfCraftApp>) {
    h.get_by_label("Apply").click();
    h.run_steps(3);
}

/// #10208: custom reading colours come back when Custom is chosen again after a preset or Off,
/// and after a restart.
#[test]
fn custom_reading_colours_come_back_after_a_preset() {
    let mut h = preferences(crate::control::new_app());
    pick_reading_colours(&mut h, "Custom");
    let label = "Only change the colour of black text or line art";
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).scroll_to_me();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).click();
    h.run_steps(3);
    apply(&mut h);
    let custom = h.state().reading_colors;
    assert!(custom.params.is_some_and(|p| p.only_black), "the custom colours differ from every preset");

    for preset in ["White on black", "Off"] {
        pick_reading_colours(&mut h, preset);
        apply(&mut h);
        assert_ne!(h.state().reading_colors, custom, "{preset} applies");
        pick_reading_colours(&mut h, "Custom");
        assert!(ticked(&h, label), "Custom after {preset} shows the custom colours before they are applied");
        apply(&mut h);
        assert_eq!(h.state().reading_colors, custom, "Custom after {preset} brings the custom colours back");
    }

    // Leave a preset chosen, then restart through the path the settings file uses.
    pick_reading_colours(&mut h, "Yellow on black");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(h.state().reading_colors, ReadingColors::YELLOW_ON_BLACK);
    let mut restored = crate::control::new_app();
    restored.apply_settings(&h.state().settings_snapshot());
    assert_eq!(restored.reading_colors, ReadingColors::YELLOW_ON_BLACK);
    let mut h = preferences(restored);
    pick_reading_colours(&mut h, "Custom");
    apply(&mut h);
    assert_eq!(h.state().reading_colors, custom, "Custom after a restart brings the custom colours back");
}

/// An open Preferences with a changed Custom palette has nothing left to apply, so a document's own reading colours
/// (the `view_reading_colors` tool sets them) are not overwritten on every frame.
#[test]
fn open_custom_reading_colours_do_not_apply_again() {
    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf()).expect("opens");
    let mut h = preferences(app);
    pick_reading_colours(&mut h, "Custom");
    let label = "Only change the colour of black text or line art";
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).scroll_to_me();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).click();
    h.run_steps(3);
    apply(&mut h);
    let id = h.state().views[0].id;
    let custom = h.state().reading_colors;
    assert_eq!(h.state().session.reading_colors(id), Some(custom), "the edited palette applies");

    h.state_mut().session.set_reading_colors(id, ReadingColors::GREEN_ON_BLACK);
    h.run_steps(3);
    assert_eq!(h.state().session.reading_colors(id), Some(ReadingColors::GREEN_ON_BLACK), "nothing changed in Preferences");
    assert_eq!(h.state().reading_colors, custom);
}

/// The settings file keeps the remembered custom palette beside an active preset, and settings without one keep the
/// palette the app has.
#[test]
fn the_settings_file_keeps_the_custom_palette_beside_a_preset() {
    use craft::settings::{Location, OpenOptions, SettingsStore};
    use pdfcraft_ui_egui::settings::PdfCraftSettings;
    let custom = ReadingColors::parse("custom", Some("#eeeeee"), Some("#182430"), Some(true), None).unwrap();
    let dir = std::env::temp_dir().join(format!("pdfcraft-reading-colours-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = || SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(dir.clone()))).0;

    let mut app = crate::control::new_app();
    app.reading_colors = ReadingColors::YELLOW_ON_BLACK;
    app.custom_reading_colors = custom.params;
    let mut store = open();
    store.set(app.settings_snapshot());
    store.flush().unwrap();

    let mut restored = crate::control::new_app();
    restored.apply_settings(open().get());
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(restored.reading_colors, ReadingColors::YELLOW_ON_BLACK, "the preset stays active");
    assert_eq!(restored.custom_reading_colors, custom.params, "the remembered palette is a separate value");

    restored.apply_settings(&pdfcraft_ui_egui::settings::import_json(r#"{"theme": "dark"}"#).0);
    assert_eq!(restored.custom_reading_colors, custom.params, "settings without a palette keep it");
}

#[test]
fn reading_presets_follow_appearance_and_do_not_change_the_interface_theme() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 1000.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.set_option(&egui::Context::default(), "dialog", "preferences").unwrap();
            app
        }
    });
    h.run_steps(6);
    crate::support::preferences_page(&mut h, "Appearance");
    // The document's own colours: the row starts on Off.
    let row = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Reading colours");
    assert_eq!(row.value().as_deref(), Some("Off"));
    let theme = h.state().theme_preference;
    for (label, expected) in [
        ("White on black", ReadingColors::WHITE_ON_BLACK),
        ("Yellow on black", ReadingColors::YELLOW_ON_BLACK),
        ("Green on black", ReadingColors::GREEN_ON_BLACK),
        ("Black on white", ReadingColors::BLACK_ON_WHITE),
        ("Off", ReadingColors::default()),
    ] {
        pick_reading_colours(&mut h, label);
        h.get_by_label("OK").click();
        h.run_steps(3);
        assert_eq!(h.state().reading_colors, expected);
        assert_eq!(h.state().theme_preference, theme);
        h.state_mut().open_preferences();
        h.run_steps(4);
    }
    if let Ok(path) = std::env::var("PDFCRAFT_READING_SHOT") {
        h.render().unwrap().save(path).unwrap();
    }
}

#[test]
fn reading_colours_seed_on_open() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.reading_colors = ReadingColors::WHITE_ON_BLACK;
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf()).expect("opens");
            app
        }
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
        s.apply(id, pdfcraft_engine::Edit::SetInfo { key: "Title".into(), value: "Second".into() }).unwrap();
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
    // `open_created`, an image import via `open_new_document` — and seed the same way.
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
