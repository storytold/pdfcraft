//! A rectangle dragged on one placed page: the one gesture of Snapshot, Crop, Prepare's field draw,
//! Redact and SignArea.

use craft::pages::ui::PlacedPage;
use craft::ui::canvas::ToolContext;
use egui::{Pos2, Rect, pos2};

/// The placed page under `at`, if any.
pub(crate) fn page_under(placed: &[PlacedPage], at: Pos2) -> Option<&PlacedPage> {
    placed.iter().find(|p| p.rect.contains(at))
}

/// A drag on a page: where it began, and where it is, kept inside the page it began on. Rectangles
/// are in screen points of the pass, the unit of [`PlacedPage::rect`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PageBoxDrag {
    active: Option<Active>,
}

#[derive(Clone, Debug, PartialEq)]
struct Active {
    page: usize,
    bounds: Rect,
    start: Pos2,
    /// The free corner where the pointer is, before clamping: scrolling the page past a still
    /// pointer must not lose it, so every read clamps against the current page bounds.
    end: Pos2,
}

impl Active {
    fn corner(&self) -> Pos2 {
        pos2(self.end.x.clamp(self.bounds.left(), self.bounds.right()), self.end.y.clamp(self.bounds.top(), self.bounds.bottom()))
    }
}

impl PageBoxDrag {
    /// Starts a drag at `at` on `placed`; a press outside the page starts nothing.
    pub(crate) fn press(&mut self, placed: &PlacedPage, at: Pos2) -> bool {
        if !placed.rect.contains(at) {
            return false;
        }
        self.active = Some(Active { page: placed.page, bounds: placed.rect, start: at, end: at });
        true
    }

    /// Keeps the drag on the page it began on when that page moved or was resized on screen since
    /// the last pass (a scroll or zoom with the button held): the start stays on the same page
    /// point, and the free corner stays inside the page. Crop calls it each pass, so a rectangle can
    /// span more of a page than the window shows.
    pub(crate) fn follow(&mut self, placed: &[PlacedPage]) {
        let Some(a) = &mut self.active else { return };
        let Some(now) = placed.iter().find(|p| p.page == a.page).map(|p| p.rect) else { return };
        if now == a.bounds || !now.is_positive() || !a.bounds.is_positive() {
            return;
        }
        let scale = now.size() / a.bounds.size();
        a.start = now.min + (a.start - a.bounds.min) * scale;
        a.bounds = now;
    }

    /// Moves the free corner to `at`; the page bounds clamp it whenever it is read.
    pub(crate) fn drag(&mut self, at: Pos2) {
        if let Some(a) = &mut self.active {
            a.end = at;
        }
    }

    /// Ends the drag: the page and the rectangle when both sides are at least `min` (a click with no
    /// drag gives nothing), in the unit of the press.
    pub(crate) fn release(&mut self, min: f32) -> Option<(usize, Rect)> {
        let a = self.active.take()?;
        let rect = Rect::from_two_pos(a.start, a.corner());
        (rect.width() >= min && rect.height() >= min).then_some((a.page, rect))
    }

    /// Drops the drag without a result.
    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    /// Whether a drag is running.
    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// The page's rectangle and the dragged rectangle, while dragging.
    pub(crate) fn current(&self) -> Option<(Rect, Rect)> {
        self.active.as_ref().map(|a| (a.bounds, Rect::from_two_pos(a.start, a.corner())))
    }

    /// Outlines the dragged rectangle with marching ants, in a paint call.
    pub(crate) fn paint(&self, cx: &ToolContext<'_>) {
        if let Some((_, r)) = self.current() {
            cx.marching_ants(&[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()], true);
        }
    }
}
