//! What the middle mouse button does over the document canvas.
//!
//! By default the platform rule applies: latched auto-scroll on Linux and held panning on Windows
//! and macOS. Choosing [`MiddleButtonAction::Zoom`] enables Okular-style vertical drag-to-zoom.

use craft::pages::ui::{PageViewState, PlacedPage};
use craft::pages::{Fit, ZOOM_RANGE};
use egui::{Context, CursorIcon, Event, Key, PointerButton, Pos2, Rect};

/// Vertical drag distance in points that doubles (or halves) the zoom level.
const PIXELS_PER_OCTAVE: f64 = 150.0;

/// Minimum vertical movement (in points) before a middle press starts changing zoom.
const DEAD_ZONE: f32 = 2.0;

/// What dragging with the middle mouse button does over the document canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MiddleButtonAction {
    /// Drag the view directly.
    Pan,
    /// Latch an auto-scroll anchor on middle click.
    AutoScroll,
    /// Drag vertically to zoom smoothly in or out (Okular-style).
    Zoom,
}

impl Default for MiddleButtonAction {
    fn default() -> Self {
        if cfg!(target_os = "linux") { Self::AutoScroll } else { Self::Pan }
    }
}

impl MiddleButtonAction {
    pub const ALL: [Self; 3] = [Self::Pan, Self::AutoScroll, Self::Zoom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pan => "Pan",
            Self::AutoScroll => "Auto-scroll",
            Self::Zoom => "Zoom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "pan" => Some(Self::Pan),
            "autoscroll" | "auto-scroll" | "auto_scroll" | "auto scroll" => Some(Self::AutoScroll),
            "zoom" => Some(Self::Zoom),
            _ => None,
        }
    }
}

/// Snapshot of the view centre taken before `PageView::show_at_with` during a middle-button zoom
/// drag so we can cancel any middle-button pan `PageView` applies in the same pass.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoomViewAnchor {
    offset: (f64, f64),
    zoom: f64,
    /// `(page_index, fx, fy)` in that page's screen rect when a page covered the viewport centre.
    page_center: Option<(usize, f64, f64)>,
}

impl ZoomViewAnchor {
    pub(crate) fn capture(rect: Rect, view: &PageViewState, placed: &[PlacedPage]) -> Self {
        let center = rect.center();
        let page_center = placed.iter().find(|p| p.rect.contains(center) && p.rect.width() > 0.0 && p.rect.height() > 0.0).map(|p| {
            let fx = f64::from((center.x - p.rect.left()) / p.rect.width());
            let fy = f64::from((center.y - p.rect.top()) / p.rect.height());
            (p.page, fx, fy)
        });
        Self { offset: view.offset, zoom: view.zoom, page_center }
    }

    pub(crate) fn restore(self, rect: Rect, view: &mut PageViewState, placed: &[PlacedPage]) {
        if (view.zoom - self.zoom).abs() <= 1e-9 {
            view.offset = self.offset;
            return;
        }
        let center = rect.center();
        if let Some((page, fx, fy)) = self.page_center
            && let Some(p) = placed.iter().find(|p| p.page == page && p.rect.width() > 0.0 && p.rect.height() > 0.0)
        {
            let target_x = f64::from(p.rect.left()) + fx * f64::from(p.rect.width());
            let target_y = f64::from(p.rect.top()) + fy * f64::from(p.rect.height());
            view.offset = (view.offset.0 + (target_x - f64::from(center.x)), view.offset.1 + (target_y - f64::from(center.y)));
        }
    }
}

/// Active state of a middle-button drag-to-zoom gesture on one document view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct MiddleZoomDrag {
    active: Option<ActiveDrag>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActiveDrag {
    anchor: Pos2,
    start_zoom: f64,
    start_fit: Fit,
    start_offset: (f64, f64),
    started_frame: u64,
    dragged: bool,
}

impl MiddleZoomDrag {
    /// Whether a middle-button drag-to-zoom gesture is currently held.
    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Clear any active drag (for example when switching away from the tab or changing mode).
    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    /// Intercept middle-button pointer events inside `rect` when `MiddleButtonAction::Zoom` is
    /// active so the underlying `PageView` does not pan or auto-scroll during the drag.
    pub(crate) fn handle_input(&mut self, ctx: &Context, rect: Rect, unobstructed: bool, invert: bool, view: &mut PageViewState) {
        let frame_nr = ctx.cumulative_frame_nr();
        let mut released = false;
        let mut cancelled = false;
        let mut latest_pos: Option<Pos2> = None;

        ctx.input_mut(|i| {
            if !unobstructed {
                self.active = None;
                return;
            }

            let mut started_this_pass = false;
            let mut held_pos: Option<Pos2> = None;

            i.events.retain(|event| match event {
                Event::PointerButton { pos, button: PointerButton::Middle, pressed: true, .. } => {
                    if self.active.is_none() && rect.contains(*pos) {
                        let start_zoom = if view.zoom.is_finite() { view.zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end()) } else { 1.0 };
                        self.active = Some(ActiveDrag {
                            anchor: *pos,
                            start_zoom,
                            start_fit: view.fit,
                            start_offset: view.offset,
                            started_frame: frame_nr,
                            dragged: false,
                        });
                        started_this_pass = true;
                        released = false;
                        cancelled = false;
                        held_pos = Some(*pos);
                        false
                    } else {
                        self.active.is_none()
                    }
                }
                Event::PointerMoved(pos) if self.active.is_some() && !released && !cancelled => {
                    held_pos = Some(*pos);
                    true
                }
                Event::PointerButton { pos, button: PointerButton::Middle, pressed: false, .. } if self.active.is_some() => {
                    if !cancelled {
                        held_pos = Some(*pos);
                        released = true;
                    }
                    false
                }
                Event::Key { key: Key::Escape, pressed: true, .. } if self.active.is_some() && !released => {
                    cancelled = true;
                    false
                }
                _ => true,
            });

            if self.active.is_some() {
                latest_pos = held_pos.or_else(|| {
                    if !released { i.pointer.latest_pos().or_else(|| i.pointer.hover_pos()).or_else(|| i.pointer.interact_pos()) } else { None }
                });
                if !released && !cancelled && !started_this_pass && !i.pointer.button_down(PointerButton::Middle) {
                    released = true;
                }
            }
        });

        if !cancelled
            && !released
            && let Some(drag) = self.active
            && crate::canvas::escape_frame(ctx).is_some_and(|at| at > drag.started_frame && frame_nr.saturating_sub(at) <= 2)
        {
            cancelled = true;
        }

        if cancelled {
            if let Some(drag) = self.active.take()
                && drag.dragged
            {
                view.fit = drag.start_fit;
                view.zoom = drag.start_zoom;
                view.offset = drag.start_offset;
            }
            return;
        }

        if let Some(drag) = self.active.as_mut() {
            if let Some(pos) = latest_pos {
                let dy = pos.y - drag.anchor.y;
                if drag.dragged || dy.abs() >= DEAD_ZONE {
                    drag.dragged = true;
                    let next = compute_zoom(drag.start_zoom, drag.anchor.y, pos.y, invert);
                    if (next - view.zoom).abs() > 1e-6 || view.fit != Fit::None {
                        view.fit = Fit::None;
                        view.zoom = next;
                    }
                }
            }
            ctx.set_cursor_icon(CursorIcon::ResizeVertical);
        }

        if released {
            self.active = None;
        }
    }
}

/// Compute the target zoom level for a vertical drag from `anchor_y` to `current_y`.
///
/// Dragging up (`current_y < anchor_y`) zooms in; dragging down zooms out. `invert` flips the
/// direction. The result is always finite and clamped to [`ZOOM_RANGE`].
pub(crate) fn compute_zoom(start_zoom: f64, anchor_y: f32, current_y: f32, invert: bool) -> f64 {
    let base = if start_zoom.is_finite() { start_zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end()) } else { 1.0 };
    let raw_dy = f64::from(current_y - anchor_y);
    if !raw_dy.is_finite() {
        return base;
    }
    let dy = if invert { -raw_dy } else { raw_dy };
    let factor = (-dy / PIXELS_PER_OCTAVE).exp2();
    let zoom = base * factor;
    if zoom.is_finite() { zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end()) } else { base }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_matches_platform() {
        let expected = if cfg!(target_os = "linux") { MiddleButtonAction::AutoScroll } else { MiddleButtonAction::Pan };
        assert_eq!(MiddleButtonAction::default(), expected);
    }

    #[test]
    fn parse_accepts_known_names() {
        assert_eq!(MiddleButtonAction::parse("pan"), Some(MiddleButtonAction::Pan));
        assert_eq!(MiddleButtonAction::parse("Pan"), Some(MiddleButtonAction::Pan));
        assert_eq!(MiddleButtonAction::parse("autoscroll"), Some(MiddleButtonAction::AutoScroll));
        assert_eq!(MiddleButtonAction::parse("auto-scroll"), Some(MiddleButtonAction::AutoScroll));
        assert_eq!(MiddleButtonAction::parse("auto_scroll"), Some(MiddleButtonAction::AutoScroll));
        assert_eq!(MiddleButtonAction::parse("Auto-scroll"), Some(MiddleButtonAction::AutoScroll));
        assert_eq!(MiddleButtonAction::parse("zoom"), Some(MiddleButtonAction::Zoom));
        assert_eq!(MiddleButtonAction::parse("Zoom"), Some(MiddleButtonAction::Zoom));
        assert_eq!(MiddleButtonAction::parse("unknown"), None);
    }

    #[test]
    fn drag_up_zooms_in_and_down_zooms_out() {
        let up = compute_zoom(1.0, 200.0, 50.0, false);
        assert!((up - 2.0).abs() < 1e-6, "dragging 150px up should double zoom, got {up}");

        let down = compute_zoom(1.0, 200.0, 350.0, false);
        assert!((down - 0.5).abs() < 1e-6, "dragging 150px down should halve zoom, got {down}");

        let inv_up = compute_zoom(1.0, 200.0, 50.0, true);
        assert!((inv_up - 0.5).abs() < 1e-6, "inverted drag up should halve zoom, got {inv_up}");

        let inv_down = compute_zoom(1.0, 200.0, 350.0, true);
        assert!((inv_down - 2.0).abs() < 1e-6, "inverted drag down should double zoom, got {inv_down}");
    }

    #[test]
    fn compute_zoom_clamps_to_zoom_range() {
        assert_eq!(compute_zoom(1.0, 0.0, -50_000.0, false), *ZOOM_RANGE.end());
        assert_eq!(compute_zoom(1.0, 0.0, 50_000.0, false), *ZOOM_RANGE.start());
        assert_eq!(compute_zoom(f64::NAN, 0.0, 0.0, false), 1.0);
        assert_eq!(compute_zoom(1.5, 0.0, f32::NAN, false), 1.5);
    }
}
