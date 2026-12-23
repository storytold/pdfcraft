//! Measuring one distance after another: a finished one stays on screen, and the next starts at once.

use crate::support;
use crate::support::AppHarness as _;
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;

/// A one-page PDF whose catalog keeps a stream of `padding` bytes, which says nothing about the page.
fn sheet(padding: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /PCPad 4 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
"
    .to_vec();
    bytes.extend(format!("4 0 obj << /Length {padding} >> stream\n").bytes());
    bytes.extend(std::iter::repeat_n(b'x', padding));
    bytes.extend(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF");
    bytes
}

/// The Distance tool over `bytes`, with jobs (page renders and snapping reads) that wait for the test.
fn measuring(bytes: Vec<u8>) -> (Harness<'static, PdfCraftApp>, std::sync::Arc<craft::host::ManualJobs>) {
    let (app, jobs) = crate::control::app_with_manual_jobs();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = app;
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "sheet.pdf", None, bytes).unwrap();
        app.set_option(&cc.egui_ctx, "left", "closed").unwrap();
        app.set_option(&cc.egui_ctx, "quick", "measure-distance").unwrap();
        app
    });
    h.run_steps(5);
    support::settle_held(&mut h, &jobs);
    (h, jobs)
}

/// The point of page 1 at the fractions `(x, y)` of it.
fn on_page(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> egui::Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    r.left_top() + r.size() * egui::vec2(x, y)
}

fn click(h: &mut Harness<'static, PdfCraftApp>, p: egui::Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p); // press
    h.run_steps(1);
    h.drop_at(p); // release
    h.run_steps(1);
}

/// Whether the last frame painted a line from `a` to `b`.
fn line_painted(h: &Harness<'static, PdfCraftApp>, a: egui::Pos2, b: egui::Pos2) -> bool {
    fn walk(shape: &egui::Shape, a: egui::Pos2, b: egui::Pos2) -> bool {
        let joins = |p: egui::Pos2, q: egui::Pos2| p.distance(a) < 1.5 && q.distance(b) < 1.5;
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| walk(s, a, b)),
            egui::Shape::LineSegment { points: [p, q], .. } => joins(*p, *q),
            egui::Shape::Path(path) => matches!(path.points[..], [p, .., q] if joins(p, q)),
            _ => false,
        }
    }
    h.output().shapes.iter().any(|s| walk(&s.shape, a, b))
}

fn saved(h: &Harness<'static, PdfCraftApp>) -> usize {
    h.state().session.get(h.state().views[0].id).unwrap().info.annotations.len()
}

/// A finished measurement stays drawn from its points until the page's picture shows it, then the picture alone does.
#[test]
fn a_finished_measurement_stays_drawn_until_the_page_picture_has_it() {
    let (mut h, jobs) = measuring(sheet(0));
    let (a, b) = (on_page(&h, 0.25, 0.25), on_page(&h, 0.6, 0.4));
    click(&mut h, a);
    click(&mut h, b);
    // Away from the end, so the line to the pointer isn't taken for it.
    h.hover_at(on_page(&h, 0.8, 0.8));
    for frame in 0..6 {
        h.run_steps(1);
        assert!(line_painted(&h, a, b), "still drawn in frame {frame} after the last click");
    }
    assert_eq!(saved(&h), 1);
    support::settle_held(&mut h, &jobs);
    assert!(support::step_until(&mut h, |h| !line_painted(h, a, b)), "the page's picture draws it now");

    // Another tool taken up before the picture arrives leaves it drawn; hidden comments take it off the page.
    let (e, f) = (on_page(&h, 0.2, 0.2), on_page(&h, 0.5, 0.26));
    click(&mut h, e);
    click(&mut h, f);
    h.set_option("quick", "select").unwrap();
    h.run_steps(3);
    // (The Measure panel is gone with its tool, which moves the page.)
    let (e, f) = (on_page(&h, 0.2, 0.2), on_page(&h, 0.5, 0.26));
    assert!(line_painted(&h, e, f), "still drawn under the Select tool");
    h.state_mut().run_command(&egui::Context::default(), "comment.hide_all");
    h.run_steps(2);
    assert!(!line_painted(&h, e, f), "not drawn while comments are hidden");
    h.state_mut().run_command(&egui::Context::default(), "comment.hide_all");
    h.run_steps(2);
    assert!(line_painted(&h, e, f), "drawn again once comments show, before the page is drawn again");
    support::settle_held(&mut h, &jobs);
    h.set_option("quick", "measure-distance").unwrap();
    h.run_steps(2);

    // Undone before its picture arrives, it leaves nothing behind.
    let (c, d) = (on_page(&h, 0.3, 0.3), on_page(&h, 0.5, 0.36));
    click(&mut h, c);
    click(&mut h, d);
    h.run_steps(1);
    assert!(line_painted(&h, c, d));
    h.state_mut().run_command(&egui::Context::default(), "edit.undo");
    h.run_steps(3);
    assert!(!line_painted(&h, c, d), "undo takes the drawn line with it");
}

/// Saving a measurement leaves the drawing as it was: on a large file, whose snapping geometry takes a while to read,
/// the next measurement starts at once instead of waiting for the same drawing to be read again.
#[test]
fn the_next_measurement_does_not_wait_for_the_drawing_to_be_read_again() {
    let (mut h, jobs) = measuring(sheet(9 * 1024 * 1024));
    let first = on_page(&h, 0.25, 0.25);
    h.hover_at(first);
    h.run_steps(2);
    let read = support::step_until(&mut h, |h| {
        jobs.run_all();
        click(h, first);
        !h.state().views[0].session.measure.points.is_empty()
    });
    assert!(read, "the drawing is read, and the first point placed");
    let second = on_page(&h, 0.6, 0.4);
    click(&mut h, second);
    h.run_steps(2);
    assert_eq!(saved(&h), 1);
    let third = on_page(&h, 0.3, 0.35);
    click(&mut h, third);
    assert_eq!(h.state().views[0].session.measure.points.len(), 1, "the next click places a point");
}
