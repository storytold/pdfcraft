//! The overprint preview switch in Use print production, its command, and the Preferences choice
//! of which files open with it.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::OverprintDefault;
use pdfcraft_ui_egui::{LeftPanel, Mode, PdfCraftApp};

const PLAIN: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// The same page with a PDF/X output intent.
const PDFX: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Synthetic) >>] >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A PDF/X page whose second square overprints the first: cyan under magenta.
const OVERLAP: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Synthetic) >>] >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> >> /Contents 4 0 R >> endobj
4 0 obj << /Length 67 >>
stream
1 0 0 0 k 40 60 140 140 re f /GS1 gs 0 1 0 0 k 120 100 140 140 re f
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF";

type H = Harness<'static, PdfCraftApp>;

fn harness(pdf: Option<&'static [u8]>, default: Option<OverprintDefault>) -> H {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        if let Some(default) = default {
            app.session.set_overprint_default(default);
        }
        if let Some(pdf) = pdf {
            app.open_bytes(&ctx, "p.pdf", None, pdf.to_vec()).expect("opens");
        }
        app
    });
    h.run_steps(4);
    h
}

fn on(h: &H) -> Option<bool> {
    let s = h.state();
    s.session.overprint_preview(s.views.first()?.id)
}

fn show_group(h: &mut H) {
    h.state_mut().mode = Mode::AllTools;
    h.state_mut().left = LeftPanel::Tool("print_production");
    h.run_steps(3);
}

#[test]
fn the_switch_in_print_production_turns_the_preview_on_and_off() {
    let mut h = harness(Some(PLAIN), None);
    assert_eq!(on(&h), Some(false), "a plain file opens without it");
    show_group(&mut h);
    let checkbox = egui::accesskit::Role::CheckBox;
    h.get_by_role_and_label(checkbox, "Overprint preview").click();
    h.run_steps(3);
    assert_eq!(on(&h), Some(true));
    h.get_by_role_and_label(checkbox, "Overprint preview").click();
    h.run_steps(3);
    assert_eq!(on(&h), Some(false));
}

#[test]
fn the_switch_shows_the_state_a_pdfx_file_opens_with() {
    let mut h = harness(Some(PDFX), Some(OverprintDefault::PdfX));
    assert_eq!(on(&h), Some(true));
    show_group(&mut h);
    let node = h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Overprint preview");
    assert_eq!(node.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the checkbox exposes its state");
}

#[test]
fn the_switch_needs_a_document() {
    let mut empty = harness(None, None);
    show_group(&mut empty);
    let node = empty.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Overprint preview");
    assert!(node.accesskit_node().is_disabled(), "nothing to switch without a document");
}

#[test]
fn the_preferences_choice_decides_which_files_open_with_the_preview() {
    for (choice, plain, pdfx) in [("Always", true, true), ("Never", false, false), ("For PDF/X files", false, true)] {
        let mut h = harness(None, Some(OverprintDefault::Always));
        h.state_mut().open_preferences();
        h.run_steps(4);
        crate::support::preferences_page(&mut h, "Documents and view");
        crate::preferences::choose(&mut h, "Show overprint preview", choice);
        crate::preferences::click(&mut h, "OK");
        let ctx = h.ctx.clone();
        let open = |h: &mut H, pdf: &'static [u8]| {
            h.state_mut().open_bytes(&ctx, "p.pdf", None, pdf.to_vec()).expect("opens");
            let s = h.state();
            s.session.overprint_preview(s.views.last().unwrap().id)
        };
        assert_eq!(open(&mut h, PLAIN), Some(plain), "{choice}: a plain file");
        assert_eq!(open(&mut h, PDFX), Some(pdfx), "{choice}: a PDF/X file");
    }
}

#[test]
fn the_choice_is_remembered_and_a_damaged_one_is_ignored() {
    let mut h = harness(None, Some(OverprintDefault::Never));
    let saved = h.state().settings_snapshot();
    let mut next = crate::control::new_app();
    assert_eq!(next.session.overprint_default(), OverprintDefault::Never, "a fresh install opens no file with it");
    next.apply_settings(&saved);
    assert_eq!(next.session.overprint_default(), OverprintDefault::Never, "the choice survives a restart");

    let mut damaged = saved;
    damaged.behavior.overprint_preview = Some("sometimes".to_owned());
    next.apply_settings(&damaged);
    assert_eq!(next.session.overprint_default(), OverprintDefault::Never, "an unknown name leaves the choice as it was");
    h.run_steps(1);
}

/// Pixels the page view draws in the dark blue that cyan and magenta make where they overprint.
fn mixed_pixels(h: &mut H) -> usize {
    h.run_steps(6);
    crate::support::settle(h);
    h.run_steps(6);
    let image = h.render().expect("renders");
    image.pixels().filter(|p| p.0[0] < 100 && p.0[1] < 90 && p.0[2] > 100).count()
}

#[test]
fn the_page_view_draws_overlapping_inks_mixed_only_while_the_preview_is_on() {
    let _gpu = crate::gpu();
    let mut h = harness(Some(OVERLAP), Some(OverprintDefault::PdfX));
    assert!(mixed_pixels(&mut h) > 1000, "a PDF/X file opens with the overlap mixed");
    show_group(&mut h);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Overprint preview").click();
    h.run_steps(3);
    // The anti-aliased edge between the squares blends a few pixels either way.
    assert!(mixed_pixels(&mut h) < 100, "switched off, the overlap is the top ink alone");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Overprint preview").click();
    h.run_steps(3);
    assert!(mixed_pixels(&mut h) > 1000, "switched on again, the overlap mixes again");
}

/// View ▸ Page display runs the command, and so does the registry route the palette and `ui.command` take.
#[test]
fn view_page_display_switches_the_preview() {
    let entry = pdfcraft_engine::commands::COMMANDS.iter().find(|c| c.id == "view.overprint_preview");
    assert!(entry.is_some(), "the registry lists the command, which puts it in the palette");
    let mut h = harness(Some(PLAIN), None);
    assert_eq!(on(&h), Some(false));
    crate::support::open_menu(&mut h, "View");
    h.run_steps(2);
    crate::support::menu_row(&h, "Page display").hover();
    h.run_steps(3);
    let row = egui::accesskit::Role::MenuItemCheckBox;
    let node = h.get_by_role_and_label(row, "Overprint preview");
    assert_eq!(node.accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "the entry shows it off");
    node.click();
    h.run_steps(3);
    assert_eq!(on(&h), Some(true), "the menu entry turns the preview on");
    let ctx = h.ctx.clone();
    assert!(h.state_mut().execute(&ctx, "view.overprint_preview"), "the palette's and ui.command's route runs it");
    assert_eq!(on(&h), Some(false));
}

/// [`OVERLAP`] with `a` shown at its bottom left in a Type 3 font that has no `/Widths`: a
/// benign condition the renderer reports.
fn overlap_with_type3() -> &'static [u8] {
    let content = "1 0 0 0 k 40 60 140 140 re f /GS1 gs 0 1 0 0 k 120 100 140 140 re f 0 0 0 1 k BT /F1 20 Tf 5 5 Td (a) Tj ET";
    let glyph = "500 0 0 0 400 400 d1 0 0 400 400 re f";
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Synthetic) >>] >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> \
         /Font << /F1 5 0 R >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /a 6 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> >> endobj\n\
         6 0 obj << /Length {} >> stream\n{glyph}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len(),
        glyph.len()
    );
    Box::leak(pdf.into_bytes().into_boxed_slice())
}

/// A page drawn ink by ink shows the same render warnings as a page drawn the usual way (the
/// whole-page raster speaks for the page, in both modes; a tile never does).
#[test]
fn a_page_drawn_with_the_preview_still_shows_its_render_warnings() {
    let _gpu = crate::gpu();
    let mut h = harness(Some(overlap_with_type3()), Some(OverprintDefault::PdfX));
    assert_eq!(on(&h), Some(true), "a PDF/X file opens with the preview");
    assert!(mixed_pixels(&mut h) > 1000, "the page is drawn ink by ink");
    h.get_by_label_contains("a Type 3 font has no widths");
}
