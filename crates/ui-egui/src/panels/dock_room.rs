//! The room a small window leaves for the dock: the page area and each side panel keep a usable width, so opening
//! panels never squeezes the pages to a sliver.

/// The page area's least width, in points, in a window wide enough to give it.
const PAGE_LEAST: f32 = 320.0;
/// The page area's least width as a share of the window, which caps [`PAGE_LEAST`] in a narrow window.
const PAGE_SHARE: f32 = 0.4;
/// A panel's least width as a share of the theme's column width.
const PANEL_OF_COLUMN: f32 = 0.4;
/// A panel's least width as a share of the window. Two panels, the Tools panel and one side panel, take at most
/// as much as the page area, which leaves a fifth of the window for the rails.
const PANEL_SHARE: f32 = 0.2;
/// The width a panel keeps when a small window leaves no more, as it can still show its header and a few icons.
pub(super) const HARD_FLOOR: f32 = 48.0;

/// The least widths the dock keeps in a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DockRoom {
    /// The page area's least width.
    pub page: f32,
    /// The least width of the Tools panel and of each side panel.
    pub panel: f32,
}

/// The least widths for a window `window` points wide whose theme gives a panel `column` points until the user
/// resizes it. A size that is not a finite positive number counts as none.
pub(super) fn dock_room(window: f32, column: f32) -> DockRoom {
    let window = if window.is_finite() { window.max(0.0) } else { 0.0 };
    let column = if column.is_finite() { column.max(0.0) } else { 0.0 };
    DockRoom { page: PAGE_LEAST.min(window * PAGE_SHARE), panel: (column * PANEL_OF_COLUMN).min(window * PANEL_SHARE) }
}

/// The widths of columns `(width, floor, hard floor)` fitted into `available` points, in the order given. Columns that
/// already fit keep their widths. Otherwise the widest are cut back to one common width, none below its floor, so the
/// others keep theirs. When the floors alone do not fit, the widest are cut below their floors the same way, none
/// below its hard floor. When even the hard floors do not fit they are the result and the columns overflow
/// `available` rather than lose their last width. A floor above the width is the width, a hard floor above the floor
/// is the floor, and a size that is not a finite number counts as none.
pub(super) fn fit_columns(available: f32, columns: &[(f32, f32, f32)]) -> Vec<f32> {
    let clean = |size: f32| if size.is_finite() { size.max(0.0) } else { 0.0 };
    let available = clean(available);
    let rows: Vec<(f32, f32, f32)> = columns
        .iter()
        .map(|&(width, floor, hard)| {
            let (width, floor) = (clean(width), clean(floor));
            (width, floor.min(width), clean(hard).min(floor).min(width))
        })
        .collect();
    let by_floor = cut_to_fit(available, &rows.iter().map(|r| (r.1, r.0)).collect::<Vec<_>>());
    if by_floor.iter().sum::<f32>() <= available {
        return by_floor;
    }
    cut_to_fit(available, &rows.iter().map(|r| (r.2, r.1)).collect::<Vec<_>>())
}

/// Widths in `(low, high)` bounds that add up to `available` where they can: the highs when they fit, the lows when
/// even those do not, else every width at most one common level, the widest first.
fn cut_to_fit(available: f32, bounds: &[(f32, f32)]) -> Vec<f32> {
    let at = |level: f32| bounds.iter().map(|&(low, high)| high.min(level).max(low)).collect::<Vec<f32>>();
    let highs = at(f32::INFINITY);
    if highs.iter().sum::<f32>() <= available {
        return highs;
    }
    if at(0.0).iter().sum::<f32>() >= available {
        return at(0.0);
    }
    // The total grows with the common width, so the widest one that fits is found by halving.
    let (mut fits, mut over) = (0.0, highs.iter().copied().fold(0.0, f32::max));
    for _ in 0..32 {
        let level = (fits + over) / 2.0;
        if at(level).iter().sum::<f32>() <= available { fits = level } else { over = level }
    }
    at(fits)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLUMN: f32 = 280.0;

    #[test]
    fn a_wide_window_gives_the_page_its_full_least_width() {
        let wide = dock_room(1600.0, COLUMN);
        assert!(wide.page >= PAGE_LEAST);
        assert_eq!(dock_room(3200.0, COLUMN), wide, "more room than that changes nothing");
    }

    #[test]
    fn the_page_and_two_panels_always_leave_room_for_the_rails() {
        for window in [0.0, 1.0, 120.0, 480.0, 560.0, 800.0, 1280.0, 5000.0] {
            let room = dock_room(window, COLUMN);
            assert!(room.page + 2.0 * room.panel <= window * 0.8 + 1e-3, "{window}: {room:?}");
        }
    }

    #[test]
    fn a_wider_window_never_asks_for_less() {
        let mut last = dock_room(0.0, COLUMN);
        for window in (0..400).map(|i| i as f32 * 5.0) {
            let room = dock_room(window, COLUMN);
            assert!(room.page >= last.page && room.panel >= last.panel, "{window}: {room:?} after {last:?}");
            last = room;
        }
    }

    #[test]
    fn a_panel_never_needs_more_than_the_width_it_opens_at() {
        assert!(dock_room(5000.0, COLUMN).panel < COLUMN);
        assert!(dock_room(5000.0, 0.0).panel <= 0.0);
    }

    #[test]
    fn a_degenerate_window_asks_for_nothing_instead_of_a_negative_or_infinite_width() {
        for window in [-10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0] {
            for column in [-1.0, f32::NAN, f32::INFINITY, COLUMN] {
                let room = dock_room(window, column);
                assert!(room.page.is_finite() && room.page >= 0.0 && room.panel.is_finite() && room.panel >= 0.0, "{window} {column}: {room:?}");
            }
            assert_eq!(dock_room(window, COLUMN), DockRoom { page: 0.0, panel: 0.0 });
        }
    }

    fn total(widths: &[f32]) -> f32 {
        widths.iter().sum()
    }

    #[test]
    fn columns_that_fit_keep_their_widths() {
        let columns = [(280.0, 112.0, 48.0), (150.0, 34.0, 34.0), (44.0, 44.0, 44.0)];
        assert_eq!(fit_columns(474.0, &columns), vec![280.0, 150.0, 44.0]);
        assert_eq!(fit_columns(5000.0, &columns), vec![280.0, 150.0, 44.0]);
        assert!(fit_columns(100.0, &[]).is_empty());
    }

    #[test]
    fn columns_that_do_not_fit_are_cut_to_the_room_widest_first() {
        let columns = [(280.0, 112.0, 48.0), (200.0, 112.0, 48.0), (44.0, 44.0, 44.0)];
        let fitted = fit_columns(400.0, &columns);
        assert!(total(&fitted) <= 400.0 + 1e-2, "{fitted:?}");
        assert!(total(&fitted) >= 400.0 - 1.0, "the room is used, not left empty: {fitted:?}");
        assert_eq!(fitted.len(), columns.len(), "the order and count are kept");
        assert_eq!(fitted[2], 44.0, "a column at its floor stays");
        for (&(width, floor, _), &now) in columns.iter().zip(&fitted) {
            assert!(now <= width + 1e-3 && now >= floor - 1e-3, "{now} outside {floor}..{width}");
        }
        assert!(fitted[0] - fitted[1] < 280.0 - 200.0, "the wider column gives up more: {fitted:?}");
    }

    #[test]
    fn columns_that_cannot_keep_their_floors_are_cut_below_them_but_not_past_the_hard_floor() {
        let columns = [(280.0, 112.0, 48.0), (280.0, 112.0, 48.0), (200.0, 112.0, 48.0)];
        let fitted = fit_columns(300.0, &columns);
        assert!(total(&fitted) <= 300.0 + 1e-2, "{fitted:?}");
        assert!(fitted.iter().all(|w| *w >= 48.0 - 1e-3 && *w < 112.0), "{fitted:?}");
        assert!(fit_columns(140.0, &columns).iter().all(|w| (w - 48.0).abs() < 1e-3), "the hard floors are all there is");
        assert!(fit_columns(0.0, &columns).iter().all(|w| (w - 48.0).abs() < 1e-3));
        let wider = fit_columns(400.0, &columns);
        assert!(wider.iter().zip(&fitted).all(|(wide, narrow)| wide >= narrow), "a bigger room never narrows a column: {wider:?} {fitted:?}");
    }

    #[test]
    fn a_floor_above_the_width_or_a_hard_floor_above_the_floor_is_cut_back_to_it() {
        assert_eq!(fit_columns(1000.0, &[(30.0, 112.0, 48.0)]), vec![30.0]);
        assert_eq!(fit_columns(10.0, &[(280.0, 60.0, 90.0)]), vec![60.0]);
    }

    #[test]
    fn fitting_degenerate_sizes_gives_finite_non_negative_widths() {
        let nasty = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0, 0.0];
        for available in nasty.into_iter().chain([300.0]) {
            for width in nasty.into_iter().chain([280.0]) {
                for floor in nasty.into_iter().chain([112.0]) {
                    for fitted in fit_columns(available, &[(width, floor, 48.0), (280.0, 112.0, floor)]) {
                        assert!(fitted.is_finite() && fitted >= 0.0, "{available} {width} {floor}: {fitted}");
                    }
                }
            }
        }
    }
}
