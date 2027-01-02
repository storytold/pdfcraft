//! Pages moved on the paper ([`crate::placement`]).

use super::{fixture, settings};
use crate::placement::{Axis, Offset, Positions, cropped};
use crate::{Layout, PrintError, Settings, SizeMode, impose, layout};

/// A page wider than landscape Letter at actual size: centred (Auto), it is cut off on both sides.
const WIDE: (f64, f64) = (1224.0, 792.0);

fn moved(page: usize, dx: f64, dy: f64) -> Positions {
    let mut p = Positions::default();
    p.set(page, Offset { dx, dy });
    p
}

fn actual(pages: Vec<usize>, positions: Positions) -> Settings {
    Settings { paper: (612.0, 792.0), positions, ..settings(pages, Layout::Size(SizeMode::Actual)) }
}

#[test]
fn moving_a_page_chooses_which_side_is_cut_off() {
    let centred = layout(&[WIDE], &actual(vec![0], Positions::default())).unwrap();
    let c = cropped(&centred[0].placed[0], centred[0].size);
    assert!(c.left > 0.0 && c.right > 0.0, "centred, both sides are cut: {c:?}");
    // Moved right by the overhang on the left, the page's left edge meets the paper's.
    let left_kept = layout(&[WIDE], &actual(vec![0], moved(0, c.left, 0.0))).unwrap();
    let k = cropped(&left_kept[0].placed[0], left_kept[0].size);
    assert!(k.left < 0.01 && k.right > c.right, "left kept, more cut on the right: {k:?}");
    // Down is down on the paper: the page's bottom goes past the bottom edge.
    let lowered = layout(&[WIDE], &actual(vec![0], moved(0, 0.0, 100.0))).unwrap();
    let l = cropped(&lowered[0].placed[0], lowered[0].size);
    assert!(l.bottom > c.bottom && l.top <= c.top, "{l:?}");
}

#[test]
fn only_the_moved_page_moves() {
    let sizes = [WIDE, WIDE];
    let plain = layout(&sizes, &actual(vec![0, 1], Positions::default())).unwrap();
    let one = layout(&sizes, &actual(vec![0, 1], moved(1, 50.0, 0.0))).unwrap();
    assert_eq!(one[0].placed, plain[0].placed);
    assert!(one[1].placed[0].matrix.0[4] > plain[1].placed[0].matrix.0[4]);
}

#[test]
fn settling_an_axis_back_to_zero_forgets_the_page() {
    let mut p = moved(3, 10.0, 0.0);
    p.nudge(3, 0.0, 5.0);
    assert!(p.is_moved(3));
    p.set_axis(3, Axis::Across, 0.0);
    p.set_axis(3, Axis::Down, 0.0);
    assert!(!p.any(), "a page back in the centre is not listed");
}

#[test]
fn a_move_is_refused_where_it_cannot_apply() {
    let grid = Settings { positions: moved(0, 10.0, 0.0), ..settings(vec![0], Layout::multiple(2)) };
    assert!(matches!(layout(&[WIDE], &grid), Err(PrintError::Invalid(_))), "a grid has no one-page placement to move");
    for wild in [f64::NAN, f64::INFINITY, 2e9] {
        let s = actual(vec![0], moved(0, wild, 0.0));
        assert!(matches!(layout(&[WIDE], &s), Err(PrintError::Invalid(_))), "{wild}");
    }
}

/// A move for a page that is not printed has no effect: it is neither checked nor refused.
#[test]
fn a_move_for_an_unprinted_page_is_ignored() {
    let grid = Settings { positions: moved(5, 10.0, 0.0), ..settings(vec![0], Layout::multiple(2)) };
    assert!(layout(&[WIDE], &grid).is_ok());
    assert!(layout(&[WIDE], &actual(vec![0], moved(5, 2e9, 0.0))).is_ok());
}

#[test]
fn a_renumbered_page_keeps_its_move() {
    // Printing as pictures renumbers the pages (the engine remaps); the move follows its page.
    let p = moved(5, 10.0, 0.0).remap(|i| (i == 5).then_some(0));
    assert_eq!(p.of(0), Offset { dx: 10.0, dy: 0.0 });
    assert!(!p.is_moved(5));
    assert!(impose(&fixture(1), &actual(vec![0], moved(0, -40.0, 30.0))).is_ok());
}

/// A custom scale too big to place the page overflows to infinity: it is cut off, not a fit.
#[test]
fn a_page_scaled_past_any_paper_does_not_fit() {
    let huge = Settings { paper: (612.0, 792.0), positions: moved(0, 1.0, 0.0), ..settings(vec![0], Layout::Size(SizeMode::Custom(1e308))) };
    let sheets = layout(&[(612.0, 792.0)], &huge).unwrap();
    let c = cropped(&sheets[0].placed[0], sheets[0].size);
    assert!(!c.fits(), "{c:?}");
}

/// A page displayed far wider than 14 400 pt (a large `/UserUnit`) can still be moved to keep its left edge.
#[test]
fn a_page_displayed_wider_than_the_page_limit_can_keep_its_edge() {
    let huge = (40_000.0, 792.0);
    let centred = layout(&[huge], &actual(vec![0], Positions::default())).unwrap();
    let c = cropped(&centred[0].placed[0], centred[0].size);
    assert!(c.left > 14_400.0, "{c:?}");
    let kept = layout(&[huge], &actual(vec![0], moved(0, c.left, 0.0))).unwrap();
    assert!(cropped(&kept[0].placed[0], kept[0].size).left < 0.01);
}
