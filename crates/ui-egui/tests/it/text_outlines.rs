//! Preferences ▸ Show text block outlines (#11948): which closed paragraphs Edit text & images frames.

use egui::{Pos2, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{PdfCraftApp, TextOutlines};

/// Two paragraphs far apart on a 300 × 300 pt page.
const PDF: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 4 0 R >> >> >> endobj
4 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
5 0 obj << /Length 70 >>
stream
BT /F1 24 Tf 20 220 Td (Top) Tj ET BT /F1 24 Tf 20 120 Td (Bottom) Tj ET
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF";

type H = Harness<'static, PdfCraftApp>;

/// Edit text & images on [`PDF`] with the saved choice `outlines`, and the two paragraphs' boxes on screen.
fn editing(outlines: TextOutlines) -> (H, [Rect; 2]) {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        // The choice goes through the saved settings, as it does over a restart.
        let mut before = crate::control::new_app();
        before.text_outlines = outlines;
        let mut app = crate::control::new_app();
        app.apply_settings(&before.settings_snapshot());
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "two.pdf", None, PDF.to_vec()).expect("opens");
        app
    });
    h.run_steps(4);
    assert!(crate::support::AppHarness::execute(&mut h, "edit.edit_text"));
    h.run_steps(2);
    let page = h.state().views[0].page_screen_rect(0).expect("on screen");
    let k = page.width() / 300.0;
    let mut blocks = h.state().session.get(h.state().views[0].id).unwrap().text_blocks(0);
    blocks.sort_by(|a, b| b.rect[1].total_cmp(&a.rect[1]));
    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Top", "Bottom"]);
    let screen = |i: usize| {
        let [x0, y0, x1, y1] = blocks[i].rect.map(|v| v as f32 * k);
        Rect::from_min_max(egui::pos2(page.left() + x0, page.top() + page.width() - y1), egui::pos2(page.left() + x1, page.top() + page.width() - y0))
    };
    let boxes = [screen(0), screen(1)];
    (h, boxes)
}

/// Whether a frame is drawn around the paragraph at `b`: a shape as wide as it that stays close to it.
fn framed(h: &H, b: Rect) -> bool {
    visible_shapes(h).any(|drawn| drawn.width() >= b.width() && b.expand(10.0).contains_rect(drawn))
}

/// The bounds of every shape but text, cut to the part its clip lets show.
fn visible_shapes(h: &H) -> impl Iterator<Item = Rect> {
    let shapes = h.output().shapes.iter().filter(|s| !matches!(s.shape, egui::Shape::Text(_)));
    shapes.map(|s| s.shape.visual_bounding_rect().intersect(s.clip_rect)).filter(|drawn| drawn.is_positive())
}

fn hover(h: &mut H, at: Pos2) {
    h.hover_at(at);
    h.run_steps(3);
}

fn click(h: &mut H, at: Pos2) {
    hover(h, at);
    h.drag_at(at);
    h.run_steps(1);
    h.drop_at(at);
    h.run_steps(4);
}

fn open_text(h: &H) -> Option<String> {
    h.state().views[0].session.line_editor.as_ref().map(|e| e.text.clone())
}

#[test]
fn the_outlines_preference_picks_the_framed_paragraphs_and_leaves_all_editable() {
    for (outlines, away, over) in [
        (TextOutlines::Always, [true, true], [true, true]),
        (TextOutlines::Hover, [false, false], [false, true]),
        (TextOutlines::Selected, [false, false], [false, false]),
    ] {
        let (mut h, [top, bottom]) = editing(outlines);
        let frames = |h: &H| [framed(h, top), framed(h, bottom)];
        hover(&mut h, egui::pos2(top.right() + 100.0, (top.bottom() + bottom.top()) / 2.0));
        assert_eq!(frames(&h), away, "{outlines:?}: the pointer on no paragraph");
        hover(&mut h, bottom.center());
        assert_eq!(frames(&h), over, "{outlines:?}: the pointer on the bottom paragraph");

        click(&mut h, bottom.center());
        assert_eq!(open_text(&h).as_deref(), Some("Bottom"), "{outlines:?}: a click opens the paragraph");
        assert!(framed(&h, bottom), "{outlines:?}: the open paragraph has its frame");

        // The next paragraph is found and opened the same way while this one is open.
        hover(&mut h, top.center());
        assert_eq!(framed(&h, top), outlines != TextOutlines::Selected, "{outlines:?}: the pointer on the top paragraph");
        click(&mut h, top.center());
        assert_eq!(open_text(&h).as_deref(), Some("Top"), "{outlines:?}: a click opens the other paragraph");
    }
}

#[test]
fn selected_paragraphs_keep_a_frame_when_the_others_have_none() {
    for outlines in [TextOutlines::Hover, TextOutlines::Selected] {
        let (mut h, [top, bottom]) = editing(outlines);
        let round_both = |h: &H| {
            let both = top.union(bottom);
            visible_shapes(h).any(|drawn| drawn.contains_rect(both.shrink(5.0)) && both.expand(10.0).contains_rect(drawn))
        };
        click(&mut h, bottom.center());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert_eq!(open_text(&h), None, "{outlines:?}: Escape closes the paragraph and selects it");
        hover(&mut h, egui::pos2(top.right() + 100.0, (top.bottom() + bottom.top()) / 2.0));
        assert_eq!([framed(&h, top), framed(&h, bottom)], [false, true], "{outlines:?}: the pointer on no paragraph");
        hover(&mut h, bottom.center());
        assert!(framed(&h, bottom), "{outlines:?}: the pointer on the selected paragraph");
        assert!(!round_both(&h), "{outlines:?}: one paragraph has no frame for several");

        // Shift and a click add the other one.
        hover(&mut h, top.center());
        for pressed in [true, false] {
            let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::SHIFT);
            h.event(egui::Event::PointerButton { pos: top.center(), button, pressed, modifiers });
            h.run_steps(2);
        }
        assert_eq!([framed(&h, top), framed(&h, bottom)], [true, true], "{outlines:?}: both selected");
        assert!(round_both(&h), "{outlines:?}: a frame round both");
    }
}

#[test]
fn add_text_opens_a_paragraph_that_has_no_outline() {
    let (mut h, [_, bottom]) = editing(TextOutlines::Selected);
    h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::AddText;
    h.run_steps(2);
    click(&mut h, bottom.center());
    assert_eq!(open_text(&h).as_deref(), Some("Bottom"));
}

#[test]
fn a_control_change_survives_ok_in_preferences_opened_before_it() {
    let (mut h, _) = editing(TextOutlines::Always);
    h.state_mut().open_preferences();
    h.run_steps(4);
    crate::support::AppHarness::set_option(&mut h, "text-outlines", "selected").unwrap();
    h.run_steps(2);
    // Another edit, so that OK writes the whole draft back.
    crate::support::preferences_page(&mut h, "Documents and view");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Show form field reminder").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert!(!h.state().show_form_field_reminder, "OK takes the other edit");
    assert_eq!(h.state().text_outlines, TextOutlines::Selected);
}
