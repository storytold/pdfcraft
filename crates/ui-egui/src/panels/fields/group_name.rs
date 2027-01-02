//! The name of a group in the Fields list with its collapse arrow right after it. A `ListRow` stands its own
//! disclosure before the row's icon, which would set a group's icon apart from the other fields' icons.

use craft::behavior::{Input, Metrics, Proposal, Sense};
use craft::ui::contract::{Bind, Common, Component, Cx, MeasureCx, NoValue, Outcome, PaintUi, Props as _, Role, Styled as _};
use craft::ui::controls::disclosure::Disclosure;
use craft::ui::primitives::{TextRun, Wrap};
use craft::ui::style::{ComponentStyle, Stateful, StyleCx, TextLook, TypeRole};
use egui::{Rect, Response, Vec2};

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
pub(super) struct GroupNameStyle {
    #[style(metrics)]
    metrics: Metrics,
    #[style(text)]
    text: TextLook,
    /// Between the name and the arrow.
    gap: f32,
    /// The side of the arrow.
    arrow: f32,
}

/// The `label_field` of a group's row: the row's label is its accessible name, and the arrow a button of its own.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(unregistered)]
pub(super) struct GroupName {
    #[common]
    common: Common,
    name: String,
    open: bool,
    pressed: bool,
}

pub(super) struct GroupNameOutput {
    response: Response,
    /// The arrow was pressed.
    pub(super) pressed: bool,
}

impl Outcome for GroupNameOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

impl GroupName {
    pub(super) fn new(name: &str, open: bool) -> Self {
        Self { common: Common::new(), name: name.to_owned(), open, pressed: false }
    }

    fn run(&self, role: TypeRole) -> TextRun<'_> {
        TextRun::new(&self.name).role(role).wrap(Wrap::Elide)
    }
}

impl Component for GroupName {
    const ROLE: Role = Role::None;
    const PARTS: bool = false;
    const OVERLAYS: bool = false;
    const INPUT: Input = Input::Display;
    type Style = GroupNameStyle;
    type Output = GroupNameOutput;

    fn style(cx: &StyleCx<'_>, _: GroupNameStyleKey) -> GroupNameStyle {
        let control = cx.control();
        GroupNameStyle {
            metrics: Metrics::new(),
            text: TextLook::new(TypeRole::Body, Stateful::new(cx.color(cx.tokens.color.text.normal))),
            gap: control.gap,
            arrow: Disclosure::side(control),
        }
    }

    fn measure(&mut self, cx: &MeasureCx<'_, Self>) -> Vec2 {
        let run = self.run(cx.style.text.role);
        let arrow = cx.style.gap + cx.style.arrow;
        let name = match cx.proposal {
            Proposal::Min => cx.least(&run).size(),
            _ => cx.layout_at(&run, cx.room.map_or(f32::INFINITY, |room| (room - arrow).max(0.0))).size(),
        };
        Vec2::new(name.x + arrow, name.y.max(cx.style.arrow))
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let (style, rect) = (cx.style, cx.content_rect);
        let run = self.run(style.text.role).color(cx.resolve(&style.text.color));
        let room = (rect.width() - style.gap - style.arrow).max(0.0);
        // A name too long for the row is cut, and the arrow stays in view after it.
        let width = ui.draw().layout(&run, room).size().x.min(room);
        let rtl = cx.flow.is_rtl();
        let (name_x, arrow_x) =
            if rtl { (rect.right() - room, rect.right() - width - style.gap - style.arrow) } else { (rect.left(), rect.left() + width + style.gap) };
        ui.draw().text(Rect::from_x_y_ranges(name_x..=name_x + room, rect.y_range()), &run);
        let arrow = Rect::from_center_size(egui::pos2(arrow_x + style.arrow / 2.0, rect.center().y), Vec2::splat(style.arrow));
        // Named for the group it opens, as the tab-order arrows name the field they move.
        let tip = if self.open { tl!("Collapse") } else { tl!("Expand") };
        let disclosure = Disclosure::new(Bind::given(self.open)).label(format!("{tip}: {}", self.name));
        self.pressed = ui.child("arrow", arrow, disclosure).response.changed();
    }

    fn finish(self, cx: Cx<'_, Self>) -> GroupNameOutput {
        GroupNameOutput { response: cx.response.clone(), pressed: self.pressed }
    }
}
