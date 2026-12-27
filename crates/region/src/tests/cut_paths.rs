// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

//! Paths that cross the edge of the saved area keep the part inside and nothing else.

use pdfcraft_cos::{Document, Object, SaveOptions, write_full};

use super::{AREA, extract_region, open, page_with};

const MARK: &str = "BT /F1 10 Tf 30 300 Td (PAGEMARK) Tj ET";

/// Where the cut really is: the area, past which the export lets content reach by its tolerance
/// (`crate::TOLERANCE`), and nothing a path keeps may be outside it.
const CUT: [f64; 4] = [AREA[0] - 0.001, AREA[1] - 0.001, AREA[2] + 0.001, AREA[3] + 0.001];

/// The saved page's content stream, found by its marker word.
fn stream_with(out: &Document, word: &str) -> String {
    // Written out and read back, so what the new page no longer reaches is not looked at.
    let bytes = write_full(out, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    let again = open(bytes);
    for (_, obj) in again.scan_objects() {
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

/// Every point is inside the cut (the export's own proof has run by then; this one only absorbs
/// the arithmetic of mapping a point back by hand).
fn assert_inside(pts: &[(f64, f64)], what: &str) {
    const EPS: f64 = 1e-9;
    assert!(!pts.is_empty(), "{what}: nothing was kept");
    for (x, y) in pts {
        assert!(*x >= CUT[0] - EPS && *x <= CUT[2] + EPS && *y >= CUT[1] - EPS && *y <= CUT[3] + EPS, "{what}: ({x}, {y}) is outside");
    }
}

fn span(pts: &[(f64, f64)]) -> [f64; 4] {
    pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)])
}

#[test]
fn a_page_sized_fill_survives_as_the_cut() {
    let (_, page) = saved("0.9 g 0 0 400 400 re f", &[], "");
    let pts = points(&page);
    assert_inside(&pts, "the background");
    let b = span(&pts);
    assert!((0..4).all(|i| (b[i] - CUT[i]).abs() < 1e-9), "it covers the cut, no more and no less: {b:?}");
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
    // The second subpath crosses the edge, so the path is cut and written again.
    let (_, page) = saved("100 100 m 150 100 l h 150 150 l 333.5 150 l S", &[], "");
    assert!(!page.contains("150 100 m"), "the new subpath began where the close left off: {page}");
    assert_eq!(page.matches("100 100 m").count(), 2, "both subpaths begin at the start: {page}");
    assert!(!page.contains("333.5"), "{page}");
}

#[test]
fn a_path_with_a_great_many_curves_is_removed_whole_not_written_out() {
    // Fewer than the operator cap, but each flattens to a thousand points.
    let curves = "0 0 m ".to_string() + &"-9000 200 9000 300 20 20 c ".repeat(2_000) + "S";
    let (_, page) = saved(&curves, &[], "");
    assert_eq!(tokens(&page, "c") + tokens(&page, "l"), 0, "the output was not bounded");
    let ops = "0 0 m ".to_string() + &"20 20 l ".repeat(60_000) + "S";
    let (_, page) = saved(&ops, &[], "");
    assert_eq!(tokens(&page, "l"), 0, "a path past the operator cap was written out");
}

/// The first path of each test takes the saved page's own marker; these hold what must not be in it.
fn nowhere(page: &str, what: &str) {
    assert!(!page.contains("333.5") && !page.contains("377.25"), "{what}: a number from outside is left: {page}");
}

#[test]
fn a_lone_move_outside_goes_from_a_path_that_stays_inside() {
    for (what, content, painted) in [
        ("a fill", "333.5 377.25 m 30 90 40 40 re f", "f"),
        ("a stroke", "333.5 377.25 m 30 90 m 90 90 l S", "S"),
        ("a path that paints nothing", "0 g 333.5 377.25 m 30 90 40 40 re n 30 30 5 5 re f", "f"),
        ("a move that is closed at once", "30 90 40 40 re 333.5 377.25 m h f", "f"),
    ] {
        let (_, page) = saved(content, &[], "");
        nowhere(&page, what);
        assert!(tokens(&page, painted) >= 1, "{what}: what was inside is gone: {page}");
    }
}

#[test]
fn a_clip_or_a_path_that_paints_nothing_keeps_no_point_from_outside() {
    for (what, content) in [
        ("a clip with a lone move", "q 333.5 377.25 m 30 30 100 100 re W n 0 g 40 40 5 5 re f Q"),
        ("a clip of only a lone move", "q 333.5 377.25 m W n 0 g 40 40 5 5 re f Q"),
        ("a path that is not painted", "333.5 377.25 m 333.5 100 l n 0 g 40 40 5 5 re f"),
        ("a path that crosses the edge and is not painted", "30 30 m 333.5 377.25 l 30 90 l h n 0 g 40 40 5 5 re f"),
    ] {
        let (_, page) = saved(content, &[], "");
        nowhere(&page, what);
    }
}

#[test]
fn a_segment_with_no_current_point_adds_no_ink() {
    let (_, page) = saved("333.5 100 l 40 40 l S", &[], "");
    nowhere(&page, "a stroke with no start");
    assert_eq!(tokens(&page, "S"), 0, "ink was drawn from the origin: {page}");
    let (_, page) = saved("333.5 100 l 30 90 40 40 re f", &[], "");
    nowhere(&page, "a fill after a stray line");
    assert_eq!(tokens(&page, "f"), 1, "{page}");
}

#[test]
fn a_page_spends_one_allowance_of_points_across_all_its_paths() {
    // 30,000 segments is far under the cap for one path; ten of them are not under it for a page.
    let zigzag = |y: usize| {
        let mut path = format!("20 {y} m ");
        for i in 0..30_000 {
            path += &format!("{} {y} l ", if i % 2 == 0 { 300 } else { 40 });
        }
        path + "S "
    };
    let content: String = (0..10).map(|i| zigzag(30 + i * 20)).collect();
    let (_, page) = saved(&content, &[], "");
    let kept = tokens(&page, "S");
    assert!((1..10).contains(&kept), "the allowance was per path, or nothing was kept: {kept} strokes");
}

#[test]
fn a_wide_stroke_whose_centre_is_outside_is_dropped_whole() {
    // Its ink, 80 across, reaches 30 points in; the cut works on the centreline and says so.
    let (_, page) = saved("80 w 230 100 m 230 300 l S 30 90 40 40 re f", &[], "");
    assert_eq!(tokens(&page, "S"), 0, "{page}");
    assert!(!page.contains("230"), "{page}");
}

/// Whether the saved page's resources list `name` under `kind`.
fn lists(out: &Document, kind: &[u8], name: &str) -> bool {
    let page = pdfcraft_model::page_at(out, 0).unwrap();
    let res = out.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    res.get(kind).map(|k| out.resolve(k)).and_then(|k| k.as_dict().map(|d| d.contains(name.as_bytes()))).unwrap_or(false)
}

#[test]
fn what_only_outside_paint_used_leaves_the_file() {
    let res = "/ColorSpace << /CSOUT [/Indexed /DeviceRGB 1 <000000ffffff>] /CSIN [/Indexed /DeviceRGB 1 <000000ffffff>] >> /Pattern << /POUT 7 0 R /PIN 7 0 R >>";
    let cell = ("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 8 8] /XStep 8 /YStep 8 /Resources << >>", "0 0 4 4 re f");
    let content = "/CSOUT cs 0 sc 300 300 50 50 re f /Pattern cs /POUT scn 300 100 50 50 re f \
                   /CSIN cs 1 sc 30 30 20 20 re f /Pattern cs /PIN scn 60 30 20 20 re f";
    let (out, _) = saved(content, &[cell], res);
    for (kind, name) in [(b"ColorSpace".as_slice(), "CSOUT"), (b"Pattern", "POUT")] {
        assert!(!lists(&out, kind, name), "{name} is still listed in the saved page's resources");
    }
    for (kind, name) in [(b"ColorSpace".as_slice(), "CSIN"), (b"Pattern", "PIN")] {
        assert!(lists(&out, kind, name), "{name} was lost though paint inside uses it");
    }
}

#[test]
fn a_page_naming_or_nesting_without_bound_is_refused_not_followed() {
    let names: String = (0..300).map(|i| format!("/G{i} gs ")).collect();
    let nest = "q ".repeat(300);
    for (what, content) in [("many graphics states", format!("{names}q Q 30 90 40 40 re f")), ("deep nesting", format!("{nest}30 90 40 40 re f"))] {
        let page = page_with(&format!("{MARK} {content}"), "", &[]);
        assert!(extract_region(&open(page), 0, AREA).is_err(), "{what}: the page was followed without a bound");
    }
}

#[test]
fn closing_a_stroke_closes_only_its_last_subpath() {
    let (_, page) = saved("2 w 30 100 m 100 100 l 100 150 l 400 200 m 410 200 l s", &[], "");
    assert_eq!(tokens(&page, "h"), 0, "the first subpath was open and stays open: {page}");
    assert_eq!(tokens(&page, "S"), 1);
    let (_, closed) = saved("2 w 30 100 m 100 100 l 100 150 l h 400 200 m 410 200 l s", &[], "");
    assert_eq!(tokens(&closed, "h"), 1, "a subpath closed by `h` stays closed: {closed}");
    let (_, last) = saved("2 w 400 200 m 410 200 l 30 100 m 100 100 l 100 150 l s", &[], "");
    assert_eq!(tokens(&last, "h"), 1, "the current subpath is the one `s` closes: {last}");
}

#[test]
fn a_curve_that_runs_past_its_end_and_back_keeps_the_part_inside() {
    let (_, page) = saved("2 w 30 100 m 500 100 500 100 40 100 c S", &[], "");
    let pts = points(&page);
    assert_inside(&pts, "the curve");
    assert!(span(&pts)[2] > 190.0, "the curve was cut to its chord, not at the edge: {page}");
}

#[test]
fn a_path_the_content_never_paints_is_not_left_with_points_outside() {
    let (_, page) = saved("30 90 40 40 re f 333.5 377.25 m 350 390 l", &[], "");
    assert!(!page.contains("333.5") && page.contains("30 90 40 40 re"), "{page}");
    // Met before a text operator, the open path is refused, not written.
    let page = page_with(&format!("{MARK} 30 90 40 40 re f 333.5 377.25 m 350 390 l BT ET"), "", &[]);
    assert!(extract_region(&open(page), 0, AREA).is_err());
}
