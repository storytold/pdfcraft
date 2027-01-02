//! The panel's own controls: a hit surface with the theme's states, focus ring, name and keys, and the icon drawn on
//! it. The panel lays out its text itself, at sizes the framework's buttons don't come in.

use craft::behavior::{IconId, Input, Metrics, NavMove, Sense};
use craft::theme::{Stateful, States};
use craft::ui::contract::{Access, Common, Component, Cx, Focus as _, MeasureCx, NoValue, Outcome, PaintUi, Props as _, Role, Show as _, clicked};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::{KeepKeys, KeyUse};
use craft::ui::style::{ComponentStyle, FocusLook, StyleColor, StyleCx, SurfaceLook};
use egui::text::LayoutJob;
use egui::{Color32, CornerRadius, FontId, Galley, Rect, Response, Ui, Vec2, vec2};
use std::sync::Arc;

use super::markdown::colour;

/// How a face looks at rest, under the pointer and when chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Look {
    /// Nothing at rest: icon buttons and menu rows.
    Ghost,
    /// A row whose choice the caller marks: nothing at rest, chosen or not.
    Choice,
    /// The caller has painted everything there is to see.
    Bare,
    /// A bordered box.
    Outlined,
    /// One part of a segmented control.
    Segment,
    /// The round Send button.
    Send,
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(super) struct FaceStyle {
    #[style(metrics)]
    metrics: Metrics,
    #[style(surface)]
    surface: SurfaceLook,
    #[style(focus)]
    focus: FocusLook,
}

/// What a face reports.
#[derive(Debug)]
pub(super) struct FaceOutput {
    pub response: Response,
    /// Up (-1) and Down (+1) pressed on a menu row.
    pub moved: isize,
}

impl FaceOutput {
    pub fn clicked(&self) -> bool {
        clicked(&self.response)
    }
}

impl Outcome for FaceOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

#[derive(craft::ui::contract::Component)]
#[component(unregistered)]
pub(super) struct Face {
    #[common]
    common: Common,
    #[style_key]
    look: Look,
    role: Role,
    /// The label is written on the face; otherwise it is the tooltip too.
    written: bool,
    /// Up and Down go to the menu around the face.
    menu: bool,
    moved: isize,
}

impl Face {
    pub fn new(look: Look, label: impl Into<String>) -> Self {
        Face { common: Common::new(), look, role: Role::BUTTON, written: false, menu: false, moved: 0 }.label(label.into())
    }

    /// The caller writes the label on the face.
    pub fn written(mut self) -> Self {
        self.written = true;
        self
    }

    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    /// A row of a menu.
    pub fn menu_row(mut self, role: Role) -> Self {
        (self.menu, self.written, self.role) = (true, true, role);
        self
    }
}

impl Component for Face {
    const ROLE: Role = Role::BUTTON;
    const ALT_ROLES: &'static [Role] = &[Role::LINK, Role::MENU_ITEM, Role::MENU_ITEM_RADIO, Role::RADIO_BUTTON];
    const PARTS: bool = false;
    const OVERLAYS: bool = false;
    type Style = FaceStyle;
    type Output = FaceOutput;

    fn keys(&self) -> KeyUse {
        let keys = KeyUse::of(Input::Pointer);
        if self.menu { keys.with_keep(KeepKeys::BlockArrows).with_moves() } else { keys }
    }

    fn shows_label(&self) -> bool {
        self.written
    }

    fn style(cx: &StyleCx<'_>, key: FaceStyleKey) -> FaceStyle {
        let c = &cx.tokens.color;
        let radius = &cx.tokens.shape.radius;
        let round = |r: f32| CornerRadius::same(r.round().clamp(0.0, 255.0) as u8);
        let none = cx.color(craft::theme::Rgba([0, 0, 0, 0]));
        let (hover, pressed, selected) = (cx.color(c.state.hover), cx.color(c.state.pressed), cx.color(c.state.selected));
        let ghost = Stateful::new(none).off(States::new(none, hover, pressed, none)).on(States::new(selected, selected, pressed, selected));
        let surface = match key.look {
            Look::Bare => SurfaceLook::new(Stateful::new(none)).radius(round(radius.sm)),
            Look::Ghost => SurfaceLook::new(ghost).radius(round(radius.control)),
            Look::Choice => {
                let plain = States::new(none, hover, pressed, none);
                SurfaceLook::new(Stateful::new(none).off(plain).on(plain)).radius(round(radius.control))
            }
            Look::Outlined => {
                let border = Stateful::new(cx.color(c.line.border));
                SurfaceLook::new(ghost).radius(round(radius.surface)).border(border, 1.0)
            }
            Look::Segment => {
                let strong = cx.color(c.accent.fill);
                let fill = Stateful::new(none).off(States::new(none, hover, pressed, none)).on(States::new(strong, strong, strong, strong));
                SurfaceLook::new(fill).radius(round(radius.control - 1.0))
            }
            Look::Send => {
                let strong = cx.color(c.accent.fill);
                SurfaceLook::new(Stateful::new(strong).off(States::new(strong, strong, strong, pressed))).radius(CornerRadius::same(255))
            }
        };
        FaceStyle { metrics: Metrics::new(), surface, focus: cx.focus_look() }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::CLICK | Sense::FOCUS
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        if self.menu {
            // The parts of a segmented control lie side by side.
            let sideways = self.look == Look::Segment;
            let mine = |step: NavMove| matches!(step, NavMove::Up | NavMove::Down) || sideways && matches!(step, NavMove::Back | NavMove::Forward);
            while let Some((step, _)) = cx.intents().take_move_where(|step, _| mine(step)) {
                self.moved += if matches!(step, NavMove::Up | NavMove::Back) { -1 } else { 1 };
            }
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        if self.role != Self::ROLE {
            access.role(self.role);
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> FaceOutput {
        FaceOutput { response: cx.response.clone(), moved: self.moved }
    }
}

/// The panel's icons, by the names the catalogue or `crate::icons` has for them.
pub(super) mod icons {
    use craft::behavior::IconId;

    pub const AGAIN: IconId = IconId::new("refresh");
    pub const CHECK: IconId = IconId::new("check");
    pub const CHEVRON: IconId = IconId::new("chevron_down");
    pub const CLIP: IconId = IconId::new("paperclip");
    pub const CLOSE: IconId = IconId::new("close");
    pub const COPY: IconId = IconId::new("copy");
    pub const CROP: IconId = IconId::new("crop");
    pub const DOCUMENT: IconId = IconId::new("file-text");
    pub const EDIT: IconId = IconId::new("pencil");
    pub const FILE: IconId = IconId::new("file");
    pub const FILES: IconId = IconId::new("files");
    pub const FOLDER: IconId = IconId::new("folder");
    pub const LINES: IconId = IconId::new("align_left");
    pub const PLUS: IconId = IconId::new("plus");
    pub const QUOTE: IconId = IconId::new("message-square-quote");
    pub const REWIND: IconId = IconId::new("rotate_ccw");
}

/// The colour an icon takes from the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Ink {
    Muted,
    Faint,
    Accent,
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(super) struct GlyphStyle {
    #[style(metrics)]
    metrics: Metrics,
    ink: StyleColor,
}

/// An icon that is part of something named elsewhere, so it has no name of its own.
#[derive(craft::ui::contract::Component)]
#[component(unregistered)]
struct Glyph {
    #[common]
    common: Common,
    #[style_key]
    ink: Ink,
    icon: IconId,
}

impl Component for Glyph {
    const ROLE: Role = Role::IMAGE;
    const ALT_ROLES: &'static [Role] = &[Role::None];
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    const SHOWS_LABEL: bool = false;
    type Style = GlyphStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, key: GlyphStyleKey) -> GlyphStyle {
        let c = &cx.tokens.color;
        let ink = match key.ink {
            Ink::Muted => c.text.muted,
            Ink::Faint => c.text.faint,
            Ink::Accent => c.accent.text,
        };
        GlyphStyle { metrics: Metrics::new(), ink: cx.color(ink) }
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        ui.draw().icon(cx.rect, &IconSpec::svg(self.icon.clone()).color(cx.style.ink));
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.role(Role::None);
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// Paints the icon `icon`, `size` points square, centred at the middle of `rect`.
pub(super) fn glyph(ui: &mut Ui, rect: Rect, icon: IconId, size: f32, ink: Ink) {
    Glyph { common: Common::new(), ink, icon }.show_at(ui, Rect::from_center_size(rect.center(), Vec2::splat(size)));
}

/// A button in `rect` that shows only an icon; its name is its tooltip.
pub(super) fn icon_button_at(ui: &mut Ui, rect: Rect, icon: IconId, label: &str, size: f32, enabled: bool) -> FaceOutput {
    let out = Face::new(Look::Ghost, label).enabled(enabled).id_salt(label).show_at(ui, rect);
    glyph(ui, rect, icon, size, if enabled { Ink::Muted } else { Ink::Faint });
    out
}

/// Paints the up arrow of Send, which no icon set here has.
pub(super) fn arrow_up(ui: &Ui, center: egui::Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x - 12.0, y - 12.0) * (size / 24.0);
    let stroke = egui::Stroke::new(size / 12.0, color);
    ui.painter().line_segment([at(12.0, 19.0), at(12.0, 5.0)], stroke);
    ui.painter().add(egui::Shape::line(vec![at(5.0, 12.0), at(12.0, 5.0), at(19.0, 12.0)], stroke));
}

/// The panel's colours, from the theme.
#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub on_strong: Color32,
    /// Bubbles, chips and tracks.
    pub fill: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub border: Color32,
    pub mark: Color32,
    pub focus: Color32,
    pub shadow: Color32,
    pub bad: Color32,
    pub bad_fill: Color32,
    pub radius: f32,
}

impl Colors {
    pub fn of(ui: &Ui) -> Self {
        let tokens = Env::of(ui).tokens.clone();
        let c = &tokens.color;
        Colors {
            text: colour(c.text.normal.0),
            muted: colour(c.text.muted.0),
            faint: colour(c.text.faint.0),
            accent: colour(c.accent.text.0),
            on_strong: colour(c.text.on_accent_fill.0),
            fill: colour(c.surface.background.0),
            panel: colour(c.surface.panel.0),
            raised: colour(c.surface.raised.0),
            border: colour(c.line.border.0),
            mark: colour(c.line.mark.0),
            focus: colour(c.line.focus.0),
            shadow: colour(c.surface.shadow.0),
            bad: colour(c.status.bad.text.0),
            bad_fill: colour(c.status.bad.soft.0),
            radius: tokens.shape.radius.surface,
        }
    }
}

/// `text` laid out at most `width` wide and `rows` high, cut with an ellipsis.
pub(super) fn cut(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32, rows: usize) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width.max(0.0));
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// Paints `galley` with its left edge at `x`, centred on the height `y`.
pub(super) fn text_at(ui: &Ui, x: f32, y: f32, galley: Arc<Galley>) {
    let at = egui::pos2(x, y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, Color32::PLACEHOLDER);
}

pub(super) fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}
