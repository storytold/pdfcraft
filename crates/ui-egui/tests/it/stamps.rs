//! Add a stamp: the palette and placing stamps on the page.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::QuickTool;

#[test]
fn choosing_and_placing_stamps() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    h.run_steps(6);
    assert!(h.execute("comment.stamp"));
    h.run_steps(2);
    h.get_by_label("Stamps");
    h.get_all_by_label("APPROVED").next().expect("dynamic approved").click();
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Stamp(pdfcraft_engine::StampKind::DynApproved));
    let p = {
        let r = h.state().views[0].page_screen_rect(0).unwrap();
        r.min + egui::vec2(r.width() * 0.5, r.height() * 0.85)
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(4);
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    let stamps: Vec<_> = doc.info.annotations.iter().filter(|a| a.subtype == "Stamp").collect();
    assert_eq!(stamps.len(), 1);
    assert_eq!(s.quick_tool, QuickTool::Select, "back to selecting after one stamp");
}

#[test]
fn natural_image_stamps_keep_displayed_bounds_on_rotated_pages() {
    for degrees in [0, 90, 180, 270] {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            {
                let mut app = crate::control::new_app();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
                let id = app.views[0].id;
                app.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees }).unwrap();
                app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
                app
            }
        });
        h.run_steps(6);
        assert!(h.execute("comment.stamp"));
        let mut png = Vec::new();
        image::RgbImage::from_pixel(80, 40, image::Rgb([20, 120, 220]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().start_custom_stamp(&ctx, "rectangle.png".into(), png);
        h.run_steps(2);
        h.get_by_label("OK").click();
        h.run_steps(2);
        let page = h.state().views[0].page_screen_rect(0).unwrap();
        let at = page.min + egui::vec2(page.width() * 0.5, page.height() * 0.6);
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(4);
        let app = h.state();
        let doc = app.session.get(app.views[0].id).unwrap();
        assert_eq!(app.quick_tool, QuickTool::Select);
        let stamp = doc.info.annotations.iter().find(|a| a.subtype == "Stamp").unwrap();
        let info = &doc.info.pages[0];
        let a = info.user_to_view(stamp.rect[0], stamp.rect[1]);
        let b = info.user_to_view(stamp.rect[2], stamp.rect[3]);
        assert!(((a[0] - b[0]).abs() - 80.0).abs() < 0.001, "rotation {degrees}: {a:?}, {b:?}");
        assert!(((a[1] - b[1]).abs() - 40.0).abs() < 0.001, "rotation {degrees}: {a:?}, {b:?}");
        assert_eq!(doc.can_undo(), Some("Add stamp"));
    }
}

#[test]
fn creating_placing_and_keeping_custom_stamps() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    h.run_steps(6);
    assert!(h.execute("comment.stamp"));
    h.run_steps(2);
    // An image becomes a stamp: Create ▸ category and name.
    let mut png = Vec::new();
    image::RgbImage::from_pixel(60, 20, image::Rgb([20, 120, 220])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().start_custom_stamp(&ctx, "logo.png".into(), png);
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Create Custom Stamp");
    h.get_by_label("Category").click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_label("Category").type_text("Company");
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::CustomStamp(0));
    h.get_by_label("Company").scroll_to_me();
    h.run_steps(2);
    h.get_by_label("Company");
    h.get_by_label("logo");
    // Place it.
    let p = {
        let r = h.state().views[0].page_screen_rect(0).unwrap();
        r.min + egui::vec2(r.width() * 0.5, r.height() * 0.85)
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(4);
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    let stamps: Vec<_> = doc.info.annotations.iter().filter(|a| a.subtype == "Stamp").collect();
    assert_eq!(stamps.len(), 1);
    let r = stamps[0].rect;
    assert!(((r[2] - r[0]) / (r[3] - r[1]) - 3.0).abs() < 0.05, "keeps the picture's shape: {r:?}");
    assert_eq!(doc.can_undo(), Some("Add stamp"));
    // The library is kept with the app's settings.
    let saved = s.settings_snapshot();
    let mut again = crate::control::new_app();
    again.set_option(&egui::Context::default(), "language", "en").unwrap();
    again.apply_settings(&saved);
    assert_eq!(again.custom_stamps.len(), 1);
    assert_eq!((again.custom_stamps[0].category.as_str(), again.custom_stamps[0].name.as_str()), ("Company", "logo"));
    assert_eq!(again.custom_stamps[0].data, s.custom_stamps[0].data);
}

#[test]
fn first_custom_stamp_uses_the_current_language_then_keeps_the_saved_category() {
    if crate::support::skip_without_catalogs("first_custom_stamp_uses_the_current_language_then_keeps_the_saved_category") {
        return;
    }
    use pdfcraft_ui_egui::i18n::{Lang, tr};
    let Some(romanian) = Lang::from_code("ro") else {
        eprintln!(
            "skipping first_custom_stamp_uses_the_current_language_then_keeps_the_saved_category: Romanian interface language is not available"
        );
        return;
    };
    let expected = tr(romanian, "My stamps").to_owned();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "ro").unwrap();
        app
    });
    h.run_steps(4);
    let mut png = Vec::new();
    image::RgbImage::from_pixel(8, 8, image::Rgb([20, 120, 220])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let create = |h: &mut Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, category: Option<&str>| {
        let ctx = h.ctx.clone();
        h.state_mut().start_custom_stamp(&ctx, "sample.png".into(), png.clone());
        h.run_steps(2);
        let id = h.state().dialogs.open_dialogs().last().expect("stamp dialog").id;
        if let Some(category) = category {
            h.state_mut().dialogs.set_json_field(&ctx, id, "category", serde_json::json!(category)).unwrap();
        }
        h.state_mut().dialogs.confirm_by_id(&ctx, id);
        h.run_steps(3);
    };
    create(&mut h, None);
    assert_eq!(h.state().custom_stamps[0].category, expected);
    h.set_option("language", "en").unwrap();
    h.run_steps(4);
    create(&mut h, None);
    assert_eq!(h.state().custom_stamps[1].category, expected, "the stored category is not translated again");
    create(&mut h, Some("Company"));
    h.set_option("language", "ro").unwrap();
    h.run_steps(4);
    create(&mut h, None);
    assert_eq!(h.state().custom_stamps[2].category, "Company");
    assert_eq!(h.state().custom_stamps[3].category, "Company", "the most recent explicit category wins");
}

/// A custom stamp with a line filled in when it is placed (#1741): chosen in the Create dialog,
/// kept in the library, and placed with the band under the picture.
#[test]
fn a_dynamic_custom_stamp_keeps_its_line_and_fills_it_in_when_placed() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app.set_option(&egui::Context::default(), "author", "Ada").unwrap();
            app
        }
    });
    h.run_steps(6);
    assert!(h.execute("comment.stamp"));
    h.run_steps(2);
    let mut png = Vec::new();
    image::RgbImage::from_pixel(60, 20, image::Rgb([20, 120, 220])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().start_custom_stamp(&ctx, "logo.png".into(), png);
    h.run_steps(2);
    // The dialog's body scrolls; the check box may sit below the room it shows.
    h.get_by_label("Add a line filled in when the stamp is placed").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Add a line filled in when the stamp is placed").click();
    h.run_steps(2);

    h.get_by_label("OK").click();
    h.run_steps(2);
    assert_eq!(h.state().custom_stamps[0].line.as_deref(), Some("By {name} at {time}, {date}"));
    let p = {
        let r = h.state().views[0].page_screen_rect(0).unwrap();
        r.min + egui::vec2(r.width() * 0.5, r.height() * 0.85)
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(4);
    let s = h.state();
    let saved = s.session.save_bytes(s.views[0].id).unwrap();
    let pdf = pdfcraft_cos::Document::open(saved).unwrap();
    let line = pdf
        .scan_objects()
        .find_map(|(_, object)| match object.as_ref() {
            pdfcraft_cos::Object::Dict(dict) => dict.get(b"PCByLine").and_then(pdfcraft_cos::Object::as_string).map(pdfcraft_cos::PdfString::to_text),
            _ => None,
        })
        .expect("placed custom stamp stores PCByLine in the PDF");
    assert!(line.starts_with("By Ada at "), "expanded stamp line: {line:?}");
    assert!(
        !line.contains("{name}") && !line.contains("{date}") && !line.contains("{time}"),
        "the saved stamp line must not contain unexpanded placeholders: {line:?}"
    );

    let doc = s.session.get(s.views[0].id).unwrap();
    let r = doc.info.annotations.iter().find(|a| a.subtype == "Stamp").expect("placed").rect;
    let aspect = (r[2] - r[0]) / (r[3] - r[1]);
    // A band under the 3:1 picture (so less wide than 3:1), at least as wide as the picture.
    assert!(aspect > 3.0 * (1.0 - 0.22) - 0.05 && aspect < 3.0 - 0.05, "a band under the 3:1 picture: {r:?}");
    let mut again = crate::control::new_app();
    again.apply_settings(&s.settings_snapshot());
    assert_eq!(again.custom_stamps[0].line, s.custom_stamps[0].line, "kept with the library");
}

#[test]
fn enter_chooses_and_places_a_focused_custom_stamp() {
    enter_places_focused_stamp(true);
}

#[test]
fn enter_chooses_and_places_a_focused_builtin_stamp() {
    enter_places_focused_stamp(false);
}

fn enter_places_focused_stamp(custom: bool) {
    use crate::support::input::one_frame;

    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 1600.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
        app.set_option(&cc.egui_ctx, "zoom", "100").unwrap();
        app
    });
    h.run_steps(6);
    assert!(h.execute("comment.stamp"));
    h.run_steps(2);

    let (label, tool) = if custom {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(60, 20, image::Rgb([20, 120, 220]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().start_custom_stamp(&ctx, "keyboard-stamp.png".into(), png);
        h.run_steps(2);
        h.get_by_label("OK").click();
        h.run_steps(2);
        ("keyboard-stamp", QuickTool::CustomStamp(0))
    } else {
        h.get_all_by_label("APPROVED").next().expect("built-in dynamic stamp").click();
        h.run_steps(2);
        ("APPROVED", QuickTool::Stamp(pdfcraft_engine::StampKind::DynApproved))
    };
    assert_eq!(h.state().quick_tool, tool);

    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let first = page.min + egui::vec2(page.width() * 0.35, page.height() * 0.85);
    let second = page.min + egui::vec2(page.width() * 0.68, page.height() * 0.85);
    let click = |h: &mut Harness<'_, pdfcraft_ui_egui::PdfCraftApp>, pos| {
        one_frame(h, [egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            one_frame(h, [egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        h.run_steps(4);
    };
    let stamp_count = |h: &Harness<'_, pdfcraft_ui_egui::PdfCraftApp>| {
        let app = h.state();
        let doc = app.session.get(app.views[0].id).unwrap();
        doc.info.annotations.iter().filter(|a| a.subtype == "Stamp").count()
    };
    click(&mut h, first);
    assert_eq!(stamp_count(&h), 1, "the first stamp was placed");
    assert_eq!(h.state().quick_tool, QuickTool::Select, "placing once clears the stamp selection");

    let key = |h: &mut Harness<'_, pdfcraft_ui_egui::PdfCraftApp>, key| {
        for pressed in [true, false] {
            one_frame(h, [egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE }]);
        }
    };
    key(&mut h, egui::Key::F6);
    // Move the focus lead to the row without making the selection that pointer choice or arrows can make.
    h.get_all_by_label(label).next().unwrap().focus();
    h.run_steps(2);
    let parent = if custom { "Custom stamps" } else { "Stamps" };
    assert!(
        h.get_by_label(parent).is_focused() || h.get_all_by_label(label).next().unwrap().is_focused(),
        "the keyboard focus is in the stamp collection"
    );
    assert_eq!(h.state().quick_tool, QuickTool::Select, "focusing a row does not choose it");
    key(&mut h, egui::Key::Enter);
    let chosen = h.state().quick_tool;
    click(&mut h, second);

    assert_eq!((chosen, stamp_count(&h)), (tool, 2), "Enter chooses the focused stamp and the next page click places it");
    assert_eq!(h.state().quick_tool, QuickTool::Select);
}

#[test]
fn custom_stamp_creation_refuses_restricted_pdfs_but_keeps_unrestricted_pdfs_and_images() {
    use crate::support::{dialog_open, shown_notice};
    use egui_kittest::kittest::Queryable;

    let source = crate::editing::encrypted(crate::support::fixtures::pdf_pages(1), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "destination.pdf", None, crate::support::fixtures::pdf_pages(1)).unwrap();
        app
    });
    h.run_steps(6);
    assert!(h.execute("comment.stamp"));
    let ctx = h.ctx.clone();
    h.state_mut().start_custom_stamp(&ctx, "restricted.pdf".into(), source);
    h.run_steps(2);
    assert!(h.state().custom_stamps.is_empty(), "a restricted PDF cannot enter the stamp library");
    assert!(!dialog_open(&h), "refusal happens before the Create Custom Stamp dialog opens");
    let notice = shown_notice(&h).expect("the user is told why this file cannot be a custom stamp");
    assert!(notice.contains("restricted.pdf"), "the notice names the source: {notice}");
    assert!(notice.to_lowercase().contains("security settings don't allow copying pages"), "the notice gives the placement restriction: {notice}");

    let add = |h: &mut Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, name: &str, bytes: Vec<u8>| {
        let ctx = h.ctx.clone();
        h.state_mut().start_custom_stamp(&ctx, name.into(), bytes);
        h.run_steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Create Custom Stamp");
        h.get_by_label("OK").click();
        h.run_steps(2);
    };

    add(&mut h, "allowed.pdf", crate::support::fixtures::pdf_pages(1));
    assert_eq!(h.state().custom_stamps.len(), 1, "an unrestricted PDF still reaches the library");

    let mut png = Vec::new();
    image::RgbImage::from_pixel(24, 12, image::Rgb([40, 100, 180])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    add(&mut h, "image.png", png);
    assert_eq!(h.state().custom_stamps.len(), 2, "an image still reaches the library");
}

/// A harness on a document with one custom stamp, "logo", a 60 × 20 picture, chosen in the open stamps palette;
/// tall enough that the palette shows the custom stamps, which it lists last.
fn with_logo_stamp() -> Harness<'static, pdfcraft_ui_egui::PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 1700.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    h.run_steps(6);
    assert!(h.execute("comment.stamp"));
    h.run_steps(2);
    let mut png = Vec::new();
    image::RgbImage::from_pixel(60, 20, image::Rgb([20, 120, 220])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().start_custom_stamp(&ctx, "logo.png".into(), png);
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::CustomStamp(0));
    h
}

/// The middle of the left part of the palette row named `label`.
fn row(h: &Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, label: &str) -> egui::Pos2 {
    let rect = h
        .get_by(|node| {
            node.role() == egui::accesskit::Role::ListItem && node.label().is_some_and(|text| text.starts_with(label)) && !node.is_hidden()
        })
        .rect();
    egui::pos2(rect.left() + rect.width() * 0.25, rect.center().y)
}

/// The point at `x`, `y` (fractions of the page) on the first page on screen.
fn on_page(h: &Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, x: f32, y: f32) -> egui::Pos2 {
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    r.min + egui::vec2(r.width() * x, r.height() * y)
}

fn click(h: &mut Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, p: egui::Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(4);
}

/// The placed stamps' rects, in the order they were added.
fn stamp_rects(h: &Harness<'static, pdfcraft_ui_egui::PdfCraftApp>) -> Vec<[f32; 4]> {
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    doc.info.annotations.iter().filter(|a| a.subtype == "Stamp").map(|a| a.rect).collect()
}

/// #342: a custom stamp with a saved size is placed at that size, keeping its shape, by a click and by a drag from the
/// palette onto the page; the size is kept with the library.
#[test]
fn a_saved_size_places_custom_stamps_at_it_by_click_and_by_drag() {
    let mut h = with_logo_stamp();
    // Natural size first, to compare with.
    let p = on_page(&h, 0.3, 0.2);
    click(&mut h, p);
    // A box wider than the picture's natural size, and square: the 3:1 picture fills its width.
    h.state_mut().custom_stamps[0].size = Some([150.0, 150.0]);
    h.state_mut().quick_tool = QuickTool::CustomStamp(0);
    h.run_steps(2);
    let p = on_page(&h, 0.5, 0.5);
    click(&mut h, p);
    // Dragged from the palette onto the page.
    let row = row(&h, "logo");
    let target = on_page(&h, 0.5, 0.8);
    h.hover_at(row);
    h.run_steps(1);
    h.drag_at(row);
    h.run_steps(2);
    for step in 1..=8 {
        h.hover_at(row + (target - row) * (step as f32 / 8.0));
        h.run_steps(1);
    }
    h.drop_at(target);
    h.run_steps(4);

    let rects = stamp_rects(&h);
    assert_eq!(rects.len(), 3, "a click at natural size, a click and a drop at the saved size: {rects:?}");
    let size = |r: &[f32; 4]| ((r[2] - r[0]).abs(), (r[3] - r[1]).abs());
    let (natural, clicked, dropped) = (size(&rects[0]), size(&rects[1]), size(&rects[2]));
    assert!(clicked.0 > natural.0 + 1.0, "the saved size is wider than the natural one: {natural:?} {clicked:?}");
    assert!((clicked.0 - 150.0).abs() < 0.5 && clicked.1 < 150.0, "fits inside the saved size, filling its width: {clicked:?}");
    assert!(((clicked.0 / clicked.1) - 3.0).abs() < 0.05, "keeps the picture's shape: {clicked:?}");
    assert!((dropped.0 - clicked.0).abs() < 0.5 && (dropped.1 - clicked.1).abs() < 0.5, "a drop places it as a click does: {dropped:?}");
    let target_doc_y = rects[2][1].max(rects[2][3]);
    assert!(target_doc_y < rects[1][1].min(rects[1][3]), "the drop lands where it is dropped, below the click: {rects:?}");

    let saved = h.state().settings_snapshot();
    let mut again = crate::control::new_app();
    again.apply_settings(&saved);
    assert_eq!(again.custom_stamps[0].size, Some([150.0, 150.0]), "kept with the library");
}

/// #342: a placed and resized stamp gives its size to the library stamp ("Use the selected stamp's size"), and
/// "Place at natural size" forgets it.
#[test]
fn the_selected_stamps_size_becomes_the_saved_size() {
    let mut h = with_logo_stamp();
    let p = on_page(&h, 0.5, 0.5);
    click(&mut h, p);
    // Select the placed stamp.
    click(&mut h, p);
    let placed = stamp_rects(&h)[0];
    right_click(&mut h, "logo");
    h.get_by_label("Use the selected stamp's size").click();
    h.run_steps(2);
    let size = h.state().custom_stamps[0].size.expect("the selected stamp's size is saved");
    assert!(((size[0] as f32) - (placed[2] - placed[0]).abs()).abs() < 0.5 && ((size[1] as f32) - (placed[3] - placed[1]).abs()).abs() < 0.5);
    right_click(&mut h, "logo");
    h.get_by_label("Place at natural size").click();
    h.run_steps(2);
    assert_eq!(h.state().custom_stamps[0].size, None);
}

fn right_click(h: &mut Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, label: &str) {
    let at = row(h, label);
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
}
