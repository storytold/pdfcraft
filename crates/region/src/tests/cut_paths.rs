// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

//! Paths that cross the edge of the saved area keep the part inside and nothing else.

use pdfcraft_cos::{Document, Object};

use super::{AREA, extract_region, open, page_with};

const MARK: &str = "BT /F1 10 Tf 30 300 Td (PAGEMARK) Tj ET";

/// The saved page's content stream, found by its marker word.
fn stream_with(out: &Document, word: &str) -> String {
    for (_, obj) in out.scan_objects() {
        if let Object::Stream(s) = &*obj
            && let Ok(d) = s.decoded()
            && String::from_utf8_lossy(&d).contains(word)
        {
            return String::from_utf8_lossy(&d).into_owned();
        }
    }
    panic!("no stream holds {word}");
}

/// The points path operators of `content` name, through the last `cm`, in page space.
fn points(content: &str) -> Vec<(f64, f64)> {
    let (mut nums, mut m, mut out) = (Vec::<f64>::new(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], Vec::new());
    let mut put = |x: f64, y: f64, m: &[f64; 6]| out.push((m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
    for t in content.split_whitespace() {
        if let Ok(v) = t.parse::<f64>() {
            nums.push(v);
            continue;
        }
        match t {
            "cm" if nums.len() == 6 => m = [nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]],
            "m" | "l" | "c" if nums.len() % 2 == 0 => nums.chunks(2).for_each(|p| put(p[0], p[1], &m)),
            "re" if nums.len() == 4 => {
                put(nums[0], nums[1], &m);
                put(nums[0] + nums[2], nums[1] + nums[3], &m);
            }
            _ => {}
        }
        nums.clear();
    }
    out
}

fn tokens(content: &str, op: &str) -> usize {
    content.split_whitespace().filter(|t| *t == op).count()
}

fn saved(content: &str, extra: &[(&str, &str)], resources: &str) -> (Document, String) {
    let (out, _) = extract_region(&open(page_with(&format!("{MARK} {content}"), resources, extra)), 0, AREA).unwrap();
    let page = stream_with(&out, "PAGEMARK");
    (out, page)
}

/// Every point is inside the area (the export's own proof, which allows no tolerance, has run
/// by then; this one only absorbs the arithmetic of mapping a point back by hand).
fn assert_inside(pts: &[(f64, f64)], what: &str) {
    const EPS: f64 = 1e-9;
    assert!(!pts.is_empty(), "{what}: nothing was kept");
    for (x, y) in pts {
        assert!(*x >= AREA[0] - EPS && *x <= AREA[2] + EPS && *y >= AREA[1] - EPS && *y <= AREA[3] + EPS, "{what}: ({x}, {y}) is outside");
    }
}

fn span(pts: &[(f64, f64)]) -> [f64; 4] {
    pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)])
}

#[test]
fn a_page_sized_fill_survives_as_the_area() {
    let (_, page) = saved("0.9 g 0 0 400 400 re f", &[], "");
    let pts = points(&page);
    assert_inside(&pts, "the background");
    let b = span(&pts);
    assert!((0..4).all(|i| (b[i] - AREA[i]).abs() < 1e-9), "it covers the area: {b:?}");
    assert_eq!(tokens(&page, "f"), 1);
}

#[test]
fn no_number_from_outside_is_left_in_the_saved_page() {
    let (_, page) = saved("0 0 m 311.25 100 l 311.25 213.5 l 0 300 l f 30 90 300 40 re f", &[], "");
    assert_inside(&points(&page), "the fills");
    for outside in ["311.25", "213.5", "330", "340"] {
        assert!(!page.contains(outside), "{outside} is still in the saved page");
    }
}

#[test]
fn crossing_lines_curves_and_outlines_keep_their_inside() {
    for (what, content) in [
        ("a line", "2 w 0 100 m 300 100 l S"),
        ("a line the other way", "2 w 300 120 m 30 120 l S"),
        ("a curve", "2 w 30 200 m 100 260 300 260 300 200 c S"),
        ("an outline", "2 w 100 100 300 50 re S"),
        ("a closed shape", "2 w 100 100 m 300 100 l 300 200 l h S"),
        ("a curve across both sides", "2 w 0 150 m 100 300 100 0 400 150 c S"),
    ] {
        let (_, page) = saved(content, &[], "");
        assert_inside(&points(&page), what);
        assert!(tokens(&page, "S") >= 1, "{what}: its stroke is gone");
    }
}

#[test]
fn an_even_odd_fill_keeps_its_hole() {
    let (_, page) = saved("10 10 380 380 re 60 60 50 50 re f*", &[], "");
    assert_inside(&points(&page), "the ring");
    assert_eq!(tokens(&page, "f*"), 1);
    assert_eq!(tokens(&page, "h"), 2, "the outer shape and the hole are both there");
    assert!(page.contains("60 60 m"), "the hole is exactly where it was");
}

#[test]
fn a_rotated_page_matrix_is_cut_in_its_own_space() {
    let (_, page) = saved("q 0.6 0.8 -0.8 0.6 40 -100 cm -300 -300 900 900 re f 0 0 m 500 0 l S Q", &[], "");
    assert_inside(&points(&page), "a rotated fill and line");
    assert_eq!(tokens(&page, "f"), 1);
}

#[test]
fn a_fill_and_stroke_in_one_operator_is_cut_as_both() {
    let (_, page) = saved("1 0 0 rg 0 0 1 RG 5 w 100 100 300 100 re B", &[], "");
    assert_inside(&points(&page), "B");
    assert_eq!((tokens(&page, "f"), tokens(&page, "S")), (1, 1));
}

#[test]
fn a_clip_that_crosses_the_edge_is_cut_too() {
    let (_, page) = saved("q 10 10 380 380 re W n 0 g 30 30 20 20 re f Q", &[], "");
    assert_inside(&points(&page), "the clip");
}

#[test]
fn a_crossing_path_inside_a_form_is_cut_where_the_form_is_placed() {
    let form = (
        "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /Font << /F1 5 0 R >> >>",
        "BT /F1 10 Tf 30 300 Td (FORMMARK) Tj ET 0 0 400 400 re f",
    );
    let (out, _) = saved("/X Do", &[form], "/XObject << /X 7 0 R >>");
    let inner = stream_with(&out, "FORMMARK");
    assert_inside(&points(&inner), "the form");
}

#[test]
fn a_pattern_fill_across_the_edge_keeps_its_pattern() {
    let cell = ("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 8 8] /XStep 8 /YStep 8 /Resources << >>", "0 0 4 4 re f");
    let (out, page) = saved("/Pattern cs /P scn 0 0 400 400 re f", &[cell], "/Pattern << /P 7 0 R >>");
    assert_inside(&points(&page), "the pattern fill");
    let page = pdfcraft_model::page_at(&out, 0).unwrap();
    let res = out.resolve(page.dict.get(b"Resources").unwrap());
    assert!(res.as_dict().unwrap().contains(b"Pattern"), "the pattern stays");
}

#[test]
fn a_path_that_cannot_be_cut_safely_is_removed_whole() {
    let (_, page) = saved("0 0 m 1000000000000000000000 0 l 1000000000000000000000 100 l f", &[], "");
    assert!(points(&page).is_empty() && tokens(&page, "f") == 0, "{page}");
}

#[test]
fn a_segment_after_a_close_starts_where_the_close_returned_to() {
    let (_, page) = saved("100 100 m 150 100 l h 150 150 l S", &[], "");
    assert!(!page.contains("150 150 m"), "the new subpath began at its own end: {page}");
    assert!(page.contains("150 150 l"));
}

#[test]
fn a_path_with_a_great_many_curves_is_removed_whole_not_written_out() {
    let curves = "0 0 m ".to_string() + &"-9000 200 9000 300 20 20 c ".repeat(60_000) + "S";
    let (_, page) = saved(&curves, &[], "");
    assert_eq!(tokens(&page, "c"), 0, "the output was not bounded");
}
