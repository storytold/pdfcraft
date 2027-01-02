//! The bar beside text that was just selected in the conversation: ask about it in a side chat, or quote it here.

use craft::ui::runtime::access::{Politeness, announce};
use egui::text_selection::LabelSelectionState;
use egui::{Align2, CornerRadius, Id, Pos2, Rect, Ui, pos2, vec2};

use super::face::Colors;
use super::panel::Act;
use super::store::{ChatTab, Side};
use super::transcript::text_button;
use super::{context, context::Chip};
use crate::PdfCraftApp;

const HEIGHT: f32 = 30.0;
/// The room between the bar and the line the selection starts or ends on, from the pointer.
const AWAY: f32 = 16.0;

/// The open bar.
pub struct Bar {
    /// What was selected.
    text: String,
    at: Pos2,
    /// Whether it is above the selection; it is below when there is no room.
    above: bool,
    /// Where it was drawn.
    rect: Rect,
}

/// Notes the text egui says was selected, which it says at the end of a pass, to whoever shows the window.
#[derive(Default)]
struct Watch(Option<String>);

impl egui::Plugin for Watch {
    fn debug_name(&self) -> &'static str {
        "claude selection"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let settled = ui.ctx().output(|out| {
            out.commands
                .iter()
                .rev()
                .find_map(|cmd| if let egui::OutputCommand::TextSelectionSettled(text) = cmd { Some(text.clone()) } else { None })
        });
        if settled.is_some() {
            self.0 = settled;
            ui.ctx().request_repaint();
        }
    }
}

impl PdfCraftApp {
    /// Opens the bar for text selected in the conversation, which is in `talk`, closes it, and draws it.
    pub(super) fn claude_bar(&mut self, ui: &Ui, talk: Rect, acts: &mut Vec<Act>) {
        let ctx = ui.ctx();
        let (pressed, pointer, scrolled) =
            ui.input(|i| (i.pointer.primary_pressed(), i.pointer.interact_pos(), i.smooth_scroll_delta() != egui::Vec2::ZERO));
        if let Some(at) = pointer {
            if pressed && !self.claude.bar.as_ref().is_some_and(|bar| bar.rect.contains(at)) {
                self.claude.bar = None;
                self.claude.pressed = (talk.contains(at) && ctx.layer_id_at(at) == Some(ui.layer_id())).then_some(at);
            }
            if scrolled && talk.contains(at) {
                self.claude.bar = None;
            }
        }
        let settled = ctx.plugin_or_default::<Watch>().lock().0.take();
        // A text field reports its selection too; only that of labels is of the conversation.
        let of_labels = ctx.plugin::<LabelSelectionState>().lock().has_selection();
        if let Some(text) = settled.filter(|text| of_labels && !text.trim().is_empty())
            && let (Some(from), Some(to)) = (self.claude.pressed.take(), pointer)
        {
            let (top, bottom) = (from.y.min(to.y) - AWAY, from.y.max(to.y) + AWAY);
            let above = top - HEIGHT - 12.0 >= talk.top();
            let at = pos2(to.x, if above { top } else { bottom });
            self.claude.bar = Some(Bar { text, at, above, rect: Rect::NOTHING });
            announce(ctx, tl!("Ask about the selected text in a side chat, or quote it").to_owned(), Politeness::Polite);
        }
        let Some(bar) = &mut self.claude.bar else { return };
        let c = Colors::of(ui);
        let shown = egui::Area::new(Id::unique("claude-selection-bar"))
            .order(egui::Order::Foreground)
            .pivot(if bar.above { Align2::CENTER_BOTTOM } else { Align2::CENTER_TOP })
            .fixed_pos(bar.at)
            .constrain_to(talk.shrink(4.0))
            .fade_in(false)
            .role(egui::accesskit::Role::Toolbar)
            .accessible_name(tl!("Selected text"))
            .show(ctx, |ui| {
                let shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: c.shadow };
                let card = egui::Frame::new().fill(c.raised).stroke(egui::Stroke::new(1.0, c.border)).inner_margin(3.0).shadow(shadow);
                card.corner_radius(CornerRadius::same(c.radius as u8 + 2)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        if text_button(ui, tl!("Ask in side chat"), c.text, super::face::Look::Ghost, HEIGHT, 11.0, true) {
                            acts.push(Act::SideChat);
                        }
                        let (_, line) = ui.allocate_space(vec2(1.0, HEIGHT));
                        ui.painter().rect_filled(line.shrink2(vec2(0.0, 7.0)), 0.0, c.border);
                        if text_button(ui, tl!("Quote"), c.text, super::face::Look::Ghost, HEIGHT, 11.0, true) {
                            acts.push(Act::Quote);
                        }
                    });
                });
            });
        bar.rect = shown.response.rect;
    }

    /// The selected text, once: the bar closes and the selection goes.
    fn claude_take_selected(&mut self, ctx: &egui::Context) -> Option<Chip> {
        let quote = self.claude.bar.take()?.text;
        ctx.plugin::<LabelSelectionState>().lock().clear_selection();
        Some(Chip::Said { quote: quote.trim().to_owned() })
    }

    /// Adds the selected text to the next question of this chat.
    pub(super) fn claude_quote(&mut self, ctx: &egui::Context) {
        if let Some(chip) = self.claude_take_selected(ctx) {
            self.claude_add_chip(chip);
        }
    }

    /// Opens a chat that goes on from this one, about the selected text. This one stays as it is.
    pub(super) fn claude_side_chat(&mut self, ctx: &egui::Context) {
        let Some(chip) = self.claude_take_selected(ctx) else { return };
        let tab = &self.claude.chats.tabs[self.claude.chats.active];
        let recap = tab.side.as_ref().map(|s| s.recap.clone()).unwrap_or_default() + &context::recap(&tab.turns);
        // With the document the chat is about, so that the pages Claude names there can be opened.
        let doc = tab.turns.iter().rev().flat_map(|t| &t.chips).find(|c| matches!(c, Chip::ThisDoc { .. })).cloned();
        let side = Side { title: super::menus::title_of(tab), from: tab.end(), recap };
        self.claude_open_chat(ChatTab {
            from: side.from.clone(),
            pending: doc.into_iter().chain([chip]).collect(),
            side: Some(side),
            ..Default::default()
        });
    }
}
