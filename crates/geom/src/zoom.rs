//! The zooms the viewer shows, in one place so the view, the rail's field and the script's read-back agree.

/// The greatest zoom the viewer shows, as a percentage.
pub const MAX_ZOOM_PERCENT: u32 = 64_000;

/// The greatest zoom the viewer shows, as a factor (1.0 is 100 %): [`MAX_ZOOM_PERCENT`] / 100.
pub const MAX_ZOOM: f64 = 640.0;

/// The greatest zoom a file may ask for (an open action, a destination), as a factor: 6400 %, what Acrobat reads. The
/// command line and the control channel take any zoom the view shows, and a script's setter has its own limit.
pub const MAX_ASKED_ZOOM: f64 = 64.0;

/// `zoom` as the viewer opens a file that asks for it: no more than [`MAX_ASKED_ZOOM`]. A zoom that is no number is
/// left for the view to replace.
pub fn asked_zoom(zoom: f64) -> f64 {
    if zoom.is_finite() { zoom.min(MAX_ASKED_ZOOM) } else { zoom }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_factor_is_the_percentage_over_a_hundred() {
        assert_eq!(f64::from(MAX_ZOOM_PERCENT) / 100.0, MAX_ZOOM);
    }

    #[test]
    fn an_asked_zoom_stops_at_6400_percent_and_changes_nothing_below() {
        assert_eq!(asked_zoom(100.0), 64.0);
        assert_eq!(asked_zoom(64.0), 64.0);
        assert_eq!(asked_zoom(0.5), 0.5);
        assert!(asked_zoom(f64::NAN).is_nan());
        assert_eq!(asked_zoom(f64::INFINITY), f64::INFINITY);
    }
}
