use std::sync::Arc;

use super::*;
use crate::spool::{Duplex, Job, Printer, lp_args, parse_lpstat, parse_windows_printers};

/// What `lp_args` adds on macOS for a job that names no paper tray: Auto Select, as the system
/// Print dialog asks (#3752, storytold/craft-libs#232). Nothing elsewhere.
fn macos_auto_tray() -> &'static str {
    if cfg!(target_os = "macos") { " -o AP_D_InputSlot=" } else { "" }
}

/// `n` pages of 200×300 (page 3 is landscape 300×200 when n ≥ 3); page i shows "(Page i+1)".
/// Page 1 carries a printable square comment, a non-printing note, and a stamp.
fn fixture(n: usize) -> Document {
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 6 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")).into_bytes());
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    // 4: an appearance stream; 5: unused.
    let ap = b"0 0 1 rg 0 0 10 10 re f";
    objs.push(
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {} >>\nstream\n{}\nendstream", ap.len(), String::from_utf8_lossy(ap))
            .into_bytes(),
    );
    objs.push(b"null".to_vec());
    for i in 0..n {
        let annots = if i == 0 {
            " /Annots [<< /Type /Annot /Subtype /Square /F 4 /Rect [10 10 50 50] /AP << /N 4 0 R >> >> << /Type /Annot /Subtype /Text /F 0 /Rect [60 10 80 30] /AP << /N 4 0 R >> >> << /Type /Annot /Subtype /Stamp /F 4 /Rect [100 10 140 50] /AP << /N 4 0 R >> >>]"
        } else {
            ""
        };
        let mb = if i == 2 { " /MediaBox [0 0 300 200]" } else { "" };
        objs.push(
            format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >>{mb}{annots} >>", 7 + 2 * i).into_bytes(),
        );
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn settings(pages: Vec<usize>, layout: Layout) -> Settings {
    Settings { pages, paper: (612.0, 792.0), layout, ..Settings::default() }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01
}

#[test]
fn page_selection() {
    let labels: Vec<String> = ["i", "ii", "1", "2", "A-1"].iter().map(|s| s.to_string()).collect();
    assert_eq!(select_pages(5, None, &labels, Subset::All, false).unwrap(), [0, 1, 2, 3, 4]);
    assert_eq!(select_pages(5, Some("1-2, 5"), &[], Subset::All, false).unwrap(), [0, 1, 4]);
    assert_eq!(select_pages(5, Some("4-"), &[], Subset::All, false).unwrap(), [3, 4]);
    assert_eq!(select_pages(5, Some("-2"), &[], Subset::All, false).unwrap(), [0, 1]);
    assert_eq!(select_pages(5, Some("ii-2, A-1"), &labels, Subset::All, false).unwrap(), [1, 2, 3, 4], "labels, even with a dash");
    assert_eq!(select_pages(5, None, &[], Subset::Even, true).unwrap(), [3, 1]);
    assert_eq!(select_pages(5, None, &[], Subset::Odd, false).unwrap(), [0, 2, 4]);
    assert_eq!(select_pages(5, Some("7"), &[], Subset::All, false), Err(PrintError::OutOfRange(7, 5)));
    assert_eq!(select_pages(5, Some("x"), &[], Subset::All, false), Err(PrintError::NotAPage("x".into())));
    assert_eq!(select_pages(5, Some("7"), &[], Subset::All, false).unwrap_err().to_string(), "page 7 is out of range (1–5)");
    assert_eq!(select_pages(1, None, &[], Subset::Even, false), Err(PrintError::NoPages));
    // An explicit list (selected thumbnails): positions, never labels, in the order given.
    assert_eq!(select_listed(5, &[1, 3], Subset::All, false).unwrap(), [1, 3]);
    // Picked pages keep their page numbers: pages 1, 3 and 5 are all odd.
    assert_eq!(select_listed(5, &[0, 2, 4], Subset::Even, false), Err(PrintError::NoPages));
    assert_eq!(select_listed(5, &[0, 2, 4], Subset::Odd, true).unwrap(), [4, 2, 0]);
    assert_eq!(select_listed(5, &[1, 2, 3], Subset::Even, false).unwrap(), [1, 3]);
    assert_eq!(select_listed(5, &[1, 5], Subset::All, false), Err(PrintError::OutOfRange(6, 5)));
    assert!(matches!(select_listed(0, &[usize::MAX], Subset::All, false), Err(PrintError::OutOfRange(_, 0))));
    assert_eq!(select_listed(5, &[], Subset::All, false), Err(PrintError::NoPages));
}

/// Every mistake a person can make about what to print says itself out of a wording on the list
/// and the numbers apart from it, and says itself in English exactly as the error prints itself.
#[test]
fn wordings_are_said() {
    let mistakes = [PrintError::NoPages, PrintError::OutOfRange(7, 5), PrintError::NotAPage("x".into()), PrintError::TooManySelected(1_000)];
    for e in &mistakes {
        assert_eq!(e.said(&in_english), e.to_string(), "{e:?} says itself in English the way it prints itself");
    }
    // Each wording is one of a mistake's, and each mistake's is on the list: the hole names and
    // all, so a catalog that translates the list translates every sentence a person can be shown.
    let said: Vec<String> = WORDINGS.iter().map(|w| w.to_string()).collect();
    assert_eq!(said.len(), mistakes.len(), "one wording per mistake");
    for w in WORDINGS {
        assert!(!w.is_empty() && w.ends_with(|c: char| c.is_alphanumeric() || c == ')'), "a whole sentence, not a fragment: {w:?}");
    }
    // A fault is not a mistake: it carries its own text and is not on the list.
    let fault = PrintError::Spool("lp: no such printer".into());
    assert_eq!(fault.said(&in_english), "lp: no such printer");
    assert_eq!(fault.said(&|_| "traducido".to_string()), "lp: no such printer", "nothing to translate");
    // Said in another language, the numbers still go in, and in that language's own order.
    let other = |w: &str| match w {
        "page {n} is out of range (1–{count})" => "el documento tiene {count} páginas, no {n}".to_string(),
        w => w.to_string(),
    };
    assert_eq!(PrintError::OutOfRange(7, 5).said(&other), "el documento tiene 5 páginas, no 7");
    // What was typed goes in as it stands, braces and all, and is never read as a hole.
    assert_eq!(PrintError::NotAPage("{count}".into()).said(&other), "\"{count}\" is not a page number or label");
}

#[test]
fn page_selection_handles_ranges_between_hyphenated_labels() {
    let labels: Vec<String> = ["A-1", "A-2", "A-3", "B-1", "B-2"].iter().map(|s| s.to_string()).collect();
    let pages = |range| select_pages(5, Some(range), &labels, Subset::All, false).unwrap();
    assert_eq!(pages("A-1"), [0], "the complete label takes precedence over a range");
    assert_eq!(pages("A-1-A-3"), [0, 1, 2]);
    assert_eq!(pages("A-3-A-1"), [2, 1, 0], "reverse logical ranges");
    assert_eq!(pages("A-2-"), [1, 2, 3, 4], "an open-ended range starting at a hyphenated label");
    assert_eq!(pages("-A-2"), [0, 1], "an open-ended range ending at a hyphenated label");
    assert_eq!(pages("A-2-5"), [1, 2, 3, 4], "a label followed by a numeric endpoint");
    assert_eq!(pages("B-1-B-2"), [3, 4]);
    // If an earlier dash yields one known label but an unknown endpoint, continue
    // checking later dashes instead of rejecting the whole range.
    let ambiguous: Vec<String> = ["A-1", "A-1-B", "C"].iter().map(|s| s.to_string()).collect();
    assert_eq!(select_pages(3, Some("A-1-B-C"), &ambiguous, Subset::All, false).unwrap(), [1, 2]);
}

/// A page's label and its position need not coincide (ISO 32000-2 §12.4.2). With front matter
/// labelled i–iii and the body 1–7, "1" is the page labelled 1 (the fourth), while "(1)" is the
/// first page, whatever it is labelled; positions combine with labels and open ends in ranges.
#[test]
fn a_number_in_parentheses_names_the_page_at_that_position() {
    let labels: Vec<String> = ["i", "ii", "iii", "1", "2", "3", "4", "5", "6", "7"].iter().map(|s| s.to_string()).collect();
    let pages = |range| select_pages(10, Some(range), &labels, Subset::All, false);
    assert_eq!(pages("1").unwrap(), [3], "a bare number is the label");
    assert_eq!(pages("(1)").unwrap(), [0], "in parentheses it is the position");
    assert_eq!(pages("( 2 )").unwrap(), [1]);
    assert_eq!(pages("(1)-(3)").unwrap(), [0, 1, 2]);
    assert_eq!(pages("(9)-").unwrap(), [8, 9]);
    assert_eq!(pages("-(2)").unwrap(), [0, 1]);
    assert_eq!(pages("(2)-1").unwrap(), [1, 2, 3], "a position and a label");
    assert_eq!(pages("ii-(5)").unwrap(), [1, 2, 3, 4]);
    assert_eq!(pages("(4)-(2), 7").unwrap(), [3, 2, 1, 9]);
    assert_eq!(select_pages(10, Some("(1)-(4)"), &labels, Subset::Even, false).unwrap(), [1, 3], "odd and even stay page numbers");
    assert_eq!(pages("(0)"), Err(PrintError::OutOfRange(0, 10)));
    assert_eq!(pages("(11)"), Err(PrintError::OutOfRange(11, 10)));
    for bad in ["(x)", "()", "(1", "1)", "((1))", "(+3)"] {
        assert_eq!(pages(bad), Err(PrintError::NotAPage(bad.into())), "{bad}");
    }
    // The page box takes positions through `position`, with the same digits-only rule.
    assert_eq!(crate::position("( 3 )"), Some(3));
    assert_eq!(crate::position("(+3)"), None, "a sign is not part of a page number");
    assert!(pages("(-1)").is_err(), "a dash inside parentheses is still a range, of nothing");
    // A label that is itself "(1)" still names its own page, as every label does.
    let odd: Vec<String> = ["a", "b", "(1)"].iter().map(|s| s.to_string()).collect();
    assert_eq!(select_pages(3, Some("(1)"), &odd, Subset::All, false).unwrap(), [2]);
    // Without labels a position is the same page as its number.
    assert_eq!(select_pages(5, Some("(2)-4"), &[], Subset::All, false).unwrap(), [1, 2, 3]);
}

/// Odd and even count page positions, never the numbers inside labels: page indices are fixed
/// and consecutive, while labels can restart, repeat, use letters or carry no number (ISO 32000-2
/// §12.4.2). With front matter labelled i–iii the page labelled 1 is the fourth, so it is even, and
/// a range typed in labels keeps the same pages as the same range typed as positions.
#[test]
fn odd_and_even_count_positions_on_a_labelled_document() {
    let labels: Vec<String> = ["i", "ii", "iii", "1", "2", "3", "4", "5", "6", "7"].iter().map(|s| s.to_string()).collect();
    let pick = |range: Option<&str>, subset| select_pages(10, range, &labels, subset, false).unwrap();
    assert_eq!(pick(Some("1-4"), Subset::Even), [3, 5], "labels 1 and 3, the fourth and sixth pages");
    assert_eq!(pick(Some("1-4"), Subset::Odd), [4, 6], "labels 2 and 4, the fifth and seventh pages");
    assert_eq!(pick(Some("1-4"), Subset::Even), pick(Some("(4)-(7)"), Subset::Even), "labels or positions, the same pages");
    assert_eq!(pick(None, Subset::Odd), [0, 2, 4, 6, 8], "i, iii, 2, 4, 6");
    assert_eq!(pick(None, Subset::Even), [1, 3, 5, 7, 9]);
}

#[test]
fn size_modes() {
    let sizes = [(200.0, 300.0), (1000.0, 1500.0)];
    let fit = layout(&sizes, &settings(vec![0, 1], Layout::Size(SizeMode::Fit))).unwrap();
    let s0 = fit[0].placed[0].matrix.0[0];
    assert!(close(s0, 2.52), "min(576 / 200, 756 / 300): {s0}");
    let actual = layout(&sizes, &settings(vec![0], Layout::Size(SizeMode::Actual))).unwrap();
    assert_eq!(actual[0].placed[0].matrix.0, [1.0, 0.0, 0.0, 1.0, 206.0, 246.0], "centred at 100%");
    let shrink = layout(&sizes, &settings(vec![0, 1], Layout::Size(SizeMode::Shrink))).unwrap();
    assert_eq!(shrink[0].placed[0].matrix.0[0], 1.0, "small pages stay at 100%");
    assert!(shrink[1].placed[0].matrix.0[0] < 1.0, "big pages shrink");
    let custom = layout(&sizes, &settings(vec![0], Layout::Size(SizeMode::Custom(50.0)))).unwrap();
    assert_eq!(custom[0].placed[0].matrix.0[0], 0.5);
    // Auto orientation turns the sheet for landscape pages.
    let land = layout(&[(300.0, 200.0)], &settings(vec![0], Layout::Size(SizeMode::Fit))).unwrap();
    assert_eq!(land[0].size, (792.0, 612.0));
}

#[test]
fn size_layout_rejects_non_finite_page_dimensions() {
    assert!(layout(&[(f64::NAN, 200.0)], &settings(vec![0], Layout::Size(SizeMode::Actual))).is_err());
}

#[test]
fn multiple_pages_per_sheet() {
    let sizes = vec![(200.0, 300.0); 5];
    let sheets = layout(&sizes, &settings((0..5).collect(), Layout::multiple(4))).unwrap();
    assert_eq!(sheet_pages(&sheets), [vec![0, 1, 2, 3], vec![4]]);
    // Horizontal order: 0 top-left, 1 top-right, 2 bottom-left.
    let o = |k: usize| (sheets[0].placed[k].matrix.0[4], sheets[0].placed[k].matrix.0[5]);
    assert!(o(1).0 > o(0).0 && close(o(1).1, o(0).1) && o(2).1 < o(0).1 && close(o(2).0, o(0).0));
    // Two per sheet prints side by side on landscape paper.
    let two = layout(&sizes, &settings(vec![0, 1], Layout::multiple(2))).unwrap();
    assert_eq!(two[0].size, (792.0, 612.0));
    assert!(two[0].placed[1].matrix.0[4] > two[0].placed[0].matrix.0[4]);
    // Vertical order and borders.
    let v = layout(
        &sizes,
        &settings(
            vec![0, 1, 2],
            Layout::Multiple { cols: 2, rows: 2, per_sheet: 4, order: PageOrder::Vertical, border: true, auto_rotate: false, custom: false },
        ),
    )
    .unwrap();
    assert!(close(v[0].placed[1].matrix.0[4], v[0].placed[0].matrix.0[4]) && v[0].placed[1].matrix.0[5] < v[0].placed[0].matrix.0[5]);
    assert_eq!(v[0].borders.len(), 3);
    // Auto-rotate turns a landscape page in a portrait cell.
    let r = layout(&[(300.0, 200.0), (200.0, 300.0)], &settings(vec![0, 1], Layout::multiple(4))).unwrap();
    // The first (landscape) page sets a landscape sheet; the portrait page is turned to fit.
    assert_eq!(r[0].size, (792.0, 612.0));
    assert!(r[0].placed[0].matrix.0[0] > 0.0);
    assert_eq!(r[0].placed[1].matrix.0[0], 0.0, "rotated");
}

#[test]
fn custom_pages_per_sheet_never_overfill_the_grid() {
    // Three per sheet draws on a 2 × 2 grid, five on 3 × 2: the spare cells stay blank (#1336).
    let sizes = vec![(200.0, 300.0); 7];
    let pages = |per: usize| sheet_pages(&layout(&sizes, &settings((0..7).collect(), Layout::multiple(per))).unwrap());
    assert_eq!(pages(3), [vec![0, 1, 2], vec![3, 4, 5], vec![6]]);
    assert_eq!(pages(5), [vec![0, 1, 2, 3, 4], vec![5, 6]]);
    assert_eq!(pages(7), [vec![0, 1, 2, 3, 4, 5, 6]]);
    assert_eq!(pages(4), [vec![0, 1, 2, 3], vec![4, 5, 6]]);
    assert_eq!(pages(2), [vec![0, 1], vec![2, 3], vec![4, 5], vec![6]]);
    // Cut-stack piles take the requested count too.
    let stacked = Layout::Multiple { cols: 2, rows: 2, per_sheet: 3, order: PageOrder::CutStack, border: false, auto_rotate: false, custom: false };
    assert_eq!(sheet_pages(&layout(&sizes, &settings((0..7).collect(), stacked)).unwrap()), [vec![0, 3, 6], vec![1, 4], vec![2, 5]]);
    // A count larger than the grid is capped by the grid; no pages per sheet is refused.
    let grid =
        |per_sheet| Layout::Multiple { cols: 2, rows: 1, per_sheet, order: PageOrder::Horizontal, border: false, auto_rotate: false, custom: false };
    assert_eq!(sheet_pages(&layout(&sizes[..3], &settings(vec![0, 1, 2], grid(9))).unwrap()), [vec![0, 1], vec![2]]);
    assert!(matches!(layout(&sizes, &settings(vec![0], grid(0))), Err(PrintError::Invalid(_))));
    // The imposed PDF has one page per sheet.
    let out = impose(&fixture(7), &settings((0..7).collect(), Layout::multiple(3))).unwrap();
    assert_eq!(pdfcraft_model::pages(&Document::open(Arc::new(out)).unwrap()).len(), 3);
}

#[test]
fn a_custom_grid_is_laid_out_as_given_on_the_chosen_sheet() {
    // Columns across and rows down whatever the sheet, which isn't turned for the grid (#6551).
    let sizes = vec![(200.0, 300.0); 4];
    let at = |sheet: &Sheet, k: usize| (sheet.placed[k].matrix.0[4], sheet.placed[k].matrix.0[5]);
    let grid = |cols, rows| Layout::grid(cols, rows).unwrap();
    for (orientation, size) in
        [(Orientation::Auto, (612.0, 792.0)), (Orientation::Portrait, (612.0, 792.0)), (Orientation::Landscape, (792.0, 612.0))]
    {
        let s = |layout| Settings { orientation, ..settings((0..4).collect(), layout) };
        let across = layout(&sizes, &s(grid(2, 1))).unwrap();
        assert_eq!((across.len(), across[0].size), (2, size), "{orientation:?}");
        assert!(at(&across[0], 1).0 > at(&across[0], 0).0 && close(at(&across[0], 1).1, at(&across[0], 0).1), "side by side, {orientation:?}");
        let down = layout(&sizes, &s(grid(1, 2))).unwrap();
        assert_eq!(down[0].size, size, "{orientation:?}");
        assert!(close(at(&down[0], 1).0, at(&down[0], 0).0) && at(&down[0], 1).1 < at(&down[0], 0).1, "stacked, {orientation:?}");
        let three = layout(&sizes, &s(grid(3, 1))).unwrap();
        assert_eq!(sheet_pages(&three), [vec![0, 1, 2], vec![3]]);
    }
    // 1 to 99 each way, and a grid too fine for the paper is refused, not drawn.
    assert!(Layout::grid(0, 1).is_none() && Layout::grid(1, 0).is_none() && Layout::grid(100, 1).is_none() && Layout::grid(1, usize::MAX).is_none());
    assert_eq!(layout(&sizes, &settings(vec![0], grid(17, 17))).unwrap()[0].placed.len(), 1);
    assert!(matches!(layout(&sizes, &settings(vec![0], grid(99, 99))), Err(PrintError::Invalid(_))));
    let hostile =
        Layout::Multiple { cols: 100, rows: 1, per_sheet: 1, order: PageOrder::Horizontal, border: false, auto_rotate: false, custom: true };
    assert!(matches!(layout(&sizes, &settings(vec![0], hostile)), Err(PrintError::Invalid(_))));
}

#[test]
fn imposing_lists_the_pages_once() {
    let n = 150;
    let doc = fixture(n);
    PAGES_LISTED.with(|c| c.set(0));
    let out = impose(&doc, &settings((0..n).collect(), Layout::multiple(2))).unwrap();
    let listed = PAGES_LISTED.with(|c| c.get());
    assert!(listed <= 2 * n, "{listed} pages listed to print {n}");
    assert_eq!(pdfcraft_model::pages(&Document::open(Arc::new(out)).unwrap()).len(), n / 2);
}

#[test]
fn booklets_pair_pages_for_folding() {
    let sizes = vec![(200.0, 300.0); 6];
    let sheets =
        layout(&sizes, &settings((0..6).collect(), Layout::Booklet { subset: BookletSubset::BothSides, binding: Binding::Left, creep: 0.0 }))
            .unwrap();
    // 6 pages pad to 8: sheet 1 front [8,1] → [blank, 0], back [1, 6]; sheet 2 front [5, 2], back [3, 4].
    assert_eq!(sheet_pages(&sheets), [vec![0], vec![1], vec![5, 2], vec![3, 4]]);
    assert!(sheets[0].placed[0].matrix.0[4] >= 395.9, "page 1 on the right half");
    assert_eq!(sheets[0].size, (792.0, 612.0));
    let front =
        layout(&sizes, &settings((0..6).collect(), Layout::Booklet { subset: BookletSubset::FrontOnly, binding: Binding::Right, creep: 0.0 }))
            .unwrap();
    assert_eq!(sheet_pages(&front), [vec![0], vec![2, 5]], "right binding mirrors the spread");
}

/// #6777: creep moves each sheet's pages toward the fold by its place from the outside, and clips
/// them at the fold, for either binding.
#[test]
fn booklet_creep_moves_inner_sheets_toward_the_fold() {
    let sizes = vec![(200.0, 300.0); 8];
    let booklet =
        |binding, creep| layout(&sizes, &settings((0..8).collect(), Layout::Booklet { subset: BookletSubset::BothSides, binding, creep })).unwrap();
    for binding in [Binding::Left, Binding::Right] {
        let (flat, crept) = (booklet(binding, 0.0), booklet(binding, 2.0));
        assert_eq!(sheet_pages(&flat), sheet_pages(&crept));
        let fold = 792.0 / 2.0;
        for (side, (a, b)) in flat.iter().zip(&crept).enumerate() {
            let shift = if side < 2 { 0.0 } else { 2.0 };
            let (left, right) = ((&a.placed[0], &b.placed[0]), (&a.placed[1], &b.placed[1]));
            assert!((left.1.matrix.0[4] - left.0.matrix.0[4] - shift).abs() < 1e-9, "{binding:?} side {side}: the left page moves right");
            assert!((right.1.matrix.0[4] - right.0.matrix.0[4] + shift).abs() < 1e-9, "{binding:?} side {side}: the right page moves left");
            let s = left.1.matrix.0[0];
            assert!(left.1.matrix.0[4] + left.1.clip[2] * s <= fold + 1e-9, "{binding:?} side {side}: the left page stops at the fold");
            assert!(right.1.matrix.0[4] + right.1.clip[0] * s >= fold - 1e-9, "{binding:?} side {side}: the right page starts at the fold");
        }
    }
}

#[test]
fn booklet_creep_is_refused_when_it_is_not_a_small_positive_amount() {
    let sizes = vec![(200.0, 300.0); 8];
    let booklet = |sizes: &[(f64, f64)], creep| {
        layout(sizes, &settings((0..sizes.len()).collect(), Layout::Booklet { subset: BookletSubset::BothSides, binding: Binding::Left, creep }))
    };
    for creep in [f64::NAN, f64::INFINITY, -1.0, MAX_CREEP + 0.1] {
        assert!(matches!(booklet(&sizes, creep), Err(PrintError::Invalid(_))), "{creep}");
    }
    assert!(booklet(&sizes, MAX_CREEP).is_ok());
    // 400 pages fold into 100 sheets: 5 pt each would move the innermost past half its cell.
    let thick = vec![(200.0, 300.0); 400];
    assert!(booklet(&thick, 1.0).is_ok());
    assert!(matches!(booklet(&thick, 5.0), Err(PrintError::Invalid(_))), "the innermost sheet moves too far");
}

#[test]
fn posters_tile_with_overlap() {
    // A 200×300 page at 400% = 800×1200 on Letter with 18 pt margins (576×756 tiles), overlap 36.
    let sheets = layout(&[(200.0, 300.0)], &settings(vec![0], Layout::Poster { scale: 400.0, overlap: 36.0, cut_marks: true })).unwrap();
    assert_eq!(sheets.len(), 4, "2 × 2 tiles");
    assert_eq!(sheets[0].lines.len(), 8, "cut marks");
    let c0 = sheets[0].placed[0].clip;
    let c1 = sheets[1].placed[0].clip;
    assert!(close(c0[2] - c1[0], 36.0 / 4.0), "neighbouring tiles share the overlap");
    assert!(layout(&[(200.0, 300.0)], &settings(vec![0], Layout::Poster { scale: 400.0, overlap: 400.0, cut_marks: false })).is_err());
}

/// Issue #1335: a scale so large that the tile counts saturate is refused with the sheet-limit
/// error, not an overflow in counting the sheets.
#[test]
fn huge_posters_are_refused_at_the_sheet_limit() {
    let refused = Err(PrintError::Invalid("the poster would need more than 1024 sheets".into()));
    for scale in [100_000.0, 1e22, f64::MAX] {
        let poster = settings(vec![0], Layout::Poster { scale, overlap: 18.0, cut_marks: true });
        assert_eq!(layout(&[(200.0, 300.0)], &poster), refused, "scale {scale}");
    }
}

#[test]
fn imposed_pdf_has_the_sheets_and_honours_comments_and_forms() {
    let doc = fixture(3);
    let out = impose(&doc, &settings(vec![0, 1, 2], Layout::multiple(2))).unwrap();
    let printed = Document::open(Arc::new(out.clone())).unwrap();
    let pages = pdfcraft_model::pages(&printed);
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0].crop(&printed), [0.0, 0.0, 792.0, 612.0]);
    // The source pages are form XObjects holding their content.
    let streams = |d: &Document| -> Vec<String> {
        d.object_numbers()
            .into_iter()
            .filter_map(|n| match &*d.get(ObjRef::new(n, d.generation(n))) {
                Object::Stream(s) => s.decoded().ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
                _ => None,
            })
            .collect()
    };
    let all = streams(&printed).join("\n");
    assert!(all.contains("(Page 1)") && all.contains("(Page 3)"));
    // Markups: the printable square and the stamp, not the note without the Print flag.
    let page1 = streams(&printed).into_iter().find(|s| s.contains("(Page 1)")).unwrap();
    assert_eq!(page1.matches(" Do Q").count(), 2, "{page1}");
    let doc_only = impose(&doc, &Settings { content: Content::Document, ..settings(vec![0], Layout::Size(SizeMode::Fit)) }).unwrap();
    let p = streams(&Document::open(Arc::new(doc_only)).unwrap()).into_iter().find(|s| s.contains("(Page 1)")).unwrap();
    assert_eq!(p.matches(" Do Q").count(), 0);
    let stamps = impose(&doc, &Settings { content: Content::DocumentAndStamps, ..settings(vec![0], Layout::Size(SizeMode::Fit)) }).unwrap();
    let p = streams(&Document::open(Arc::new(stamps)).unwrap()).into_iter().find(|s| s.contains("(Page 1)")).unwrap();
    assert_eq!(p.matches(" Do Q").count(), 1);
    let fields = impose(&doc, &Settings { content: Content::FormFieldsOnly, ..settings(vec![1], Layout::Size(SizeMode::Fit)) }).unwrap();
    assert!(!streams(&Document::open(Arc::new(fields)).unwrap()).join("").contains("(Page 2)"));
    // The output is a fresh file: the unused source pages are gone.
    let one = impose(&doc, &settings(vec![1], Layout::Size(SizeMode::Fit))).unwrap();
    let s = streams(&Document::open(Arc::new(one)).unwrap()).join("\n");
    assert!(s.contains("(Page 2)") && !s.contains("(Page 1)"));
}

#[test]
fn spooler_arguments_and_printer_list() {
    let out = "printer Office_Laser is idle.  enabled since Thu Oct  1 09:00:00 2026\nprinter Label_Writer disabled since …\nsystem default destination: Office_Laser\n";
    assert_eq!(
        parse_lpstat(out),
        [
            spool::Printer { name: "Office_Laser".into(), default: true, two_sided: None, description: String::new() },
            spool::Printer { name: "Label_Writer".into(), default: false, two_sided: None, description: String::new() }
        ]
    );
    assert!(parse_lpstat("lpstat: No destinations added.\nno system default destination\n").is_empty());
    let job = Job {
        printer: Some("Office_Laser".into()),
        copies: 3,
        collate: false,
        duplex: Some(Duplex::LongEdge),
        grayscale: true,
        title: "memo.pdf".into(),
        options: Vec::new(),
        ..Job::default()
    };
    assert_eq!(
        lp_args(&job).join(" "),
        format!(
            "-d Office_Laser -n 3 -t memo.pdf -o collate=false -o sides=two-sided-long-edge -o print-color-mode=monochrome -o fit-to-page=false -o print-scaling=none{}",
            macos_auto_tray()
        )
    );
    assert_eq!(lp_args(&Job::default())[0], "-n", "no -d: the default printer");
}

/// The job name and owner, read from the `lp` arguments, since `lp_args` drops a value it can't
/// pass on: the job must reach the spooler named, whatever its title holds (#5743).
#[test]
fn a_job_names_its_title_and_owner_to_the_spooler() {
    let args_for = |title: &str, owner: Option<&str>| {
        let job = Job { title: title.into(), ..Job::default() };
        lp_args(&spool::with_job_info(&job, owner))
    };
    let option = |args: &[String], key: &str| {
        let prefix = format!("com.apple.print.JobInfo.{key}=");
        args.iter().find_map(|a| a.strip_prefix(prefix.as_str()).map(str::to_string))
    };
    let args = args_for("memo.pdf", Some("sam"));
    assert_eq!(option(&args, "PMJobName").as_deref(), Some("memo.pdf"), "{args:?}");
    assert_eq!(option(&args, "PMJobOwner").as_deref(), Some("sam"), "{args:?}");
    // The title keeps its place as `-t`, in full.
    assert!(args_for("Q3 report: a/b=\"c\".pdf", None).windows(2).any(|w| w[0] == "-t" && w[1] == "Q3 report: a/b=\"c\".pdf"));

    let named = args_for("Q3 report: a/b=\"c\".pdf", None);
    assert_eq!(option(&named, "PMJobName").as_deref(), Some("Q3_report__a_b__c_.pdf"), "what lp can't be given becomes _");
    assert_eq!(option(&named, "PMJobOwner").as_deref(), Some("PdfCraft"), "no owner known: the filter still gets one");

    for nothing_left in ["", "   ", "見積書", "/:=\""] {
        assert_eq!(option(&args_for(nothing_left, Some("")), "PMJobName").as_deref(), Some("PdfCraft"), "{nothing_left:?}");
    }
    assert_eq!(option(&args_for("見積書2.pdf", None), "PMJobName").as_deref(), Some("___2.pdf"), "a part of it is kept");
    let long = option(&args_for(&format!("a{}", "é".repeat(200)), None), "PMJobName").unwrap_or_default();
    assert_eq!(long.len(), 64, "cut to what lp_args takes, on a multi-byte title too: {long}");

    // What CUPS would quote away or send as another type, as this Mac's libcups does.
    for (title, name) in [("it's.pdf", "it_s.pdf"), (r"a\b.pdf", "a_b.pdf"), ("{draft}.pdf", "_draft}.pdf"), ("a{b", "a_b")] {
        assert_eq!(option(&args_for(title, None), "PMJobName").as_deref(), Some(name), "{title:?}");
    }
    for boolean in ["true", "TRUE", "false", "False"] {
        assert_eq!(option(&args_for(boolean, Some(boolean)), "PMJobName").as_deref(), Some("PdfCraft"), "{boolean:?}");
        assert_eq!(option(&args_for(boolean, Some(boolean)), "PMJobOwner").as_deref(), Some("PdfCraft"), "{boolean:?}");
    }
    assert_eq!(option(&args_for("true.pdf", None), "PMJobName").as_deref(), Some("true.pdf"), "only the bare word is a boolean");
}

/// A job's own values stand: CUPS keeps the last of a repeated option, ignoring the case of its
/// name, so a default after them would replace what a `doc_print` caller set (#5743).
#[test]
fn a_job_keeps_the_title_and_owner_it_already_sets() {
    let values = |job: &Job, key: &str| -> Vec<String> {
        let found = spool::with_job_info(job, Some("sam")).options;
        found.into_iter().filter(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v).collect()
    };
    let (name, owner) = ("com.apple.print.JobInfo.PMJobName", "com.apple.print.JobInfo.PMJobOwner");
    let job = Job { title: "memo.pdf".into(), options: vec![(name.to_string(), "Mine".to_string())], ..Job::default() };
    assert_eq!(values(&job, name), ["Mine"]);
    assert_eq!(values(&job, owner), ["sam"], "the one it left out still gets its default");

    let job = Job { title: "memo.pdf".into(), options: vec![(owner.to_ascii_uppercase(), "Theirs".to_string())], ..Job::default() };
    assert_eq!(values(&job, owner), ["Theirs"]);
    assert_eq!(values(&job, name), ["memo.pdf"]);
}

/// Both ways to submit reach `lp` with the job named. `lp` comes from `PATH`, which only a child
/// process can change here, so the test runs itself again with a stand-in that records its
/// arguments; no job reaches a real spooler (#5743).
#[cfg(target_os = "macos")]
#[test]
fn a_submitted_job_reaches_lp_named() {
    const TEST: &str = "tests::a_submitted_job_reaches_lp_named";
    if let Ok(way) = std::env::var("PDFCRAFT_SUBMIT_TO_STAND_IN") {
        let job = Job { title: "memo.pdf".into(), ..Job::default() };
        let sent = match way.as_str() {
            "submit" => spool::submit(b"%PDF-1.7", &job),
            _ => spool::submit_with_progress(b"%PDF-1.7", &job, &mut |_, _| {}),
        };
        assert!(sent.is_ok(), "{sent:?}");
        return;
    }
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("pdfcraft-lp-stand-in-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let lp = dir.join("lp");
    let recorded = dir.join("args");
    let script =
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n/bin/cat > /dev/null\necho 'request id is stand-in-1 (1 file(s))'\n", recorded.display());
    std::fs::write(&lp, script).expect("stand-in");
    std::fs::set_permissions(&lp, std::fs::Permissions::from_mode(0o700)).expect("executable");
    for way in ["submit", "submit_with_progress"] {
        let _ = std::fs::remove_file(&recorded);
        let this = std::env::current_exe().expect("this test binary");
        let child = std::process::Command::new(this)
            .args(["--exact", TEST, "--nocapture"])
            .env("PDFCRAFT_SUBMIT_TO_STAND_IN", way)
            .env("PATH", &dir)
            .env("USER", "sam")
            .output()
            .expect("run the test again");
        assert!(child.status.success(), "{way}: {}", String::from_utf8_lossy(&child.stdout));
        let args = std::fs::read_to_string(&recorded).expect("lp was run");
        assert!(args.lines().any(|a| a == "com.apple.print.JobInfo.PMJobName=memo.pdf"), "{way}: {args}");
        assert!(args.lines().any(|a| a == "com.apple.print.JobInfo.PMJobOwner=sam"), "{way}: {args}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lpstat_output_is_untranslated() {
    // A localized lpstat (here Polish) is unreadable to parse_lpstat...
    assert!(parse_lpstat("drukarka Office_Laser jest bezczynna.\ndomyślny cel systemowy: Office_Laser\n").is_empty());
    // ...so the command must force the C locale, including the SOFTWARE switch macOS CUPS needs.
    let cmd = spool::lpstat_command();
    let envs: Vec<_> = cmd.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
    for key in ["LC_ALL", "LANG"] {
        assert!(envs.contains(&(key.into(), Some("C".into()))), "{key}=C missing: {envs:?}");
    }
    assert!(envs.iter().any(|(k, v)| k == "SOFTWARE" && v.as_deref().is_some_and(|v| !v.is_empty())), "SOFTWARE missing: {envs:?}");
}

#[test]
fn driverless_printers_join_the_list_without_a_queue() {
    // A driverless network printer (IPP, discovered on the LAN) has no queue, so `lpstat -p`
    // never lists it — yet GTK's print dialog shows it and `lp` prints to it through a temporary
    // queue. Only `lpstat -e` names it, and the Print dialog used to show Save as PDF alone.
    let queues = "printer Office_Laser is idle.  enabled since Thu Oct  1 09:00:00 2026\nsystem default destination: Office_Laser\n";
    assert_eq!(
        spool::printers_parsed(queues, Some("Basement_Color\nOffice_Laser\n")),
        [
            spool::Printer { name: "Office_Laser".into(), default: true, two_sided: None, description: String::new() },
            spool::Printer { name: "Basement_Color".into(), default: false, two_sided: None, description: String::new() },
        ],
        "queues first, then the driverless destination; the queue listed twice is not doubled"
    );
    // An old spooler without `-e` (CUPS < 1.7) keeps its queues; only the driverless names are lost.
    assert_eq!(
        spool::printers_parsed(queues, None),
        [spool::Printer { name: "Office_Laser".into(), default: true, two_sided: None, description: String::new() }]
    );
    // The default can itself be driverless (`lpoptions -d` names a destination no queue exists
    // for): it keeps its marker, so the dialog preselects the user's default, not the first queue.
    assert_eq!(
        spool::printers_parsed("system default destination: Basement_Color\n", Some("Basement_Color\n")),
        [spool::Printer { name: "Basement_Color".into(), default: true, two_sided: None, description: String::new() }],
        "a default destination without a queue is still the default"
    );
    assert!(spool::parse_lpstat_e("\n \n").is_empty(), "no destinations is empty, not [\"\"]");
    assert_eq!(spool::parse_lpstat_e("A\r\nB \n"), ["A".to_string(), "B".to_string()], "CRLF and stray spaces are trimmed");
}

fn cut_stack(cols: usize, rows: usize) -> Layout {
    Layout::Multiple {
        cols,
        rows,
        per_sheet: cols.saturating_mul(rows),
        order: PageOrder::CutStack,
        border: false,
        auto_rotate: false,
        custom: false,
    }
}

#[test]
fn cut_stack_keeps_piles_in_order_and_blanks_in_place() {
    let sizes = vec![(200.0, 300.0); 10];
    let sheets = layout(&sizes, &settings((0..10).collect(), cut_stack(2, 2))).unwrap();
    assert_eq!(sheet_pages(&sheets), [vec![0, 3, 6, 9], vec![1, 4, 7], vec![2, 5, 8]]);
    for s in &sheets {
        assert_eq!(s.lines, sheets[0].lines, "identical cuts even with blank cells");
        assert_eq!(s.lines.len(), 4);
        for (pl, first) in s.placed.iter().zip(&sheets[0].placed) {
            assert_eq!(pl.matrix, first.matrix, "every pile stays in its cell");
        }
    }
    assert!(sheets[0].placed[1].matrix.0[4] > sheets[0].placed[0].matrix.0[4]);
    assert!(sheets[0].placed[2].matrix.0[5] < sheets[0].placed[0].matrix.0[5]);
    // Selection and reverse order are preserved, including repeated source pages.
    let selected = vec![9, 5, 5, 2, 0];
    let sheets = layout(&sizes, &settings(selected, cut_stack(2, 2))).unwrap();
    assert_eq!(sheet_pages(&sheets), [vec![9, 5, 0], vec![5, 2]]);
    assert_eq!(sheets[1].placed[1].matrix, sheets[0].placed[1].matrix);
}

#[test]
fn cutting_and_stacking_recovers_every_selected_page() {
    // Simulate the actual operation using cell positions, not the imposition formula.
    for (cols, rows) in [(1, 1), (1, 2), (2, 2), (2, 3), (3, 3), (4, 4)] {
        for orientation in [Orientation::Auto, Orientation::Portrait, Orientation::Landscape] {
            for n in 1..=37 {
                let sizes = vec![(200.0, 300.0); n];
                let selected: Vec<usize> = (0..n).rev().collect();
                let s = Settings { orientation, ..settings(selected.clone(), cut_stack(cols, rows)) };
                let sheets = layout(&sizes, &s).unwrap();
                let mut piles: std::collections::BTreeMap<(i64, i64), Vec<usize>> = Default::default();
                for sheet in &sheets {
                    for pl in &sheet.placed {
                        // Equal source sizes, so the page origins identify row/column.
                        let [_, _, _, _, x, y] = pl.matrix.0;
                        piles.entry((-(y * 100.0).round() as i64, (x * 100.0).round() as i64)).or_default().push(pl.page);
                    }
                }
                let restacked: Vec<usize> = piles.into_values().flatten().collect();
                assert_eq!(restacked, selected, "{cols}x{rows}, {n} pages, {orientation:?}");
            }
        }
    }
}

#[test]
fn multiple_rejects_hostile_grids_without_panicking() {
    let sizes = [(200.0, 300.0)];
    for (cols, rows) in [(usize::MAX, 2), (2, usize::MAX), (0, 2), (1, 0), (257, 1)] {
        let mode = Layout::Multiple { cols, rows, per_sheet: 1, order: PageOrder::Horizontal, border: false, auto_rotate: false, custom: false };
        assert!(matches!(layout(&sizes, &settings(vec![0], mode)), Err(PrintError::Invalid(_))));
    }
    let tiny = Settings { paper: (72.0, 72.0), ..settings(vec![0], cut_stack(16, 16)) };
    assert!(matches!(layout(&sizes, &tiny), Err(PrintError::Invalid(_))));
    for size in [(0.0, 300.0), (200.0, f64::NAN), (f64::INFINITY, 300.0), (f64::from_bits(1), f64::from_bits(1))] {
        assert!(matches!(layout(&[size], &settings(vec![0], cut_stack(2, 2))), Err(PrintError::Invalid(_))));
    }
}

#[test]
fn windows_printers_carry_one_default_and_keep_their_names() {
    // Windows marks the system default with a `*` no queue name may contain; names hold spaces,
    // parentheses and non-ASCII letters, and the lines end with CRLF.
    let printers = parse_windows_printers("*Microsoft Print to PDF\r\nHP LaserJet 400 (Copy 2)\r\nКопир Canon iR\r\n\r\n*XPS via USB\r\n");
    assert_eq!(printers[0], Printer { name: "Microsoft Print to PDF".into(), default: true, two_sided: None, description: String::new() });
    assert_eq!(printers[1], Printer { name: "HP LaserJet 400 (Copy 2)".into(), default: false, two_sided: None, description: String::new() });
    assert_eq!(printers[2], Printer { name: "Копир Canon iR".into(), default: false, two_sided: None, description: String::new() });
    // A spooler marking two defaults: the first still wins, so the dialog has one to preselect.
    assert_eq!(printers[3], Printer { name: "XPS via USB".into(), default: false, two_sided: None, description: String::new() });
    assert_eq!(parse_windows_printers("\r\n"), Vec::new());
    // After a tab, whether the driver reports two-sided printing; a tab inside a name stays.
    let sided = parse_windows_printers("*Office PCL\t2\r\nOffice PS\t1\r\nTab\tName\t2\r\n");
    assert_eq!(sided[0], Printer { name: "Office PCL".into(), default: true, two_sided: Some(true), description: String::new() });
    assert_eq!(sided[1], Printer { name: "Office PS".into(), default: false, two_sided: Some(false), description: String::new() });
    assert_eq!(sided[2], Printer { name: "Tab\tName".into(), default: false, two_sided: Some(true), description: String::new() });
}

/// A PPD shaped like a Fiery's: installable options, multi-line PostScript in the choices, Latin-1
/// labels, options the Print dialog sets itself.
const FIERY_PPD: &[u8] = b"*PPD-Adobe: \"4.3\"\n\
*LanguageEncoding: ISOLatin1\n\
*OpenGroup: InstallableOptions/Installable Options\n\
*OpenUI *EFFinisher/Finisher option: PickOne\n\
*DefaultEFFinisher: False\n\
*EFFinisher False/Not installed: \"\"\n\
*EFFinisher SingleStapler/Single stapler: \"\"\n\
*CloseUI: *EFFinisher\n\
*CloseGroup: InstallableOptions\n\
*OpenGroup: FPPaperSource/Media\n\
*OpenUI *InputSlot/Paper tray: PickOne\n\
*OrderDependency: 20.0 AnySetup *InputSlot\n\
*DefaultInputSlot: AutoSelect\n\
*InputSlot AutoSelect/Auto tray select: \"\n\
userdict /XJXEFIsetpageproperties known\n\
{ << /XJXsettrayselV2 [ 7 ] >> XJXEFIsetpageproperties } if\"\n\
*End\n\
*InputSlot ManualFeed/Bypass tray: \"\n\
{ pop 2 XJXsettrayselV2 } if\"\n\
*End\n\
*InputSlot Tray2/Tray 2: \"\"\n\
*fr.InputSlot Tray2/Bac 2: \"\"\n\
*CloseUI: *InputSlot\n\
*OpenUI *EFMediaType/Paper type: PickOne\n\
*DefaultEFMediaType: Plain\n\
*EFMediaType Plain/Plain: \"\"\n\
*EFMediaType Heavy1/Thick 1 (106\xad163 g/m\xb2): \"\"\n\
*CloseUI: *EFMediaType\n\
*CloseGroup: FPPaperSource\n\
*OpenUI *PageSize/Page size: PickOne\n\
*DefaultPageSize: A4\n\
*PageSize A4/A4: \"\"\n\
*CloseUI: *PageSize\n\
*OpenUI *EFRaster/Print queue action: PickOne\n\
*DefaultEFRaster: Bogus\n\
*EFRaster False/Print: \"\"\n\
*EFRaster Hold: \"\"\n\
*CloseUI: *EFRaster\n";

#[test]
fn printer_options_come_from_the_ppd() {
    let options = spool::parse_ppd(&spool::ppd_text(FIERY_PPD));
    let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(keys, ["InputSlot", "EFMediaType", "EFRaster"], "no installable options, no PageSize");
    let tray = &options[0];
    assert_eq!((tray.label.as_str(), tray.group.as_str(), tray.default.as_str()), ("Paper tray", "Media", "AutoSelect"));
    assert_eq!(
        tray.choices,
        [("AutoSelect".into(), "Auto tray select".into()), ("ManualFeed".into(), "Bypass tray".into()), ("Tray2".into(), "Tray 2".into())],
        "PostScript lines and translations (*fr.InputSlot) are not choices"
    );
    assert_eq!(options[1].choices[1].1, "Thick 1 (106\u{ad}163 g/m²)", "Latin-1 labels");
    // A default that isn't one of the choices falls back to the first; a choice without a label shows its keyword.
    assert_eq!((options[2].default.as_str(), options[2].choices[1].1.as_str()), ("False", "Hold"));
    assert!(spool::parse_ppd("*OpenUI *Broken\n*Broken A/B\n").is_empty(), "unclosed or malformed blocks are skipped");
}

/// A driver option's current choice is read from `lpoptions`, and a job passes `lp` only the
/// driver options that are well-formed PPD keywords, never the ones PdfCraft sets itself.
#[test]
fn printer_option_defaults_and_job_arguments() {
    let current =
        spool::parse_lpoptions("InputSlot/Paper tray: AutoSelect *Tray2 ManualFeed\nEFRaster/Print queue action: *False Hold\nbroken line\n");
    assert_eq!(current, [("InputSlot".to_string(), "Tray2".to_string()), ("EFRaster".to_string(), "False".to_string())]);
    let job = Job {
        options: vec![
            ("InputSlot".into(), "Tray2".into()),
            ("EFMediaType".into(), "Heavy1".into()),
            ("Duplex".into(), "DuplexTumble".into()),
            ("Bad Key".into(), "x".into()),
            ("EFRaster".into(), "a=b".into()),
        ],
        ..Job::default()
    };
    let args = lp_args(&job).join(" ");
    assert!(args.ends_with("-o fit-to-page=false -o print-scaling=none -o InputSlot=Tray2 -o EFMediaType=Heavy1"), "{args}");
    assert!(spool::printer_options("../../etc/passwd").is_empty(), "not a queue name");
}

/// CUPS is asked to turn the sheets (`orientation-requested` 4) when every one is landscape, a
/// booklet's included; portrait, mixed, square and empty jobs say nothing (#2713).
#[test]
fn landscape_sheets_ask_cups_to_turn_the_page() {
    let landscape = |size: (f64, f64)| Sheet { size, ..Sheet::default() };
    let ask = Some(("orientation-requested".to_string(), "4".to_string()));
    // A landscape Size sheet, and a booklet (always landscape sheets), are both turned.
    let page = layout(&[(300.0, 200.0)], &settings(vec![0], Layout::Size(SizeMode::Fit))).unwrap();
    assert_eq!(cups_orientation(&page), ask);
    let booklet = layout(
        &[(200.0, 300.0); 4],
        &settings(vec![0, 1, 2, 3], Layout::Booklet { subset: BookletSubset::BothSides, binding: Binding::Left, creep: 0.0 }),
    )
    .unwrap();
    assert_eq!(cups_orientation(&booklet), ask);
    // Portrait sheets, mixed jobs and nothing at all say nothing.
    let portrait = layout(&[(200.0, 300.0)], &settings(vec![0], Layout::Size(SizeMode::Fit))).unwrap();
    assert_eq!(cups_orientation(&portrait), None);
    assert_eq!(cups_orientation(&[landscape((792.0, 612.0)), landscape((612.0, 792.0))]), None, "a mixed job is not turned as a whole");
    assert_eq!(cups_orientation(&[landscape((612.0, 612.0))]), None, "a square sheet has no orientation");
    assert_eq!(cups_orientation(&[]), None);
    // `lp` is given it, among the job's other options.
    let job = Job { options: ask.into_iter().collect(), ..Job::default() };
    assert!(
        lp_args(&job).join(" ").ends_with(&format!("-o fit-to-page=false -o print-scaling=none -o orientation-requested=4{}", macos_auto_tray()))
    );
}

/// Both submission paths add the orientation through `add_cups_orientation`: after the job's
/// other options, never over an orientation the job already names (a driver choice), so `lp` is
/// never given it twice, and not on Windows, whose print ticket sets it.
#[test]
fn a_job_that_names_its_orientation_keeps_it() {
    let landscape = layout(&[(300.0, 200.0)], &settings(vec![0], Layout::Size(SizeMode::Fit))).unwrap();
    let media = ("media".to_string(), "Letter".to_string());
    let mut options = vec![media.clone()];
    add_cups_orientation(&mut options, &landscape);
    let turned = if cfg!(windows) { vec![media] } else { vec![media, ("orientation-requested".to_string(), "4".to_string())] };
    assert_eq!(options, turned);
    // Added again, it isn't doubled.
    add_cups_orientation(&mut options, &landscape);
    assert_eq!(options, turned);
    // A choice already made stands, however its name is cased: CUPS reads option names without
    // regard to case, so a second one would replace it.
    for key in ["orientation-requested", "Orientation-Requested", "ORIENTATION-REQUESTED"] {
        let mut chosen = vec![(key.to_string(), "5".to_string())];
        add_cups_orientation(&mut chosen, &landscape);
        assert_eq!(chosen, [(key.to_string(), "5".to_string())], "{key}");
    }
}

/// A label printer's PPD: `*PageSize` labels, `*PaperDimension` sizes, and the lines that
/// must not become papers (custom placeholders, repeats, translations, nonsense, malformed).
const LABEL_PPD: &str = "*PPD-Adobe: \"4.3\"\n\
*OpenUI *PageSize/Media Size: PickOne\n\
*DefaultPageSize: w288h432\n\
*PageSize Letter/US Letter: \"<</PageSize[612 792]>>setpagedevice\"\n\
*PageSize w288h432/4 x 6 in: \"\"\n\
*PageSize Env10/#10 Envelope: \"\"\n\
*PageSize Wide/Wide: \"\"\n\
*PageSize Custom.WIDTHxHEIGHT/Custom: \"\"\n\
*fr.PageSize Letter/Lettre US: \"\"\n\
*CloseUI: *PageSize\n\
*PaperDimension Letter: \"612.0000 792.0000\"\r\n\
*PaperDimension w288h432: \"288 432\"\n\
*PaperDimension Env10/Envelope #10: \"297 684\"\n\
*PaperDimension Wide: \"1224 792\"\n\
*PaperDimension Custom: \"0 0\"\n\
*PaperDimension Letter: \"1 1\"\n\
*fr.PaperDimension Letter/Lettre: \"612 792\"\n\
*PaperDimension Huge: \"20000 300\"\n\
*PaperDimension Tiny: \"0.5 300\"\n\
*PaperDimension Broken: \"abc 300\"\n\
*PaperDimension Short: \"300\"\n\
*PaperDimension NoColon \"1 2\"\n\
*PaperDimension Bad/Key: \"300 300\"\n\
*PaperDimension Two Words: \"300 300\"\n\
*PaperDimension media=x: \"300 300\"\n\
*PaperDimension Quo\"te: \"300 300\"\n\
*PaperDimension a,b: \"300 300\"\n";

#[test]
fn ppd_papers_come_from_the_ppd() {
    let papers = spool::parse_ppd_papers(LABEL_PPD);
    let listed: Vec<(&str, &str, (f64, f64))> = papers.iter().map(|p| (p.key.as_str(), p.label.as_str(), p.size)).collect();
    assert_eq!(
        listed,
        [
            ("Letter", "US Letter", (612.0, 792.0)),
            ("w288h432", "4 x 6 in", (288.0, 432.0)),
            ("Env10", "Envelope #10", (297.0, 684.0)),
            ("Wide", "Wide", (1224.0, 792.0)),
            ("Bad", "Key", (300.0, 300.0)),
        ],
        "a *PageSize label names a size, its own label wins, sizes stay as the driver feeds them; placeholders, repeats, translations, impossible sizes, malformed lines and keywords that would break a CUPS option (a space, `=`, a quote, a comma) are left out"
    );
    assert_eq!(papers.iter().map(|p| p.default).collect::<Vec<_>>(), [false, true, false, false, false], "the *DefaultPageSize one is the default");
    let key = |size| spool::ppd_paper_of_size(&papers, size).map(|p| p.key.as_str());
    assert_eq!(key((432.0, 288.0)), Some("w288h432"), "the other way round too");
    assert_eq!(key((612.4, 792.4)), Some("Letter"), "within half a point");
    assert_eq!(key((613.0, 792.0)), None);
    assert_eq!(key((f64::NAN, 792.0)), None);
    // A label fed either way is different stock: the exact way round wins when both exist.
    let labels = spool::parse_ppd_papers("*PaperDimension w90h162/1.25x2.25: \"90 162\"\n*PaperDimension w162h90/2.25x1.25: \"162 90\"\n");
    let key = |size| spool::ppd_paper_of_size(&labels, size).map(|p| p.key.as_str());
    assert_eq!((key((162.0, 90.0)), key((90.0, 162.0))), (Some("w162h90"), Some("w90h162")));
    assert!(spool::parse_ppd_papers("").is_empty());
    assert!(spool::parse_ppd_papers("*PaperDimension").is_empty());
    let many: String = (0..500).map(|i| format!("*PaperDimension P{i}: \"100 200\"\n")).collect();
    assert_eq!(spool::parse_ppd_papers(&many).len(), 400, "capped");
}

/// A CUPS job on one of the PPD's papers, as the Print dialog and `doc_print` name it (by its
/// label, or as custom points of its size), is fed it under the PPD's keyword; anything else
/// goes as it is.
#[test]
fn a_job_on_a_ppd_paper_names_the_ppd_keyword() {
    let papers = |printer: &str| if printer == "Label" { spool::parse_ppd_papers(LABEL_PPD) } else { Vec::new() };
    let media = |printer: Option<&str>, options: &[(&str, &str)]| {
        let job = Job {
            printer: printer.map(Into::into),
            options: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            ..Job::default()
        };
        spool::with_ppd_media(&job, papers).options.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()
    };
    assert_eq!(media(Some("Label"), &[("media", "Custom.288x432")]), ["media=w288h432"], "custom points of a PPD size");
    assert_eq!(media(Some("Label"), &[("media", "Custom.432x288")]), ["media=w288h432"], "turned");
    assert_eq!(media(Some("Label"), &[("media", "Custom.162x90")]), ["media=Custom.162x90"], "a size the PPD lacks");
    assert_eq!(media(Some("Label"), &[("media", "Envelope #10")]), ["media=Env10"], "by label");
    assert_eq!(media(Some("Label"), &[("media", "Wide")]), ["media=Wide"], "a keyword it has");
    assert_eq!(media(Some("Label"), &[("media", "na_letter_8.5x11in")]), ["media=Letter"], "a PWG name of a PPD size");
    assert_eq!(media(Some("Label"), &[("media", "iso_a4_210x297mm")]), ["media=iso_a4_210x297mm"], "a PWG name the PPD lacks");
    assert_eq!(media(Some("Label"), &[("InputSlot", "Tray2")]), ["InputSlot=Tray2"], "no media");
    assert_eq!(media(None, &[("media", "Custom.288x432")]), ["media=Custom.288x432"], "the default destination");
    assert_eq!(media(Some("Office"), &[("media", "Custom.288x432")]), ["media=Custom.288x432"], "a queue without the PPD");
    // The last `media` is the one CUPS uses, so that is the one named.
    assert_eq!(media(Some("Label"), &[("media", "Letter"), ("MEDIA", "Custom.288x432")]), ["media=Letter", "MEDIA=w288h432"]);
}

/// A driver that measures its label stock in millimetres, under keywords of its own.
const METRIC_LABEL_PPD: &str = "*PPD-Adobe: \"4.3\"\n\
*PageSize 102x152/4\" x 6\": \"\"\n\
*PageSize 57x32/57 x 32 mm: \"\"\n\
*PageSize 58x32/58 x 32 mm: \"\"\n\
*PaperDimension 102x152: \"289.13 430.87\"\n\
*PaperDimension 57x32: \"161.57 90.71\"\n\
*PaperDimension 58x32: \"164.41 90.71\"\n";

#[test]
fn a_job_on_a_standard_size_names_the_ppd_keyword_of_that_size() {
    let media = |value: &str| {
        let job = Job { printer: Some("Label".into()), options: vec![("media".into(), value.into())], ..Job::default() };
        let job = spool::with_ppd_media(&job, |_| spool::parse_ppd_papers(METRIC_LABEL_PPD));
        job.options.into_iter().map(|(_, v)| v).collect::<Vec<_>>()
    };
    let label = cups_media(LABEL_PAPER).unwrap_or_default();
    assert_eq!(media(label), ["102x152"], "PdfCraft's 4 × 6 in label on the driver's 102 × 152 mm stock");
    assert_eq!(media("na_index-4x6_4x6in"), ["102x152"], "a PWG name in inches");
    assert_eq!(media("oe_4x6-label_4x6in"), ["102x152"]);
    assert_eq!(media("w432h288"), ["102x152"], "turned");
    assert_eq!(media("w162h90"), ["57x32"], "the nearest of two sizes in reach");
    assert_eq!(media("om_small-label_57x32mm"), ["57x32"], "a PWG name in millimetres");
    assert_eq!(media("w288h440"), ["w288h440"], "more than 5 pt off");
    assert_eq!(media("Custom.288x432"), ["Custom.288x432"], "custom points match within half a point or not at all");
    for name in ["w288", "wxh432", "w-288h432", "na_x_4x6", "na_x_axbin", "x_4x6in", "winfhinf"] {
        assert_eq!(media(name), [name], "{name} names no size");
    }
}

#[test]
fn nominal_media_sizes() {
    assert_eq!(spool::nominal_media_size("Letter"), Some((612.0, 792.0)));
    assert_eq!(spool::nominal_media_size("a4"), Some((595.28, 841.89)), "cups_media's names, in any case");
    assert_eq!(spool::nominal_media_size("w288h432"), Some((288.0, 432.0)));
    assert_eq!(spool::nominal_media_size("na_index-4x6_4x6in"), Some((288.0, 432.0)));
    let a6 = spool::nominal_media_size("iso_a6_105x148mm").unwrap_or_default();
    assert!((a6.0 - 297.64).abs() < 0.01 && (a6.1 - 419.53).abs() < 0.01, "{a6:?}");
    assert_eq!(spool::nominal_media_size("Roll80mm"), None);
    assert_eq!(spool::nominal_media_size("w0h432"), None);
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
mod cups_options {
    use crate::spool;

    /// The paper tray a CUPS option list shows as its default: on macOS, a queue left on the driver's
    /// own default tray (`driver_default`) shows Auto Select, which is what a job naming no tray asks
    /// for (#3752, storytold/craft-libs#232); elsewhere, and for any other tray, `expected` as it is.
    fn macos_tray<'a>(expected: &'a str, driver_default: &str) -> &'a str {
        if cfg!(target_os = "macos") && expected == driver_default { spool::AUTO_SELECT } else { expected }
    }

    const RECORD: &str = "PDFCRAFT_LPOPTIONS_TEST_RECORD";
    const ANSWER: &str = "PDFCRAFT_LPOPTIONS_TEST_ANSWER";
    /// Generous: these tests are about what is read, not how long it takes.
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

    /// The child process stands in for lpoptions, recording its real arguments.
    #[test]
    fn stand_in_for_lpoptions() {
        let Some(record) = std::env::var_os(RECORD) else {
            return;
        };
        let args: Vec<String> = std::env::args().skip_while(|a| a != "--").skip(1).collect();
        std::fs::write(std::path::Path::new(&record).join("args"), args.join("\n")).unwrap();
        let answer = std::env::var(ANSWER).unwrap();
        // A queue that never answers (CUPS stopped responding).
        if answer == "HANG" {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        // Serial libtest prints its test label without a newline before this helper's stdout.
        println!("\n{answer}");
    }

    /// `lpoptions` that never answers is stopped at the deadline: the PPD's defaults stand and
    /// whoever asked is not held (#1818).
    #[test]
    fn a_queue_that_never_answers_is_given_up_at_the_deadline() {
        let dir = folder();
        std::fs::write(
            dir.join("Office.ppd"),
            "*OpenUI *InputSlot/Paper tray: PickOne\n*DefaultInputSlot: Auto\n*InputSlot Auto/Automatic: \"\"\n*InputSlot Tray2/Tray 2: \"\"\n*CloseUI: *InputSlot\n",
        )
        .unwrap();
        let started = std::time::Instant::now();
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, "HANG"), std::time::Duration::from_millis(500), "en");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "given up at the deadline, not when the command does");
        assert_eq!(options.len(), 1, "the PPD is still read");
        // On macOS the driver's default tray is shown as Auto Select, what the job then sends (#3752).
        assert_eq!(options[0].default, macos_tray("Auto", "Auto"), "the PPD default stands when the queue does not answer");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn command(record: &std::path::Path, answer: &str) -> std::process::Command {
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "tests::cups_options::stand_in_for_lpoptions", "--nocapture", "--"]).env(RECORD, record).env(ANSWER, answer);
        c
    }

    fn folder() -> std::path::PathBuf {
        folder_in(&std::env::temp_dir())
    }

    fn folder_in(base: &std::path::Path) -> std::path::PathBuf {
        use std::io::Read as _;
        use std::os::unix::fs::DirBuilderExt as _;
        let mut random = std::fs::File::open("/dev/urandom").unwrap();
        for _ in 0..32 {
            let mut nonce = [0; 16];
            random.read_exact(&mut nonce).unwrap();
            let path = base.join(format!("pdfcraft-cups-options-{:032x}", u128::from_be_bytes(nonce)));
            // Atomic creation, private permissions from the outset; never reuse an existing
            // path (including a symlink) in the shared temporary directory.
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return path,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create private CUPS test directory: {e}"),
            }
        }
        panic!("could not create a unique CUPS test directory");
    }

    #[test]
    fn instances_read_the_queue_ppd_and_their_own_defaults() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = folder();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        // One synthetic queue PPD; there is deliberately no Office/ subdirectory.
        std::fs::write(
            dir.join("Office.ppd"),
            "*OpenUI *InputSlot/Paper tray: PickOne\n*DefaultInputSlot: Auto\n*InputSlot Auto/Automatic: \"\"\n*InputSlot Tray2/Tray 2: \"\"\n*CloseUI: *InputSlot\n",
        )
        .unwrap();
        let boundary_queue = "Q".repeat(64);
        let boundary_instance = format!("Office/{}", "I".repeat(64));
        std::fs::copy(dir.join("Office.ppd"), dir.join(format!("{boundary_queue}.ppd"))).unwrap();
        for (destination, current, expected) in [
            ("Office", "Auto", "Auto"),
            ("Office/duplex", "Tray2", "Tray2"),
            ("Office/draft", "Auto", "Auto"),
            ("Office/unknown-default", "Bogus", "Auto"),
            (boundary_queue.as_str(), "Tray2", "Tray2"),
            (boundary_instance.as_str(), "Tray2", "Tray2"),
        ] {
            let options =
                spool::printer_options_via_within(destination, &dir, command(&dir, &format!("InputSlot/Paper tray: *{current}")), LIMIT, "en");
            assert_eq!(options.len(), 1, "{destination}: the queue's PPD must be read");
            assert_eq!(options[0].default, macos_tray(expected, "Auto"), "{destination}: only valid instance choices override the PPD default");
            // On macOS, a queue left on the driver's default tray also offers Auto Select first (#3752).
            let mut choices: Vec<(String, String)> = vec![("Auto".into(), "Automatic".into()), ("Tray2".into(), "Tray 2".into())];
            if macos_tray(expected, "Auto") != expected {
                choices.insert(0, (spool::AUTO_SELECT.into(), "Auto Select".into()));
            }
            assert_eq!(options[0].choices, choices);
            assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap(), format!("-p\n{destination}\n-l"));
        }
        let job = spool::Job { printer: Some("Office/duplex".into()), ..Default::default() };
        assert_eq!(&spool::lp_args(&job)[..2], ["-d", "Office/duplex"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `printer_papers` and `printer_default_paper` on CUPS: the queue's PPD papers by label and
    /// its `*DefaultPageSize`, instances sharing their queue's PPD; nothing for a queue without
    /// one or a destination that isn't a plain name.
    #[test]
    fn printer_papers_are_read_from_the_queue_ppd() {
        let dir = folder();
        std::fs::write(dir.join("Label.ppd"), super::LABEL_PPD).unwrap();
        for destination in ["Label", "Label/draft"] {
            let (papers, default) = spool::cups_paper_info_in(destination, &dir);
            let names: Vec<&str> = papers.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, ["US Letter", "4 x 6 in", "Envelope #10", "Wide", "Key"], "{destination}");
            assert_eq!(default, Some(("4 x 6 in".to_string(), (288.0, 432.0))), "{destination}");
        }
        for destination in ["Missing", "../Label", "Label/a/b", "Label\\draft", "", ".", "-Label"] {
            assert_eq!(spool::cups_paper_info_in(destination, &dir), (Vec::new(), None), "{destination:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_destinations_are_rejected_before_running_lpoptions() {
        let dir = folder();
        let long_queue = "Q".repeat(65);
        let long_queue_instance = format!("{long_queue}/duplex");
        let long_instance = format!("Office/{}", "I".repeat(65));
        for destination in [
            "",
            ".",
            "..",
            "/Office",
            "Office/",
            "Office/a/b",
            "../../etc/passwd",
            "./duplex",
            "../duplex",
            "Office/.",
            "Office/..",
            "Office\\duplex",
            "Office/\\duplex",
            "Office/with space",
            "Office/line\nbreak",
            "Office/quote\"",
            "Office/equals=",
            "Office/a:b",
            "Office/\0",
            long_queue.as_str(),
            long_queue_instance.as_str(),
            long_instance.as_str(),
            // A destination cannot be an argument: `lpoptions` would take these as options.
            "-Office",
            "-E",
            "-",
            "--",
            "Office/-l",
            "Office/--",
        ] {
            assert!(
                spool::printer_options_via_within(destination, &dir, command(&dir, "InputSlot: *Auto"), LIMIT, "en").is_empty(),
                "{destination:?}"
            );
            assert!(!dir.join("args").exists(), "{destination:?}: rejected before spawning");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// #4699: when the queue's PPD is not readable, build the option list from `lpoptions -l`
    /// instead of returning an empty dialog.
    #[test]
    fn unreadable_ppd_falls_back_to_lpoptions_list() {
        let dir = folder();
        // No PPD file: the PPD path is unreadable, just as on Arch where cupsd keeps it at
        // 0640 root:cups.
        let lpoptions_out = "MediaType/Media Type: *Stationery PhotographicGlossy StationeryInkjet Com.brotherBp71\ncupsPrintQuality/cupsPrintQuality: Draft *Normal High\nPageSize/Page Size: A4 Letter\nDuplex/Duplex: *None DuplexNoTumble\nno colon on this line\nEmpty/Empty:\n";
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, lpoptions_out), LIMIT, "en");
        let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["MediaType", "cupsPrintQuality"], "PageSize is handled by the dialog and must be skipped");

        let media_type = options.iter().find(|o| o.key == "MediaType").unwrap();
        assert_eq!(media_type.label, "Media Type");
        assert_eq!(media_type.default, "Stationery");
        assert_eq!(
            media_type.choices,
            [
                ("Stationery".into(), "Stationery".into()),
                ("PhotographicGlossy".into(), "PhotographicGlossy".into()),
                ("StationeryInkjet".into(), "StationeryInkjet".into()),
                ("Com.brotherBp71".into(), "Com.brotherBp71".into()),
            ]
        );

        let quality = options.iter().find(|o| o.key == "cupsPrintQuality").unwrap();
        assert_eq!(quality.label, "cupsPrintQuality");
        assert_eq!(quality.default, "Normal");
        assert_eq!(quality.choices, [("Draft".into(), "Draft".into()), ("Normal".into(), "Normal".into()), ("High".into(), "High".into())]);

        // The starring decides the fallback default, wherever the starred choice sits.
        let lpoptions_out = "MediaType/Media Type: Plain *Glossy Matte\n";
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, lpoptions_out), LIMIT, "en");
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].default, "Glossy", "the starred choice is the fallback default");
        assert_eq!(options[0].choices, [("Plain".into(), "Plain".into()), ("Glossy".into(), "Glossy".into()), ("Matte".into(), "Matte".into())]);

        // A PPD path that exists but cannot be opened at all, for a reason other than NotFound:
        // ENOTDIR fails for root as well, where a 0o000 file would still be readable.
        let blocker = dir.join("not-a-directory");
        std::fs::write(&blocker, b"x").unwrap();
        let options = spool::printer_options_via_within("Office", &blocker, command(&dir, lpoptions_out), LIMIT, "en");
        assert_eq!(options.len(), 1, "an unopenable PPD falls back as an unreadable one does");

        // A readable PPD whose *OpenUI blocks yield nothing (driverless queues): the fallback still
        // fills the list, and the PPD's translations apply to it.
        std::fs::write(dir.join("Empty.ppd"), b"*PPD-Adobe: \"4.3\"\n*cupsLanguages: \"it\"\n*it.Translation MediaType/Tipo di supporto: \"\"\n")
            .unwrap();
        let options = spool::printer_options_via_within("Empty", &dir, command(&dir, lpoptions_out), LIMIT, "it");
        assert_eq!(options.len(), 1, "a readable PPD without options falls back too");
        assert_eq!(options[0].label, "Tipo di supporto", "the readable PPD still translates the fallback list");

        // A queue instance reaches lpoptions as the destination, and falls back the same way.
        let options = spool::printer_options_via_within("Office/Instance", &dir, command(&dir, lpoptions_out), LIMIT, "en");
        assert_eq!(options.len(), 1);
        let recorded = std::fs::read_to_string(dir.join("args")).unwrap();
        assert!(recorded.contains("Office/Instance"), "the instance is the destination: {recorded}");

        std::fs::remove_dir_all(dir).unwrap();
    }

    /// CUPS prints a custom option's template instead of its choices — `Custom`, `Custom.PASSCODE`,
    /// `Custom.STRING`, `Custom.WIDTHxHEIGHT`: the dialog has no field to collect the value, so
    /// offering the template would send that literal text to the driver.
    #[test]
    fn custom_value_templates_are_not_offered() {
        let dir = folder();
        let lpoptions_out = "Pin/Pin: *Custom.PASSCODE\nJobPassword/Job Password: 1234 *5678 Custom.PASSWORD\nScale/Scale: *Custom.REAL\nSolo/Solo: *Custom\nMediaType/Media Type: *Plain Custom.Glossy Matte\n";
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, lpoptions_out), LIMIT, "en");
        let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["JobPassword", "MediaType"], "an option whose choices are all templates is dropped");

        let password = options.iter().find(|o| o.key == "JobPassword").unwrap();
        assert_eq!(password.choices, [("1234".into(), "1234".into()), ("5678".into(), "5678".into())]);
        assert_eq!(password.default, "5678", "a template is never a choice");

        let media_type = options.iter().find(|o| o.key == "MediaType").unwrap();
        assert_eq!(media_type.choices, [("Plain".into(), "Plain".into()), ("Matte".into(), "Matte".into())]);
        assert_eq!(media_type.default, "Plain");

        // A starred template is never offered as a choice, and never replaced by an invented
        // default: the printer keeps the template, so standing the first real choice in its
        // place would show a value the job does not use.
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, "Pin/Pin: *Custom.PASSCODE 1234\n"), LIMIT, "en");
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].choices, [("1234".into(), "1234".into())]);
        assert_eq!(options[0].default, "", "an uncollectable default is not a choice");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `list_group()` prints `Keyword/Text:` and then bare choice keywords, so the text may carry a
    /// colon while the choices cannot: the split belongs at the last one.
    #[test]
    fn an_option_text_may_contain_a_colon() {
        let dir = folder();
        let lpoptions_out = "Media/Supporto: Tipo: *A B\n";
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, lpoptions_out), LIMIT, "en");
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].key, "Media");
        assert_eq!(options[0].label, "Supporto: Tipo", "the text keeps its colon");
        assert_eq!(options[0].choices, [("A".into(), "A".into()), ("B".into(), "B".into())], "no choice is invented from the text");
        assert_eq!(options[0].default, "A");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_listing_is_capped_the_way_the_ppd_is() {
        let dir = folder();
        let listing: String = (0..500).map(|i| format!("Option{i}/Option {i}: *A B\n")).collect();
        let options = spool::printer_options_via_within("Office", &dir, command(&dir, &listing), LIMIT, "en");
        assert_eq!(options.len(), 400, "the fallback honours the same cap as parse_ppd");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A Ricoh-like PPD whose choices carry labels that `lpoptions -l` does not list (#9126).
    const SERVED_PPD: &str = "*PPD-Adobe: \"4.3\"\n*OpenUI *OutputBin/Destination: PickOne\n*DefaultOutputBin: FinShift\n*OutputBin FinShift/Finisher Shift Tray: \"\"\n*OutputBin FinEUPHIMPOS/Finisher SR970 Upper Tray: \"\"\n*CloseUI: *OutputBin\n";

    fn http_answer(body: &str) -> Vec<u8> {
        format!("HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    /// A stand-in cupsd: it takes one request from what `accept` connects, hands the request's
    /// head back over the channel and answers with `answer` (or never, for `None`).
    fn serve_once<S: std::io::Read + std::io::Write + Send + 'static>(
        accept: impl FnOnce() -> S + Send + 'static,
        answer: Option<Vec<u8>>,
    ) -> std::sync::mpsc::Receiver<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stream = accept();
            let mut head = Vec::new();
            let mut byte = [0u8];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            let _ = tx.send(String::from_utf8_lossy(&head).into_owned());
            match answer {
                Some(answer) => {
                    let _ = stream.write_all(&answer);
                }
                None => std::thread::sleep(std::time::Duration::from_secs(30)),
            }
        });
        rx
    }

    fn tcp_cupsd(answer: Option<Vec<u8>>) -> (spool::CupsServer, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        (spool::CupsServer::Tcp(address), serve_once(move || listener.accept().unwrap().0, answer))
    }

    /// #9126: when the PPD in the PPD directory cannot be read (Debian keeps it 0640 root:lp), it
    /// is asked of cupsd, as `lpoptions` does, so the choices keep the driver's labels while their
    /// keywords are what the job sends.
    #[test]
    fn an_unreadable_ppd_is_asked_of_cupsd() {
        let dir = folder();
        let (server, request) = tcp_cupsd(Some(http_answer(SERVED_PPD)));
        let lpoptions_out = "OutputBin/Destination: FinShift *FinEUPHIMPOS\n";
        let options = spool::printer_options_from_within("Office/Draft", &dir, &[server], command(&dir, lpoptions_out), LIMIT, "en");
        let request = request.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(request.starts_with("GET /printers/Office.ppd HTTP/1.0\r\n"), "the queue's PPD, not the instance's: {request:?}");
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].key, "OutputBin");
        assert_eq!(
            options[0].choices,
            [("FinShift".into(), "Finisher Shift Tray".into()), ("FinEUPHIMPOS".into(), "Finisher SR970 Upper Tray".into())]
        );
        assert_eq!(options[0].default, "FinEUPHIMPOS", "the queue's current choice is still the default");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// cupsd's local socket is asked the same way, with the queue name percent-encoded in the path.
    #[test]
    fn cupsd_is_asked_over_its_local_socket() {
        // Under /tmp, not the temporary folder: macOS's is deep enough that a socket path in it can
        // pass the 103 bytes a socket address holds.
        let dir = folder_in(std::path::Path::new("/tmp"));
        let socket = dir.join("cups.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let request = serve_once(move || listener.accept().unwrap().0, Some(http_answer(SERVED_PPD)));
        let ppd = spool::ppd_from_cups(&[spool::CupsServer::Socket(socket)], "Office%1", LIMIT).unwrap();
        assert_eq!(ppd, SERVED_PPD.as_bytes());
        let request = request.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(request.starts_with("GET /printers/Office%251.ppd HTTP/1.0\r\nHost: localhost\r\n"), "{request:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A cupsd that has no PPD to give, never answers, or is not there leaves the `lpoptions -l`
    /// listing; a silent one is given up at the deadline.
    #[test]
    fn without_a_ppd_from_cupsd_the_listing_stands() {
        let dir = folder();
        let lpoptions_out = "OutputBin/Destination: *FinShift FinEUPHIMPOS\n";
        let keywords = [("FinShift".to_string(), "FinShift".to_string()), ("FinEUPHIMPOS".to_string(), "FinEUPHIMPOS".to_string())];

        let (missing, _request) = tcp_cupsd(Some(b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()));
        let options = spool::printer_options_from_within("Office", &dir, &[missing], command(&dir, lpoptions_out), LIMIT, "en");
        assert_eq!(options[0].choices, keywords);

        let (silent, _request) = tcp_cupsd(None);
        let started = std::time::Instant::now();
        let options =
            spool::printer_options_from_within("Office", &dir, &[silent], command(&dir, lpoptions_out), std::time::Duration::from_secs(2), "en");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "given up at the deadline");
        assert_eq!(options[0].choices, keywords);

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let options =
            spool::printer_options_from_within("Office", &dir, &[spool::CupsServer::Tcp(closed)], command(&dir, lpoptions_out), LIMIT, "en");
        assert_eq!(options[0].choices, keywords);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_whole_ppd_in_a_plain_answer_is_taken() {
        let ppd = "*PPD-Adobe: \"4.3\"\n*ModelName: \"X\"\n";
        assert_eq!(spool::ppd_from_response(&http_answer(ppd)).unwrap(), ppd.as_bytes());
        let chunked =
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n", &ppd[..5], ppd.len() - 5, &ppd[5..]);
        assert_eq!(spool::ppd_from_response(chunked.as_bytes()).unwrap(), ppd.as_bytes());
        let no_length = format!("HTTP/1.0 200 OK\r\n\r\n{ppd}");
        assert_eq!(spool::ppd_from_response(no_length.as_bytes()).unwrap(), ppd.as_bytes());

        let mut cut = http_answer(ppd);
        cut.truncate(cut.len() - 3);
        assert_eq!(spool::ppd_from_response(&cut), None, "a body shorter than its length");
        let cut_chunks = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{ppd}\r\n", ppd.len());
        assert_eq!(spool::ppd_from_response(cut_chunks.as_bytes()), None, "no last chunk");
        // The last chunk without the empty line after it is cut short too; trailers are fine.
        let no_end = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{ppd}\r\n0\r\n", ppd.len());
        assert_eq!(spool::ppd_from_response(no_end.as_bytes()), None, "no end of the trailers");
        let trailers = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{ppd}\r\n0\r\nX-Note: 1\r\n\r\n", ppd.len());
        assert_eq!(spool::ppd_from_response(trailers.as_bytes()).unwrap(), ppd.as_bytes());
        // A PPD past 16 MiB is refused however it is framed, as from the PPD folder.
        let big = format!("*PPD-Adobe: \"4.3\"\n{}", "*".repeat(16 << 20));
        assert_eq!(spool::ppd_from_response(&http_answer(&big)), None, "too large");
        let mut most = String::from("*PPD-Adobe: \"4.3\"\n");
        most.push_str(&"*".repeat((16 << 20) - most.len()));
        assert!(spool::ppd_from_response(&http_answer(&most)).is_some(), "16 MiB exactly");
        assert_eq!(spool::ppd_from_response(&http_answer("<html>Forbidden</html>")), None, "not a PPD");
        let gzip = format!("HTTP/1.0 200 OK\r\nContent-Encoding: gzip\r\n\r\n{ppd}");
        assert_eq!(spool::ppd_from_response(gzip.as_bytes()), None, "compressed");
        let denied = format!("HTTP/1.0 403 Forbidden\r\nContent-Length: {}\r\n\r\n{ppd}", ppd.len());
        assert_eq!(spool::ppd_from_response(denied.as_bytes()), None);
    }

    /// Threads stuck on a cupsd that never answers are capped: past the cap the request fails at
    /// once, without starting another, and a thread that finishes makes room again.
    #[test]
    fn waiting_connections_are_capped() {
        static RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let soon = || std::time::Instant::now() + std::time::Duration::from_millis(50);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Arc::new(std::sync::Mutex::new(held));
        for _ in 0..2 {
            let held = held.clone();
            let stuck = spool::by_deadline_among(&RUNNING, 2, soon(), move || {
                let _ = held.lock().unwrap().recv();
                Ok(())
            });
            assert_eq!(stuck.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        }
        let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let marker = started.clone();
        let refused = spool::by_deadline_among(&RUNNING, 2, soon(), move || {
            marker.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        assert!(!started.load(std::sync::atomic::Ordering::SeqCst), "no thread past the cap");

        // One stuck thread finishes: there is room again.
        release.send(()).unwrap();
        let wait = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while RUNNING.load(std::sync::atomic::Ordering::SeqCst) > 1 && std::time::Instant::now() < wait {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let later = std::time::Instant::now() + std::time::Duration::from_secs(10);
        assert_eq!(spool::by_deadline_among(&RUNNING, 2, later, || Ok(7)).unwrap(), 7);
        release.send(()).unwrap();
    }

    #[test]
    fn cups_server_names_the_servers_asked() {
        use spool::CupsServer;
        let names = |value: Option<&str>| -> Vec<String> {
            spool::cups_servers(value.map(std::ffi::OsStr::new))
                .into_iter()
                .map(|s| match s {
                    CupsServer::Socket(p) => p.display().to_string(),
                    CupsServer::Tcp(a) => a,
                })
                .collect()
        };
        assert_eq!(names(Some("/tmp/cups.sock")), ["/tmp/cups.sock"]);
        assert_eq!(names(Some("printhost")), ["printhost:631"]);
        assert_eq!(names(Some("printhost:8631/version=1.1")), ["printhost:8631"]);
        assert_eq!(names(Some("[::1]")), ["[::1]:631"]);
        assert_eq!(names(None).last().map(String::as_str), Some("localhost:631"), "localhost after any local socket");
        // macOS's cupsd listens on /private/var/run/cupsd (icelyfire on #9374).
        let mac = spool::default_cups_servers(|p| p == std::path::Path::new("/private/var/run/cupsd"));
        assert!(
            matches!(&mac[..], [CupsServer::Socket(p), CupsServer::Tcp(t)] if p == std::path::Path::new("/private/var/run/cupsd") && t == "localhost:631"),
            "{mac:?}"
        );
        assert_eq!(names(Some("  ")).last().map(String::as_str), Some("localhost:631"));
        // A socket path that isn't UTF-8 is still the server asked (CodeRabbit on #9374).
        use std::os::unix::ffi::OsStrExt as _;
        let raw = std::ffi::OsStr::from_bytes(b"/tmp/cups-\xff.sock");
        let servers = spool::cups_servers(Some(raw));
        assert!(matches!(&servers[..], [CupsServer::Socket(p)] if p.as_os_str() == raw), "{servers:?}");
    }
}

#[test]
fn a_scaled_appearance_is_not_scaled_twice() {
    let doc = fixture(1);
    let nums = |v: [f64; 6]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
    let mut form = Dict::new();
    form.set(b"BBox".to_vec(), Object::Array([0.0, 0.0, 10.0, 10.0].iter().map(|x| Object::Real(*x)).collect()));
    form.set(b"Matrix".to_vec(), nums([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]));
    // The form's own /Matrix doubles it to 20x20 when drawn; the placement only has to map 20x20 onto the 40x40 rect.
    let m = appearance_matrix(&doc, &form, [10.0, 10.0, 50.0, 50.0]).unwrap();
    assert!(close(m.0[0], 2.0) && close(m.0[3], 2.0), "{:?}", m.0);
    assert!(close(m.0[4], 10.0) && close(m.0[5], 10.0), "{:?}", m.0);
}

#[test]
fn architectural_sheets_preserve_full_scale() {
    let index = matching_paper((2592.0, 1728.0)).unwrap();
    assert_eq!(PAPERS[index].0, "ARCH D (24 x 36 in)");
    assert_eq!(matching_paper((1728.0, 2592.0)), Some(index));
    assert_eq!(matching_paper((f64::NAN, 2592.0)), None);
    let s = Settings { pages: vec![0], paper: PAPERS[index].1, layout: Layout::Size(SizeMode::Actual), ..Settings::default() };
    let sheets = layout(&[(2592.0, 1728.0)], &s).unwrap();
    assert_eq!(sheets[0].size, (2592.0, 1728.0));
    assert_eq!(sheets[0].placed[0].matrix.0, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let fit = layout(&[(2592.0, 1728.0)], &Settings { layout: Layout::Size(SizeMode::Fit), ..s }).unwrap();
    assert!(fit[0].placed[0].matrix.0[0] < 1.0, "Fit adds margins and must not masquerade as full scale");
}

/// A sheet matches a preset either way round and rounded to whole points, but not half a point off;
/// empty, negative, infinite, NaN and custom sizes match none.
#[test]
fn paper_matching_accepts_rounded_metric_sizes_but_not_custom_or_invalid_sizes() {
    for (i, (_, (w, h))) in PAPERS.iter().enumerate() {
        assert_eq!(matching_paper((*w, *h)), Some(i));
        assert_eq!(matching_paper((*h, *w)), Some(i));
        assert_eq!(matching_paper((w.round(), h.round())), Some(i));
        assert_eq!(matching_paper((w + 0.51, *h)), None);
    }
    for size in [(0.0, 0.0), (-1728.0, 2592.0), (f64::INFINITY, 2592.0), (1728.0, f64::NAN), (1000.0, 1000.0)] {
        assert_eq!(matching_paper(size), None);
    }
}

/// #3752: 13 of the 21 sizes had no media name, so their jobs went out on the queue's default
/// paper (A4 on the report's queue) whatever the sheets were laid out on.
#[test]
fn every_paper_reaches_the_spooler_by_a_name_of_its_size() {
    let ppd_keywords = ["Letter", "Legal", "Tabloid", "A3", "A4", "A5", "w288h432", "Env10"];
    for (i, (name, (w, h))) in PAPERS.iter().enumerate() {
        let media = cups_media(i).unwrap_or_else(|| panic!("{name} has no media name"));
        assert_eq!(media_option(i), Some(("media".to_string(), media.to_string())));
        let args = lp_args(&Job { options: media_option(i).into_iter().collect(), ..Job::default() });
        assert!(args.contains(&format!("media={media}")), "{name}: lp is given it: {args:?}");
        if ppd_keywords.contains(&media) {
            continue;
        }
        // The rest are PWG 5101.1 names, which end in their dimensions: CUPS feeds the driver's
        // size of those dimensions, so they must be the paper's.
        let dims = media.rsplit('_').next().unwrap_or_default();
        let (dims, points_per_unit) = match (dims.strip_suffix("mm"), dims.strip_suffix("in")) {
            (Some(mm), _) => (mm, 72.0 / 25.4),
            (_, Some(inches)) => (inches, 72.0),
            _ => panic!("{name}: {media} is not a PWG name"),
        };
        let (pw, ph) = dims.split_once('x').unwrap_or_else(|| panic!("{name}: {media} has no dimensions"));
        let (pw, ph) = (pw.parse::<f64>().unwrap() * points_per_unit, ph.parse::<f64>().unwrap() * points_per_unit);
        assert!((pw - w).abs() < 0.5 && (ph - h).abs() < 0.5, "{name}: {media} is {pw:.2} x {ph:.2} pt, not {w} x {h}");
    }
    assert_eq!((cups_media(PAPERS.len()), media_option(PAPERS.len())), (None, None));
    // The names themselves, spelled as PWG 5101.1 has them: a driverless printer may take only the
    // names it advertises, so one CUPS can merely parse (ARCH A was `arch_a_9x12in`) is not enough.
    // ARCH E1 is 5101.1's `wide-format` size: `na_arch-e1_30x42in` was asked for once and never
    // registered.
    let names: Vec<(&str, &str)> = PAPERS.iter().enumerate().map(|(i, (name, _))| (*name, cups_media(i).unwrap_or_default())).collect();
    assert_eq!(
        names,
        [
            ("US Letter", "Letter"),
            ("US Legal", "Legal"),
            ("Tabloid", "Tabloid"),
            ("A3", "A3"),
            ("A4", "A4"),
            ("A5", "A5"),
            ("A6", "iso_a6_105x148mm"),
            ("ARCH A (9 x 12 in)", "na_arch-a_9x12in"),
            ("ARCH B (12 x 18 in)", "na_arch-b_12x18in"),
            ("ARCH C (18 x 24 in)", "na_arch-c_18x24in"),
            ("ARCH D (24 x 36 in)", "na_arch-d_24x36in"),
            ("ARCH E1 (30 x 42 in)", "na_wide-format_30x42in"),
            ("ARCH E (36 x 48 in)", "na_arch-e_36x48in"),
            ("ANSI C (17 x 22 in)", "na_c_17x22in"),
            ("ANSI D (22 x 34 in)", "na_d_22x34in"),
            ("ANSI E (34 x 44 in)", "na_e_34x44in"),
            ("A2", "iso_a2_420x594mm"),
            ("A1", "iso_a1_594x841mm"),
            ("A0", "iso_a0_841x1189mm"),
            ("4 x 6 in label (101.6 x 152.4 mm)", "w288h432"),
            ("US #10 Envelope (4.125 x 9.5 in)", "Env10"),
            ("Folio (8.5 x 13 in)", "na_foolscap_8.5x13in"),
            ("F4 (210 x 330 mm)", "om_folio_210x330mm"),
        ]
    );
}

#[test]
fn paper_media_and_custom_dimensions() {
    assert_eq!(custom_media((300.0, 500.0)), "Custom.300x500");
    assert_eq!(custom_media((300.5, 500.25)), "Custom.300.5x500.25");

    // Standard presets match by size regardless of name:
    assert_eq!(paper_media(None, (612.0, 792.0)), "Letter");
    assert_eq!(paper_media(Some("Driver Letter"), (612.0, 792.0)), "Letter");
    assert_eq!(paper_media(Some("Shipping Label"), (288.0, 432.0)), "w288h432");

    // Clean driver keyword that does not match PAPERS presets:
    assert_eq!(paper_media(Some("Roll80mm"), (226.77, 800.0)), "Roll80mm");
    assert_eq!(paper_media(Some("Photo5x7"), (360.0, 504.0)), "Photo5x7");

    // Driver paper with spaces or raw dimensions falls back to Custom:
    assert_eq!(paper_media(Some("Custom 5x7"), (360.0, 504.0)), "Custom.360x504");
    assert_eq!(paper_media(Some("300x500"), (300.0, 500.0)), "Custom.300x500");
    assert_eq!(paper_media(None, (300.0, 500.0)), "Custom.300x500");

    assert_eq!(paper_media_option(Some("300x500"), (300.0, 500.0)), ("media".to_string(), "Custom.300x500".to_string()));
}

/// #4777: Folio (8.5 × 13 in) and F4 (210 × 330 mm) presets are offered, fed by their
/// PWG 5101.1 media names (`na_foolscap_8.5x13in` and `om_folio_210x330mm`) and laid out at their
/// proper dimensions.
#[test]
fn folio_and_f4_paper_sizes_are_available() {
    let folio = PAPERS.iter().position(|(name, _)| *name == "Folio (8.5 x 13 in)").expect("Folio present");
    assert_eq!(cups_media(folio), Some("na_foolscap_8.5x13in"));
    assert_eq!(PAPERS[folio].1, (612.0, 936.0));

    let f4 = PAPERS.iter().position(|(name, _)| *name == "F4 (210 x 330 mm)").expect("F4 present");
    assert_eq!(cups_media(f4), Some("om_folio_210x330mm"));
    assert_eq!(PAPERS[f4].1, (595.28, 935.43));
}

/// #2734: the US #10 envelope (4.125 × 9.5 in) is offered, fed by its PPD name and laid out at
/// its own size.
#[test]
fn us_number_10_envelope_is_offered_and_fed_by_name() {
    let index = matching_paper((684.0, 297.0)).unwrap();
    assert_eq!(PAPERS[index].0, "US #10 Envelope (4.125 x 9.5 in)");
    assert_eq!(PAPERS[index].1, (297.0, 684.0));
    assert_eq!(cups_media(index), Some("Env10"));
    let s = Settings { pages: vec![0], paper: PAPERS[index].1, layout: Layout::Size(SizeMode::Actual), ..Settings::default() };
    assert_eq!(layout(&[(297.0, 684.0)], &s).unwrap()[0].size, (297.0, 684.0));
}

#[test]
fn label_is_cut_turned_upright_and_fitted_without_distortion() {
    let label = LABEL_PAPER;
    assert_eq!(PAPERS[label].0, "4 x 6 in label (101.6 x 152.4 mm)");
    assert_eq!(PAPERS[label].1, (288.0, 432.0));
    assert_eq!(cups_media(label), Some("w288h432"));
    // A sideways label in the lower half of an A4 sheet, text running bottom-to-top.
    let rect = [40.0, 30.0, 560.0, 420.0];
    for (text_up, flip, want_text_dir) in [(true, false, (1.0, 0.0)), (false, false, (1.0, 0.0)), (true, true, (-1.0, 0.0))] {
        // Text direction on the page: up when text_up, down otherwise.
        let page_dir = if text_up { (0.0, 1.0) } else { (0.0, -1.0) };
        let s = Settings {
            pages: vec![0],
            paper: PAPERS[label].1,
            layout: Layout::Label { flip },
            crops: vec![Some(Crop { rect, text_up })],
            ..Settings::default()
        };
        let sheets = layout(&[(595.0, 842.0)], &s).unwrap();
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].size, (288.0, 432.0));
        let pl = sheets[0].placed[0];
        assert_eq!(pl.clip, rect);
        let [a, b, c, d, _, _] = pl.matrix.0;
        // A pure quarter turn with one scale: no stretching.
        assert!((a.hypot(b) - c.hypot(d)).abs() < 1e-9 && (a * c + b * d).abs() < 1e-9);
        let dir = (a * page_dir.0 + c * page_dir.1, b * page_dir.0 + d * page_dir.1);
        let n = dir.0.hypot(dir.1);
        assert!((dir.0 / n - want_text_dir.0).abs() < 1e-9 && (dir.1 / n - want_text_dir.1).abs() < 1e-9, "text_up={text_up} flip={flip}");
        let corners = [(rect[0], rect[1]), (rect[2], rect[1]), (rect[2], rect[3]), (rect[0], rect[3])].map(|(x, y)| pl.matrix.apply(x, y));
        let (x0, x1) = corners.iter().fold((f64::MAX, f64::MIN), |m, p| (m.0.min(p.0), m.1.max(p.0)));
        let (y0, y1) = corners.iter().fold((f64::MAX, f64::MIN), |m, p| (m.0.min(p.1), m.1.max(p.1)));
        assert!(x0 >= LABEL_MARGIN - 1e-6 && x1 <= 288.0 - LABEL_MARGIN + 1e-6 && y0 >= LABEL_MARGIN - 1e-6 && y1 <= 432.0 - LABEL_MARGIN + 1e-6);
        // Fills the label's width (the crop's height, 390 pt, becomes it).
        assert!((x1 - x0 - (288.0 - 2.0 * LABEL_MARGIN)).abs() < 1e-6);
    }
    // No crop: the whole page, upright.
    let whole =
        layout(&[(200.0, 300.0)], &Settings { pages: vec![0], paper: (288.0, 432.0), layout: Layout::Label { flip: false }, ..Settings::default() })
            .unwrap();
    assert_eq!(whole[0].placed[0].clip, [0.0, 0.0, 200.0, 300.0]);
    assert_eq!(whole[0].placed[0].matrix.0[1], 0.0);
}

#[test]
fn text_direction_is_read_from_text_and_form_matrices() {
    let doc = fixture(1);
    assert!(!text_reads_up(&doc, 0), "upright text");
    assert!(!text_reads_up(&doc, 9), "no such page");
}

#[test]
fn imposed_pages_preserve_large_user_unit_matrices() {
    let (unit, mode) = (75000.0, SizeMode::Fit);
    let mut doc = fixture(1);
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"UserUnit".to_vec(), Object::Real(unit))).unwrap();
    let out = impose(&doc, &Settings { content: Content::Document, ..settings(vec![0], Layout::Size(mode)) }).unwrap();
    let printed = Document::open(Arc::new(out)).unwrap();
    let page = &pdfcraft_model::pages(&printed)[0];
    let contents = printed.resolve(page.dict.get(b"Contents").unwrap());
    let Object::Stream(stream) = &*contents else { panic!("sheet content") };
    let bytes = stream.decoded().unwrap();
    let parsed = pdfcraft_content::parse(&bytes);
    assert_eq!(parsed.skipped, 0);
    let cms: Vec<_> = parsed.ops.iter().filter(|op| op.is("cm")).collect();
    assert_eq!(cms.len(), 2, "placement and source-to-display matrices");
    let normalized = f64::from(unit as f32);
    let scale = if mode == SizeMode::Actual { 1.0 } else { 756.0 / (300.0 * normalized) };
    let expected = [
        [scale, 0.0, 0.0, scale, 306.0 - 100.0 * normalized * scale, 396.0 - 150.0 * normalized * scale],
        [normalized, 0.0, 0.0, normalized, 0.0, 0.0],
    ];
    for (cm, expected) in cms.iter().zip(expected) {
        assert_eq!(cm.operands.len(), 6);
        assert!(!bytes[cm.span.clone()].contains(&b'e') && !bytes[cm.span.clone()].contains(&b'E'));
        for (actual, expected) in cm.nums::<6>().unwrap().into_iter().zip(expected) {
            assert!((actual - expected).abs() <= 1e-12 * expected.abs(), "unit={unit}: {actual} != {expected}");
        }
    }
    let clip = parsed.ops.iter().find(|op| op.is("re")).unwrap();
    assert_eq!(clip.operands.len(), 4);
    let rect = clip.nums::<4>().unwrap();
    assert_eq!(rect, [0.0, 0.0, 200.0 * normalized, 300.0 * normalized]);
    assert!(rect[2] > 0.0 && rect[3] > 0.0, "the clip must retain the visible page");
    let clip_tokens = std::str::from_utf8(&bytes[clip.span.clone()]).unwrap();
    assert!(clip_tokens.split_whitespace().take(4).all(|token| !token.contains('e') && !token.contains('E')));
    let apply = |m: [f64; 6], p: [f64; 2]| [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]];
    let to_sheet = |p| apply(cms[0].nums::<6>().unwrap(), apply(cms[1].nums::<6>().unwrap(), p));
    let mut anchors = vec![([100.0, 150.0], [306.0, 396.0])];
    if mode == SizeMode::Fit {
        anchors.extend([([0.0, 0.0], [54.0, 18.0]), ([200.0, 300.0], [558.0, 774.0])]);
    }
    for (raw, expected) in anchors {
        for (actual, expected) in to_sheet(raw).into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-9, "unit={unit}: {actual} != {expected}");
        }
    }
}

#[test]
fn a_selected_area_prints_alone_fitted_or_at_actual_size() {
    // Page 1 is 200×300; the area is its 100×50 block whose corner is at (40, 200).
    let area = [40.0, 200.0, 140.0, 250.0];
    let fit = layout(&[(200.0, 300.0), (200.0, 300.0)], &Settings { area: Some(area), ..settings(vec![0], Layout::Size(SizeMode::Fit)) }).unwrap();
    assert_eq!(fit.len(), 1);
    let pl = fit[0].placed[0];
    assert_eq!(pl.clip, area, "clipped to the area");
    // A landscape area on Auto takes a landscape sheet and fills its width inside the margin.
    assert_eq!(fit[0].size, (792.0, 612.0));
    let s = pl.matrix.0[0];
    assert!(close(s, (792.0 - 2.0 * MARGIN) / 100.0), "{s}");
    // The area's own corner lands where a page of its size would: centred on the sheet.
    let (x, y) = (pl.matrix.0[0] * area[0] + pl.matrix.0[4], pl.matrix.0[3] * area[1] + pl.matrix.0[5]);
    assert!(close(x, (792.0 - 100.0 * s) / 2.0) && close(y, (612.0 - 50.0 * s) / 2.0), "{x} {y}");
    let actual = layout(&[(200.0, 300.0)], &Settings { area: Some(area), ..settings(vec![0], Layout::Size(SizeMode::Actual)) }).unwrap();
    assert_eq!(actual[0].placed[0].matrix.0[0], 1.0, "100%");
    // An area outside the page is cut to it; an empty one, several pages or another layout are refused.
    let cut = layout(&[(200.0, 300.0)], &Settings { area: Some([150.0, 250.0, 400.0, 900.0]), ..settings(vec![0], Layout::Size(SizeMode::Actual)) })
        .unwrap();
    assert_eq!(cut[0].placed[0].clip, [150.0, 250.0, 200.0, 300.0]);
    for (pages, area, layout_) in [
        (vec![0], [10.0, 10.0, 10.5, 40.0], Layout::Size(SizeMode::Fit)),
        (vec![0, 1], area, Layout::Size(SizeMode::Fit)),
        (vec![0], [10.0, 10.0, 10.0, 40.0], Layout::Size(SizeMode::Fit)),
        (vec![0], [250.0, 10.0, 400.0, 40.0], Layout::Size(SizeMode::Fit)),
        (vec![0], [f64::NAN, 0.0, 50.0, 50.0], Layout::Size(SizeMode::Fit)),
        (vec![0], [f64::NAN; 4], Layout::Size(SizeMode::Fit)),
        (vec![0], [0.0, 0.0, f64::INFINITY, 50.0], Layout::Size(SizeMode::Fit)),
        (
            vec![0],
            area,
            Layout::Multiple { cols: 2, rows: 1, per_sheet: 2, order: PageOrder::Horizontal, border: false, auto_rotate: true, custom: false },
        ),
        (vec![0], area, Layout::Booklet { subset: BookletSubset::BothSides, binding: Binding::Left, creep: 0.0 }),
        (vec![0], area, Layout::Poster { scale: 200.0, overlap: 18.0, cut_marks: true }),
        (vec![0], area, Layout::Label { flip: false }),
    ] {
        assert!(matches!(
            layout(&[(200.0, 300.0), (200.0, 300.0)], &Settings { area: Some(area), ..settings(pages, layout_) }),
            Err(PrintError::Invalid(_))
        ));
    }
    // A page the document doesn't have is refused before the area is looked at.
    let missing = Settings { area: Some(area), ..settings(vec![5], Layout::Size(SizeMode::Fit)) };
    assert!(matches!(layout(&[(200.0, 300.0)], &missing), Err(PrintError::NoPages)));
    // The print-ready PDF has one sheet with only that area.
    let bytes = impose(&fixture(1), &Settings { area: Some(area), ..settings(vec![0], Layout::Size(SizeMode::Actual)) }).unwrap();
    let out = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(pdfcraft_model::pages(&out).len(), 1);
}

/// `output_within` (#1818): the bounded wait every platform's `lpoptions` call goes through.
#[cfg(not(target_arch = "wasm32"))]
mod bounded_commands {
    const MODE: &str = "PDFCRAFT_COMMAND_TEST_MODE";

    /// The child process stands in for a command: it answers, or it never does.
    #[test]
    fn stand_in_for_a_command() {
        match std::env::var(MODE).as_deref() {
            Ok("answer") => println!("hello from the command"),
            Ok("hang") => std::thread::sleep(std::time::Duration::from_secs(60)),
            // Holds the output pipe it inherited for a while, as a daemon a command starts can.
            Ok("linger") => std::thread::sleep(LINGER),
            // Starts a lingering process on its own output, then exits or hangs itself.
            Ok(mode @ ("orphan-exit" | "orphan-hang")) => {
                let _ = command("linger").spawn();
                println!("started");
                if mode == "orphan-hang" {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                }
            }
            _ => {}
        }
    }

    const LINGER: std::time::Duration = std::time::Duration::from_secs(8);

    fn command(mode: &str) -> std::process::Command {
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "tests::bounded_commands::stand_in_for_a_command", "--nocapture", "--"]).env(MODE, mode);
        c
    }

    #[test]
    fn a_command_that_answers_gives_its_output() {
        let out = crate::spool::output_within(&mut command("answer"), std::time::Duration::from_secs(60)).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("hello from the command"));
    }

    #[test]
    fn a_command_that_never_answers_is_stopped_at_the_deadline() {
        let started = std::time::Instant::now();
        let err = crate::spool::output_within(&mut command("hang"), std::time::Duration::from_millis(500)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "stopped soon after the deadline, not when the command gives up");
    }

    /// A process the command started keeps the output pipe open after the command has exited,
    /// or after it was killed at the deadline: the wait still ends at the deadline (#2108
    /// review), not when that process lets go of the pipe.
    #[test]
    fn a_process_left_holding_the_output_does_not_extend_the_wait() {
        for mode in ["orphan-exit", "orphan-hang"] {
            let started = std::time::Instant::now();
            let err = crate::spool::output_within(&mut command(mode), std::time::Duration::from_millis(1500)).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{mode}");
            assert!(started.elapsed() < LINGER / 2, "{mode}: returned after {:?}, when the lingering process let go", started.elapsed());
        }
    }
}

#[test]
fn driver_options_take_the_ppds_own_names_in_the_ui_language() {
    use crate::spool::{PrinterOption, localize, parse_ppd, ppd_text};
    // Latin-1 elsewhere (the é), UTF-8 in the localization lines, as drivers ship them.
    let mut ppd = b"*cupsLanguages: \"bg pt_BR\"\n*OpenGroup: Finishing/Finishing Options\n*OpenUI *KMDuplex/Print Type: PickOne\n*DefaultKMDuplex: Single\n*KMDuplex Single/1-Sided: \"\"\n*KMDuplex Double/2-Sided: \"\"\n*CloseUI: *KMDuplex\n*OpenUI *Staple/Staple: PickOne\n*DefaultStaple: None\n*Staple None/None: \"\"\n*CloseUI: *Staple\n*CloseGroup: Finishing\n*fr.Translation KMDuplex/Type d'impression r".to_vec();
    ppd.push(0xE9);
    ppd.extend_from_slice("el: \"\"\n*bg.Translation Finishing/Довършителни операции: \"\"\n*bg.Translation KMDuplex/Тип печат: \"\"\n*bg.KMDuplex Single/Едностранен: \"\"\n*bg.KMDuplex Double/: \"\"\n*pt_BR.Translation KMDuplex/Tipo de impressão: \"\"\n".as_bytes());
    let parsed = parse_ppd(&ppd_text(&ppd));
    let label = |o: &[PrinterOption], key: &str| o.iter().find(|o| o.key == key).map(|o| o.label.clone()).unwrap();
    let mut bg = parsed.clone();
    localize(&mut bg, &ppd, "bg");
    let duplex = bg.iter().find(|o| o.key == "KMDuplex").unwrap();
    assert_eq!((duplex.label.as_str(), duplex.group.as_str()), ("Тип печат", "Довършителни операции"));
    assert_eq!(
        duplex.choices,
        [("Single".to_string(), "Едностранен".to_string()), ("Double".to_string(), "2-Sided".to_string())],
        "an empty translation keeps the driver's name"
    );
    assert_eq!(label(&bg, "Staple"), "Staple", "untranslated options keep theirs");
    // Region-specific codes, then the language alone; languages the PPD lacks change nothing.
    let mut pt = parsed.clone();
    localize(&mut pt, &ppd, "pt-br");
    assert_eq!(label(&pt, "KMDuplex"), "Tipo de impressão");
    for lang in ["en", "de", "", "bg-"] {
        let mut other = parsed.clone();
        localize(&mut other, &ppd, lang);
        assert_eq!(other == parsed, lang != "bg-", "{lang:?}");
    }
}

mod appearances;
mod font_names;
mod optional_content;

#[test]
fn repeated_content_references_share_one_decode_budget() {
    let mut doc = Document::new_empty();
    let stream = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
    let page: Dict = [(b"Contents".to_vec(), Object::Array(vec![Object::Ref(stream); 300]))].into_iter().collect();
    let data = decoded_contents(&doc, &page, &mut DecodeBudget::page());
    assert!(data.is_none_or(|d| d.len() <= pdfcraft_cos::MAX_PAGE_DECODED + 300));
}

/// 20 draws of a form that draws the next form 20 times, four levels down: 168,420 form
/// entries from a few hundred bytes.
fn form_fanout(doc: &mut Document) -> Dict {
    let draws = "/X Do ".repeat(20);
    let mut form = |content: &str, inner: Option<ObjRef>| {
        let mut d: Dict = [(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()))].into_iter().collect();
        if let Some(inner) = inner {
            let xobjects: Dict = [(b"X".to_vec(), Object::Ref(inner))].into_iter().collect();
            let res: Dict = [(b"XObject".to_vec(), Object::Dict(xobjects))].into_iter().collect();
            d.set(b"Resources".to_vec(), Object::Dict(res));
        }
        doc.add(Stream::from_raw(d, content.as_bytes().to_vec()))
    };
    let mut inner = form("BT 0 1 -1 0 0 0 Tm (a) Tj ET", None);
    for _ in 0..3 {
        inner = form(&draws, Some(inner));
    }
    let xobjects: Dict = [(b"X".to_vec(), Object::Ref(inner))].into_iter().collect();
    [(b"XObject".to_vec(), Object::Dict(xobjects))].into_iter().collect()
}

#[test]
fn text_direction_stops_at_the_form_budget() {
    let mut doc = Document::new_empty();
    let res = form_fanout(&mut doc);
    let mut score = 0;
    text_direction(&doc, "/X Do ".repeat(20).as_bytes(), &res, Matrix::IDENTITY, 0, &mut score, &mut DecodeBudget::page());
    assert!(score > 0 && score <= pdfcraft_cos::MAX_PAGE_FORMS as i64, "score {score}");
}

/// A form refused by the spent budget is left out; the text drawn after it still counts.
#[test]
fn text_direction_reads_on_past_a_refused_form() {
    let mut doc = Document::new_empty();
    let form = doc.add(Stream::from_raw([(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()))].into_iter().collect(), Vec::new()));
    let xobjects: Dict = [(b"X".to_vec(), Object::Ref(form))].into_iter().collect();
    let res: Dict = [(b"XObject".to_vec(), Object::Dict(xobjects))].into_iter().collect();
    let mut score = 0;
    let content = b"/X Do BT 0 1 -1 0 0 0 Tm (a) Tj ET";
    text_direction(&doc, content, &res, Matrix::IDENTITY, 0, &mut score, &mut DecodeBudget::new(1 << 20, 0));
    assert_eq!(score, 1);
}

/// #3984: odd and even are page numbers, as Acrobat counts them, not places in the range.
#[test]
fn odd_and_even_pages_are_page_numbers_not_places_in_the_range() {
    let even = |range: &str| select_pages(12, Some(range), &[], Subset::Even, false).unwrap();
    let odd = |range: &str| select_pages(12, Some(range), &[], Subset::Odd, false).unwrap();
    // Adobe Acrobat DC Help (11/28/2019), Options in the Print dialog box, p. 515: "if you set the
    // range to 2, 7–10 and choose Even Pages Only, only pages 2, 8, and 10 print".
    assert_eq!(even("2, 7-10"), [1, 7, 9]);
    // The report: 4–11 and 3–11 both print pages 4, 6, 8 and 10 as Even pages only.
    assert_eq!(even("4-11"), [3, 5, 7, 9]);
    assert_eq!(even("3-11"), [3, 5, 7, 9]);
    assert_eq!(odd("4-11"), [4, 6, 8, 10]);
    // Typed order is kept, and Reverse turns it round.
    assert_eq!(even("10, 3, 4"), [9, 3]);
    assert_eq!(select_pages(12, Some("10, 3, 4"), &[], Subset::Even, true).unwrap(), [3, 9]);
    // A range with no page of the kind prints nothing.
    assert_eq!(select_pages(12, Some("3, 5"), &[], Subset::Even, false), Err(PrintError::NoPages));
}

/// ISO 32000-2 Table 167: an Invisible annotation of a type that isn't standard does not print,
/// even with its Print flag; Invisible means nothing for a standard type.
#[test]
fn invisible_annotations_of_unknown_types_do_not_print() {
    let doc = fixture(1);
    let annot = |subtype: Option<&str>, flags: i64| {
        let mut d = Dict::new();
        if let Some(s) = subtype {
            d.set(b"Subtype".to_vec(), Object::name(s));
        }
        d.set(b"F".to_vec(), Object::Int(flags));
        d
    };
    let all = Content::DocumentAndMarkups;
    assert!(prints(&doc, &annot(Some("MyCustomType"), 4), all), "an unknown type prints without Invisible");
    assert!(!prints(&doc, &annot(Some("MyCustomType"), 5), all), "Invisible + Print on an unknown type");
    assert!(!prints(&doc, &annot(None, 5), all), "no Subtype is no standard type");
    assert!(prints(&doc, &annot(Some("Square"), 5), all), "Invisible doesn't apply to a standard type");
    assert!(prints(&doc, &annot(Some("Widget"), 5), Content::FormFieldsOnly), "nor to a field");

    // An indirect `/Subtype` (§7.3.10) is resolved: a standard type stays standard.
    let mut doc = doc;
    let square = doc.add(Object::name("Square"));
    let mut indirect = annot(None, 5);
    indirect.set(b"Subtype".to_vec(), Object::Ref(square));
    assert!(prints(&doc, &indirect, all), "an indirect standard Subtype");
}

/// #2707: a booklet's two-sided setting follows its subset.
#[test]
fn a_booklet_prints_both_sides_on_the_short_edge() {
    assert_eq!(booklet_duplex(BookletSubset::BothSides), spool::Duplex::ShortEdge);
    assert_eq!(booklet_duplex(BookletSubset::FrontOnly), spool::Duplex::Off);
    assert_eq!(booklet_duplex(BookletSubset::BackOnly), spool::Duplex::Off);
}

/// #5772: both sides ask a driver that takes two-sided settings for the short edge, and one that
/// doesn't for nothing, so its own setting (manual two-sided, say) prints the booklet rather than
/// the job being refused. One side on its own asks every driver for one side.
#[test]
fn a_booklet_leaves_two_sided_to_a_driver_that_keeps_its_own() {
    use BookletSubset::{BackOnly, BothSides, FrontOnly};
    for (two_sided, both) in [(Some(true), Some(spool::Duplex::ShortEdge)), (None, Some(spool::Duplex::ShortEdge)), (Some(false), None)] {
        assert_eq!(booklet_job_duplex(BothSides, two_sided), both, "{two_sided:?}");
        assert_eq!(booklet_job_duplex(FrontOnly, two_sided), Some(spool::Duplex::Off), "{two_sided:?}");
        assert_eq!(booklet_job_duplex(BackOnly, two_sided), Some(spool::Duplex::Off), "{two_sided:?}");
    }
}

/// #3502: `/Contents` array pieces are joined with a space, matching the renderer, so a `%`
/// comment at the end of a piece without a line break continues through the first line of the
/// next piece in both `impose` and `text_reads_up`.
#[test]
fn contents_pieces_join_with_a_space_across_a_trailing_comment() {
    let build_doc = |first_piece: &[u8]| {
        let mut doc = Document::new_empty();
        let font = doc.add(
            [
                (b"Type".to_vec(), Object::name("Font")),
                (b"Subtype".to_vec(), Object::name("Type1")),
                (b"BaseFont".to_vec(), Object::name("Helvetica")),
            ]
            .into_iter()
            .collect::<Dict>(),
        );
        let s1 = doc.add(Stream::from_raw(Dict::new(), first_piece.to_vec()));
        // Line 1 of s2 draws sideways ("HIDDEN") and 4 characters reading up; line 2 draws upright ("SHOWN").
        let s2 = doc.add(Stream::from_raw(
            Dict::new(),
            b"BT /F1 18 Tf 0 1 -1 0 50 50 Tm (HIDDEN) Tj ET\nBT /F1 18 Tf 1 0 0 1 20 100 Tm (SHOWN) Tj ET".to_vec(),
        ));
        let fonts: Dict = [(b"F1".to_vec(), Object::Ref(font))].into_iter().collect();
        let res: Dict = [(b"Font".to_vec(), Object::Dict(fonts))].into_iter().collect();
        let pages_root = doc.add(Object::Null);
        let page = doc.add(
            [
                (b"Type".to_vec(), Object::name("Page")),
                (b"Parent".to_vec(), Object::Ref(pages_root)),
                (b"MediaBox".to_vec(), Object::Array([0.0, 0.0, 200.0, 300.0].into_iter().map(Object::Real).collect())),
                (b"Resources".to_vec(), Object::Dict(res)),
                (b"Contents".to_vec(), Object::Array(vec![Object::Ref(s1), Object::Ref(s2)])),
            ]
            .into_iter()
            .collect::<Dict>(),
        );
        doc.set(
            pages_root,
            Object::Dict(
                [
                    (b"Type".to_vec(), Object::name("Pages")),
                    (b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)])),
                    (b"Count".to_vec(), Object::Int(1)),
                ]
                .into_iter()
                .collect(),
            ),
        );
        let cat = doc.add([(b"Type".to_vec(), Object::name("Catalog")), (b"Pages".to_vec(), Object::Ref(pages_root))].into_iter().collect::<Dict>());
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(cat));
        doc
    };

    let form_strings = |imposed: Vec<u8>| -> Vec<Vec<u8>> {
        let out = Document::open(Arc::new(imposed)).unwrap();
        let page = &pdfcraft_model::pages(&out)[0];
        let res = out.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let xo = out.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
        let form_obj = out.resolve(xo.get(b"P0").unwrap());
        let Object::Stream(form) = &*form_obj else { panic!("form stream") };
        let body = form.decoded().unwrap();
        pdfcraft_content::parse(&body)
            .ops
            .into_iter()
            .filter(|op| op.op == b"Tj")
            .filter_map(|op| op.operands.first().and_then(Object::as_string).map(|s| s.bytes.to_vec()))
            .collect()
    };

    // Without a newline at the end of s1, `% comment` swallows line 1 of s2 (`(HIDDEN) Tj`).
    let commented = build_doc(b"q Q % trailing comment");
    assert!(!text_reads_up(&commented, 0), "commented-out vertical text on piece 2's first line is not counted");
    let printed = impose(&commented, &settings(vec![0], Layout::Size(SizeMode::Actual))).unwrap();
    assert_eq!(form_strings(printed), [b"SHOWN".to_vec()], "impose does not un-comment piece 2's first line");

    // Control: when s1 terminates the comment with a newline, line 1 of s2 is drawn and counted.
    let with_newline = build_doc(b"q Q % trailing comment\n");
    assert!(text_reads_up(&with_newline, 0), "6 vertical vs 5 horizontal chars when line 1 is not commented out");
    let printed_ctrl = impose(&with_newline, &settings(vec![0], Layout::Size(SizeMode::Actual))).unwrap();
    assert_eq!(form_strings(printed_ctrl), [b"HIDDEN".to_vec(), b"SHOWN".to_vec()]);
}

/// #2630: a Windows installation without the print DLLs is told so, before anything calls into
/// a delay-loaded DLL that is not there.
#[cfg(windows)]
#[test]
fn missing_print_dlls_are_named() {
    use crate::spool::{PRINT_DLLS, missing_print_dll_in};
    let dir = std::env::temp_dir().join(format!("pdfcraft-print-dlls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(missing_print_dll_in(&dir), Some(PRINT_DLLS[0]));
    std::fs::write(dir.join(PRINT_DLLS[0]), b"").unwrap();
    assert_eq!(missing_print_dll_in(&dir), Some(PRINT_DLLS[1]));
    std::fs::write(dir.join(PRINT_DLLS[1]), b"").unwrap();
    assert_eq!(missing_print_dll_in(&dir), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2630: on a Windows without the print DLLs, the public entry points answer before any call
/// into the delay-loaded DLLs: no printers, and printing refused naming the DLL. The job names a
/// printer that doesn't exist and the bytes aren't a PDF, so a missing guard fails here with
/// another error rather than reaching a real printer.
#[cfg(windows)]
#[test]
fn printing_without_the_print_dlls_is_refused_before_the_spooler() {
    use crate::spool::{PRINT_DLLS, PRINTER_BACKEND_CALLS, SYSTEM32_FOR_TEST, printer_queues, printers, submit, submit_with_progress, two_sided};
    let dir = std::env::temp_dir().join(format!("pdfcraft-print-no-dlls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    SYSTEM32_FOR_TEST.with(|d| *d.borrow_mut() = Some(dir.clone()));
    let job = crate::spool::Job { printer: Some("PdfCraft test: no such printer".into()), ..Default::default() };
    let named = |r: Result<String, crate::PrintError>| match r {
        Err(crate::PrintError::Spool(m)) => m.contains(PRINT_DLLS[0]),
        _ => false,
    };
    assert!(named(submit(b"not a PDF", &job)), "submit names the missing DLL");
    let mut called = false;
    assert!(named(submit_with_progress(b"not a PDF", &job, &mut |_, _| called = true)), "submit_with_progress names it");
    assert!(!called, "no sheet reached a spooler");
    // Not only an empty list, which a machine without printers gives anyway: the backend wasn't asked.
    PRINTER_BACKEND_CALLS.with(|c| c.set(0));
    assert!(printers().is_empty(), "no printers are listed");
    assert!(printer_queues().is_empty(), "no queues are listed");
    assert_eq!(two_sided("PdfCraft test: no such printer"), None, "two-sided support is unknown");
    assert_eq!(PRINTER_BACKEND_CALLS.with(|c| c.get()), 0, "the printer backend wasn't asked");
    SYSTEM32_FOR_TEST.with(|d| *d.borrow_mut() = None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2630 and #6100: paper discovery must respect the same delay-load guard as submission.
/// The nonexistent queue makes a missing guard observable without requiring printer hardware.
#[cfg(windows)]
#[test]
fn paper_detection_without_print_dlls_never_reaches_the_driver() {
    use crate::spool::{PRINT_DLLS, PRINTER_BACKEND_CALLS, SYSTEM32_FOR_TEST};
    let dir = std::env::temp_dir().join(format!("pdfcraft-paper-no-dlls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for missing in PRINT_DLLS {
        SYSTEM32_FOR_TEST.with(|d| *d.borrow_mut() = Some(dir.clone()));
        PRINTER_BACKEND_CALLS.with(|c| c.set(0));
        let name = "PdfCraft test: no such printer";
        let papers = crate::spool::printer_papers(name);
        let info = crate::spool::printer_paper_info(name);
        let default = crate::spool::printer_default_paper(name);
        let calls = PRINTER_BACKEND_CALLS.with(|c| c.get());
        // A broken guard must not open a real dialog while this regression fails.
        let properties = (calls == 0).then(|| crate::spool::show_printer_properties(name, None));
        SYSTEM32_FOR_TEST.with(|d| *d.borrow_mut() = None);
        assert!(papers.is_empty());
        assert_eq!(info, (Vec::new(), None));
        assert_eq!(default, None);
        assert_eq!(calls, 0, "paper queries must not reach the backend without {missing}");
        assert!(matches!(properties, Some(Err(crate::PrintError::Spool(m))) if m.contains(missing)));
        std::fs::write(dir.join(missing), b"").unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn printer_papers_and_default_paper_api() {
    // Nonexistent printer returns empty
    assert!(crate::spool::printer_papers("Nonexistent Printer 12345").is_empty());
    assert_eq!(crate::spool::printer_default_paper("Nonexistent Printer 12345"), None);

    #[cfg(windows)]
    {
        // On Windows with installed printers, test detection if any installed
        for p in crate::spool::printers() {
            let papers = crate::spool::printer_papers(&p.name);
            if !papers.is_empty() {
                // Every paper has a valid positive size and a non-empty name
                for (name, (w, h)) in &papers {
                    assert!(!name.is_empty());
                    assert!(*w > 0.0 && *h > 0.0);
                }
            }
        }
    }
}

/// Overlapping driver discovery, queue queries, and paper detection run concurrently across
/// worker threads without deadlocking or racing the PrintTicket provider.
#[test]
fn overlapping_paper_discovery_two_sided_and_queue_queries() {
    let queues = crate::spool::printer_queues();
    let name = queues.first().map(|p| p.name.clone()).unwrap_or_else(|| "Microsoft Print to PDF".to_string());

    let threads: Vec<_> = (0..8)
        .map(|i| {
            let printer = name.clone();
            std::thread::spawn(move || {
                for _ in 0..5 {
                    match i % 5 {
                        0 => {
                            let _ = crate::spool::printer_papers(&printer);
                        }
                        1 => {
                            let _ = crate::spool::printer_default_paper(&printer);
                        }
                        2 => {
                            let _ = crate::spool::two_sided(&printer);
                        }
                        3 => {
                            let _ = crate::spool::printers();
                        }
                        _ => {
                            let _ = crate::spool::printer_paper_info(&printer);
                        }
                    }
                }
            })
        })
        .collect();

    for handle in threads {
        handle.join().unwrap();
    }
}

#[test]
fn a_page_form_without_annotations_shares_the_pages_indirect_resources() {
    let mut doc = fixture(2);
    let pages = pdfcraft_model::pages(&doc);
    let res = doc.add(Object::Dict([(b"Font".to_vec(), Object::Dict(Dict::new()))].into_iter().collect()));
    doc.update_dict(pages[1].obj, |d| d.set(b"Resources".to_vec(), Object::Ref(res))).unwrap();
    let pages = pdfcraft_model::pages(&doc);
    let form = imposition::page_form(&mut doc, &pages, 1, Content::default(), &mut Default::default()).unwrap();
    let Object::Stream(s) = &*doc.get(form) else { panic!("form stream") };
    assert_eq!(s.dict.get(b"Resources"), Some(&Object::Ref(res)));
}

/// Many pages asked about at once are answered from one walk of the page tree, each as
/// [`text_reads_up`] answers it alone; a page past the end is `false`.
#[test]
fn texts_read_up_answers_many_pages_from_one_walk() {
    let doc = fixture(3_000);
    let all: Vec<usize> = (0..3_001).collect();
    let started = std::time::Instant::now();
    let up = texts_read_up(&doc, &all);
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    assert_eq!(up.len(), all.len());
    assert!(up.iter().all(|u| !u), "upright text, and no page 3000");
    assert_eq!(up[1], text_reads_up(&doc, 1));
}
