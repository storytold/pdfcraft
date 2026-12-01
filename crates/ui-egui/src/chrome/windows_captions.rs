//! PdfCraft's round Windows caption buttons. The shared shell supplies the move band and
//! resize edges, and reads these buttons' exclusive caption roles for the native hit test.

use craft::behavior::{Metrics, PartKey, Sense};
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PartsCx, Props as _, Role, Show as _};
use craft::ui::runtime::windows::{WindowAction, WindowHost, os_of};
use craft::ui::shell::{Caption, WindowHit};
use craft::ui::style::{ComponentStyle, StyleCx};
use craft::window::Layout;
use craft::window::policy::{CaptionFamily, Frame};
use egui::{Color32, Pos2, Rect, Response, Stroke, Vec2};

const BUTTON: f32 = 24.0;
const PART: PartKey = PartKey::new("button");

/// Use our buttons for the standard Windows frame. A caller's alternate caption layout or
/// family stays under the shell's control. Keep the integrated frame for its move and resize policy.
pub(super) fn custom_frame(ctx: &egui::Context) -> Option<Frame> {
    if os_of(ctx) != craft::host::target::Os::Windows {
        return None;
    }
    let Frame::Integrated(mut captions) = WindowHost::of(ctx).frame() else {
        return None;
    };
    if captions.family != CaptionFamily::Windows || captions.layout != Layout::default() {
        return None;
    }
    captions.layout.right.clear();
    Some(Frame::Integrated(captions))
}

/// Draw the three captions and return the Close request to the app's unsaved-document prompt.
pub(super) fn show(ui: &mut egui::Ui) -> bool {
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let mut close = false;
    for (caption, label) in [
        (Caption::Minimize, tl!("Minimize")),
        (Caption::Maximize, if maximized { tl!("Restore") } else { tl!("Maximize") }),
        (Caption::Close, tl!("Close")),
    ] {
        let (_, rect) = ui.allocate_space(Vec2::splat(BUTTON));
        let response = ui.push_id(caption, |ui| Control { common: Common::new(), caption }.label(label).tooltip(label).show_at(ui, rect)).inner;
        paint(ui.painter(), response.rect, caption, maximized, ui.visuals().text_color(), &response);
        if response.clicked() {
            let action = match caption {
                Caption::Minimize => WindowAction::Minimize,
                Caption::Maximize => WindowAction::SetMaximized(!maximized),
                Caption::Close => {
                    close = true;
                    continue;
                }
                _ => continue,
            };
            WindowHost::of(ui.ctx()).act(ui.ctx().viewport_id(), action);
        }
    }
    close
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
struct ControlStyle {
    #[style(metrics)]
    metrics: Metrics,
}

#[derive(Component)]
#[component(unregistered)]
struct Control {
    #[common]
    common: Common,
    caption: Caption,
}

impl Component for Control {
    const ROLE: Role = Role::BUTTON;
    const STOPS: bool = false;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = ControlStyle;
    type Output = Response;

    fn style(_: &StyleCx<'_>, _: ControlStyleKey) -> ControlStyle {
        ControlStyle { metrics: Metrics::new().min_size(Vec2::splat(BUTTON)) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::HOVER
    }

    fn parts(&mut self, rect: Rect, cx: &mut PartsCx<'_, Self>) {
        cx.part(PART, rect)
            .sense(Sense::CLICK)
            .pointer_only("the window command follows the platform's caption behaviour")
            .exclusive(WindowHit::Caption(self.caption));
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// The colour a button takes under the pointer: macOS's yellow, green and red, a little darker
/// while pressed.
fn fill_color(button: Caption, pressed: bool) -> Color32 {
    let base = match button {
        Caption::Minimize => Color32::from_rgb(0xFE, 0xBC, 0x2E),
        Caption::Maximize => Color32::from_rgb(0x28, 0xC8, 0x40),
        _ => Color32::from_rgb(0xFF, 0x5F, 0x57),
    };
    if pressed { base.gamma_multiply(0.75) } else { base }
}

/// A round caption button with a coloured hover and a dark glyph while the button is lit.
fn paint(painter: &egui::Painter, rect: Rect, button: Caption, maximized: bool, text: Color32, response: &egui::Response) {
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();
    let lit = hovered || pressed;
    if lit {
        let fill = fill_color(button, pressed);
        painter.circle_filled(rect.center(), BUTTON / 2.0, fill);
    } else {
        painter.circle_filled(rect.center(), BUTTON / 2.0, text.gamma_multiply(0.10));
    }
    if response.has_focus() {
        painter.circle_stroke(rect.center(), BUTTON / 2.0 - 0.5, Stroke::new(1.0, text));
    }
    let stroke = Stroke::new(1.25, if lit { Color32::from_black_alpha(190) } else { text });
    // The glyph's 16-point square, its corners on pixel centres so lines stay crisp.
    let c = rect.center();
    let at = |x: f32, y: f32| Pos2::new((c.x - 8.0 + x).round() + 0.5, (c.y - 8.0 + y).round() + 0.5);
    match button {
        Caption::Minimize => {
            painter.line_segment([at(4.0, 7.5), at(11.0, 7.5)], stroke);
        }
        Caption::Maximize if maximized => {
            // Restore: a smaller window in front of another.
            painter.rect_stroke(Rect::from_two_pos(at(4.0, 6.0), at(10.0, 12.0)), 1.0, stroke, egui::StrokeKind::Middle);
            painter.line_segment([at(6.0, 6.0), at(6.0, 4.0)], stroke);
            painter.line_segment([at(6.0, 4.0), at(12.0, 4.0)], stroke);
            painter.line_segment([at(12.0, 4.0), at(12.0, 10.0)], stroke);
            painter.line_segment([at(12.0, 10.0), at(10.0, 10.0)], stroke);
        }
        Caption::Maximize => {
            painter.rect_stroke(Rect::from_two_pos(at(4.0, 4.0), at(11.0, 11.0)), 1.0, stroke, egui::StrokeKind::Middle);
        }
        _ => {
            painter.line_segment([at(4.0, 4.0), at(11.0, 11.0)], stroke);
            painter.line_segment([at(11.0, 4.0), at(4.0, 11.0)], stroke);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_captions_have_distinct_hover_colours_and_darker_pressed_colours() {
        for (caption, expected) in [
            (Caption::Minimize, Color32::from_rgb(0xFE, 0xBC, 0x2E)),
            (Caption::Maximize, Color32::from_rgb(0x28, 0xC8, 0x40)),
            (Caption::Close, Color32::from_rgb(0xFF, 0x5F, 0x57)),
        ] {
            assert_eq!(fill_color(caption, false), expected);
            assert_eq!(fill_color(caption, true), expected.gamma_multiply(0.75));
        }
    }
}
