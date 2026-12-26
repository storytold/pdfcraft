//! The Geospatial location tool reads a map page's latitude and longitude under the pointer,
//! keeps a clicked location in the Measure panel, and says when a page has no map.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

/// Page 1 is a map whose viewport, the whole 200 × 200 page, spans 34–35°N, 118–117°W in WGS 84;
/// page 2 is blank.
const MAP: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /VP [<< /Type /Viewport /Name (Quadrangle) /BBox [0 0 200 200]
  /Measure << /Type /Measure /Subtype /GEO /GPTS [34 -118 35 -118 35 -117 34 -117] /GCS << /Type /GEOGCS /EPSG 4326 >> >> >>] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::inline_app();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "map.pdf", None, MAP.to_vec()).unwrap();
        app
    });
    h.run_steps(4);
    h.set_option("zoom", "100").unwrap();
    h.run_steps(3);
    h
}

/// Run command `id` as the menus do.
fn run(h: &mut Harness<'static, PdfCraftApp>, id: &str) {
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, id);
}

#[test]
fn pointing_at_a_map_reads_and_keeps_its_latitude_and_longitude() {
    let mut h = harness();
    let doc = h.state().views[0].id;
    let generation = h.state().session.get(doc).unwrap().edit_generation();
    run(&mut h, "measure.geo");
    h.run_steps(3);
    assert!(h.query_by_label_contains("Coordinate system: WGS 84").is_some());
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    // Three quarters across and a quarter down the page: 34.75°N, 117.25°W.
    let at = page.min + egui::vec2(page.width() * 0.75, page.height() * 0.25);
    h.hover_at(at);
    h.run_steps(3);
    let location = h.state().views[0].session.measure.location.clone().expect("a location under the pointer");
    assert!((location.lat - 34.75).abs() < 0.01 && (location.lon + 117.25).abs() < 0.01, "{location:?}");
    assert!(h.query_by_label_contains(&location.dms).is_some(), "the panel shows {}", location.dms);
    assert!(h.state().views[0].session.measure.pinned.is_none());
    // Beside the pointer, both forms, one under the other.
    let (dms, decimal) = (on_page_plates(&h, &location.dms), on_page_plates(&h, &location.decimal));
    assert!(!dms.is_empty() && !decimal.is_empty(), "{:?}", painted_text(&h));
    assert!(dms.iter().all(|a| decimal.iter().all(|b| !a.intersects(*b))), "{dms:?} overlaps {decimal:?}");

    // A click keeps it.
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);
    let pinned = h.state().views[0].session.measure.pinned.clone().expect("a kept location");
    assert_eq!(pinned.decimal, location.decimal);
    assert!(h.query_by_label_contains("Kept location").is_some());

    // Off the page, the pointer has no location, and the kept one stays.
    h.hover_at(page.max + egui::vec2(40.0, 40.0));
    h.run_steps(3);
    assert!(h.query_by_label_contains(&location.dms).is_some(), "only the kept location is shown");
    assert_eq!(h.state().views[0].session.measure.pinned, Some(pinned));

    // The tool reads the page; it doesn't add anything to it.
    assert_eq!(h.state().session.get(doc).unwrap().edit_generation(), generation);
}

#[test]
fn a_page_without_a_map_says_so() {
    let mut h = harness();
    h.state_mut().views[0].go_to_page(1);
    run(&mut h, "measure.geo");
    h.run_steps(3);
    assert!(h.query_by_label("This page has no geospatial information.").is_some());
}

#[test]
fn a_kept_location_stays_to_copy_on_a_page_without_a_map() {
    let mut h = harness();
    run(&mut h, "measure.geo");
    h.run_steps(3);
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let at = page.center();
    h.hover_at(at);
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);
    assert!(h.state().views[0].session.measure.pinned.is_some());
    // Another tool, on the blank page: the kept location is still there to copy.
    run(&mut h, "measure.distance");
    h.state_mut().views[0].go_to_page(1);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Kept location").is_some());
    assert!(h.query_by_label("Copy").is_some());
}

/// The text painted in the last frame, with where, and the filled rectangles.
fn painted(h: &Harness<'static, PdfCraftApp>) -> (Vec<(String, egui::Rect)>, Vec<egui::Rect>) {
    fn walk(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>, rects: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts, rects)),
            egui::Shape::Text(text) => texts.push((text.galley.text().to_string(), text.visual_bounding_rect())),
            egui::Shape::Rect(rect) if rect.fill.a() > 0 => rects.push(rect.rect),
            _ => {}
        }
    }
    let (mut texts, mut rects) = (Vec::new(), Vec::new());
    h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut texts, &mut rects));
    (texts, rects)
}

fn painted_text(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    painted(h).0.into_iter().map(|(text, _)| text).collect()
}

/// Where `text` is painted from a point on the page (not in the panel), each on a small plate it
/// fits inside.
fn on_page_plates(h: &Harness<'static, PdfCraftApp>, text: &str) -> Vec<egui::Rect> {
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let (texts, rects) = painted(h);
    let found: Vec<egui::Rect> = texts.into_iter().filter(|(t, at)| t == text && page.contains(at.left_top())).map(|(_, at)| at).collect();
    for at in &found {
        let small = |r: &&egui::Rect| r.area() < page.area() / 4.0;
        assert!(rects.iter().filter(small).any(|r| r.expand(0.5).contains_rect(*at)), "{text:?} at {at:?} spills off its plate");
    }
    found
}

/// Press and release the primary button at `at`.
fn click(h: &mut Harness<'static, PdfCraftApp>, at: egui::Pos2) {
    h.hover_at(at);
    h.run_steps(2);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(3);
}

#[test]
fn a_distance_on_a_map_is_read_on_the_ground_and_not_saved() {
    let mut h = harness();
    let doc = h.state().views[0].id;
    let generation = h.state().session.get(doc).unwrap().edit_generation();
    run(&mut h, "measure.distance");
    h.run_steps(3);
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    // Down the map from 34.9°N to 34.1°N along 117.5°W: 0.8° of latitude, about 89 km.
    click(&mut h, page.min + egui::vec2(page.width() * 0.5, page.height() * 0.1));
    let end = page.min + egui::vec2(page.width() * 0.5, page.height() * 0.9);
    h.hover_at(end);
    h.run_steps(3);
    let live = h.state().views[0].session.measure.geodesic.clone().expect("a live reading on the map").expect("both points on the map");
    assert!((85_000.0..92_000.0).contains(&live.metres), "{live:?}");
    assert!(h.query_by_label_contains("On the ground:").is_some());
    // The label beside the pointer stays while the pointer rests: the tool is hovered only when
    // the pointer moves.
    h.run_steps(3);
    assert!(!on_page_plates(&h, &live.label).is_empty(), "{:?} not in {:?}", live.label, painted_text(&h));

    // The second click finishes the distance: the reading stays, and nothing is saved, which the
    // panel says.
    click(&mut h, end);
    let kept = h.state().views[0].session.measure.geodesic.clone().expect("the reading stays").expect("on the map");
    assert!((kept.metres - live.metres).abs() < 1.0, "{kept:?} vs {live:?}");
    assert!(h.query_by_label_contains("can't be saved yet").is_some());
    assert_eq!(h.state().session.get(doc).unwrap().edit_generation(), generation);
}

#[test]
fn enter_keeps_the_reading_of_the_points_clicked_not_of_the_pointer() {
    let mut h = harness();
    run(&mut h, "measure.perimeter");
    h.run_steps(3);
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let at = |y: f32| page.min + egui::vec2(page.width() * 0.5, page.height() * y);
    let metres =
        |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.measure.geodesic.clone().expect("a reading").expect("on the map").metres;
    click(&mut h, at(0.2));
    click(&mut h, at(0.3));
    let clicked = metres(&h);
    // The live reading runs on to the pointer; the finished one stops at the last point.
    h.hover_at(at(0.9));
    h.run_steps(3);
    assert!(metres(&h) > clicked * 2.0);
    h.input_mut().events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);
    assert!(h.state().views[0].session.measure.points.is_empty(), "Enter finished it");
    assert!((metres(&h) - clicked).abs() < 1.0, "{} vs {clicked}", metres(&h));
}
