//! Touch scrolling. egui hands a finger on as a mouse that is dragged: over the pages it would select text, over a list
//! it would press a row. Here a finger that moves scrolls what is under it and lets go into a glide, one that is lifted
//! where it came down taps, and one that rests first drags as a mouse does (a text selection, a handle, a tool). Two
//! fingers pan, and zoom through the canvas's own pinch.

use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, TouchPhase, Vec2};

/// How far a finger moves before it scrolls, in points.
const SLOP: f32 = 8.0;
/// How long a finger rests before it drags, in seconds.
const REST: f64 = 0.4;
/// The glide's speed falls by `1/e` in this many seconds.
const GLIDE_TIME: f32 = 0.35;
/// The glide starts above this speed and ends below it, in points a second.
const GLIDE_LEAST: f32 = 40.0;
/// The fastest glide, in points a second.
const GLIDE_MOST: f32 = 6000.0;
/// The moves of the last tenth of a second set the glide's speed.
const SAMPLE_TIME: f64 = 0.1;

/// What a finger on the screen may do where it came down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finger {
    /// It scrolls any way it moves: the pages.
    Scrolls,
    /// It scrolls up and down; sideways it drags (a slider, a divider): the panels and dialogs.
    ScrollsUpright,
    /// It drags: a tool that draws, the toolbar's grip, the title bar.
    Drags,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Up,
    /// Down and not moved: a tap, a scroll or a drag.
    Down {
        at: Pos2,
        since: f64,
        finger: Finger,
    },
    Scrolling {
        at: Pos2,
        last: Pos2,
    },
    /// Handed on as the mouse.
    Dragging,
}

/// The fingers on the screen and the glide the last one left.
#[derive(Clone, Debug)]
pub(crate) struct Touch {
    state: State,
    /// The fingers down, by id.
    fingers: Vec<(egui::TouchId, Pos2)>,
    /// The moves of a scroll that may set its glide.
    samples: Vec<(f64, Vec2)>,
    /// The glide: where it scrolls and its speed.
    glide: Option<(Pos2, Vec2)>,
    /// The mouse release of a tap, a frame after its press.
    release: Option<Pos2>,
    time: f64,
}

impl Default for Touch {
    fn default() -> Self {
        Touch { state: State::Up, fingers: Vec::new(), samples: Vec::new(), glide: None, release: None, time: 0.0 }
    }
}

fn wheel(delta: Vec2, phase: TouchPhase, source: MouseWheelSource) -> Event {
    Event::MouseWheel { unit: MouseWheelUnit::Point, delta, phase, modifiers: Modifiers::NONE, source }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

impl Touch {
    /// Whether the next frame has work without input: a finger that may rest, a glide, a tap's release.
    pub(crate) fn runs(&self) -> bool {
        self.glide.is_some() || self.release.is_some() || matches!(self.state, State::Down { .. })
    }

    /// The fingers' middle.
    fn middle(&self) -> Option<Pos2> {
        let n = self.fingers.len();
        (n > 0).then(|| (self.fingers.iter().fold(Vec2::ZERO, |sum, (_, at)| sum + at.to_vec2()) / n as f32).to_pos2())
    }

    /// Reads a frame's input: the mouse events a finger makes are replaced by what it does. `finger` says what one may
    /// do where it comes down.
    pub(crate) fn read(&mut self, raw: &mut RawInput, finger: impl Fn(Pos2) -> Finger) {
        let now = raw.time.unwrap_or(self.time + f64::from(raw.predicted_dt));
        let dt = ((now - self.time) as f32).clamp(0.0, 0.1);
        self.time = now;
        let touched = raw.events.iter().any(|event| matches!(event, Event::Touch { .. }));
        if !touched && matches!(self.state, State::Up) && !self.runs() {
            return;
        }
        let mut out = Vec::with_capacity(raw.events.len());
        if let Some(pos) = self.release.take() {
            out.extend([button(pos, false), Event::PointerGone]);
        }
        for event in std::mem::take(&mut raw.events) {
            self.event(event, now, &finger, &mut out);
        }
        if let State::Down { at, since, .. } = self.state
            && now - since >= REST
        {
            self.drag(at, &mut out);
        }
        self.step_glide(dt, &mut out);
        raw.events = out;
    }

    /// The finger at `at` drags from here on, as the mouse.
    fn drag(&mut self, at: Pos2, out: &mut Vec<Event>) {
        self.state = State::Dragging;
        out.extend([Event::PointerMoved(at), button(at, true)]);
    }

    fn event(&mut self, event: Event, now: f64, finger: &impl Fn(Pos2) -> Finger, out: &mut Vec<Event>) {
        match event {
            Event::Touch { id, phase, pos, .. } => {
                self.finger_event(id, phase, pos, now, finger, out);
                out.push(event);
            }
            Event::PointerMoved(pos) => match self.state {
                State::Down { at, finger, .. } => {
                    let moved = pos - at;
                    if moved.length() <= SLOP {
                        return;
                    }
                    let scrolls = match finger {
                        Finger::Scrolls => true,
                        Finger::ScrollsUpright => moved.y.abs() > moved.x.abs(),
                        Finger::Drags => false,
                    };
                    if scrolls {
                        self.scroll(at, pos, out);
                    } else {
                        self.drag(at, out);
                        out.push(event);
                    }
                }
                // Two fingers pan by their middle.
                State::Scrolling { .. } if self.fingers.len() > 1 => {}
                State::Scrolling { at, last } => {
                    self.state = State::Scrolling { at, last: pos };
                    self.pan(pos - last, now, out);
                }
                _ => out.push(event),
            },
            Event::PointerButton { button: PointerButton::Primary, pressed, pos, .. } => match self.state {
                State::Down { .. } if pressed => {}
                // A tap: the press now and the release on the next frame, as a click that lasts.
                State::Down { at, .. } => {
                    self.state = State::Up;
                    out.extend([Event::PointerMoved(at), button(at, true)]);
                    self.release = Some(at);
                }
                State::Scrolling { at, .. } => {
                    if !pressed {
                        self.lift(at, now, out);
                    }
                }
                State::Dragging if !pressed => {
                    self.state = State::Up;
                    out.push(button(pos, false));
                }
                _ => out.push(event),
            },
            // The pointer stays where a glide scrolls and where a tap is released until they end.
            Event::PointerGone if self.glide.is_some() || self.release.is_some() => {}
            Event::PointerGone => {
                // A touch the system took back.
                if let State::Scrolling { .. } = self.state {
                    out.push(wheel(Vec2::ZERO, TouchPhase::Cancel, MouseWheelSource::Trackpad));
                }
                self.state = State::Up;
                self.samples.clear();
                out.push(event);
            }
            other => out.push(other),
        }
    }

    fn finger_event(&mut self, id: egui::TouchId, phase: TouchPhase, pos: Pos2, now: f64, finger: &impl Fn(Pos2) -> Finger, out: &mut Vec<Event>) {
        let before = self.middle();
        match phase {
            TouchPhase::Start => {
                self.stop_glide(out);
                self.fingers.retain(|(known, _)| *known != id);
                self.fingers.push((id, pos));
                match (self.fingers.len(), self.state) {
                    (1, _) => self.state = State::Down { at: pos, since: now, finger: finger(pos) },
                    // A second finger pans and pinches; the first one's tap is off.
                    (_, State::Down { at, finger: Finger::Scrolls | Finger::ScrollsUpright, .. }) => self.scroll(at, at, out),
                    // A drag the first finger began by resting ends: two fingers pan.
                    (2, State::Dragging) => {
                        let at = self.fingers[0].1;
                        out.push(button(at, false));
                        self.scroll(at, at, out);
                    }
                    _ => {}
                }
            }
            TouchPhase::Move => {
                if let Some(known) = self.fingers.iter_mut().find(|(known, _)| *known == id) {
                    known.1 = pos;
                }
                if let (State::Scrolling { .. }, Some(from), Some(to)) = (self.state, before, self.middle())
                    && self.fingers.len() > 1
                {
                    self.pan(to - from, now, out);
                }
            }
            TouchPhase::End | TouchPhase::Cancel => {
                self.fingers.retain(|(known, _)| *known != id);
                // The system took the last finger back: nothing it began goes on, and no tap or glide follows.
                if phase == TouchPhase::Cancel && self.fingers.is_empty() {
                    match self.state {
                        State::Dragging => out.push(button(pos, false)),
                        State::Scrolling { .. } => out.push(wheel(Vec2::ZERO, TouchPhase::End, MouseWheelSource::Trackpad)),
                        State::Up | State::Down { .. } => {}
                    }
                    self.state = State::Up;
                    self.samples.clear();
                    return;
                }
                if let State::Scrolling { last, .. } = &mut self.state
                    && let Some((_, at)) = self.fingers.first()
                {
                    *last = *at;
                    // A finger lifted off a pinch leaves no glide.
                    self.samples.clear();
                }
            }
        }
    }

    /// A finger that came down at `at` scrolls; it is at `to` now.
    fn scroll(&mut self, at: Pos2, to: Pos2, out: &mut Vec<Event>) {
        self.state = State::Scrolling { at, last: to };
        self.samples.clear();
        // The pointer stands where the finger came down, so one thing scrolls until it is lifted.
        out.extend([Event::PointerMoved(at), wheel(to - at, TouchPhase::Start, MouseWheelSource::Trackpad)]);
    }

    fn pan(&mut self, delta: Vec2, now: f64, out: &mut Vec<Event>) {
        self.samples.retain(|(at, _)| now - at <= SAMPLE_TIME);
        self.samples.push((now, delta));
        out.push(wheel(delta, TouchPhase::Move, MouseWheelSource::Trackpad));
    }

    /// The last finger is lifted off a scroll: it glides on at the finger's speed.
    fn lift(&mut self, at: Pos2, now: f64, out: &mut Vec<Event>) {
        self.state = State::Up;
        out.push(wheel(Vec2::ZERO, TouchPhase::End, MouseWheelSource::Trackpad));
        self.samples.retain(|(sampled, _)| now - sampled <= SAMPLE_TIME);
        let moved = self.samples.drain(..).fold(Vec2::ZERO, |sum, (_, delta)| sum + delta);
        let speed = moved / SAMPLE_TIME as f32;
        if speed.length() > GLIDE_LEAST {
            self.glide = Some((at, speed.normalized() * speed.length().min(GLIDE_MOST)));
        }
    }

    fn step_glide(&mut self, dt: f32, out: &mut Vec<Event>) {
        let Some((at, speed)) = self.glide else { return };
        if speed.length() < GLIDE_LEAST {
            self.stop_glide(out);
            return;
        }
        out.push(wheel(speed * dt, TouchPhase::Move, MouseWheelSource::Momentum));
        self.glide = Some((at, speed * (-dt / GLIDE_TIME).exp()));
    }

    fn stop_glide(&mut self, out: &mut Vec<Event>) {
        if self.glide.take().is_some() {
            out.extend([wheel(Vec2::ZERO, TouchPhase::End, MouseWheelSource::Momentum), Event::PointerGone]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A touch screen as egui's winit integration reports it.
    struct Screen {
        touch: Touch,
        now: f64,
        finger: Finger,
    }

    impl Screen {
        fn new(finger: Finger) -> Self {
            Screen { touch: Touch::default(), now: 1.0, finger }
        }

        fn frame(&mut self, events: Vec<Event>) -> Vec<Event> {
            self.now += 0.016;
            let mut raw = RawInput { time: Some(self.now), events, ..RawInput::default() };
            let finger = self.finger;
            self.touch.read(&mut raw, |_| finger);
            raw.events
        }

        fn touch(id: u64, phase: TouchPhase, pos: Pos2) -> Event {
            Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(id), phase, pos, force: None }
        }

        fn down(&mut self, pos: Pos2) -> Vec<Event> {
            self.frame(vec![Self::touch(1, TouchPhase::Start, pos), Event::PointerMoved(pos), button(pos, true)])
        }

        fn to(&mut self, pos: Pos2) -> Vec<Event> {
            self.frame(vec![Self::touch(1, TouchPhase::Move, pos), Event::PointerMoved(pos)])
        }

        fn up(&mut self, pos: Pos2) -> Vec<Event> {
            self.frame(vec![Self::touch(1, TouchPhase::End, pos), button(pos, false), Event::PointerGone])
        }
    }

    fn presses(events: &[Event]) -> usize {
        events.iter().filter(|event| matches!(event, Event::PointerButton { pressed: true, .. })).count()
    }

    fn scrolled(events: &[Event]) -> Vec2 {
        events.iter().fold(Vec2::ZERO, |sum, event| if let Event::MouseWheel { delta, .. } = event { sum + *delta } else { sum })
    }

    const AT: Pos2 = Pos2::new(200.0, 400.0);

    #[test]
    fn a_moving_finger_scrolls_what_it_moves_by_and_presses_nothing() {
        let mut screen = Screen::new(Finger::Scrolls);
        let mut events = screen.down(AT);
        for step in 1..=10 {
            events.extend(screen.to(AT - Vec2::new(0.0, 10.0 * step as f32)));
        }
        assert_eq!(scrolled(&events), Vec2::new(0.0, -100.0));
        events = screen.up(AT - Vec2::new(0.0, 100.0));
        assert_eq!(presses(&events), 0);
        // It glides on the same way, slower and slower, and ends.
        let first = scrolled(&screen.frame(Vec::new()));
        let second = scrolled(&screen.frame(Vec::new()));
        assert!(first.y < second.y && second.y < 0.0, "{first:?} {second:?}");
        for _ in 0..400 {
            screen.frame(Vec::new());
        }
        assert!(!screen.touch.runs(), "the glide ended");
    }

    #[test]
    fn a_lifted_finger_taps_and_a_touch_ends_a_glide() {
        let mut screen = Screen::new(Finger::Scrolls);
        let mut events = screen.down(AT);
        events.extend(screen.up(AT));
        assert_eq!(presses(&events), 1);
        let released = screen.frame(Vec::new());
        assert!(released.iter().any(|event| matches!(event, Event::PointerButton { pressed: false, .. })));

        screen.down(AT);
        for step in 1..=5 {
            screen.to(AT - Vec2::new(0.0, 20.0 * step as f32));
        }
        screen.up(AT - Vec2::new(0.0, 100.0));
        assert!(screen.touch.glide.is_some());
        screen.down(AT);
        assert!(screen.touch.glide.is_none());
    }

    #[test]
    fn a_finger_that_rests_first_and_a_tool_drag() {
        let mut screen = Screen::new(Finger::Scrolls);
        screen.down(AT);
        let mut events = Vec::new();
        for _ in 0..40 {
            events.extend(screen.frame(Vec::new()));
        }
        assert_eq!(presses(&events), 1, "it rested");
        assert_eq!(scrolled(&screen.to(AT + Vec2::new(0.0, 50.0))), Vec2::ZERO);

        let mut drawing = Screen::new(Finger::Drags);
        drawing.down(AT);
        let events = drawing.to(AT + Vec2::new(0.0, 50.0));
        assert_eq!((presses(&events), scrolled(&events)), (1, Vec2::ZERO));
    }

    #[test]
    fn in_a_panel_a_sideways_finger_drags() {
        let mut screen = Screen::new(Finger::ScrollsUpright);
        screen.down(AT);
        assert_eq!(presses(&screen.to(AT + Vec2::new(30.0, 4.0))), 1);
        let mut screen = Screen::new(Finger::ScrollsUpright);
        screen.down(AT);
        assert_ne!(scrolled(&screen.to(AT + Vec2::new(4.0, 30.0))), Vec2::ZERO);
    }

    /// A second finger on a drag the first began by resting ends the drag and pans.
    #[test]
    fn a_second_finger_turns_a_drag_into_a_pan() {
        let mut screen = Screen::new(Finger::Scrolls);
        screen.down(AT);
        for _ in 0..40 {
            screen.frame(Vec::new());
        }
        let other = AT + Vec2::new(100.0, 0.0);
        let events = screen.frame(vec![Screen::touch(2, TouchPhase::Start, other)]);
        assert!(events.iter().any(|event| matches!(event, Event::PointerButton { pressed: false, .. })), "the drag is released");
        let mut events = screen.to(AT + Vec2::new(0.0, 20.0));
        events.extend(screen.frame(vec![Screen::touch(2, TouchPhase::Move, other + Vec2::new(0.0, 20.0))]));
        assert_eq!(scrolled(&events), Vec2::new(0.0, 20.0));
    }

    /// A touch the system cancels leaves no press, no drag and no scroll behind.
    #[test]
    fn a_cancelled_touch_ends_what_it_began() {
        let cancel = |screen: &mut Screen, at: Pos2| screen.frame(vec![Screen::touch(1, TouchPhase::Cancel, at), Event::PointerGone]);
        let mut resting = Screen::new(Finger::Scrolls);
        resting.down(AT);
        cancel(&mut resting, AT);
        let mut events = Vec::new();
        for _ in 0..40 {
            events.extend(resting.frame(Vec::new()));
        }
        assert_eq!(presses(&events), 0, "no press after the rest");

        let mut scrolling = Screen::new(Finger::Scrolls);
        scrolling.down(AT);
        scrolling.to(AT - Vec2::new(0.0, 40.0));
        cancel(&mut scrolling, AT - Vec2::new(0.0, 40.0));
        assert!(!scrolling.touch.runs(), "no glide");
        assert_eq!(scrolled(&scrolling.frame(vec![Event::PointerMoved(AT)])), Vec2::ZERO);

        let mut dragging = Screen::new(Finger::Drags);
        dragging.down(AT);
        dragging.to(AT + Vec2::new(0.0, 50.0));
        let events = cancel(&mut dragging, AT + Vec2::new(0.0, 50.0));
        assert!(events.iter().any(|event| matches!(event, Event::PointerButton { pressed: false, .. })), "the drag is released");
    }

    #[test]
    fn two_fingers_pan_by_their_middle() {
        let mut screen = Screen::new(Finger::Scrolls);
        screen.down(AT);
        let other = AT + Vec2::new(100.0, 0.0);
        screen.frame(vec![Screen::touch(2, TouchPhase::Start, other)]);
        let mut events = screen.to(AT + Vec2::new(0.0, 20.0));
        events.extend(screen.frame(vec![Screen::touch(2, TouchPhase::Move, other + Vec2::new(0.0, 20.0))]));
        assert_eq!(scrolled(&events), Vec2::new(0.0, 20.0));
        assert_eq!(presses(&events), 0);
    }
}
