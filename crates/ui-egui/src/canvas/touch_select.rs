//! The Select tool under a finger, as a phone's page works (#1231): a finger's drag scrolls the page, and one let go
//! while still moving glides on and slows to a stop; a long press selects the word under it, and a drag from there
//! extends the selection; a tap is the Select tool's click, and a double tap its double click. A mouse keeps the
//! Select tool as it is.
//!
//! The finger is the runtime's: a pass whose pointer the platform reported as touch ([`PointerKind::Touch`]). Windows
//! reports a pen as touch too, so a pen scrolls as a finger does; its long press still selects.
//!
//! Two fingers are the canvas's pinch and pan: from the pass a second finger comes down, the drag stops scrolling
//! here and its lift does not glide. The glide is the framework's [`FlickPan`], the Hand tool's, so a finger's flick
//! coasts as far as a Hand flick does in the other Craft apps. It stops at a press, a key, a scroll limit, or with
//! Animation effects off.

use craft::behavior::{CancelReason, CanvasView, Cursor, PointerButton, PointerKind};
use craft::keymap::Mods;
use craft::ui::canvas::{CanvasTool, FlickPan, ToolAccess, ToolAction, ToolClaims, ToolContext, ToolKey, ToolPath, ToolPointer, ToolRegion, pan};
use craft::ui::primitives::Draw;
use egui::Pos2;

/// Seconds a finger rests on the page, within the click distance, before its press selects instead of scrolling.
const LONG_PRESS: f64 = 0.5;

/// What the pointer is this pass, as the page body reads it from the runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TouchInput {
    /// The pass's pointer is a finger (or a pen Windows reports as one).
    pub(crate) finger: bool,
    /// Two or more fingers are down.
    pub(crate) fingers: bool,
    /// A flick may glide on: Animation effects are on.
    pub(crate) glide: bool,
    /// A pointer button or a key went down this pass, wherever it went.
    pub(crate) pressed: bool,
}

impl TouchInput {
    /// The pass's pointer from the runtime's `kind` and its two-finger gesture, with the glide allowed when `glide`.
    pub(crate) fn of(kind: PointerKind, two_fingers: bool, glide: bool) -> Self {
        Self { finger: kind == PointerKind::Touch, fingers: two_fingers, glide, pressed: false }
    }

    /// The same pass, with a press or a key down in it when `pressed`.
    pub(crate) fn pressed(self, pressed: bool) -> Self {
        Self { pressed, ..self }
    }
}

/// A finger's gesture on the page, kept in the page session from pass to pass.
#[derive(Clone, Copy, Debug)]
enum Gesture {
    /// Down, and neither moved past the click distance nor held for [`LONG_PRESS`] yet: a tap, a scroll or a selection.
    Held { press: ToolPointer },
    /// Scrolling the page: the view at the press, the press point and the pointer at the previous pass. `pinched` once a
    /// second finger came down: the drag no longer scrolls and its lift does not glide.
    Scrolling { view: CanvasView, from: Pos2, last: Pos2, pinched: bool },
    /// A long press: the Select tool has the gesture, as a press of `clicks` (a double press: the word), which its drag
    /// and release carry too, so the release doesn't read as a lone click that clears the word.
    Selecting { clicks: u32 },
    /// A long press the Select tool did not take (no text under it): the rest of the gesture does nothing.
    Spent,
}

/// The finger's gesture and glide, kept in the page session.
#[derive(Clone, Debug, Default)]
pub(crate) struct TouchPan {
    gesture: Option<Gesture>,
    flick: FlickPan,
    /// The view the glide's last step left the page at: a pass that finds it unmoved has met a scroll limit.
    glided_to: Option<CanvasView>,
}

impl TouchPan {
    /// Ends a glide where it is.
    fn stop_glide(&mut self) {
        self.flick.stop();
        self.glided_to = None;
    }
}

/// The Select tool with a finger's scrolling over it: every call the finger's gesture does not take goes to `inner`.
pub(crate) struct TouchSelect<'a> {
    inner: Box<dyn CanvasTool + 'a>,
    touch: &'a mut TouchPan,
    input: TouchInput,
}

impl<'a> TouchSelect<'a> {
    /// `inner` (the Select tool) under the finger's gesture kept in `touch`, for a pass whose pointer is `input`.
    pub(crate) fn new(inner: Box<dyn CanvasTool + 'a>, touch: &'a mut TouchPan, input: TouchInput) -> Self {
        Self { inner, touch, input }
    }

    /// One pass of the glide: the page moves by the decaying speed's step from the view the canvas settled on.
    fn glide(&mut self, cx: &mut ToolContext<'_>) {
        if !self.touch.flick.gliding() {
            return;
        }
        let Some(space) = cx.space() else {
            self.touch.stop_glide();
            return;
        };
        let at = space.target();
        // The canvas keeps the view inside the document: a view the last step did not move has met the edge.
        if self.touch.glided_to.is_some_and(|before| before == at) {
            self.touch.stop_glide();
            return;
        }
        if let Some(step) = self.touch.flick.advance(cx.time) {
            let mut next = at;
            pan(&mut next, step);
            cx.pan_view(next, false);
        }
        self.touch.glided_to = Some(at);
        if self.touch.flick.gliding() {
            cx.request_repaint();
        } else {
            self.touch.glided_to = None;
        }
    }
}

impl CanvasTool for TouchSelect<'_> {
    fn each_pass(&mut self, cx: &mut ToolContext<'_>) {
        self.inner.each_pass(cx);
        // A press the page's parts take (a form field) or a key taken before the tool's (the presenter's) never
        // reaches `press` or `key`: it stops the glide here.
        if self.input.pressed {
            self.touch.stop_glide();
        }
        // A second finger that comes down and lifts without the pointer moving gets no `drag`: noted every pass.
        if let Some(Gesture::Scrolling { pinched, .. }) = &mut self.touch.gesture {
            *pinched |= self.input.fingers;
        }
        match self.touch.gesture {
            // Held long enough: the press selects the word under it, as a double press does, and a drag extends it.
            Some(Gesture::Held { press }) if cx.time - press.time >= LONG_PRESS => {
                let clicks = press.clicks.max(2);
                let taken = self.inner.press(&press.clicks(clicks), cx) == ToolAction::Claimed;
                self.touch.gesture = Some(if taken { Gesture::Selecting { clicks } } else { Gesture::Spent });
            }
            // A finger resting on the page: the passes keep coming until the long press is due.
            Some(Gesture::Held { .. }) => cx.request_repaint(),
            Some(_) => {}
            None => self.glide(cx),
        }
    }

    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        self.touch.stop_glide();
        self.touch.gesture = None;
        if self.input.finger && pointer.button == PointerButton::Primary && pointer.mods == Mods::NONE && cx.space().is_some() {
            self.touch.gesture = Some(Gesture::Held { press: *pointer });
            cx.request_repaint();
            return ToolAction::Claimed;
        }
        self.inner.press(pointer, cx)
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        // The host calls `drag` once the pointer is past the click distance: a held finger starts to scroll.
        if let Some(Gesture::Held { press }) = self.touch.gesture {
            let Some(space) = cx.space() else { return };
            self.touch.gesture = Some(Gesture::Scrolling { view: space.view, from: press.pos, last: press.pos, pinched: false });
        }
        match &mut self.touch.gesture {
            Some(Gesture::Scrolling { view, from, last, pinched }) => {
                *pinched |= self.input.fingers;
                if *pinched {
                    return;
                }
                let delta = pointer.pos - *last;
                *last = pointer.pos;
                let mut next = *view;
                pan(&mut next, pointer.pos - *from);
                cx.pan_view(next, false);
                self.touch.flick.drag(pointer.time, delta);
                if delta != egui::Vec2::ZERO {
                    cx.request_repaint();
                }
            }
            Some(Gesture::Held { .. } | Gesture::Spent) => {}
            Some(Gesture::Selecting { clicks }) => {
                let clicks = *clicks;
                self.inner.drag(&pointer.clicks(clicks), cx);
            }
            None => self.inner.drag(pointer, cx),
        }
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        match self.touch.gesture.take() {
            // A tap: the Select tool's click, with the press it would have had.
            Some(Gesture::Held { press }) => {
                if self.inner.press(&press, cx) == ToolAction::Claimed {
                    self.inner.release(pointer, cx);
                }
            }
            Some(Gesture::Scrolling { view, from, pinched, .. }) => {
                if pinched {
                    self.touch.stop_glide();
                    return;
                }
                let mut next = view;
                pan(&mut next, pointer.pos - from);
                cx.pan_view(next, false);
                // Let go while still moving: the glide starts, and runs from the next pass.
                self.touch.flick.release(pointer.time, self.input.glide);
                if self.touch.flick.gliding() {
                    cx.request_repaint();
                }
            }
            Some(Gesture::Selecting { clicks }) => self.inner.release(&pointer.clicks(clicks), cx),
            Some(Gesture::Spent) => {}
            None => self.inner.release(pointer, cx),
        }
    }

    fn hover(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        self.inner.hover(pointer, cx);
    }

    fn cancel(&mut self, reason: CancelReason, cx: &mut ToolContext<'_>) {
        self.touch.stop_glide();
        match self.touch.gesture.take() {
            Some(Gesture::Held { .. } | Gesture::Spent) => {}
            // Escape during the scroll puts the page back, as it does for a Hand drag; after a pinch the view is the
            // pinch's, and stays.
            Some(Gesture::Scrolling { view, pinched: false, .. }) => cx.set_view(view),
            Some(Gesture::Scrolling { pinched: true, .. }) => {}
            Some(Gesture::Selecting { .. }) | None => self.inner.cancel(reason, cx),
        }
    }

    fn claims(&self) -> ToolClaims {
        self.inner.claims()
    }

    fn regions(&self) -> Vec<ToolRegion> {
        self.inner.regions()
    }

    fn key(&mut self, key: &ToolKey, cx: &mut ToolContext<'_>) -> bool {
        self.touch.stop_glide();
        self.inner.key(key, cx)
    }

    fn paint(&self, draw: &Draw<'_>, cx: &ToolContext<'_>) {
        self.inner.paint(draw, cx);
    }

    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        self.inner.cursor(cx)
    }

    fn takes(&self, button: PointerButton, mods: Mods) -> bool {
        self.inner.takes(button, mods)
    }

    /// A finger scrolling the page, or a long press with nothing to select, never autoscrolls it; a selection does.
    fn autoscrolls(&self) -> bool {
        !matches!(self.touch.gesture, Some(Gesture::Held { .. } | Gesture::Scrolling { .. } | Gesture::Spent)) && self.inner.autoscrolls()
    }

    fn autoscrolls_on_hover(&self) -> bool {
        self.inner.autoscrolls_on_hover()
    }

    fn view_only(&self) -> bool {
        self.inner.view_only()
    }

    fn takes_every_move(&self) -> bool {
        self.inner.takes_every_move()
    }

    fn access(&self, cx: &ToolContext<'_>) -> Option<ToolAccess> {
        self.inner.access(cx)
    }

    fn command_form(&self) -> ToolPath {
        self.inner.command_form()
    }
}
