//! Restyling a paragraph whose rows start with a raised run (`Ts`) keeps each row on its own
//! baseline: a run's baseline is the raised one, so rows are placed on the unraised one.

use crate::paragraph_spacing_tests::{page, reopen};
use crate::text;

/// Three rows whose first two start with a raised run, as another program writes a footnote mark
/// or an exponent at the start of a row: `2` and `3` at 7 pt raised 4 pt, the rest at 12 pt on
/// baselines 14 pt apart.
const RAISED_ROW_STARTS: &str = "BT /F1 7 Tf 4 Ts 72 700 Td (2) Tj /F1 12 Tf 0 Ts 4 0 Td (x plus one) Tj \
     /F1 7 Tf 4 Ts -4 -14 Td (3) Tj /F1 12 Tf 0 Ts 4 0 Td (y plus two) Tj -4 -14 Td (z end) Tj ET";

/// Colours "plus" on the first row of the paragraph `content` draws, with `draft` as its text and
/// the rest of `base` applied, and reads each run back after a save and reopen as
/// `(text, unraised baseline, rise)`.
fn restyle_rows(content: &str, draft: impl Fn(&str) -> String, base: text::BlockStyle) -> Vec<(String, f64, f64)> {
    let mut doc = page(content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "one paragraph: {blocks:?}");
    let source = blocks[0].editor_text.clone();
    let at = source.find("plus").unwrap();
    let range = text::RangeStyle {
        range: at..at + 4,
        family: None,
        bold: None,
        italic: None,
        resource: None,
        size: None,
        color: Some([1.0, 0.0, 0.0]),
        underline: None,
        char_spacing: None,
        scale: None,
        rise: None,
    };
    let style = text::BlockStyle { ranges: vec![range], ..base };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft(&source)), &style).unwrap();
    text::text_lines(&reopen(&doc), 0).unwrap().iter().map(|l| (l.text.clone(), l.origin_baseline() - l.rise(), l.rise())).collect()
}

fn assert_on(runs: &[(String, f64, f64)], word: &str, baseline: f64, rise: f64) {
    let (_, b, r) = runs.iter().find(|(t, _, _)| t.contains(word)).unwrap_or_else(|| panic!("no run shows {word:?}: {runs:?}"));
    assert!((b - baseline).abs() < 1e-3 && (r - rise).abs() < 1e-3, "{word:?}: baseline {b} (want {baseline}), rise {r} (want {rise}): {runs:?}");
}

/// Restyling a paragraph whose rows start with a raised run keeps every row on its own baseline,
/// and each raised run raised by its own rise only.
#[test]
fn rows_that_start_raised_keep_their_baselines_when_restyled() {
    let runs = restyle_rows(RAISED_ROW_STARTS, str::to_owned, Default::default());
    assert_on(&runs, "2", 700.0, 4.0);
    assert_on(&runs, "x", 700.0, 0.0);
    assert_on(&runs, "3", 686.0, 4.0);
    assert_on(&runs, "y", 686.0, 0.0);
    assert_on(&runs, "z", 672.0, 0.0);
}

/// A row added below rows that start raised is placed as far below the last row as it is when
/// the same rows start unraised, measured between unraised baselines.
#[test]
fn a_row_added_below_rows_that_start_raised_takes_the_ordinary_step() {
    let added = |source: &str| format!("{source}\nnew row");
    let step = |runs: &[(String, f64, f64)]| {
        let at = |word: &str| runs.iter().find(|(t, _, _)| t.contains(word)).map(|r| r.1).unwrap_or_else(|| panic!("no {word:?}: {runs:?}"));
        at("z") - at("new")
    };
    let raised = restyle_rows(RAISED_ROW_STARTS, added, Default::default());
    let plain = restyle_rows(&RAISED_ROW_STARTS.replace("4 Ts", "0 Ts"), added, Default::default());
    assert_on(&raised, "z", 672.0, 0.0);
    assert!(step(&plain) > 0.0, "{plain:?}");
    assert!((step(&raised) - step(&plain)).abs() < 1e-3, "step {} below raised rows, {} below plain ones: {raised:?}", step(&raised), step(&plain));
}

/// With paragraph spacing set, evenly spaced rows that start raised are not read as paragraphs
/// apart: the 4 pt rise is not a gap above the next row, so `z end` stays on 672.
#[test]
fn a_raised_row_start_is_not_read_as_a_paragraph_gap() {
    let runs = restyle_rows(RAISED_ROW_STARTS, str::to_owned, text::BlockStyle { paragraph_spacing: Some(6.0), ..Default::default() });
    assert_on(&runs, "y", 686.0, 0.0);
    assert_on(&runs, "z", 672.0, 0.0);
}

/// A paragraph given a size is laid out row by row from its first row, and that row starts on its
/// unraised baseline: `x plus one` stays on 700.
#[test]
fn a_paragraph_given_a_size_starts_on_the_unraised_baseline() {
    let runs = restyle_rows(RAISED_ROW_STARTS, str::to_owned, text::BlockStyle { size: Some(12.0), ..Default::default() });
    assert_on(&runs, "x", 700.0, 0.0);
}

/// A run raised on a slanted text matrix is raised by its height above the unraised baseline,
/// not by the length of the slanted y axis: `Tm` [1 0 0.5 1 72 700] with `4 Ts` sits 4 pt up.
/// Turned a quarter, the same rise still reads as 4 pt across its baseline.
#[test]
fn a_raised_run_on_a_sheared_matrix_keeps_its_height() {
    let line =
        |content: &str| text::text_lines(&reopen(&page(content)), 0).unwrap().into_iter().next().unwrap_or_else(|| panic!("no run: {content}"));
    let sheared = line("BT /F1 12 Tf 4 Ts 1 0 0.5 1 72 700 Tm (a) Tj ET");
    assert!((sheared.origin_baseline() - sheared.rise() - 700.0).abs() < 1e-3, "unraised baseline {}", sheared.origin_baseline() - sheared.rise());
    assert!((sheared.rise() - 4.0).abs() < 1e-3, "rise {}", sheared.rise());
    let turned = line("BT /F1 12 Tf 4 Ts 0 1 -1 0 300 300 Tm (a) Tj ET");
    assert!((turned.rise() - 4.0).abs() < 1e-3, "turned rise {}", turned.rise());
}
