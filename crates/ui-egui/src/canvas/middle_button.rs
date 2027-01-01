//! What the middle mouse button does over the document canvas.
//!
//! By default the platform rule applies: latched auto-scroll on Linux and held panning on Windows
//! and macOS. Choosing [`MiddleButtonAction::Zoom`] enables Okular-style vertical drag-to-zoom.

use craft::behavior::kurbo::Point;
use craft::pages::ui::view::GoTo;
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

/// The go-to that puts what the centre of `rect` shows back at the centre, at any zoom: the point on the page nearest
/// it, which lies past the page's edge when the centre is in a gap. `None` with no page on screen.
fn centre_of(rect: Rect, placed: &[PlacedPage]) -> Option<GoTo> {
    let centre = rect.center();
    let page = placed
        .iter()
        .filter(|page| page.scale > 0.0)
        .min_by(|a, b| a.rect.distance_sq_to_pos(centre).total_cmp(&b.rect.distance_sq_to_pos(centre)))?;
    let from_corner = centre - page.rect.min;
    let at = Point::new(f64::from(from_corner.x) / page.scale, f64::from(from_corner.y) / page.scale);
    Some(GoTo::Point { page: page.page, at, view: (0.5, 0.5) })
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
    /// What the view's centre showed at the press.
    start_centre: Option<GoTo>,
    /// The pass of the press. The page body can run twice in it, measuring first, and only the first run has the event.
    start_pass: u64,
    dragged: bool,
}

impl ActiveDrag {
    fn start(anchor: Pos2, centre: Option<GoTo>, pass: u64, view: &PageViewState) -> Self {
        let start_zoom = if view.zoom.is_finite() { view.zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end()) } else { 1.0 };
        Self { anchor, start_zoom, start_fit: view.fit, start_centre: centre, start_pass: pass, dragged: false }
    }

    /// Zooms `view` for the pointer at `pos`. The page view keeps its centre through a new zoom, but takes a fit that
    /// ends as a change of display and goes to the page's top, so leaving one asks for the centre.
    fn zoom_to(&mut self, pos: Pos2, invert: bool, view: &mut PageViewState) {
        if !self.dragged && (pos.y - self.anchor.y).abs() < DEAD_ZONE {
            return;
        }
        self.dragged = true;
        if view.fit != Fit::None {
            view.fit = Fit::None;
            view.go_to = view.go_to.or(self.start_centre);
        }
        view.zoom = compute_zoom(self.start_zoom, self.anchor.y, pos.y, invert);
    }

    /// Takes the drag back: the fit, zoom and place `view` had at the press.
    fn undo(self, view: &mut PageViewState) {
        if self.dragged {
            view.fit = self.start_fit;
            view.zoom = self.start_zoom;
            view.go_to = self.start_centre;
        }
    }
}

impl MiddleZoomDrag {
    /// Whether a drag is held that moved far enough to zoom.
    pub(crate) fn zooming(&self) -> bool {
        self.active.is_some_and(|drag| drag.dragged)
    }

    /// Clear any active drag (for example when switching away from the tab or changing mode).
    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    /// Runs the drag on this pass's events, in their order, before the page view reads `view`. `placed` is where the
    /// last pass put the pages. Returns whether the drag held now started in this pass, in every run of it.
    pub(crate) fn handle_input(
        &mut self,
        ctx: &Context,
        rect: Rect,
        unobstructed: bool,
        invert: bool,
        view: &mut PageViewState,
        placed: &[PlacedPage],
    ) -> bool {
        if !unobstructed {
            self.active = None;
            return false;
        }
        let pass = ctx.cumulative_pass_nr();
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                Event::PointerButton { pos, button: PointerButton::Middle, pressed: true, .. } => {
                    if self.active.is_none() && rect.contains(*pos) {
                        self.active = Some(ActiveDrag::start(*pos, centre_of(rect, placed), pass, view));
                    }
                    self.active.is_none()
                }
                Event::PointerMoved(pos) => {
                    if let Some(drag) = self.active.as_mut() {
                        drag.zoom_to(*pos, invert, view);
                    }
                    true
                }
                Event::PointerButton { pos, button: PointerButton::Middle, pressed: false, .. } => match self.active.take() {
                    Some(mut drag) => {
                        drag.zoom_to(*pos, invert, view);
                        false
                    }
                    None => true,
                },
                Event::Key { key: Key::Escape, pressed: true, .. } => match self.active.take() {
                    Some(drag) => {
                        drag.undo(view);
                        false
                    }
                    None => true,
                },
                _ => true,
            });
            // The button went up where the window did not see it.
            if self.active.is_some_and(|drag| drag.start_pass != pass) && !i.pointer.button_down(PointerButton::Middle) {
                self.active = None;
            }
        });

        let started_this_pass = self.active.is_some_and(|drag| drag.start_pass == pass);
        if !started_this_pass
            && self.active.is_some()
            && craft::ui::runtime::keys::with_window_intents(ctx, false, |window| window.take_exact(&craft::behavior::Intent::Cancel))
            && let Some(drag) = self.active.take()
        {
            drag.undo(view);
        }
        if self.active.is_some() {
            ctx.set_cursor_icon(CursorIcon::ResizeVertical);
        }
        started_this_pass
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
