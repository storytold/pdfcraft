//! A range style with a text rise (`Ts`) draws that range on a raised or lowered baseline, its
//! characters unchanged, and leaves the rest of the line where it was.

use crate::paragraph_spacing_tests::{page, reopen};
use crate::text;

fn raised(range: std::ops::Range<usize>, size: f64, rise: f64) -> text::BlockStyle {
    let range = text::RangeStyle {
        range,
        family: None,
        resource: None,
        size: Some(size),
        color: None,
        underline: None,
        char_spacing: None,
        scale: None,
        rise: Some(rise),
        bold: None,
        italic: None,
    };
    text::BlockStyle { ranges: vec![range], ..Default::default() }
}

/// "hello" (bytes 4..9) raised 4 pt at 7 pt: it reads back with that rise and its unraised
/// baseline at the line's 700, and "Say" and "world" stay on 700 with no rise.
#[test]
fn a_raised_range_keeps_the_line_baseline_around_it() {
    let mut doc = page("BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET");
    text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &raised(4..9, 7.0, 4.0)).unwrap();
    let lines = text::text_lines(&reopen(&doc), 0).unwrap();
    let find = |word: &str| lines.iter().find(|l| l.text.contains(word)).unwrap_or_else(|| panic!("no run shows {word:?}: {lines:?}"));
    let hello = find("hello");
    assert!((hello.rise() - 4.0).abs() < 1e-3 && (hello.size - 7.0).abs() < 1e-3, "rise {}, size {}", hello.rise(), hello.size);
    assert!((hello.origin_baseline() - hello.rise() - 700.0).abs() < 1e-3, "baseline {}", hello.origin_baseline());
    for word in ["Say", "world"] {
        let l = find(word);
        assert!(l.rise().abs() < 1e-6 && (l.origin_baseline() - 700.0).abs() < 1e-3, "{word}: rise {}, baseline {}", l.rise(), l.origin_baseline());
    }
}

/// A run another program raised without shrinking it (`Ts` inside one text object, same size
/// as its neighbours) reads back with its rise, not as part of the plain line around it (#10456).
#[test]
fn a_raised_run_of_the_same_size_is_not_joined_into_the_plain_line() {
    let doc = page("BT /F1 12 Tf 72 700 Td (Say ) Tj 2 Ts (hello) Tj 0 Ts ( world) Tj ET");
    let lines = text::text_lines(&doc, 0).unwrap();
    let find = |word: &str| lines.iter().find(|l| l.text.contains(word)).unwrap_or_else(|| panic!("no run shows {word:?}: {lines:?}"));
    assert!((find("hello").rise() - 2.0).abs() < 1e-3, "rise {}", find("hello").rise());
    for word in ["Say", "world"] {
        assert!(find(word).rise().abs() < 1e-6, "{word}: rise {}", find(word).rise());
    }
}

/// A rise that is not finite or is beyond the size limit is refused, and the page is unchanged.
#[test]
fn a_rise_that_is_not_finite_or_too_large_is_refused() {
    for rise in [f64::NAN, f64::INFINITY, 20_000.0, -20_000.0] {
        let mut doc = page("BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET");
        let before = text::text_lines(&doc, 0).unwrap().iter().map(|l| l.text.clone()).collect::<Vec<_>>();
        assert!(text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &raised(4..9, 7.0, rise)).is_err(), "rise {rise}");
        let after = text::text_lines(&doc, 0).unwrap().iter().map(|l| l.text.clone()).collect::<Vec<_>>();
        assert_eq!(before, after, "rise {rise}");
    }
}

/// A rise the page can't hold is refused, and the page is unchanged: a size drawn larger than
/// asked, a `Ts` written as zero, and a text matrix written as zero.
#[test]
fn a_rise_that_would_be_lost_when_written_is_refused() {
    let cases = [
        ("size", "BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET", 0.012, 4.0),
        ("Ts", "BT /F1 0.0012 Tf 10000 0 0 10000 72 700 Tm (Say hello world) Tj ET", 7.2, 0.12),
        ("Tf", "BT /F1 0.0012 Tf 10000 0 0 10000 72 700 Tm (Say hello world) Tj ET", 0.12, 4.0),
        ("Tm", "BT /F1 12000000 Tf 0.000001 0 0 0.000001 72 700 Tm (Say hello world) Tj ET", 7.2, 4.0),
    ];
    for (case, content, size, rise) in cases {
        let mut doc = page(content);
        let drawn = |doc: &_| text::text_lines(doc, 0).unwrap().iter().map(|l| (l.text.clone(), l.size, l.rise())).collect::<Vec<_>>();
        let before = drawn(&doc);
        let result = text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &raised(4..9, size, rise));
        assert!(result.as_ref().is_err_and(|e| e.to_string().contains("too small")), "{case}: {result:?}");
        assert_eq!(before, drawn(&doc), "{case}");
    }
}

/// The size the run is drawn at decides, whether the range or the block supplies it.
#[test]
fn a_rise_on_a_block_sized_too_small_is_refused() {
    let mut doc = page("BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET");
    let mut style = raised(4..9, 7.0, 4.0);
    style.ranges[0].size = None;
    style.size = Some(0.012);
    let result = text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &style);
    assert!(result.as_ref().is_err_and(|e| e.to_string().contains("too small")), "{result:?}");
    style.size = Some(12.0);
    assert!(text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &style).is_ok(), "a usual block size is kept");
}

/// A rise written to a small text matrix keeps its height.
#[test]
fn a_rise_in_a_small_text_matrix_keeps_its_height() {
    let mut doc = page("BT /F1 120000 Tf 0.0001 0 0 0.0001 72 700 Tm (Say hello world) Tj ET");
    text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &raised(4..9, 7.0, 4.0)).unwrap();
    let lines = text::text_lines(&reopen(&doc), 0).unwrap();
    let hello = lines.iter().find(|l| l.text.contains("hello")).unwrap();
    assert!((hello.rise() - 4.0).abs() < 1e-3, "rise {}", hello.rise());
}

/// A lowered run drawn where the run before it ends abuts it, though the two edges can differ by
/// rounding error: "H2O and x2" with its first "2" lowered (7.2 pt, 2.16 pt down, the default
/// ratios at 12 pt) is still one paragraph.
#[test]
fn a_lowered_run_that_abuts_the_text_before_it_stays_in_its_paragraph() {
    let mut doc = page("BT /F1 12 Tf 72 700 Td (H2O and x2) Tj ET");
    text::rewrite_block(&mut doc, 0, 0, Some("H2O and x2"), &raised(1..2, 7.2, -2.16)).unwrap();
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.editor_text.as_str()).collect();
    assert_eq!(texts, ["H2O and x2"]);
}

/// An underlined raised range is underlined under the raised run, above the line's baseline, not
/// under the line's baseline below it.
#[test]
fn an_underlined_raised_range_is_underlined_where_it_is_drawn() {
    let mut doc = page("BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET");
    let mut style = raised(4..9, 7.0, 4.0);
    style.ranges[0].underline = Some(true);
    text::rewrite_block(&mut doc, 0, 0, Some("Say hello world"), &style).unwrap();
    let doc = reopen(&doc);
    let ops = pdfcraft_content::parse(&crate::tests::page_content_bytes(&doc, 0)).ops;
    let starts: Vec<f64> = ops.iter().filter(|op| op.is("m")).filter_map(|op| op.operands.get(1)?.as_f64()).collect();
    let [y] = starts.as_slice() else { panic!("one underline: {starts:?}") };
    assert!(*y > 700.0 && *y < 704.0, "the underline at {y}: between the line's baseline and the raised one");
}
