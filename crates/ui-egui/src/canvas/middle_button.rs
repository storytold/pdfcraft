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
    /// `(page_index, fx, fy, gap_dx, gap_dy)`: normalized position clamped to a placed page's
    /// screen rect plus the unscaled pixel offset from that point to the viewport centre (zero
    /// when the centre is inside the page, non-zero in a page gap or pasteboard margin).
    page_center: Option<(usize, f64, f64, f64, f64)>,
}

impl ZoomViewAnchor {
    pub(crate) fn capture(rect: Rect, view: &PageViewState, placed: &[PlacedPage]) -> Self {
        Self::capture_pages(rect, view, placed.iter().map(|p| (p.page, p.rect)))
    }

    fn capture_pages(rect: Rect, view: &PageViewState, pages: impl IntoIterator<Item = (usize, Rect)>) -> Self {
        let center = rect.center();
        let page_center = pages
            .into_iter()
            .filter(|(_, r)| r.width() > 0.0 && r.height() > 0.0)
            .min_by(|(_, a), (_, b)| a.distance_sq_to_pos(center).total_cmp(&b.distance_sq_to_pos(center)))
            .map(|(page, r)| {
                let clamped_x = center.x.clamp(r.left(), r.right());
                let clamped_y = center.y.clamp(r.top(), r.bottom());
                let fx = f64::from((clamped_x - r.left()) / r.width());
                let fy = f64::from((clamped_y - r.top()) / r.height());
                let gap_dx = f64::from(center.x - clamped_x);
                let gap_dy = f64::from(center.y - clamped_y);
                (page, fx, fy, gap_dx, gap_dy)
            });
        Self { offset: view.offset, zoom: view.zoom, page_center }
    }

    pub(crate) fn restore(self, rect: Rect, view: &mut PageViewState, placed: &[PlacedPage]) {
        self.restore_pages(rect, view, placed.iter().map(|p| (p.page, p.rect)));
    }

    fn restore_pages(self, rect: Rect, view: &mut PageViewState, pages: impl IntoIterator<Item = (usize, Rect)>) {
        if (view.zoom - self.zoom).abs() <= 1e-9 {
            view.offset = self.offset;
            return;
        }
        let center = rect.center();
        if let Some((page, fx, fy, gap_dx, gap_dy)) = self.page_center
            && let Some((_, r)) = pages.into_iter().find(|(p, r)| *p == page && r.width() > 0.0 && r.height() > 0.0)
        {
            let target_x = f64::from(r.left()) + fx * f64::from(r.width()) + gap_dx;
            let target_y = f64::from(r.top()) + fy * f64::from(r.height()) + gap_dy;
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
        let mut released = false;
        let mut cancelled = false;
        let mut started_this_pass = false;
        let mut latest_pos: Option<Pos2> = None;

        ctx.input_mut(|i| {
            if !unobstructed {
                self.active = None;
                return;
            }

            let mut held_pos: Option<Pos2> = None;

            i.events.retain(|event| match event {
                Event::PointerButton { pos, button: PointerButton::Middle, pressed: true, .. } => {
                    if self.active.is_none() && rect.contains(*pos) {
                        let start_zoom = if view.zoom.is_finite() { view.zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end()) } else { 1.0 };
                        self.active = Some(ActiveDrag { anchor: *pos, start_zoom, start_fit: view.fit, start_offset: view.offset, dragged: false });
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
            && self.active.is_some()
            && !started_this_pass
            && craft::ui::runtime::keys::with_window_intents(ctx, false, |window| window.take_exact(&craft::behavior::Intent::Cancel))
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

    #[test]
    fn zoom_view_anchor_restores_centre_from_page_gap() {
        let viewport = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(400.0, 400.0));
        // Viewport centre (200, 200) sits in the 20px gap between page 0 (y: 0..190) and page 1 (y: 210..400).
        let before_placed = [
            (0, Rect::from_min_max(egui::pos2(50.0, 0.0), egui::pos2(350.0, 190.0))),
            (1, Rect::from_min_max(egui::pos2(50.0, 210.0), egui::pos2(350.0, 400.0))),
        ];
        let mut view = PageViewState::default();
        view.zoom = 1.0;
        view.offset = (100.0, 300.0);

        let anchor = ZoomViewAnchor::capture_pages(viewport, &view, before_placed);

        // Simulate a 2x zoom plus an unwanted diagonal middle-button pan of (+40, -25).
        view.zoom = 2.0;
        view.offset = (140.0, 275.0);
        let after_placed = [
            (0, Rect::from_min_max(egui::pos2(-140.0, -165.0), egui::pos2(460.0, 215.0))),
            (1, Rect::from_min_max(egui::pos2(-140.0, 235.0), egui::pos2(460.0, 615.0))),
        ];

        anchor.restore_pages(viewport, &mut view, after_placed);
        // The gap anchor was 10px below page 0's bottom edge (215 + 10 = 225 vs centre 200 => dy = +25)
        // and horizontally halfway along page 0 (160 vs centre 200 => dx = -40), cancelling the (+40, -25) pan.
        assert!((view.offset.0 - 100.0).abs() < 1e-6, "horizontal gap pan not undone: {:?}", view.offset);
        assert!((view.offset.1 - 300.0).abs() < 1e-6, "vertical gap pan not undone: {:?}", view.offset);
    }
}
