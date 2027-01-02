//! A comment shape smaller than a point is drawn, saved and resized like any other: at 1600% or
//! more of zoom a short drag is a fraction of a point. What stays refused is a box the file
//! cannot tell from nothing (zero, NaN, infinite, or a span `f32` or three decimals round away).

use crate::support;

use pdfcraft_annot::{FillMark, LineEnding, Meta, NewAnnotation, Shape, StampKind, Style, add_annotation, set_rect};
use pdfcraft_cos::{Dict, Document, Object};

use support::fixture::{ALL_SAVES, annot_entries, blank, dict_of, nums, save_and_reopen};

fn meta() -> Meta {
    Meta { date: Some("D:20261001120000Z".into()), id: "tiny".into() }
}

fn new(shape: Shape, width: f64) -> NewAnnotation {
    let mut style = Style::default_for(&shape);
    style.width = width;
    NewAnnotation { page: 0, shape, style, contents: "x".into(), author: "Ada".into() }
}

/// A square `side` points wide with its lower left at (100, 100).
fn square(side: f64) -> [f64; 4] {
    [100.0, 100.0, 100.0 + side, 100.0 + side]
}

/// One of every shape that is drawn in a box or between points, all `side` across.
fn shapes(side: f64) -> Vec<(&'static str, Shape)> {
    let r = square(side);
    let (a, b) = ([100.0, 100.0], [100.0 + side, 100.0 + side]);
    vec![
        ("rectangle", Shape::Rectangle { rect: r }),
        ("oval", Shape::Oval { rect: r }),
        ("text box", Shape::TextBox { rect: r, font_size: 12.0 }),
        ("typewriter", Shape::Typewriter { rect: r, font_size: 12.0 }),
        ("stamp", Shape::Stamp { rect: r, stamp: StampKind::Approved, by: None }),
        ("mark", Shape::Mark { rect: r, mark: FillMark::Check }),
        ("caret", Shape::Caret { rect: r }),
        ("callout", Shape::Callout { rect: r, knee: [90.0, 90.0], point: [80.0, 80.0], font_size: 12.0, ending: LineEnding::OpenArrow }),
        ("line", Shape::Line { from: a, to: b, start: LineEnding::None, end: LineEnding::None }),
        ("connected lines", Shape::PolyLine { vertices: vec![a, [a[0] + side, a[1]], b], start: LineEnding::None, end: LineEnding::None }),
        ("polygon", Shape::Polygon { vertices: vec![a, [a[0] + side, a[1]], b], cloud: false }),
    ]
}

/// The `/AP /N` content of `d`.
fn appearance(doc: &Document, d: &Dict) -> String {
    let n = d.get(b"AP").map(|a| doc.resolve(a)).and_then(|a| a.as_dict().and_then(|a| a.reference(b"N"))).expect("has /AP /N");
    let Object::Stream(s) = &*doc.get(n) else { panic!("/AP /N is not a stream") };
    String::from_utf8_lossy(&s.decoded().expect("decodes")).into_owned()
}

/// Every `re` in `content` has a width and height of zero or more: none is inverted.
fn assert_no_inverted_rectangle(label: &str, content: &str) {
    let tokens: Vec<&str> = content.split_whitespace().collect();
    for (i, t) in tokens.iter().enumerate() {
        if *t == "re" {
            for v in &tokens[i - 2..i] {
                assert!(v.parse::<f64>().expect("a number") >= 0.0, "{label}: inverted `re` in {content}");
            }
        }
    }
    assert!(!content.contains("NaN") && !content.contains("inf"), "{label}: {content}");
}

/// The first comment on page 0 of `doc`.
fn first(doc: &Document) -> Dict {
    dict_of(doc, &annot_entries(doc, 0)[0]).expect("a dictionary")
}

#[test]
fn every_shape_is_kept_at_a_hundredth_of_a_point_with_a_border_wider_than_it() {
    for (width, side) in [(2.0, 0.01), (0.0, 0.01), (1.0, 0.002)] {
        for (label, shape) in shapes(side) {
            let mut doc = blank(1);
            add_annotation(&mut doc, &new(shape, width), &meta()).unwrap_or_else(|e| panic!("{label} at {side}: {e}"));
            for path in ALL_SAVES {
                let (_, back) = save_and_reopen(&doc, path);
                let d = first(&back);
                let rect = nums(&back, &d, b"Rect").expect("a /Rect");
                assert!(rect[2] > rect[0] && rect[3] > rect[1], "{label}: /Rect {rect:?} keeps its size");
                assert_no_inverted_rectangle(label, &appearance(&back, &d));
            }
        }
    }
}

/// The numbers before the first `op` in `content`.
fn operands(content: &str, op: &str, count: usize) -> Vec<f64> {
    let tokens: Vec<&str> = content.split_whitespace().collect();
    let at = tokens.iter().position(|t| *t == op).unwrap_or_else(|| panic!("no `{op}` in {content}"));
    tokens[at - count..at].iter().map(|t| t.parse().expect("a number")).collect()
}

#[test]
fn a_border_as_wide_as_its_box_or_wider_covers_the_box_and_stays_inside_it() {
    for (side, width) in [(0.75, 1.0), (1.0, 1.0), (1.5, 2.0)] {
        let r = square(side);
        for (label, shape) in [("rectangle", Shape::Rectangle { rect: r }), ("text box", Shape::TextBox { rect: r, font_size: 12.0 })] {
            let mut doc = blank(1);
            add_annotation(&mut doc, &new(shape, width), &meta()).expect("adds");
            let d = first(&doc);
            let rect = nums(&doc, &d, b"Rect").expect("a /Rect");
            let content = appearance(&doc, &d);
            let w = operands(&content, "w", 1)[0];
            let path = operands(&content[content.find(" w\n").expect("a width")..], "re", 4);
            assert!(path[2] > 0.0 && path[3] > 0.0, "{label} {side}: the path has an area: {content}");
            assert!(path[2] <= w + 0.002 && path[3] <= w + 0.002, "{label} {side}: the border leaves no hole: {content}");
            let painted = [path[0] - w / 2.0, path[1] - w / 2.0, path[0] + path[2] + w / 2.0, path[1] + path[3] + w / 2.0];
            for (p, q) in painted.iter().zip(rect.iter()) {
                assert!((p - q).abs() < 0.003, "{label} {side}: paints {painted:?} in {rect:?}");
            }
        }
        let mut doc = blank(1);
        add_annotation(&mut doc, &new(Shape::Oval { rect: r }, width), &meta()).expect("adds");
        let content = appearance(&doc, &first(&doc));
        let w = operands(&content, "w", 1)[0];
        let (start, curve) = (operands(&content, "m", 2), operands(&content, "c", 6));
        assert!((start[0] - curve[4]).abs() > 0.1 && (start[1] - curve[5]).abs() > 0.1, "oval {side}: the path has an area: {content}");
        assert!((w - side / 2.0).abs() < 0.002, "oval {side}: the border reaches the middle: {content}");
    }
}

#[test]
fn a_box_the_file_cannot_tell_from_nothing_is_refused() {
    let flat = [100.0, 100.0, 100.0, 120.0];
    let rounded_away = square(0.0004);
    let lost_to_f32 = [1_000_000.0, 100.0, 1_000_000.001, 100.001];
    for r in [flat, rounded_away, lost_to_f32, [f64::NAN, 0.0, 5.0, 5.0], [0.0, 0.0, f64::INFINITY, 5.0]] {
        for shape in [Shape::Rectangle { rect: r }, Shape::TextBox { rect: r, font_size: 12.0 }, Shape::Oval { rect: r }] {
            let mut doc = blank(1);
            assert!(add_annotation(&mut doc, &new(shape, 2.0), &meta()).is_err(), "{r:?} is refused");
            assert!(annot_entries(&doc, 0).is_empty(), "{r:?}: nothing is added");
        }
    }
    let mut doc = blank(1);
    let same = Shape::Line { from: [5.0, 5.0], to: [5.0, 5.0], start: LineEnding::None, end: LineEnding::None };
    assert!(add_annotation(&mut doc, &new(same, 2.0), &meta()).is_err(), "a line with no length is refused");
}

#[test]
fn resizing_to_a_tiny_box_works_and_to_nothing_is_refused() {
    for (label, shape) in shapes(40.0).into_iter().filter(|(l, _)| ["rectangle", "oval", "text box", "stamp"].contains(l)) {
        let mut doc = blank(1);
        add_annotation(&mut doc, &new(shape, 2.0), &meta()).expect("adds");
        set_rect(&mut doc, 0, 0, square(0.01), &meta()).unwrap_or_else(|e| panic!("{label}: {e}"));
        let (_, back) = save_and_reopen(&doc, ALL_SAVES[0]);
        let d = first(&back);
        let rect = nums(&back, &d, b"Rect").expect("a /Rect");
        assert!(rect[2] > rect[0] && rect[3] > rect[1], "{label}: {rect:?}");
        assert!(set_rect(&mut doc, 0, 0, square(0.0), &meta()).is_err(), "{label}: no size is refused");
        assert_no_inverted_rectangle(label, &appearance(&back, &d));
    }
}

#[test]
fn a_tall_narrow_sign_here_tag_keeps_its_point_inside_and_its_label_a_positive_size() {
    for (w, h) in [(12.0, 40.0), (20.0, 40.0), (30.0, 100.0)] {
        let mut doc = blank(1);
        let rect = [100.0, 100.0, 100.0 + w, 100.0 + h];
        add_annotation(&mut doc, &new(Shape::Stamp { rect, stamp: StampKind::Accepted, by: None }, 1.0), &meta()).unwrap();
        let (_, back) = save_and_reopen(&doc, ALL_SAVES[0]);
        let content = appearance(&back, &first(&back));
        let t: Vec<&str> = content.split_whitespace().collect();
        let at = t.iter().position(|x| *x == "m").expect("an outline");
        let (shoulder, right) = (t[at + 1].parse::<f64>().unwrap(), t[at + 4].parse::<f64>().unwrap());
        assert!(shoulder < right, "{w}x{h}: the point reaches past the right edge: {content}");
        if let Some(tf) = t.iter().position(|x| *x == "Tf") {
            assert!(t[tf - 1].parse::<f64>().unwrap() > 0.0, "{w}x{h}: label size: {content}");
        }
    }
}

#[test]
fn a_custom_stamp_keeps_any_positive_size_when_resized() {
    let mut doc = blank(1);
    let picture = doc.add(Object::Dict(Dict::new()));
    let shape = Shape::CustomStamp { rect: square(40.0), name: "Logo".into(), picture, image: true, size: (40.0, 40.0), line: None };
    add_annotation(&mut doc, &new(shape, 1.0), &meta()).expect("adds");
    let thin = [1.0, 1.0, 1.01, 1.00075];
    set_rect(&mut doc, 0, 0, thin, &meta()).expect("a thin picture is kept");
    assert!(set_rect(&mut doc, 0, 0, square(0.0), &meta()).is_err(), "no size is refused");
    let (_, back) = save_and_reopen(&doc, ALL_SAVES[0]);
    assert_eq!(nums(&back, &first(&back), b"Rect").expect("a /Rect"), thin);
}

#[test]
fn a_callout_resized_below_what_a_reader_keeps_is_refused_and_left_as_it_was() {
    let mut doc = blank(1);
    let shape = Shape::Callout { rect: square(40.0), knee: [90.0, 90.0], point: [80.0, 80.0], font_size: 12.0, ending: LineEnding::OpenArrow };
    add_annotation(&mut doc, &new(shape, 1.0), &meta()).expect("adds");
    let before = first(&doc);
    // As `f32`, `/Rect` inset by `/RD` is less than a thousandth of a point wide.
    assert!(set_rect(&mut doc, 0, 0, square(0.001001), &meta()).is_err(), "a box a reader loses is refused");
    assert_eq!(first(&doc), before, "the refused resize changed nothing");
    set_rect(&mut doc, 0, 0, square(0.00101), &meta()).expect("a box a reader keeps is accepted");
}

#[test]
fn a_callout_whose_redrawn_rect_leaves_a_box_a_reader_loses_is_refused() {
    let mut doc = blank(1);
    let shape = Shape::Callout { rect: square(40.0), knee: [90.0, 90.0], point: [80.0, 80.0], font_size: 12.0, ending: LineEnding::OpenArrow };
    add_annotation(&mut doc, &new(shape, 1.0), &meta()).expect("adds");
    let before = first(&doc);
    let tiny = [100.000005, 119.995, 100.001011, 119.996006];
    let result = set_rect(&mut doc, 0, 0, tiny, &meta());
    let now = first(&doc);
    let (rect, rd) = (nums(&doc, &now, b"Rect").expect("a /Rect"), nums(&doc, &now, b"RD").expect("an /RD"));
    assert!(
        pdfcraft_geom::inset_box([rect[0], rect[1], rect[2], rect[3]], [rd[0], rd[1], rd[2], rd[3]]).is_some(),
        "what is stored keeps a box a reader sees"
    );
    assert!(result.is_err(), "the resize is refused");
    assert_eq!(now, before, "the refused resize changed nothing");
}

#[test]
fn a_callout_whose_rect_names_its_corners_the_other_way_is_redrawn() {
    let mut doc = blank(1);
    let shape = Shape::Callout { rect: square(40.0), knee: [110.0, 110.0], point: [105.0, 120.0], font_size: 12.0, ending: LineEnding::None };
    add_annotation(&mut doc, &new(shape, 1.0), &meta()).expect("adds");
    let Object::Ref(r) = annot_entries(&doc, 0)[0] else { panic!("the comment is not a reference") };
    let mut d = first(&doc);
    let array = |v: &[f64]| Object::Array(v.iter().map(|n| Object::Real(*n)).collect());
    d.set(b"Rect".to_vec(), array(&[140.0, 140.0, 100.0, 100.0]));
    d.set(b"RD".to_vec(), array(&[5.0, 5.0, 5.0, 5.0]));
    d.set(b"CL".to_vec(), array(&[110.0, 110.0, 105.0, 120.0]));
    doc.set(r, Object::Dict(d));
    pdfcraft_annot::set_appearance(&mut doc, r).expect("its text box is 30 points across");
    assert_no_inverted_rectangle("callout", &appearance(&doc, &first(&doc)));
}

#[test]
fn new_text_in_a_box_too_narrow_for_any_leaves_the_box_as_it_was() {
    for side in [0.5, 3.0] {
        let mut doc = blank(1);
        let shape = Shape::TextBox { rect: square(side), font_size: 12.0 };
        add_annotation(&mut doc, &new(shape, 1.0), &meta()).expect("adds");
        let before = nums(&doc, &first(&doc), b"Rect").expect("a /Rect");
        pdfcraft_annot::set_contents(&mut doc, 0, 0, "Hello world", &meta()).expect("sets the text");
        assert_eq!(nums(&doc, &first(&doc), b"Rect").expect("a /Rect"), before, "{side} pt box");
    }
}

#[test]
fn a_callout_is_listed_with_a_text_box_only_when_a_reader_keeps_it() {
    let mut doc = blank(1);
    let shape = Shape::Callout { rect: square(40.0), knee: [90.0, 90.0], point: [80.0, 80.0], font_size: 12.0, ending: LineEnding::None };
    add_annotation(&mut doc, &new(shape, 1.0), &meta()).expect("adds");
    let listed = |doc: &Document| pdfcraft_annot::summaries(doc)[0].text_box.is_some();
    assert!(listed(&doc), "an ordinary callout has a text box");
    let Object::Ref(r) = annot_entries(&doc, 0)[0] else { panic!("the comment is not a reference") };
    let mut d = first(&doc);
    let array = |v: &[f64]| Object::Array(v.iter().map(|n| Object::Real(*n)).collect());
    // 0.0011 points wide as written, less than a thousandth of a point as `f32`.
    d.set(b"Rect".to_vec(), array(&[10000.0, 10000.0, 10010.0, 10010.0]));
    d.set(b"RD".to_vec(), array(&[0.0, 0.0, 9.9989, 0.0]));
    doc.set(r, Object::Dict(d));
    assert!(!listed(&doc), "a box a reader loses is not listed");
}
