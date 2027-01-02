//! The mark a page draws on a 3D annotation: its outline always, and its title and notice only while the reader points at
//! the part of the model that shows.

use egui::{Key, Modifiers, Pos2, Rect, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable as _};
use pdfcraft_ui_egui::PdfCraftApp;

use crate::support::AppHarness as _;

const NOTICE: &str = "Click with the Select tool to show it";

/// One 300×400 pt page whose only content is a PRC model in `rect` (PDF user space), its poster blank.
fn model_pdf(rect: [i32; 4]) -> Vec<u8> {
    let [x0, y0, x1, y1] = rect;
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Annots [4 0 R] >> endobj
4 0 obj << /Type /Annot /Subtype /3D /Rect [{x0} {y0} {x1} {y1}] /3DD 5 0 R >> endobj
5 0 obj << /Type /3D /Subtype /PRC /Length 3 >> stream
PRC
endstream endobj
trailer << /Root 1 0 R >>
%%EOF"
    )
    .into_bytes()
}

/// The page with its model in `rect`, at `zoom` percent, beside no panels.
fn harness(rect: [i32; 4], zoom: &'static str) -> Harness<'static, PdfCraftApp> {
    opened(model_pdf(rect), zoom)
}

/// `pdf`, of one model, at `zoom` percent, beside no panels.
fn opened(pdf: Vec<u8>, zoom: &'static str) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_step_dt(0.25).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let ctx = egui::Context::default();
        let mut app = crate::control::new_app();
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "model.pdf", None, pdf).expect("opens");
        for (key, value) in [("left", "closed"), ("panel", "none"), ("zoom", zoom)] {
            app.set_option(&ctx, key, value).unwrap();
        }
        app
    });
    h.run_steps(8);
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.get(id).unwrap().info.annots_3d.len(), 1, "the model is read");
    h
}

fn page(h: &Harness<'static, PdfCraftApp>) -> Rect {
    h.state().views[0].page_screen_rect(0).expect("the page is laid out")
}

/// Where the PDF user-space point (`x`, `y`) of the page is on screen.
fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let page = page(h);
    pos2(page.min.x + x / 300.0 * page.width(), page.min.y + (400.0 - y) / 400.0 * page.height())
}

/// Moves the pointer to `to` and lets the page draw.
fn point(h: &mut Harness<'static, PdfCraftApp>, to: Pos2) {
    h.hover_at(to);
    h.run_steps(2);
}

/// The notice as drawn: where its ink is, and what it is clipped to. The text may be elided, so its start is matched.
fn notice(h: &Harness<'static, PdfCraftApp>) -> Option<(Rect, Rect)> {
    h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.job.text == NOTICE => Some((t.visual_bounding_rect(), s.clip_rect)),
        _ => None,
    })
}

/// The notice shows, whole: its ink lies inside its clip and inside `area`.
#[track_caller]
fn assert_shown_in(h: &Harness<'static, PdfCraftApp>, area: Rect) {
    let (ink, clip) = notice(h).expect("the notice shows");
    assert!(ink.is_positive() && clip.contains_rect(ink) && area.contains_rect(ink), "{ink:?} in {area:?}, clip {clip:?}");
}

#[test]
fn a_model_says_what_it_holds_while_the_pointer_is_over_it() {
    let mut h = harness([50, 100, 250, 300], "100");
    assert!(notice(&h).is_none(), "nothing over the poster without the pointer");
    let model = Rect::from_two_pos(at(&h, 50.0, 100.0), at(&h, 250.0, 300.0));
    let to = at(&h, 60.0, 290.0);
    point(&mut h, to);
    assert_shown_in(&h, model);
    let to = at(&h, 20.0, 20.0);
    point(&mut h, to);
    assert!(notice(&h).is_none(), "gone once the pointer leaves the model for the page");
}

/// A model that reaches past its page shows its text in the part on the page, and only that part answers the pointer.
#[test]
fn a_model_cut_by_its_page_puts_its_text_in_the_part_that_shows() {
    let mut h = harness([100, 100, 900, 300], "100");
    let to = at(&h, 200.0, 200.0);
    point(&mut h, to);
    let shows = Rect::from_two_pos(at(&h, 100.0, 100.0), at(&h, 300.0, 300.0));
    assert_shown_in(&h, shows);
    let to = at(&h, 320.0, 200.0);
    point(&mut h, to);
    assert!(notice(&h).is_none(), "the model's box off the page takes no pointer");

    // Too little of it shows for text, however large its box.
    let mut h = harness([260, 100, 900, 300], "100");
    let to = at(&h, 280.0, 200.0);
    point(&mut h, to);
    assert!(notice(&h).is_none(), "no text cut to a sliver");
}

/// Zoomed in so far that the model fills the view and more, its text is in the view, not at the model's own middle.
#[test]
fn a_model_cut_by_the_view_puts_its_text_in_the_view() {
    let mut h = harness([0, 0, 300, 400], "800");
    let window = Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0));
    assert!(!window.contains(page(&h).center()), "the model's middle is out of view: {:?}", page(&h));
    point(&mut h, window.center());
    assert_shown_in(&h, window);
}

/// The command palette, and a menu opened over the model, are over the page: pointing at them is not pointing at the
/// model.
#[test]
fn a_covered_model_does_not_answer_the_pointer() {
    // Large enough that the menu lies over the model whichever way it opens.
    let mut h = harness([0, 0, 300, 400], "200");
    let to = pos2(page(&h).center().x, 450.0);
    point(&mut h, to);
    assert!(notice(&h).is_some(), "shown before anything covers it");
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run_steps(3);
    point(&mut h, to);
    assert!(notice(&h).is_none(), "the palette holds the window");
    h.key_press(Key::Escape);
    h.run_steps(3);
    point(&mut h, to);
    assert!(notice(&h).is_some(), "back once the palette closes");

    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    let on_menu = h.get_by_role_and_label(egui::accesskit::Role::MenuItem, "Document properties…").rect().center();
    assert!(page(&h).contains(on_menu), "the page's menu is over the model: {on_menu:?} in {:?}", page(&h));
    point(&mut h, on_menu);
    assert!(notice(&h).is_none(), "the menu is over the model there");
}

/// Full screen hides a pointer that keeps still, and the text goes with it until the pointer moves.
#[test]
fn a_pointer_full_screen_has_hidden_does_not_point_at_a_model() {
    let mut h = harness([0, 0, 300, 400], "100");
    assert!(h.execute("view.full_screen"));
    h.run_steps(8);
    assert!(h.state().full_screen(), "full screen");
    let to = at(&h, 150.0, 200.0);
    point(&mut h, to);
    assert!(notice(&h).is_some(), "shown while the pointer is out");
    // The pointer hides after three seconds; a step is a quarter of one.
    h.run_steps(14);
    assert!(notice(&h).is_none(), "hidden with the pointer");
    point(&mut h, to + vec2(12.0, 0.0));
    assert!(notice(&h).is_some(), "back once the pointer moves");
}

/// One triangle facing the reader, as `src/tools/model_view_tests.rs` has it.
const TRIANGLE: &str = "505243c91f0000c91f00000100000002000000030000000400000000000000000000000000000000000000010000000500000006000000070000000800000000000000060000006b0000009a000000a3000000ab000000cd000000d5000000dd000000e500000000000000505243c91f0000c91f0000050000000600000007000000080000000000000000000000000000000000000000000000789c63000000010001789c030000000001789c9b71c087758da2422b43084fe3140e038713464cd759381a162800006ed70828789c030000000001789c030000000001789c030000000001";

/// A poster with a black frame, as writers draw them, under a model shown on blue: nothing of the frame is left round the
/// picture, whichever way the view is turned and wherever the box's edges fall between the pixels.
#[test]
fn a_model_shown_covers_the_frame_of_its_poster() {
    let _gpu = crate::gpu();
    let frame = "0 0 0 RG 2 w 0 0 200 200 re S";
    let pdf = format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Annots [4 0 R] >> endobj
4 0 obj << /Type /Annot /Subtype /3D /F 4 /Rect [50 100 250 300] /3DD 5 0 R /3DA << /A /PO >> /AP << /N 6 0 R >>
/3DV << /Type /3DView /XN (Top) /C2W [1 0 0 0 1 0 0 0 -1 0 0 10] /CO 10 /P << /Subtype /O /OS 0.25 /OB /Min >> /BG << /C [0 0 1] >> >> >> endobj
5 0 obj << /Type /3D /Subtype /PRC /Filter /ASCIIHexDecode /Length {} >> stream
{TRIANGLE}>
endstream endobj
6 0 obj << /Type /XObject /Subtype /Form /BBox [0 0 200 200] /Length {} >> stream
{frame}
endstream endobj
trailer << /Root 1 0 R >>
%%EOF",
        TRIANGLE.len() + 1,
        frame.len()
    );
    let mut h = opened(pdf.into_bytes(), "100");
    for rotation in [0, 90, 180, 270] {
        for zoom in ["100", "113", "137"] {
            h.state_mut().views[0].view.rotation = rotation;
            h.set_option("zoom", zoom).unwrap();
            crate::support::settle(&mut h);
            h.run_steps(8);
            let pixels = h.render().unwrap();
            let on_page = page(&h);
            // The box is the page's middle whichever way it lies, 200 of its points wide and high.
            let scale = on_page.width() / if rotation % 180 == 0 { 300.0 } else { 400.0 };
            let (middle, half) = (on_page.center(), 100.0 * scale);
            let blue = |x: f32, y: f32| pixels.get_pixel(x as u32, y as u32).0;
            assert!(blue(middle.x - half * 0.9, middle.y - half * 0.9)[0] < 30, "{rotation} {zoom}: the model shows");
            for out in [vec2(1.0, 0.0), vec2(-1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, -1.0)] {
                // Off the middle, clear of the triangle.
                let edge = middle + out * half + out.rot90() * half * 0.9;
                for step in -3..=3 {
                    let at = edge + out * step as f32;
                    // Blue, the paper and any mix of them are full blue; the frame is not.
                    assert!(blue(at.x, at.y)[2] > 240, "{rotation} {zoom}: {out:?} {step}: {:?}", blue(at.x, at.y));
                }
            }
        }
    }
}
