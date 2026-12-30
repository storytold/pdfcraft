use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full};

use super::*;
use crate::pages;

const A4: (f64, f64) = (595.28, 841.89);

/// A document from its objects (object 1 the catalog, 2 the page tree).
fn build(objs: &[&str]) -> Document {
    Document::open(Arc::new(file(objs))).unwrap()
}

/// `build`, with object `num`'s header saying generation 1 where the xref says 0: a reader
/// accepts both `num 0 R` and `num 1 R` for it.
fn build_with_header_generation(objs: &[&str], num: u32) -> Document {
    let mut bytes = file(objs);
    let head = format!("\n{num} 0 obj");
    let at = bytes.windows(head.len()).position(|w| w == head.as_bytes()).unwrap();
    bytes[at + head.len() - 5] = b'1';
    let doc = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(doc.accepted_generations(num), [0, 1]);
    doc
}

fn file(objs: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

const CONTENT: &str = "<< /Length 8 >>\nstream\n0 0 m S\nendstream";

/// One Letter page holding `extra` in its dictionary.
fn letter(extra: &str) -> Document {
    build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {extra} >>"),
        CONTENT,
    ])
}

fn request(width: f64, height: f64) -> ScaleRequest {
    ScaleRequest { width, height, mode: ScaleMode::Fit, orientation: ScaleOrientation::Match, shared: Default::default() }
}

fn page(doc: &Document, i: usize) -> Dict {
    doc.get(pages(doc).unwrap()[i].obj).as_dict().cloned().unwrap()
}

fn rect_at(doc: &Document, d: &Dict, key: &[u8]) -> [f64; 4] {
    rect(doc, d.get(key).unwrap()).unwrap()
}

fn size(r: [f64; 4]) -> (f64, f64) {
    (r[2] - r[0], r[3] - r[1])
}

/// The scale and translation the page's first content stream applies.
fn placement(doc: &Document, i: usize) -> (f64, f64, f64) {
    let contents = page(doc, i).get(b"Contents").cloned().unwrap();
    let first = doc.resolve(&contents).as_array().unwrap()[0].clone();
    let Object::Stream(s) = &*doc.resolve(&first) else { panic!("a stream") };
    let text = String::from_utf8(s.decoded().unwrap()).unwrap();
    let cm: Vec<f64> = text.lines().find(|l| l.ends_with(" cm")).unwrap().split(' ').filter_map(|t| t.parse().ok()).collect();
    (cm[0], cm[4], cm[5])
}

/// Where a point of the old page lands.
fn mapped(doc: &Document, i: usize, x: f64, y: f64) -> (f64, f64) {
    let (s, dx, dy) = placement(doc, i);
    (s * x + dx, s * y + dy)
}

/// Within a thousandth of a point.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn fit_shrinks_the_whole_page_inside_the_new_size_and_centres_it() {
    let mut doc = letter("/Annots [<< /Type /Annot /Subtype /Square /Rect [100 100 200 300] >>]");
    let report = scale_pages(&mut doc, &[0], request(A4.0, A4.1)).unwrap();
    let media = rect_at(&doc, &page(&doc, 0), b"MediaBox");
    assert!(close(size(media).0, A4.0) && close(size(media).1, A4.1), "the page is the size asked for");
    let (x0, y0) = mapped(&doc, 0, 0.0, 0.0);
    let (x1, y1) = mapped(&doc, 0, 612.0, 792.0);
    assert!(x0 >= -1e-3 && y0 >= -1e-3 && x1 <= A4.0 + 1e-3 && y1 <= A4.1 + 1e-3, "all of the old page shows");
    assert!(close(x0, A4.0 - x1) && close(y0, A4.1 - y1), "the spare room is split evenly");
    assert!(close(x1 - x0, A4.0) || close(y1 - y0, A4.1), "it touches two edges");
    let annot = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap()[0].clone();
    let r = rect_at(&doc, annot.as_dict().unwrap(), b"Rect");
    let (ax, ay) = mapped(&doc, 0, 100.0, 100.0);
    assert!(close(r[0], ax) && close(r[1], ay), "the comment moves with the content");
    assert_eq!((report.pages.len(), report.annotations), (1, 1));
}

#[test]
fn fill_covers_the_new_size_and_overflows_both_sides() {
    let mut doc = letter("");
    scale_pages(&mut doc, &[0], ScaleRequest { mode: ScaleMode::Fill, ..request(A4.0, A4.1) }).unwrap();
    let (x0, y0) = mapped(&doc, 0, 0.0, 0.0);
    let (x1, y1) = mapped(&doc, 0, 612.0, 792.0);
    assert!(x0 <= 1e-3 && y0 <= 1e-3 && x1 >= A4.0 - 1e-3 && y1 >= A4.1 - 1e-3, "the content covers the page");
    assert!(x0 < -1.0 && close(-x0, x1 - A4.0), "the overflow is split evenly");
}

#[test]
fn the_size_follows_the_page_orientation_unless_exact() {
    let landscape = (A4.1, A4.0);
    let mut doc = letter("");
    scale_pages(&mut doc, &[0], request(landscape.0, landscape.1)).unwrap();
    let (w, h) = size(rect_at(&doc, &page(&doc, 0), b"MediaBox"));
    assert!(w < h, "a portrait page stays portrait");
    let mut doc = letter("");
    scale_pages(&mut doc, &[0], ScaleRequest { orientation: ScaleOrientation::Exact, ..request(landscape.0, landscape.1) }).unwrap();
    let (w, h) = size(rect_at(&doc, &page(&doc, 0), b"MediaBox"));
    assert!(w > h, "exact keeps the size as given");
}

#[test]
fn a_turned_page_gets_the_size_as_shown() {
    let mut doc = letter("/Rotate 90");
    scale_pages(&mut doc, &[0], ScaleRequest { orientation: ScaleOrientation::Exact, ..request(A4.1, A4.0) }).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let (w, h) = pdf.pages()[0].render_dimensions();
    assert!((f64::from(w) - A4.1).abs() < 0.01 && (f64::from(h) - A4.0).abs() < 0.01, "shown {w}×{h}");
}

#[test]
fn a_user_unit_page_is_sized_in_points() {
    let mut doc = letter("/UserUnit 2");
    scale_pages(&mut doc, &[0], request(A4.0, A4.1)).unwrap();
    let (w, h) = size(rect_at(&doc, &page(&doc, 0), b"MediaBox"));
    assert!(close(w * 2.0, A4.0) && close(h * 2.0, A4.1));
}

#[test]
fn a_user_unit_a_reader_ignores_or_caps_is_read_as_the_reader_reads_it() {
    for (unit, read) in [("0.5", 1.0), ("100000", pdfcraft_model::MAX_USER_UNIT)] {
        let mut doc = letter(&format!("/UserUnit {unit}"));
        scale_pages(&mut doc, &[0], ScaleRequest { orientation: ScaleOrientation::Exact, ..request(400.0, 600.0) }).unwrap();
        let (w, h) = size(rect_at(&doc, &page(&doc, 0), b"MediaBox"));
        assert!(close(w * read, 400.0) && close(h * read, 600.0), "/UserUnit {unit}: {w}x{h}");
    }
}

#[test]
fn a_size_whose_boxes_a_reader_would_replace_with_letter_is_refused() {
    let mut doc = letter("/UserUnit 75000");
    let before = page(&doc, 0);
    let refused = scale_pages(&mut doc, &[0], request(7.5, 7.5));
    assert!(matches!(refused, Err(OrganizeError::InvalidBox(_))), "{refused:?}");
    assert_eq!(page(&doc, 0), before);
}

#[test]
fn every_box_present_becomes_the_new_page_and_an_offset_crop_is_what_scales() {
    let pages_node = "<< /Type /Pages /Kids [3 0 R] /Count 1 /CropBox [100 100 400 500] >>";
    let page_obj = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /TrimBox [10 10 600 780] /Contents 4 0 R >>";
    let mut doc = build(&["<< /Type /Catalog /Pages 2 0 R >>", pages_node, page_obj, CONTENT]);
    scale_pages(&mut doc, &[0], request(600.0, 800.0)).unwrap();
    let d = page(&doc, 0);
    let media = rect_at(&doc, &d, b"MediaBox");
    assert_eq!(rect_at(&doc, &d, b"CropBox"), media, "an inherited crop box is overridden");
    assert_eq!(rect_at(&doc, &d, b"TrimBox"), media);
    assert!(!d.contains(b"BleedBox"), "absent boxes stay absent");
    let (x0, y0) = mapped(&doc, 0, 100.0, 100.0);
    let (x1, y1) = mapped(&doc, 0, 400.0, 500.0);
    assert!(close(x0, 600.0 - x1) && close(y0, 800.0 - y1), "the old visible area is centred");
    assert!(close(x1 - x0, 600.0) || close(y1 - y0, 800.0), "and fills the page one way");
}

#[test]
fn line_caption_offsets_scale_along_and_across_the_line_without_translation() {
    for factor in [0.5, 2.0] {
        let mut doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [\
             << /Subtype /Line /Rect [0 0 180 180] /L [20 60 160 60] /Cap true /CO [30 24] >> \
             << /Subtype /Line /Rect [0 0 180 180] /L [20 30 160 120] /Cap true /CO 5 0 R >> \
             << /Subtype /Line /Rect [0 0 180 180] /L [20 30 160 120] /Cap true /CO 5 0 R /F 8 >> \
             << /Subtype /Line /Rect [0 0 180 180] /L [20 60 160 60] /Cap true /CO [0 0] >> ] >>",
            CONTENT,
            "[-20 6 0 R]",
            "10",
        ]);
        // Fit adds a vertical shift, which must not be added to a relative offset.
        scale_pages(&mut doc, &[0], request(200.0 * factor, 200.0 * factor + 40.0)).unwrap();
        let page = page(&doc, 0);
        let annots = page.get(b"Annots").unwrap().as_array().unwrap();
        let offsets: Vec<Vec<_>> = annots
            .iter()
            .map(|a| {
                let co = doc.resolve(a.as_dict().unwrap().get(b"CO").unwrap());
                co.as_array().unwrap().iter().map(|v| number(&doc, v).unwrap()).collect()
            })
            .collect();
        assert_eq!(offsets, [[30.0 * factor, 24.0 * factor], [-20.0 * factor, 10.0 * factor], [-20.0, 10.0], [0.0, 0.0]]);
    }
}

#[test]
fn malformed_line_caption_offsets_are_left_alone() {
    for co in ["[10]", "[1 2 3]", "[10 /Unknown]", "12"] {
        let mut doc = letter(&format!("/Annots [<< /Subtype /Line /Rect [0 0 180 180] /L [20 60 160 60] /Cap true /CO {co} >>]"));
        let offset = |doc: &Document| page(doc, 0).get(b"Annots").unwrap().as_array().unwrap()[0].as_dict().unwrap().get(b"CO").cloned();
        let before = offset(&doc);
        scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
        assert_eq!(offset(&doc), before, "{co}");
    }
}

#[test]
fn annotation_geometry_moves_and_no_zoom_keeps_its_size() {
    let annots = "/Annots [<< /Subtype /Ink /Rect [0 0 100 100] /InkList [[0 0 100 100]] /RD [10 10 10 10] >> \
                  << /Subtype /Text /F 8 /Rect [300 300 320 320] >> \
                  << /Subtype /Ink /F 8 /Rect [400 400 440 440] /InkList [[400 400 440 440]] /RD [5 5 5 5] >>                   << /Subtype /Text /F 4 /Rect [500 500 524 524] >>                   << /Subtype /Square /F 4 /Rect [500 100 524 124] >>]";
    let mut doc = letter(annots);
    scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    let list = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap().clone();
    let ink = list[0].as_dict().unwrap();
    let stroke = ink.get(b"InkList").unwrap().as_array().unwrap()[0].as_array().unwrap().clone();
    let end = mapped(&doc, 0, 100.0, 100.0);
    assert!(close(stroke[2].as_f64().unwrap(), end.0) && close(stroke[3].as_f64().unwrap(), end.1), "ink follows the content");
    assert!(ink.get(b"RD").unwrap().as_array().unwrap()[0].as_f64().unwrap() < 10.0, "margins shrink with it");
    let note = rect_at(&doc, list[1].as_dict().unwrap(), b"Rect");
    assert_eq!(size(note), (20.0, 20.0), "a no-zoom note keeps its size");
    let corner = mapped(&doc, 0, 300.0, 320.0);
    assert!(close(note[0], corner.0) && close(note[3], corner.1), "its upper-left corner moves with the page");
    // A no-zoom ink stroke stays where it was inside its rectangle, at its size.
    let ink = list[2].as_dict().unwrap();
    let r = rect_at(&doc, ink, b"Rect");
    let stroke: Vec<f64> = ink.get(b"InkList").unwrap().as_array().unwrap()[0].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(close(stroke[0] - r[0], 0.0) && close(stroke[1] - r[3], -40.0) && close(stroke[2] - stroke[0], 40.0), "{stroke:?} in {r:?}");
    assert_eq!(ink.get(b"RD").unwrap().as_array().unwrap()[0].as_f64(), Some(5.0), "its margins keep their size");
    // A text note is no-zoom without the flag (§12.5.6.4); another kind with the same flags is not.
    let sticky = rect_at(&doc, list[3].as_dict().unwrap(), b"Rect");
    assert_eq!(size(sticky), (24.0, 24.0), "a text note keeps its size without the no-zoom flag");
    let corner = mapped(&doc, 0, 500.0, 524.0);
    assert!(close(sticky[0], corner.0) && close(sticky[3], corner.1), "its upper-left corner moves with the page");
    let square = rect_at(&doc, list[4].as_dict().unwrap(), b"Rect");
    assert!(size(square).0 < 24.0, "a square with the same flags shrinks with the page");
}

#[test]
fn a_malformed_stroke_does_not_keep_the_others_from_moving_with_the_rect() {
    let mut doc = letter("/Annots [<< /Subtype /Ink /Rect [0 0 100 100] /InkList [[0 0 100 100] [5 5 7]] >>]");
    scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    let list = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap().clone();
    let strokes = list[0].as_dict().unwrap().get(b"InkList").unwrap().as_array().unwrap().clone();
    let end = mapped(&doc, 0, 100.0, 100.0);
    let first = strokes[0].as_array().unwrap();
    assert!(close(first[2].as_f64().unwrap(), end.0) && close(first[3].as_f64().unwrap(), end.1), "the readable stroke moved");
    assert_eq!(strokes[1].as_array().unwrap().len(), 3, "the one that is no points is as it was");
}

#[test]
fn measurements_still_read_true_and_geospatial_ones_are_reported() {
    // Points to feet, then feet to inches for distances and square inches for areas.
    let measure = "<< /Type /Measure /Subtype /RL /R (1 in = 1 ft) /X [<< /U (ft) /C 0.1 >>] /D [<< /U (in) /C 12 >>] \
                   /A [<< /U (sq in) /C 144 >>] /O [100 200] >>";
    let annots = format!(
        "/Annots [<< /Subtype /Line /Rect [0 0 100 100] /L [0 0 100 0] /Measure {measure} >>] /VP [<< /BBox [0 0 612 792] /Measure 5 0 R >>]"
    );
    let geo = "<< /Type /Measure /Subtype /GEO >>";
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {annots} >>"),
        CONTENT,
        geo,
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    let list = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap().clone();
    let line = list[0].as_dict().unwrap();
    let m = line.get(b"Measure").unwrap().as_dict().unwrap();
    let c = |k: &[u8]| m.get(k).unwrap().as_array().unwrap()[0].as_dict().unwrap().get(b"C").unwrap().as_f64().unwrap();
    let l = line.get(b"L").unwrap().as_array().unwrap().clone();
    let length = l[2].as_f64().unwrap() - l[0].as_f64().unwrap();
    // A reader converts with `/X` first, then with `/D` for a distance and `/A` for an area.
    let side = length * c(b"X");
    assert!(close(side * c(b"D"), 100.0 * 0.1 * 12.0), "the line measures as before");
    assert!(close(side * side * c(b"A"), (100.0 * 0.1) * (100.0 * 0.1) * 144.0), "a square on it too");
    let origin: Vec<f64> = m.get(b"O").unwrap().as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    let at = mapped(&doc, 0, 100.0, 200.0);
    assert!(close(origin[0], at.0) && close(origin[1], at.1), "the origin moves with the content");
    assert_eq!(report.geo_measures_unchanged, 1, "a geospatial measure is not rescaled, and said");
    assert_eq!(m.get(b"R").unwrap().as_string().unwrap().to_text(), "1 in = 2 ft", "the ratio says what an inch now stands for");
}

#[test]
fn a_ratio_label_that_is_not_a_equals_b_is_reported_as_left_alone() {
    let annot = |label: &str| {
        format!(
            "<< /Subtype /Line /Rect [0 0 100 100] /L [0 0 100 0] /Measure << /Type /Measure /Subtype /RL /R ({label}) /X [<< /U (ft) /C 0.1 >>] >> >>"
        )
    };
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [{} {}] >>", annot("1 in = 1 ft"), annot("1:100")),
        CONTENT,
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!((report.measures, report.ratios_unchanged), (2, 1), "only the label that could not be rescaled is reported");
}

#[test]
fn a_factor_the_scale_would_carry_past_a_real_is_reported_not_kept_silently() {
    // A page of 1e30 points shrunk to 100: `/X`'s factor 1e12 would become 1e40.
    let big = "1000000000000000000000000000000";
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {big} {big}] /Contents 4 0 R \
             /VP [<< /BBox [0 0 {big} {big}] /Measure << /Type /Measure /Subtype /RL /X [<< /U (mi) /C 1000000000000 >>] >> >>] >>"
        ),
        CONTENT,
    ]);
    let report = scale_pages(&mut doc, &[0], request(100.0, 100.0)).unwrap();
    assert_eq!(report.measures_unscalable, 1, "the measure that can't be rescaled is counted");
    assert_eq!(report.measures, 0, "and not counted as rescaled");
}

#[test]
fn an_unscalable_y_factor_or_a_shared_measure_is_reported_once() {
    // `/X` rescales but `/Y` would pass the real range; the measure is shared by two pages.
    let big = "1000000000000000000000000000000";
    let page =
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {big} {big}] /Contents 5 0 R /VP [<< /BBox [0 0 {big} {big}] /Measure 6 0 R >>] >>");
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        &page,
        &page,
        CONTENT,
        "<< /Type /Measure /Subtype /RL /X [<< /U (mi) /C 1 >>] /Y [<< /U (mi) /C 1000000000000 >>] >>",
    ]);
    let report = scale_pages(&mut doc, &[0, 1], request(100.0, 100.0)).unwrap();
    assert_eq!((report.measures_unscalable, report.measures), (1, 0), "{report:?}");
}

#[test]
fn a_ratio_written_as_two_lengths_says_what_the_scaled_page_stands_for() {
    assert_eq!(rescaled_ratio("1 in = 1 ft", 0.5).as_deref(), Some("1 in = 2 ft"));
    assert_eq!(rescaled_ratio("1 cm = 1 m", 4.0).as_deref(), Some("1 cm = 0.25 m"));
}

/// A small real side keeps its precision: six decimal places would read 1e-6 / 1.5 back as 1e-6.
#[test]
fn a_small_ratio_keeps_its_significant_digits() {
    let r = rescaled_ratio("1 pt = 0.000001 m", 1.5).unwrap();
    assert_eq!(r, "1 pt = 0.000000666667 m");
    let b: f64 = r.split_whitespace().nth(3).unwrap().parse().unwrap();
    assert!((b * 1.5 / 1e-6 - 1.0).abs() < 1e-5, "{r}");
}

/// A `/R` that can't be parsed gets `None`, and the measure keeps it unchanged.
#[test]
fn a_ratio_not_written_as_two_lengths_is_kept() {
    assert_eq!(rescaled_ratio("1 in = 1 ft 6 in", 0.5), None);
    assert_eq!(rescaled_ratio("half size", 0.5), None);
    assert_eq!(rescaled_ratio("1:50 = 1 m", 4.0), None, "the page side is not a length");
}

#[test]
fn a_circle_measurement_keeps_its_fitted_points_on_its_leader() {
    let annots = "/Annots [<< /Subtype /Line /Subj (Radius) /Rect [50 50 150 150] /L [100 100 150 100] /PCMeasurePoints [50 100 100 150 150 100] >>]";
    let mut doc = letter(annots);
    scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    let list = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap().clone();
    let points: Vec<f64> =
        list[0].as_dict().unwrap().get(b"PCMeasurePoints").unwrap().as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    for (pair, (x, y)) in points.chunks(2).zip([(50.0, 100.0), (100.0, 150.0), (150.0, 100.0)]) {
        let at = mapped(&doc, 0, x, y);
        assert!(close(pair[0], at.0) && close(pair[1], at.1), "{points:?}");
    }
}

#[test]
fn a_crop_box_a_reader_ignores_is_not_what_scales() {
    // Too narrow for a reader to show, so the page shows its media box, and that is placed.
    let mut doc = letter("/CropBox [0 0 0.0001 792]");
    scale_pages(&mut doc, &[0], ScaleRequest { orientation: ScaleOrientation::Exact, ..request(306.0, 396.0) }).unwrap();
    let (s, dx, dy) = placement(&doc, 0);
    assert!(close(s, 0.5) && close(dx, 0.0) && close(dy, 0.0), "{s} {dx} {dy}");
    let contents = page(&doc, 0).get(b"Contents").cloned().unwrap();
    let first = doc.resolve(&contents).as_array().unwrap()[0].clone();
    let Object::Stream(pre) = &*doc.resolve(&first) else { panic!("a stream") };
    assert!(String::from_utf8(pre.decoded().unwrap()).unwrap().contains("0 0 612 792 re W n"), "the clip is the whole page");
}

#[test]
fn destinations_to_a_scaled_page_move_wherever_they_are() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /OpenAction [3 0 R /XYZ 8 0 R 700 0] /Dests << /a [3 0 R /FitH 500] /b [4 0 R /FitH 500] /Limits [3 0 R /FitH 500] /c << /D [3 0 R /FitH 500] >> >> \
         /Names << /Dests 9 0 R >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /PieceInfo << /App << /Private [3 0 R /XYZ 100 200 0] /D [3 0 R /XYZ 100 200 0] /Dest [3 0 R /XYZ 100 200 0] /Held 12 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [<< /Subtype /Link /Rect [0 0 9 9] /A << /S /GoTo /D [3 0 R /FitR 10 20 30 40] >> >>] >>",
        CONTENT,
        "<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>",
        "<< /Title (One) /Parent 6 0 R /Dest [3 0 R /XYZ null 600 null] >>",
        "100",
        "<< /Kids [10 0 R] >>",
        "<< /Names [(c) 11 0 R] /Limits [(c) (c)] >>",
        "[3 0 R /FitH 500]",
        "<< /D [3 0 R /XYZ 100 200 0] >>",
    ]);
    let private = |doc: &Document| (page(doc, 0).get(b"PieceInfo").cloned(), doc.get(ObjRef::new(12, 0)));
    let before = private(&doc);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 7);
    assert_eq!(doc.get(ObjRef::new(8, 0)).as_f64(), Some(100.0), "a referenced coordinate is replaced, not changed");
    let leaf = doc.get(ObjRef::new(10, 0)).as_dict().unwrap().get(b"Names").unwrap().as_array().cloned().unwrap();
    let named = doc.resolve(&leaf[1]).as_array().unwrap().clone();
    assert!(close(named[2].as_f64().unwrap(), mapped(&doc, 0, 0.0, 500.0).1), "a named destination in the name tree moves");
    assert!(before.0.is_some() && private(&doc) == before, "an application's private data is left alone");
    let catalog = doc.get(doc.root().unwrap()).as_dict().cloned().unwrap();
    let open = catalog.get(b"OpenAction").unwrap().as_array().unwrap().clone();
    let at = mapped(&doc, 0, 100.0, 700.0);
    assert!(close(open[2].as_f64().unwrap(), at.0) && close(open[3].as_f64().unwrap(), at.1));
    assert_eq!(open[4], Object::Int(0), "the zoom is kept");
    let item = doc.get(ObjRef::new(7, 0)).as_dict().unwrap().get(b"Dest").unwrap().as_array().unwrap().clone();
    assert_eq!(item[2], Object::Null, "a null coordinate stays unchanged");
    assert!(close(item[3].as_f64().unwrap(), mapped(&doc, 0, 0.0, 600.0).1));
    let dests = catalog.get(b"Dests").unwrap().as_dict().unwrap();
    assert_eq!(dests.get(b"b").unwrap().as_array().unwrap()[2], Object::Int(500), "a destination on another page is left alone");
    assert_eq!(dests.get(b"Limits"), dests.get(b"a"), "a destination may be named Limits");
    assert_eq!(dests.get(b"c").unwrap().as_dict().unwrap().get(b"D"), dests.get(b"a"));
}

#[test]
fn a_form_field_trigger_goto_moves_its_destination() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
        CONTENT,
        "<< /FT /Btn /T (go) /AA << /U << /S /GoTo /D [3 0 R /XYZ 100 200 0] >> >> >>",
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 1);
    let field = doc.get(ObjRef::new(5, 0)).as_dict().cloned().unwrap();
    let up = field.get(b"AA").unwrap().as_dict().unwrap().get(b"U").unwrap().as_dict().unwrap().clone();
    let dest = up.get(b"D").unwrap().as_array().unwrap().clone();
    let at = mapped(&doc, 0, 100.0, 200.0);
    assert!(close(dest[2].as_f64().unwrap(), at.0) && close(dest[3].as_f64().unwrap(), at.1), "{dest:?}");
}

#[test]
fn what_would_land_past_the_real_range_stays() {
    let doc = letter("");
    let p = Placement { scale: 2.0, dx: 0.0, dy: 0.0, size: [1224.0, 1584.0] };
    let annot = |rect: [f64; 4], flags: i64| {
        Dict::from_iter([(b"Rect".to_vec(), reals(rect)), (b"F".to_vec(), Object::Int(flags)), (b"LL".to_vec(), Object::Real(3e38))])
    };
    let near = move_annotation(&doc, &annot([0.0, 0.0, 10.0, 10.0], 0), &p).unwrap();
    assert_eq!((rect_at(&doc, &near, b"Rect"), near.get(b"LL")), ([0.0, 0.0, 20.0, 20.0], Some(&Object::Real(3e38))));
    for flags in [0, 8] {
        assert_eq!(move_annotation(&doc, &annot([3e38, 0.0, 3.1e38, 10.0], flags), &p), None, "{flags}");
    }
    let dest = [Object::Ref(ObjRef::new(3, 0)), Object::name("FitH"), Object::Real(3e38)];
    assert_eq!(move_destination(&doc, &dest, &p), None);
    let matrix = reals([1.0, 0.0, 0.0, 1.0, 3e38, 0.0]);
    assert_eq!(placed_matrix(&doc, Some(&matrix), &p), None);
}

#[test]
fn a_comment_shared_by_two_pages_moves_once() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [6 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [6 0 R] >>",
        CONTENT,
        "<< /Subtype /Square /Rect [100 100 200 200] >>",
    ]);
    scale_pages(&mut doc, &[0, 1], request(306.0, 396.0)).unwrap();
    let r = rect_at(&doc, doc.get(ObjRef::new(6, 0)).as_dict().unwrap(), b"Rect");
    let at = mapped(&doc, 0, 100.0, 100.0);
    assert!(close(r[0], at.0) && close(r[1], at.1), "moved by one page's placement, not twice");
}

#[test]
fn a_comment_shared_with_a_page_placed_otherwise_is_refused() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [6 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 792] /Contents 5 0 R /Annots [6 0 R] >>",
        CONTENT,
        "<< /Subtype /Square /Rect [100 100 200 200] >>",
    ]);
    let before = doc.get(ObjRef::new(6, 0));
    for pages in [&[0][..], &[0, 1]] {
        let refused = scale_pages(&mut doc, pages, request(306.0, 396.0));
        assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("share")), "{pages:?}: {refused:?}");
        assert_eq!(doc.get(ObjRef::new(6, 0)), before, "{pages:?}: the other page's comment stays");
    }
}

#[test]
fn a_comment_named_by_two_generations_on_two_pages_is_shared() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [6 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [6 1 R] >>",
        CONTENT,
        "<< /Subtype /Square /Rect [100 100 200 200] >>",
    ];
    let mut doc = build_with_header_generation(&objs, 6);
    let before = doc.get(ObjRef::new(6, 0));
    let refused = scale_pages(&mut doc, &[0], request(306.0, 396.0));
    assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("share")), "{refused:?}");
    assert_eq!(doc.get(ObjRef::new(6, 0)), before, "the other page's comment stays");
    // Scaled together, it moves once.
    let mut doc = build_with_header_generation(&objs, 6);
    scale_pages(&mut doc, &[0, 1], request(306.0, 396.0)).unwrap();
    let r = rect_at(&doc, doc.get(ObjRef::new(6, 1)).as_dict().unwrap(), b"Rect");
    let at = mapped(&doc, 0, 100.0, 100.0);
    assert!(close(r[0], at.0) && close(r[1], at.1), "moved by one page's placement, not twice: {r:?}");
}

#[test]
fn a_scale_named_by_two_generations_is_rescaled_once() {
    let mut doc = build_with_header_generation(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /VP [<< /BBox [0 0 100 100] /Measure 5 0 R >> << /BBox [0 0 100 100] /Measure 5 1 R >>] >>",
            CONTENT,
            "<< /Type /Measure /Subtype /RL /X [<< /U (ft) /C 1 /D 100 >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>",
        ],
        5,
    );
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.measures, 1);
    let vps = doc.resolve(page(&doc, 0).get(b"VP").unwrap()).as_array().cloned().unwrap();
    let scales: Vec<Object> = vps.iter().map(|v| doc.resolve(v).as_dict().unwrap().get(b"Measure").cloned().unwrap()).collect();
    assert_eq!(scales[0], scales[1], "one copy for both: {scales:?}");
}

#[test]
fn a_destination_naming_the_other_generation_of_a_scaled_page_moves() {
    let mut doc = build_with_header_generation(
        &[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>",
            "<< /Type /Pages /Kids [3 1 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
            CONTENT,
            "<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>",
            "<< /Title (One) /Parent 5 0 R /Dest [3 0 R /FitH 500] >>",
        ],
        3,
    );
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 1);
    let d = doc.get(obj(6)).as_dict().unwrap().get(b"Dest").unwrap().as_array().unwrap().clone();
    assert!(close(d[2].as_f64().unwrap(), mapped(&doc, 0, 0.0, 500.0).1), "{d:?}");
}

#[test]
fn an_indirect_action_in_private_data_stays_and_one_a_link_holds_moves() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /PieceInfo << /App << /Private 6 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Annots [<< /Subtype /Link /Rect [0 0 9 9] /A 7 0 R >>] >>",
        CONTENT,
        "<< /S /GoTo /D [3 0 R /XYZ 100 200 0] >>",
        "<< /S /GoTo /D [3 0 R /XYZ 100 200 0] >>",
    ]);
    let before = doc.get(ObjRef::new(6, 0));
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(doc.get(ObjRef::new(6, 0)), before, "an application's private action is left alone");
    assert_eq!(report.destinations, 1);
    let d = doc.get(ObjRef::new(7, 0)).as_dict().unwrap().get(b"D").unwrap().as_array().unwrap().clone();
    let at = mapped(&doc, 0, 100.0, 200.0);
    assert!(close(d[2].as_f64().unwrap(), at.0) && close(d[3].as_f64().unwrap(), at.1), "a link's GoTo moves: {d:?}");
}

#[test]
fn a_local_destination_naming_its_page_by_index_moves_and_a_remote_one_stays() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /OpenAction << /S /GoToR /F (other.pdf) /D [0 /FitH 500] >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        CONTENT,
        "<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>",
        "<< /Title (One) /Parent 6 0 R /Dest [0 /FitH 500] /Next 8 0 R >>",
        "<< /Title (Two) /Parent 6 0 R /Dest [1 /FitH 500] >>",
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 1);
    let top = |doc: &Document, n: u32| doc.get(ObjRef::new(n, 0)).as_dict().unwrap().get(b"Dest").unwrap().as_array().unwrap()[2].as_f64().unwrap();
    assert!(close(top(&doc, 7), mapped(&doc, 0, 0.0, 500.0).1), "page index 0 is the scaled page");
    assert_eq!(top(&doc, 8), 500.0, "page index 1 is not scaled");
    let catalog = doc.get(doc.root().unwrap()).as_dict().cloned().unwrap();
    let remote = catalog.get(b"OpenAction").unwrap().as_dict().unwrap().get(b"D").unwrap().as_array().unwrap().clone();
    assert_eq!(remote[2], Object::Int(500), "a page number in another file stays");
}

/// A destination array a bookmark and a remote go-to share: the bookmark gets a moved copy, and
/// the remote go-to keeps the page of the other file as it was.
#[test]
fn a_destination_shared_with_a_remote_go_to_is_copied_for_the_local_one() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /OpenAction << /S /GoToR /F (other.pdf) /D 9 0 R >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        CONTENT,
        "<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>",
        "<< /Title (One) /Parent 6 0 R /Dest 9 0 R >>",
        "null",
        "[0 /FitH 500]",
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 1);
    let local = doc.resolve(doc.get(obj(7)).as_dict().unwrap().get(b"Dest").unwrap()).as_array().cloned().unwrap();
    assert!(close(local[2].as_f64().unwrap(), mapped(&doc, 0, 0.0, 500.0).1), "the bookmark goes to the scaled page");
    assert_eq!(doc.get(obj(9)).as_array().unwrap()[2], Object::Int(500), "the shared array, which the remote go-to reads, stays");
}

/// A name-tree destination shared with a remote go-to is copied too, so the remote page number stays.
#[test]
fn a_named_destination_shared_with_a_remote_go_to_is_copied() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /Names << /Dests << /Names [(a) 9 0 R] >> >> /OpenAction << /S /GoToR /F (other.pdf) /D 9 0 R >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        CONTENT,
        "null",
        "null",
        "null",
        "[0 /FitH 500]",
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 1);
    let names = doc.get(obj(1)).as_dict().unwrap().get(b"Names").unwrap().as_dict().cloned().unwrap();
    let tree = names.get(b"Dests").unwrap().as_dict().unwrap().get(b"Names").unwrap().as_array().cloned().unwrap();
    let local = doc.resolve(&tree[1]).as_array().cloned().unwrap();
    assert!(close(local[2].as_f64().unwrap(), mapped(&doc, 0, 0.0, 500.0).1), "the named destination goes to the scaled page");
    assert_eq!(doc.get(obj(9)).as_array().unwrap()[2], Object::Int(500), "the shared array, which the remote go-to reads, stays");
}

/// Bookmark readers take an action with no `/S` and no `/F` as the go-to its `/D` suggests; a
/// remote go-to's `/D` (also an untyped action's that names a file), and a `/D` in an untyped
/// action that is not a bookmark's, are left alone.
#[test]
fn a_bookmark_action_without_a_type_moves_its_destination() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /AA << /O << /D [3 0 R /FitH 500] >> >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>",
        CONTENT,
        "<< /Type /Outlines /First 7 0 R /Last 10 0 R /Count 4 >>",
        "<< /Title (One) /Parent 6 0 R /A << /D [3 0 R /FitH 500] >> /Next 8 0 R >>",
        "<< /Title (Two) /Parent 6 0 R /Prev 7 0 R /A << /S /GoToR /F (other.pdf) /D [0 /FitH 500] >> /Next 9 0 R >>",
        "<< /Title (Three) /Parent 6 0 R /Prev 8 0 R /A << /F (other.pdf) /D [0 /FitH 500] >> /Next 10 0 R >>",
        "<< /Title (Four) /Parent 6 0 R /Prev 9 0 R /A << /F () /D [3 0 R /FitH 500] >> >>",
    ]);
    let report = scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    assert_eq!(report.destinations, 2);
    let top = |doc: &Document, n: u32| {
        let a = doc.get(ObjRef::new(n, 0)).as_dict().unwrap().get(b"A").unwrap().as_dict().cloned().unwrap();
        a.get(b"D").unwrap().as_array().unwrap()[2].as_f64().unwrap()
    };
    assert!(close(top(&doc, 7), mapped(&doc, 0, 0.0, 500.0).1), "the untyped bookmark action goes to the scaled page");
    assert_eq!(top(&doc, 8), 500.0, "a page number in another file stays");
    assert_eq!(top(&doc, 9), 500.0, "an untyped action naming a file is a remote go-to");
    assert!(close(top(&doc, 10), mapped(&doc, 0, 0.0, 500.0).1), "one whose /F names no file is a go-to of this file");
    let read: Vec<_> = crate::outline::bookmarks(&doc).into_iter().map(|b| (b.title, b.page)).collect();
    assert_eq!(read, [("One".into(), Some(0)), ("Two".into(), None), ("Three".into(), None), ("Four".into(), Some(0))], "the outline reader agrees");
    let aa = page(&doc, 0).get(b"AA").unwrap().as_dict().unwrap().get(b"O").unwrap().as_dict().cloned().unwrap();
    assert_eq!(aa.get(b"D").unwrap().as_array().unwrap()[2], Object::Int(500), "a page action's untyped /D is not read as a go-to");
}

#[test]
fn shared_viewports_and_measures_read_true_on_every_page() {
    let page_with = |size: u32| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {size} {}] /Contents 5 0 R /VP 6 0 R >>", size * 2);
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 9 0 R] /Count 3 >>",
        &page_with(300),
        &page_with(600),
        CONTENT,
        "[7 0 R << /BBox [0 0 100 100] /Measure 8 0 R >>]",
        "<< /BBox [200 100 100 200] /Measure 8 0 R >>",
        "<< /Type /Measure /Subtype /RL /X [<< /U (ft) /C 1 >>] >>",
        &page_with(300),
    ]);
    // Halving the first page and quartering the second.
    scale_pages(&mut doc, &[0, 1], request(150.0, 300.0)).unwrap();
    let viewports = |i: usize| {
        let vp = doc.resolve(page(&doc, i).get(b"VP").unwrap()).as_array().unwrap().clone();
        vp.iter().map(|v| doc.resolve(v).as_dict().cloned().unwrap()).collect::<Vec<_>>()
    };
    let factor = |v: &Dict| {
        let m = doc.resolve(v.get(b"Measure").unwrap()).as_dict().cloned().unwrap();
        let x = doc.resolve(m.get(b"X").unwrap()).as_array().unwrap()[0].clone();
        x.as_dict().unwrap().get(b"C").unwrap().as_f64().unwrap()
    };
    let bbox = |v: &Dict| v.get(b"BBox").unwrap().as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect::<Vec<_>>();
    for i in [0, 1] {
        let (scale, _, _) = placement(&doc, i);
        for v in viewports(i) {
            assert!(close(factor(&v) * scale, 1.0), "page {i}: a length reads as before");
        }
        let turned = bbox(&viewports(i)[0]);
        assert!(turned[0] > turned[2] && turned[1] < turned[3], "page {i}: the corner order, so the axes, stay: {turned:?}");
    }
    // The page left alone still has the viewports and the measure as they were.
    for v in viewports(2) {
        assert_eq!(factor(&v), 1.0);
    }
    assert_eq!(bbox(&viewports(2)[0]), vec![200.0, 100.0, 100.0, 200.0]);
}

#[test]
fn a_tiny_scale_is_written_in_full() {
    let mut doc = letter("/UserUnit 1000");
    scale_pages(&mut doc, &[0], ScaleRequest { orientation: ScaleOrientation::Exact, ..request(600.0, 600.0) }).unwrap();
    let (w, h) = size(rect_at(&doc, &page(&doc, 0), b"MediaBox"));
    let (x0, y0) = mapped(&doc, 0, 0.0, 0.0);
    let (x1, y1) = mapped(&doc, 0, 612.0, 792.0);
    let fits = |lo: f64, hi: f64, room: f64| lo >= -1e-9 && hi <= room + 1e-9;
    assert!(fits(x0, x1, w) && fits(y0, y1, h), "the content stays inside the {w}×{h} page: {x0} {y0} {x1} {y1}");
    assert!((y1 - y0 - h).abs() < 1e-9, "and touches its top and bottom");
}

#[test]
fn bad_requests_change_nothing() {
    let mut doc = letter("");
    let before = page(&doc, 0);
    // The last: a size past the range of a PDF real (Annex C), at a scale that is within it.
    let huge = 2f64.powi(130);
    for (w, h) in [(0.0, 100.0), (f64::NAN, 100.0), (100.0, f64::INFINITY), (0.5, 100.0), (huge, huge)] {
        assert!(matches!(scale_pages(&mut doc, &[0], request(w, h)), Err(OrganizeError::InvalidBox(_))), "{w}×{h}");
    }
    assert_eq!(scale_pages(&mut doc, &[0, 3], request(100.0, 100.0)), Err(OrganizeError::NoSuchPage(3)));
    assert!(matches!(scale_pages(&mut doc, &[], request(100.0, 100.0)), Err(OrganizeError::Invalid(_))), "no pages is no edit");
    assert_eq!(page(&doc, 0), before);
}

#[test]
fn patterns_move_with_the_content_and_a_page_sharing_them_keeps_its_own() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /Resources << /Pattern << /Shade 6 0 R /Tile 7 0 R /Bad 8 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
        CONTENT,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
        "<< /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 1 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> /Matrix [2 0 0 2 10 20] >>",
        "<< /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << >> /Length 8 >>\nstream\n0 0 m S\nendstream",
        "<< /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 1 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> /Matrix [1 0 0] >>",
    ]);
    let report = scale_pages(&mut doc, &[0], request(A4.0, A4.1)).unwrap();
    // A pattern whose matrix can't be read is left as it was, and said.
    assert_eq!(report.patterns_unplaced, 1);
    let pattern = |i: usize, name: &[u8]| {
        // The page's own resources, else those it inherits from the page tree.
        let tree = doc.get(ObjRef::new(2, 0)).as_dict().cloned().unwrap();
        let own = page(&doc, i);
        let res = doc.resolve(own.get(b"Resources").or(tree.get(b"Resources")).unwrap()).as_dict().cloned().unwrap();
        let pats = doc.resolve(res.get(b"Pattern").unwrap()).as_dict().cloned().unwrap();
        let m = match &*doc.resolve(pats.get(name).unwrap()) {
            Object::Stream(s) => s.dict.get(b"Matrix").cloned(),
            Object::Dict(d) => d.get(b"Matrix").cloned(),
            _ => None,
        };
        m.map(|m| doc.resolve(&m).as_array().unwrap().iter().map(|v| doc.resolve(v).as_f64().unwrap()).collect::<Vec<_>>())
    };
    let apply = |m: &[f64], x: f64, y: f64| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    // A pattern point lands where the page content it was under went.
    for (name, old) in [(&b"Shade"[..], vec![2.0, 0.0, 0.0, 2.0, 10.0, 20.0]), (b"Tile", vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0])] {
        let new = pattern(0, name).unwrap();
        let (ox, oy) = apply(&old, 3.0, 4.0);
        let (nx, ny) = apply(&new, 3.0, 4.0);
        let (ex, ey) = mapped(&doc, 0, ox, oy);
        assert!(close(nx, ex) && close(ny, ey), "{}", String::from_utf8_lossy(name));
    }
    // The unscaled page still sees the patterns as they were.
    assert_eq!(pattern(1, b"Shade").unwrap(), vec![2.0, 0.0, 0.0, 2.0, 10.0, 20.0]);
    assert_eq!(pattern(1, b"Tile"), None);
}

#[test]
fn a_text_note_whose_subtype_is_given_by_reference_keeps_its_size() {
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [<< /Subtype 5 0 R /Rect [500 500 524 524] >>] >>",
        CONTENT,
        "/Text",
    ]);
    scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    let list = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap().clone();
    assert_eq!(size(rect_at(&doc, list[0].as_dict().unwrap(), b"Rect")), (24.0, 24.0));
}

#[test]
fn a_no_zoom_measurement_keeps_its_scale_and_its_origin_moves_with_it() {
    let annots = "/Annots [<< /Subtype /Line /F 8 /Rect [0 0 100 100] /L [0 100 100 100]                   /Measure << /Type /Measure /Subtype /RL /X [<< /U (ft) /C 0.1 >>] /D [<< /U (in) /C 12 >>] /O [10 90] >> >>]";
    let mut doc = letter(annots);
    scale_pages(&mut doc, &[0], request(306.0, 396.0)).unwrap();
    let list = doc.resolve(page(&doc, 0).get(b"Annots").unwrap()).as_array().unwrap().clone();
    let line = list[0].as_dict().unwrap();
    let l: Vec<f64> = line.get(b"L").unwrap().as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(close(l[2] - l[0], 100.0), "the line keeps its length: {l:?}");
    let m = line.get(b"Measure").unwrap().as_dict().unwrap();
    let x = m.get(b"X").unwrap().as_array().unwrap()[0].as_dict().unwrap().get(b"C").unwrap().as_f64().unwrap();
    assert!(close(x, 0.1), "so it measures as before: {x}");
    // The origin keeps its place against the line's start.
    let o: Vec<f64> = m.get(b"O").unwrap().as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(close(o[0] - l[0], 10.0) && close(o[1] - l[1], -10.0), "{o:?} against {l:?}");
}

/// Three 300×600 pages: the first two share scale 6 (1 pt = 1 ft); the third uses scales 7 to 11.
/// Halving the first page needs 1 pt = 2 ft there: 7 reads so, 8 reads lengths the same to the
/// precision shown but not areas (so it is no match), 9 is not near enough even for lengths, 10 is
/// in other units and 11 is a geospatial scale.
fn shared_scale_doc() -> Document {
    let page = |vp: &str| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 12 0 R /VP [{vp}] >>");
    let vp = |m: u32| format!("<< /BBox [0 0 100 100] /Measure {m} 0 R >>");
    let rl = |c: &str, u: &str| {
        format!(
            "<< /Type /Measure /Subtype /RL /R (1 pt = {c} {u}) /X [<< /U ({u}) /C {c} /D 100 >>] /D [<< /U ({u}) /C 1 >>] /A [<< /U (sq {u}) /C 1 >>] >>"
        )
    };
    build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        &page(&vp(6)),
        &page(&vp(6)),
        &page(&[7, 8, 9, 10, 11].map(vp).join(" ")),
        &rl("1", "ft"),
        &rl("2", "ft"),
        &rl("2.000001", "ft"),
        &rl("2.0004", "ft"),
        &rl("2", "m"),
        "<< /Type /Measure /Subtype /GEO >>",
        CONTENT,
    ])
}

fn obj(n: u32) -> ObjRef {
    ObjRef::new(n, 0)
}

/// The scale the first viewport on page `i` uses.
fn viewport_measure(doc: &Document, i: usize) -> Object {
    let vp = doc.resolve(page(doc, i).get(b"VP").unwrap()).as_array().unwrap()[0].clone();
    doc.resolve(&vp).as_dict().unwrap().get(b"Measure").unwrap().clone()
}

#[test]
fn a_scale_shared_with_a_page_left_alone_is_listed_with_the_scales_that_match() {
    let doc = shared_scale_doc();
    let shared = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [s] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    assert_eq!((s.measure, s.scaled_pages.as_slice(), s.kept_pages.as_slice(), s.scale), (obj(6), &[0][..], &[1][..], Some(0.5)));
    assert_eq!(s.ratio.as_deref(), Some("1 pt = 1 ft"));
    let matches: Vec<ObjRef> = s.matches.iter().map(|m| m.measure).collect();
    assert_eq!(matches, vec![obj(7)], "the same factor and units, to the precision areas show");
    assert!(s.matches_complete);
    assert_eq!(s.matches[0].pages, vec![2]);
}

#[test]
fn a_scale_every_page_uses_asks_nothing_when_every_page_is_scaled() {
    let doc = shared_scale_doc();
    assert_eq!(shared_measures(&doc, &[0, 1, 2], &request(150.0, 300.0)).unwrap(), vec![]);
}

/// The shared-scale document with its second page twice the size, so fitting the first two to
/// 150×300 halves one and quarters the other, and its third page also using obj 6.
fn mixed_doc() -> Document {
    let mut doc = shared_scale_doc();
    let mut second = page(&doc, 1);
    second.set(b"MediaBox".to_vec(), Object::Array([0, 0, 600, 1200].map(Object::Int).to_vec()));
    doc.update_dict(pages(&doc).unwrap()[1].obj, |d| *d = second).unwrap();
    let mut third = page(&doc, 2);
    let mut vp = Dict::new();
    vp.set(b"BBox".to_vec(), Object::Array([0, 0, 100, 100].map(Object::Int).to_vec()));
    vp.set(b"Measure".to_vec(), Object::Ref(obj(6)));
    third.set(b"VP".to_vec(), Object::Array(vec![Object::Dict(vp)]));
    doc.update_dict(pages(&doc).unwrap()[2].obj, |d| *d = third).unwrap();
    doc
}

#[test]
fn pages_scaled_by_different_amounts_have_no_scale_to_share() {
    let doc = mixed_doc();
    let shared = shared_measures(&doc, &[0, 1], &request(150.0, 300.0)).unwrap();
    let [s] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    assert_eq!((s.scale, s.matches.len()), (None, 0));
}

#[test]
fn split_gives_the_scaled_pages_their_own_scale_and_leaves_the_shared_one() {
    let mut doc = shared_scale_doc();
    scale_pages(&mut doc, &[0], request(150.0, 300.0)).unwrap();
    let mine = viewport_measure(&doc, 0).as_ref().unwrap();
    assert!(![6, 7, 8].map(obj).contains(&mine), "a new scale: {mine:?}");
    assert_eq!(viewport_measure(&doc, 1), Object::Ref(obj(6)));
    assert_eq!(doc.resolve(&doc.get(obj(6)).as_dict().unwrap().get(b"R").cloned().unwrap()).as_string().unwrap().to_text(), "1 pt = 1 ft");
}

/// A scale with one factor along x and y serves a saved radius, which a reader refuses through
/// a scale whose axes differ by more than a billionth: such a scale isn't offered or taken, even
/// when every length and area reads the same at the precision shown.
#[test]
fn a_scale_with_one_unit_is_matched_only_by_one_with_one_unit() {
    let rl = |x: &str| {
        format!(
            "<< /Type /Measure /Subtype /RL /X [<< /U (ft) /C {x} /D 100 >>] /Y [<< /U (ft) /C 1 /D 100 >>] /CYX 1 /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>"
        )
    };
    let page = |vp: &str| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 9 0 R /VP [{vp}] >>");
    let vp = |m: u32| format!("<< /BBox [0 0 100 100] /Measure {m} 0 R >>");
    let mut doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        &page(&vp(6)),
        &page(&vp(6)),
        &page(&[7, 8].map(vp).join(" ")),
        "<< /Type /Measure /Subtype /RL /X [<< /U (ft) /C 0.5 /D 100 >>] /Y [<< /U (ft) /C 0.5 /D 100 >>] /CYX 1 /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>",
        &rl("1"),
        &rl("1.000000002"),
        CONTENT,
    ]);
    let shared = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [s] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    assert_eq!(s.matches.iter().map(|m| m.measure).collect::<Vec<_>>(), vec![obj(7)], "only the scale with one unit");
    let reuse = |to: u32| ScaleRequest { shared: SharedMeasures::Reuse(vec![(obj(6), obj(to))]), ..request(150.0, 300.0) };
    assert!(matches!(scale_pages(&mut doc.clone(), &[0], reuse(8)), Err(OrganizeError::Invalid(_))));
    scale_pages(&mut doc, &[0], reuse(7)).unwrap();
    assert_eq!(viewport_measure(&doc, 0), Object::Ref(obj(7)));
}

#[test]
fn reuse_points_the_scaled_pages_at_the_matching_scale() {
    let mut doc = shared_scale_doc();
    let before = [6, 7].map(|n| doc.get(obj(n)).clone());
    let report =
        scale_pages(&mut doc, &[0], ScaleRequest { shared: SharedMeasures::Reuse(vec![(obj(6), obj(7))]), ..request(150.0, 300.0) }).unwrap();
    assert_eq!(viewport_measure(&doc, 0), Object::Ref(obj(7)));
    assert_eq!(viewport_measure(&doc, 1), Object::Ref(obj(6)), "the page left alone keeps its scale");
    assert_eq!([6, 7].map(|n| doc.get(obj(n)).clone()), before, "neither scale changes");
    assert_eq!((report.measures_reused, report.measures), (1, 0));
}

#[test]
fn reuse_of_a_scale_that_does_not_match_is_refused_and_nothing_changes() {
    for (from, to) in [(6, 9), (6, 10), (6, 11), (7, 6), (6, 6)] {
        let mut doc = shared_scale_doc();
        let before = page(&doc, 0);
        let choice = SharedMeasures::Reuse(vec![(obj(from), obj(to))]);
        let refused = scale_pages(&mut doc, &[0], ScaleRequest { shared: choice, ..request(150.0, 300.0) });
        assert!(matches!(refused, Err(OrganizeError::Invalid(_))), "{from} → {to}: {refused:?}");
        assert_eq!(page(&doc, 0), before, "{from} → {to}");
    }
}

/// A long `/R` on a matching scale is listed cut short, once per shared scale it matches; the
/// match itself and its pages are kept.
#[test]
fn a_long_ratio_is_listed_cut_short() {
    let long = "x".repeat(MAX_RATIO_CHARS * 50);
    let page =
        |m: u32| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 8 0 R /VP [<< /BBox [0 0 100 100] /Measure {m} 0 R >>] >>");
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        &page(6),
        &page(6),
        &page(7),
        &format!("<< /Type /Measure /Subtype /RL /R (é{long}) {} >>", readable_entries("/X [<< /U (ft) /C 1 >>]")),
        &format!("<< /Type /Measure /Subtype /RL /R ({long}) {} >>", readable_entries("/X [<< /U (ft) /C 2 >>]")),
        CONTENT,
    ]);
    let shared = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [s] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    let [m] = s.matches.as_slice() else { panic!("one match: {s:?}") };
    assert_eq!((m.measure, m.pages.as_slice(), m.page_count), (obj(7), &[2][..], 1));
    for r in [&s.ratio, &m.ratio] {
        let r = r.as_deref().unwrap();
        assert_eq!(r.chars().count(), MAX_RATIO_CHARS + 1, "cut, with its ellipsis");
        assert!(r.ends_with('…'));
    }
}

/// `entries` with the `/D` and `/A` a reader needs added when absent: ones as coarse as a scale
/// has, so they hold nothing apart that the entries under test do not.
fn readable_entries(entries: &str) -> String {
    let d = if entries.contains("/D [") { "" } else { " /D [<< /U (ft) /C 1 /D 1 >>]" };
    let a = if entries.contains("/A [") { "" } else { " /A [<< /U (sq ft) /C 0.000001 /D 1 >>]" };
    format!("{entries}{d}{a}")
}

/// Pages 1 and 2 share `shared` (obj 6); page 3 uses `candidate` (obj 7). Scaling page 1 by a
/// half doubles the first `/X` factor of its copy.
fn pair_doc(shared: &str, candidate: &str) -> Document {
    pair_doc_as_written(&readable_entries(shared), &readable_entries(candidate))
}

/// [`pair_doc`] with the two scales' entries as given.
fn pair_doc_as_written(shared: &str, candidate: &str) -> Document {
    let page =
        |m: u32| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 8 0 R /VP [<< /BBox [0 0 100 100] /Measure {m} 0 R >>] >>");
    build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        &page(6),
        &page(6),
        &page(7),
        &format!("<< /Type /Measure /Subtype /RL /R (shared) {shared} >>"),
        &format!("<< /Type /Measure /Subtype /RL /R (candidate) {candidate} >>"),
        CONTENT,
    ])
}

fn pair_matches(shared: &str, candidate: &str) -> bool {
    let doc = pair_doc(shared, candidate);
    let listed = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [s] = listed.as_slice() else { panic!("one shared scale: {listed:?}") };
    let listed = s.matches.iter().any(|m| m.measure == obj(7));
    let mut doc = pair_doc(shared, candidate);
    let reused = scale_pages(&mut doc, &[0], ScaleRequest { shared: SharedMeasures::Reuse(vec![(obj(6), obj(7))]), ..request(150.0, 300.0) });
    assert_eq!(listed, reused.is_ok(), "the list and a reuse request agree: {reused:?}");
    listed
}

const FEET_INCHES: &str = "/X [<< /U (ft) /C 1 /D 1 >> << /U (in) /C 12 /D 8 >>]";

#[test]
fn a_chain_matches_only_when_every_format_reads_the_same() {
    let chain = |first: &str, inches: &str| format!("/X [<< /U (ft) /C {first} /D 1 >> << /U (in) /C {inches} /D 8 >>]");
    assert!(pair_matches(FEET_INCHES, &chain("2", "12")), "the same chain");
    assert!(!pair_matches(FEET_INCHES, &chain("2", "13")), "a later factor differs");
}

#[test]
fn a_chain_is_matched_to_the_precision_of_its_last_format() {
    let chain = |first: &str| format!("/X [<< /U (ft) /C {first} /D 1 >> << /U (in) /C 12 /D 8 >>]");
    // 1000 pt reads 24000 in on the rescaled scale: an eighth of an inch is 5.2e-6 of the
    // first factor, far finer than the whole feet the first format alone would show.
    assert!(pair_matches(FEET_INCHES, &chain("2.000004")));
    assert!(!pair_matches(FEET_INCHES, &chain("2.0001")));
}

/// A reading is shown in the distance and area formats, so the first factor is matched to their
/// precision, not only to `/X`'s.
#[test]
fn a_scale_is_matched_to_the_precision_of_its_distance_and_area_formats() {
    let x = |c: &str| format!("/X [<< /U (ft) /C {c} /D 100 >>]");
    let fine = "/D [<< /U (ft) /C 1 /D 1000000 >>]";
    let coarse = "/D [<< /U (ft) /C 1 /D 100 >>]";
    let pair = |c: &str, d: &str| pair_matches(&format!("{} {d}", x("1")), &format!("{} {d}", x(c)));
    assert!(pair("2", fine));
    assert!(pair("2.000001", coarse), "2000 ft and 2000.001 ft both show 2000.00");
    assert!(!pair("2.000001", fine), "2000.000000 ft against 2000.001000 ft");
    let area = "/A [<< /U (sq ft) /C 1 /D 100 >>]";
    assert!(pair("2.000000001", area));
    assert!(!pair("2.000001", area), "a 1000 pt square reads 4 sq ft apart");
}

#[test]
fn a_match_search_cut_short_says_so() {
    // Pages 1 and 2 use S; MAX_MATCHES + 1 more pages each use their own copy of S halved.
    let count = MAX_MATCHES + 3;
    let page = |m: usize| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 3 0 R /VP [<< /BBox [0 0 100 100] /Measure {m} 0 R >>] >>")
    };
    let kids: Vec<String> = (4..4 + count).map(|n| format!("{n} 0 R")).collect();
    let s = 4 + count;
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" ")),
        CONTENT.into(),
    ];
    objs.extend((0..count).map(|i| page(if i < 2 { s } else { s + i - 1 })));
    objs.push(format!("<< /Type /Measure /Subtype /RL {} >>", readable_entries("/X [<< /U (ft) /C 1 >>]")));
    objs.extend((2..count).map(|_| format!("<< /Type /Measure /Subtype /RL {} >>", readable_entries("/X [<< /U (ft) /C 2 >>]"))));
    let doc = build(&objs.iter().map(String::as_str).collect::<Vec<_>>());
    let shared = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [one] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    assert_eq!((one.matches.len(), one.matches_complete), (MAX_MATCHES, false));
}

/// Whether the scale written as `candidate`, with its entries as they are, is listed as a match
/// for `shared`'s rescaled copy.
fn listed_as_written(shared: &str, candidate: &str) -> bool {
    let doc = pair_doc_as_written(shared, candidate);
    let listed = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [s] = listed.as_slice() else { panic!("one shared scale: {listed:?}") };
    s.matches.iter().any(|m| m.measure == obj(7))
}

#[test]
fn a_scale_a_reader_refuses_is_not_listed_as_a_match() {
    let x = |c: &str| format!("/X [<< /U (ft) /C {c} /D 1 >> << /U (in) /C 10000000000000 >>]");
    let rest = "/D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 0.000001 /D 1 >>]";
    let shared = format!("{} {rest}", x("1"));
    assert!(!listed_as_written(&shared, &format!("{} {rest}", x("2"))), "a later factor past 1e12");
    let small = "/X [<< /U (ft) /C 1 /D 1 >> << /U (in) /C 12 >>]";
    let shared = format!("{small} {rest}");
    let candidate = "/X [<< /U (ft) /C 2 /D 1 >> << /U (in) /C 12 >>]";
    assert!(listed_as_written(&shared, &format!("{candidate} {rest}")), "the control: the same scale with a factor in range");
    assert!(!listed_as_written(&shared, &format!("{candidate} /A [<< /U (sq ft) /C 0.000001 /D 1 >>]")), "no /D");
    assert!(!listed_as_written(&shared, &format!("{candidate} /D [<< /U (ft) /C 1 >>]")), "no /A");
}

#[test]
fn a_distance_precision_that_is_not_a_whole_number_reads_as_a_hundredth() {
    // A reader takes `/D 2.5` as its default, 100: 2000 ft and 2000.1 ft show apart.
    let x = |c: &str, d: &str| format!("/X [<< /U (ft) /C {c} {d} >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 0.000001 /D 1 >>]");
    assert!(listed_as_written(&x("1", "/D 2.5"), &x("2", "/D 2.5")), "the control: the same factor");
    assert!(!listed_as_written(&x("1", "/D 2.5"), &x("2.0001", "/D 2.5")));
    assert!(listed_as_written(&x("1", "/D 2.0"), &x("2.0000001", "/D 2.0")), "a whole number written as a real is one");
}

#[test]
fn an_empty_decimal_mark_is_the_point_for_areas_too() {
    // Every chain is plain, so areas are shown to the distance's step, finer than the area's own.
    let x = |c: &str| format!("/X [<< /U (ft) /C {c} /RD () >>] /D [<< /U (ft) /C 1 /RD () >>] /A [<< /U (sq ft) /C 1 /D 1 /RD () >>]");
    assert!(!listed_as_written(&x("1"), &x("2.0000001")), "an area 0.4 sq ft apart shows apart to 0.01");
    assert!(listed_as_written(&x("1"), &x("2")));
}

#[test]
fn origins_match_to_what_a_coordinate_reading_shows() {
    // 1 pt = 1e6 ft: an origin 5e-7 off reads half a foot off, past the hundredth a coordinate shows.
    let x = |o: &str| format!("/X [<< /U (ft) /C 1000000 >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1000000000000 /D 1 >>] /O [{o}]");
    assert!(listed_as_written(&x("10 10").replace("1000000 >>", "500000 >>"), &x("5 5")), "the same origin once scaled");
    assert!(!listed_as_written(&x("10 10").replace("1000000 >>", "500000 >>"), &x("5.0000005 5")));
}

#[test]
fn scales_differing_only_in_origin_angles_slopes_or_axis_ratio_do_not_match() {
    let x = |c: &str| format!("/X [<< /U (ft) /C {c} >>]");
    assert!(pair_matches(&x("1"), &x("2")), "the control: these match");
    for (shared, candidate) in [
        ("", "/O [5 5]"),
        ("/T [<< /U (deg) /C 1 >>]", "/T [<< /U (deg) /C 2 >>]"),
        ("/T [<< /U (deg) /C 1 >>]", ""),
        ("/S [<< /U (%) /C 100 >>]", "/S [<< /U (in/ft) /C 12 >>]"),
        ("/CYX 2", "/CYX 3"),
        ("/CYX 2", ""),
    ] {
        assert!(!pair_matches(&format!("{} {shared}", x("1")), &format!("{} {candidate}", x("2"))), "{shared} vs {candidate}");
    }
}

#[test]
fn reuse_is_refused_when_the_pages_are_scaled_by_different_amounts() {
    let mut doc = mixed_doc();
    // On the third page, obj 7 reads as the first page's rescaled copy and a new scale as the
    // second page's.
    let mut quarter = doc.get(obj(7)).as_dict().unwrap().clone();
    let mut x = quarter.get(b"X").unwrap().as_array().unwrap()[0].as_dict().unwrap().clone();
    x.set(b"C".to_vec(), Object::Int(4));
    quarter.set(b"X".to_vec(), Object::Array(vec![Object::Dict(x)]));
    let quarter = doc.add(Object::Dict(quarter));
    let mut third = page(&doc, 2);
    let mut vps = doc.resolve(third.get(b"VP").unwrap()).as_array().unwrap().to_vec();
    for m in [obj(7), quarter] {
        let mut vp = Dict::new();
        vp.set(b"BBox".to_vec(), Object::Array([0, 0, 100, 100].map(Object::Int).to_vec()));
        vp.set(b"Measure".to_vec(), Object::Ref(m));
        vps.push(Object::Dict(vp));
    }
    third.set(b"VP".to_vec(), Object::Array(vps));
    doc.update_dict(pages(&doc).unwrap()[2].obj, |d| *d = third).unwrap();
    let before = page(&doc, 0);
    for to in [obj(7), quarter] {
        let choice = SharedMeasures::Reuse(vec![(obj(6), to)]);
        let refused = scale_pages(&mut doc, &[0, 1], ScaleRequest { shared: choice, ..request(150.0, 300.0) });
        assert!(matches!(refused, Err(OrganizeError::Invalid(_))), "{to:?}: {refused:?}");
        assert_eq!(page(&doc, 0), before);
    }
}

#[test]
fn a_scale_written_to_another_precision_or_style_does_not_match() {
    let x = |c: &str, format: &str| format!("/X [<< /U (ft) /C {c} {format} >>]");
    assert!(pair_matches(&x("1", "/D 100"), &x("2", "")), "an absent /D reads as 100");
    assert!(pair_matches(&x("1", "/D 100"), &x("2.0", "/D 100.0")), "100 written as a real");
    for other in ["/D 1", "/F /R", "/RD (,)", "/FD true", "/O /P"] {
        assert!(!pair_matches(&x("1", "/D 100"), &x("2", &format!("/D 100 {other}"))), "{other}");
    }
}

#[test]
fn a_query_refuses_a_comment_the_scaling_would_refuse() {
    let page = |annots: &str| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 9 0 R {annots} >>");
    let rl = |c: &str| format!("<< /Type /Measure /Subtype /RL /X [<< /U (ft) /C {c} >>] >>");
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        &page("/Annots [6 0 R]"),
        &page("/Annots [6 0 R]"),
        &page("/VP [<< /BBox [0 0 100 100] /Measure 8 0 R >>]"),
        "<< /Subtype /Line /Rect [0 0 10 10] /L [0 0 10 10] /Measure 7 0 R >>",
        &rl("1"),
        &rl("2"),
        CONTENT,
    ]);
    let refused = shared_measures(&doc, &[0], &request(150.0, 300.0));
    assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("share")), "{refused:?}");
    assert_eq!(shared_measures(&doc, &[0, 1], &request(150.0, 300.0)).unwrap(), vec![], "scaled together, nothing is shared");
}

#[test]
fn the_pages_listed_with_a_shared_scale_are_bounded() {
    // Page 1 and the next KEPT pages use scale S; the KEPT + 1 pages after them use C, which
    // reads as S halved.
    const KEPT: usize = MAX_LISTED_PAGES * 3;
    let count = 2 * KEPT + 2;
    let (s, c, content) = (3 + count, 4 + count, 5 + count);
    let page = |m: usize| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents {content} 0 R /VP [<< /BBox [0 0 100 100] /Measure {m} 0 R >>] >>")
    };
    let kids: Vec<String> = (3..3 + count).map(|n| format!("{n} 0 R")).collect();
    let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" "))];
    objs.extend((0..count).map(|i| page(if i <= KEPT { s } else { c })));
    objs.push(format!("<< /Type /Measure /Subtype /RL {} >>", readable_entries("/X [<< /U (ft) /C 1 >>]")));
    objs.push(format!("<< /Type /Measure /Subtype /RL {} >>", readable_entries("/X [<< /U (ft) /C 2 >>]")));
    objs.push(CONTENT.into());
    let doc = build(&objs.iter().map(String::as_str).collect::<Vec<_>>());
    let shared = shared_measures(&doc, &[0], &request(150.0, 300.0)).unwrap();
    let [s] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    let [m] = s.matches.as_slice() else { panic!("one match: {s:?}") };
    assert_eq!((s.kept_count, m.page_count), (KEPT, KEPT + 1), "the counts are whole");
    assert_eq!((s.kept_pages.len(), m.pages.len()), (MAX_LISTED_PAGES, MAX_LISTED_PAGES), "the lists are cut at the cap");
    assert_eq!(m.pages.first(), Some(&(KEPT + 1)), "the list starts at the first page");
}

/// One Letter page with a redaction mark holding `quads`.
fn redaction(quads: &str) -> Document {
    letter(&format!("/Annots [<< /Subtype /Redact /Rect [100 100 200 200] /QuadPoints [{quads}] >>]"))
}

#[test]
fn a_redaction_mark_that_cannot_move_in_full_is_refused() {
    let mut doc = redaction("100 200 200 200 100 100 200 100");
    scale_pages(&mut doc, &[0], request(1224.0, 1584.0)).unwrap();
    for quads in ["100 200 200 200 100 100 200 (x)", "100 200 200 200 100 100 200", "100 200 200 200 100 100 2e38 100"] {
        let mut doc = redaction(quads);
        let before = page(&doc, 0);
        for refused in
            [scale_pages(&mut doc, &[0], request(1224.0, 1584.0)).map(|_| ()), shared_measures(&doc, &[0], &request(1224.0, 1584.0)).map(|_| ())]
        {
            assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("redaction")), "{quads}: {refused:?}");
        }
        assert_eq!(page(&doc, 0), before, "{quads}: nothing moved");
    }
}

#[test]
fn a_no_zoom_redaction_mark_still_covers_the_content_it_marked() {
    let mut doc = letter("/Annots [<< /Subtype /Redact /F 8 /Rect [100 100 200 200] /QuadPoints [100 200 200 200 100 100 200 100] >>]");
    scale_pages(&mut doc, &[0], request(1224.0, 1584.0)).unwrap();
    let annots = page(&doc, 0).get(b"Annots").cloned().unwrap();
    let mark = doc.resolve(&annots).as_array().unwrap()[0].as_dict().cloned().unwrap();
    assert_eq!(rect_at(&doc, &mark, b"Rect"), [200.0, 200.0, 400.0, 400.0], "the mark scales with the content");
    let quads: Vec<f64> = mark.get(b"QuadPoints").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(quads, [200.0, 400.0, 400.0, 400.0, 200.0, 200.0, 400.0, 200.0]);
}

#[test]
fn a_fraction_without_a_denominator_reads_in_sixteenths() {
    let x = |c: &str, format: &str| format!("/X [<< /U (ft) /C {c} /F /F {format} >>]");
    assert!(pair_matches(&x("1", ""), &x("2", "/D 16")), "an absent /D reads as 16 for a fraction");
    assert!(!pair_matches(&x("1", ""), &x("2", "/D 100")), "not as 100");
}

#[test]
fn factors_scaling_leaves_alone_must_be_equal() {
    let x = |c: &str| format!("/X [<< /U (ft) /C {c} >>]");
    let d = |c: &str| format!("/D [<< /U (ft) /C {c} /D 1000000 >>]");
    assert!(pair_matches(&format!("{} {}", x("1"), d("1")), &format!("{} {}", x("2"), d("1"))), "the control: these match");
    // 1000 pt would read a thousand millionths apart.
    assert!(!pair_matches(&format!("{} {}", x("1"), d("1")), &format!("{} {}", x("2"), d("1.000001"))), "a distance factor");
    let chain = |inches: &str| format!("/X [<< /U (ft) /C 2 /D 1 >> << /U (in) /C {inches} /D 8 >>]");
    assert!(!pair_matches(FEET_INCHES, &chain("12.000001")), "a later factor");
    assert!(!pair_matches(&format!("{} /CYX 2", x("1")), &format!("{} /CYX 2.000001", x("2"))), "the axis ratio");
}

/// A scale a measurement reader can't read (a factor below 1e-12) is neither listed nor reused,
/// while one with the split copy's own factor still is.
#[test]
fn a_scale_a_reader_cannot_read_is_not_offered() {
    let x = |c: &str| format!("/X [<< /U (ft) /C {c} /D 100 >>]");
    assert!(!pair_matches(&x("0.000000000001"), &x("0.0000000000005")));
    assert!(pair_matches(&x("0.000000000001"), &x("0.000000000002")));
    let with_y = |c: &str| format!("{} /Y [<< /U (ft) /C {c} /D 100 >>]", x(c));
    assert!(!pair_matches(&with_y("1"), &with_y("2")), "a /Y without /CYX");
    // An empty /Y is not an absent one: a reader refuses it.
    assert!(!pair_matches(&x("1"), &format!("{} /Y []", x("2"))));
    assert!(pair_matches(&x("1"), &x("2")), "an absent /Y still matches");
}

/// Plain single-unit decimal scales show areas to the distance format's precision, so an area
/// is matched to that step, not to `/A`'s coarser one.
#[test]
fn a_plain_scale_matches_areas_to_the_precision_they_are_shown() {
    let scale =
        |c: &str, rd: &str| format!("/X [<< /U (ft) /C {c} /D 100 >>] /D [<< /U (ft) /C 1 /D 1000000 >>] /A [<< /U (sq ft) /C 1 /D 100 {rd} >>]");
    assert!(pair_matches(&scale("1", ""), &scale("2", "")));
    assert!(!pair_matches(&scale("1", ""), &scale("2.0000000004", "")), "a 1000 pt square reads 4000000.000000 against 4000000.001600");
    let comma = "/RD (,)";
    assert!(pair_matches(&scale("1", comma), &scale("2.0000000004", comma)), "an area shown in its own format, to 0.01");
}

/// A scale accepted under two generations is one scale to reuse: naming either generation
/// points every viewport that names either at the chosen scale, with no split copy.
#[test]
fn reuse_of_a_scale_named_by_two_generations_covers_both() {
    let leaf = |vp: &str| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Contents 8 0 R /VP [{vp}] >>");
    let rl = |c: &str| {
        format!(
            "<< /Type /Measure /Subtype /RL /R (1 pt = {c} ft) /X [<< /U (ft) /C {c} /D 100 >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>"
        )
    };
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        &leaf("<< /BBox [0 0 100 100] /Measure 6 1 R >> << /BBox [0 0 100 100] /Measure 6 0 R >>"),
        &leaf("<< /BBox [0 0 100 100] /Measure 6 0 R >>"),
        &leaf("<< /BBox [0 0 100 100] /Measure 7 0 R >>"),
        &rl("1"),
        &rl("2"),
        CONTENT,
    ];
    for named in [ObjRef::new(6, 0), ObjRef::new(6, 1)] {
        let mut doc = build_with_header_generation(&objs, 6);
        let choice = SharedMeasures::Reuse(vec![(named, obj(7))]);
        let report = scale_pages(&mut doc, &[0], ScaleRequest { shared: choice, ..request(150.0, 300.0) }).unwrap();
        let vps = doc.resolve(page(&doc, 0).get(b"VP").unwrap()).as_array().cloned().unwrap();
        let scales: Vec<Object> = vps.iter().map(|v| doc.resolve(v).as_dict().unwrap().get(b"Measure").cloned().unwrap()).collect();
        assert_eq!(scales, vec![Object::Ref(obj(7)); 2], "{named:?}: both viewports reuse 7 0 R");
        assert_eq!(report.measures, 0, "{named:?}: no split copy");
    }
    // Both generations in one request name one scale twice.
    let mut doc = build_with_header_generation(&objs, 6);
    let twice = SharedMeasures::Reuse(vec![(ObjRef::new(6, 0), obj(7)), (ObjRef::new(6, 1), obj(7))]);
    let refused = scale_pages(&mut doc, &[0], ScaleRequest { shared: twice, ..request(150.0, 300.0) });
    assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("named twice")), "{refused:?}");
}
