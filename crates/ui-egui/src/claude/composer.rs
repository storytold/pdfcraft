//! The input under the conversation: what goes with the question, its text, and the row of controls.
//!
//! It is laid out from the bottom up at heights worked out before anything is drawn, so the row of controls is there
//! however much is typed or added.

use craft::ui::contract::{Props as _, Show as _};
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::{self, FocusTarget};
use egui::{Align2, Color32, CornerRadius, Key, Modifiers, Rect, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};

use super::context::Chip;
use super::draft::{Pasted, Picture, take_broken};
use super::face::{Colors, Face, Ink, Look, arrow_up, cut, glyph, icon_button_at, icons, regular, text_at};
use super::field::Prompt;
use super::mention;
use super::menus::{self, Menu};
use super::panel::{Act, input_id};
use super::pictures;
use crate::PdfCraftApp;
use crate::i18n::fmt;

const PAD: f32 = 10.0;
const GAP: f32 = 10.0;
/// The row of controls, and each control in it.
const ROW: f32 = 30.0;
const CHIP: f32 = 28.0;
const CHIP_GAP: f32 = 6.0;
/// The most the text grows to before it scrolls.
const TEXT_MAX: f32 = 160.0;

/// Where a chip goes in the wrapped rows, from their top left.
fn wrap(widths: &[f32], room: f32) -> Vec<egui::Pos2> {
    let (mut x, mut y) = (0.0, 0.0);
    widths
        .iter()
        .map(|w| {
            if x > 0.0 && x + w > room {
                (x, y) = (0.0, y + CHIP + CHIP_GAP);
            }
            let at = pos2(x, y);
            x += w + CHIP_GAP;
            at
        })
        .collect()
}

/// The input's parts, top to bottom.
pub(super) struct Layout {
    pub field: Rect,
    chips: Rect,
    text: Rect,
    row: Rect,
    places: Vec<Rect>,
    /// The pictures in the text; their chips come after the others.
    pictures: Vec<Picture>,
}

/// What a text field with pictures in it reports.
pub(super) struct DraftOut {
    pub submitted: bool,
    pub escaped: bool,
    pub tab: Option<bool>,
    pub caret: Option<usize>,
}

/// Shows the text field `field` makes of `text`, which takes pictures. Escape leaves the text as it was, for the caller to
/// act on; a key that deletes one character of a marker takes all of it.
pub(super) fn draft_field<'a>(
    ui: &mut Ui,
    rect: Rect,
    text: &'a mut String,
    pasted: &'a mut Pasted,
    caret: Option<usize>,
    field: impl for<'b> FnOnce(&'b mut String) -> Prompt<'b>,
) -> DraftOut {
    let kept = text.clone();
    let out = field(text).caret(caret).pictures(pasted).show_at(ui, rect);
    let mut out = DraftOut { submitted: out.submitted, escaped: out.escaped, tab: out.tab, caret: out.caret };
    if out.escaped {
        text.clone_from(&kept);
    }
    if let Some(at) = take_broken(&kept, text, &pasted.all) {
        out.caret = Some(at);
        ui.ctx().request_repaint();
    }
    out
}

impl PdfCraftApp {
    /// Lays the input out at the bottom of `rest`, what is left of the panel under its header.
    pub(super) fn claude_composer_layout(&self, ui: &Ui, rest: Rect) -> Layout {
        let pending = &self.claude.chats.tabs[self.claude.chats.active].pending;
        let width = rest.width() - 24.0 - 2.0 * PAD;
        let label_room = width - 52.0;
        let mut widths: Vec<f32> =
            pending.iter().map(|c| cut(ui, &c.label(), regular(12.5), Color32::PLACEHOLDER, label_room, 1).size().x + 52.0).collect();
        let pictures = self.claude.pasted.in_text(&self.claude.input);
        widths.extend(pictures.iter().map(|p| pictures::chip_width(ui, p)));
        let places: Vec<Rect> = wrap(&widths, width).iter().zip(&widths).map(|(at, w)| Rect::from_min_size(*at, vec2(*w, CHIP))).collect();
        let body = Env::of(ui).tokens.typography.body;
        let line = body.line_height;
        let typed = ui.fonts_mut(|f| f.layout(self.claude.input.clone(), regular(body.size), Color32::PLACEHOLDER, width)).rows.len() as f32 * line;
        let rows = |n: f32| n * CHIP + (n - 1.0) * CHIP_GAP;
        let wanted = places.last().map_or(0.0, |r| r.bottom()).min(rows(3.0));
        // What the chips and the text can share; the row of controls and the edges come first.
        let room = (rest.height() - 12.0 - 2.0 * PAD - ROW - GAP).max(2.0 * line);
        let chips = if places.is_empty() { 0.0 } else { wanted.min((room - GAP - 2.0 * line).max(0.0)) };
        let above = if chips > 0.0 { chips + GAP } else { 0.0 };
        let text = typed.max(2.0 * line).min(TEXT_MAX).min(room - above);

        let left = rest.left() + 12.0;
        let bottom = rest.bottom() - 12.0;
        let height = 2.0 * PAD + above + text + GAP + ROW;
        let field = Rect::from_min_max(pos2(left, bottom - height), pos2(rest.right() - 12.0, bottom));
        let inner = field.shrink(PAD);
        let row = Rect::from_min_max(pos2(inner.left(), inner.bottom() - ROW), inner.max);
        let text = Rect::from_min_max(pos2(inner.left(), row.top() - GAP - text), pos2(inner.right(), row.top() - GAP));
        let chips = Rect::from_min_size(inner.min, vec2(inner.width(), chips));
        Layout { field, chips, text, row, places, pictures }
    }

    pub(super) fn claude_composer(&mut self, ui: &mut Ui, layout: &Layout, panel: Rect, acts: &mut Vec<Act>) {
        let c = Colors::of(ui);
        let focused = has_focus(ui.ctx());
        let round = CornerRadius::same((c.radius * 1.5) as u8);
        let edge = if focused { Stroke::new(2.0, c.focus) } else { Stroke::new(1.0, c.mark) };
        ui.painter().rect(layout.field, round, c.panel, edge, StrokeKind::Outside);

        self.claude_composer_chips(ui, layout, acts);
        let send = self.claude_composer_text(ui, layout.text, acts);
        let (add, model) = self.claude_composer_row(ui, layout.row, send, acts);
        // The shell may lay its body out once before it draws it; a popover is in a layer of its own and would show twice.
        if ui.is_sizing_pass() {
            return;
        }
        match self.claude.menu {
            Some(Menu::Mention) => menus::mention(self, ui, panel, layout.field, acts),
            Some(Menu::Add) => menus::add(self, ui, panel, layout.field, add, acts),
            Some(Menu::Model) => menus::model(self, ui, panel, layout.field, model, acts),
            Some(Menu::Chats) | None => {}
        }
    }

    fn claude_composer_chips(&self, ui: &mut Ui, layout: &Layout, acts: &mut Vec<Act>) {
        let c = Colors::of(ui);
        let pending = &self.claude.chats.tabs[self.claude.chats.active].pending;
        if layout.places.is_empty() {
            return;
        }
        let mut area = ui.new_child(UiBuilder::new().id_salt("claude chips").max_rect(layout.chips));
        egui::ScrollArea::vertical().max_height(layout.chips.height()).min_scrolled_height(0.0).show(&mut area, |ui| {
            let height = layout.places.last().map_or(0.0, |r| r.bottom());
            let (_, all) = ui.allocate_space(vec2(layout.chips.width(), height));
            for (i, (chip, place)) in pending.iter().zip(&layout.places).enumerate() {
                let rect = place.translate(all.min.to_vec2());
                ui.painter().rect_filled(rect, CornerRadius::same(6), c.fill);
                let name = chip.label();
                let label = cut(ui, &name, regular(12.5), c.text, rect.width() - 52.0, 1);
                let elided = label.elided;
                let icon = Rect::from_min_size(rect.min + vec2(8.0, 0.0), vec2(14.0, CHIP));
                if chip.ready() {
                    glyph(ui, icon, chip.icon(), 14.0, Ink::Muted);
                } else {
                    let spinner = egui::Spinner::new().size(12.0).color(c.muted);
                    ui.put(Rect::from_center_size(icon.center(), Vec2::splat(12.0)), spinner);
                }
                text_at(ui, rect.left() + 28.0, rect.center().y, label);
                let body = ui.interact(rect.with_max_x(rect.right() - 26.0), ui.scope_id().with(("claude chip", i)), egui::Sense::hover());
                body.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name.clone()));
                if elided {
                    body.on_hover_text(name.clone());
                }
                let remove = Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), Vec2::splat(24.0));
                let name = fmt(tl!("Remove {name}"), &[("name", &name)]);
                if ui.push_id(i, |ui| icon_button_at(ui, remove, icons::CLOSE, &name, 12.0, true)).inner.clicked() {
                    acts.push(Act::Remove(i));
                }
            }
            for (picture, place) in layout.pictures.iter().zip(layout.places.iter().skip(pending.len())) {
                if pictures::chip(ui, place.translate(all.min.to_vec2()), picture, &mut self.claude.textures.borrow_mut()) {
                    acts.push(Act::RemovePicture(picture.n));
                }
            }
        });
    }

    /// The text field. Returns whether Enter asked to send.
    fn claude_composer_text(&mut self, ui: &mut Ui, rect: Rect, acts: &mut Vec<Act>) -> bool {
        let mention = self.claude.menu == Some(Menu::Mention);
        if mention && !ui.is_sizing_pass() {
            self.claude_mention_arrows(ui);
        }
        let hint = match self.active_doc_name() {
            Some(name) => fmt(tl!("Ask about {file}"), &[("file", &name)]),
            None => tl!("Ask Claude").to_owned(),
        };
        let caret = self.claude.caret;
        let kept = self.claude.input.clone();
        let out = draft_field(ui, rect, &mut self.claude.input, &mut self.claude.pasted, caret, |text| {
            Prompt::new(tl!("Ask Claude"), text, hint).keep_tab(mention).id(input_id())
        });
        // Escape gives up a field's edit; here it closes a menu or stops an answer, and what was typed stays.
        if out.escaped {
            self.claude.escaped = true;
        }
        if self.claude.input != kept {
            self.claude.send_when_ready = false;
        }
        self.claude.caret = out.caret.or(caret);
        self.claude_follow_mention(has_focus(ui.ctx()));
        if !(out.submitted || out.tab == Some(true)) {
            return false;
        }
        let picked = self.claude_mention_at().filter(|_| mention).and_then(|(start, end, query)| {
            let mut found = self.claude_candidates(&query);
            let at = self.claude.mention.at.min(found.len().checked_sub(1)?);
            Some(Act::Pick(found.swap_remove(at), start, end))
        });
        acts.extend(picked);
        out.submitted && !mention
    }

    /// Opens the menu of an `@` word when the caret is in one, and closes it when it no longer is.
    fn claude_follow_mention(&mut self, focused: bool) {
        let Some((start, _, query)) = self.claude_mention_at() else {
            self.claude.mention.dismissed = None;
            if self.claude.menu == Some(Menu::Mention) {
                self.claude.menu = None;
            }
            return;
        };
        if focused && self.claude.menu.is_none() && self.claude.mention.dismissed != Some(start) {
            self.claude.menu = Some(Menu::Mention);
            self.claude.menu_opener = None;
            self.claude.mention.at = 0;
            self.claude.mention.folder = None;
        }
        if self.claude.mention.query != query {
            self.claude.mention.query = query;
            self.claude.mention.at = 0;
        }
        self.claude_read_folder();
    }

    /// The `@` word under the caret: where it starts and ends in the text, and what follows the `@`.
    pub(super) fn claude_mention_at(&self) -> Option<(usize, usize, String)> {
        let caret = self.claude.caret?;
        mention::query_at_caret(&self.claude.input, caret).map(|(start, query)| (start, caret, query.to_owned()))
    }

    /// Up and Down in the `@` menu, while the text keeps the focus.
    fn claude_mention_arrows(&mut self, ui: &Ui) {
        let Some((.., query)) = self.claude_mention_at() else { return };
        let found = self.claude_candidates(&query);
        let (up, down) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown)));
        if up == down || found.is_empty() {
            return;
        }
        let at = self.claude.mention.at.min(found.len() - 1);
        let next = if up { at + found.len() - 1 } else { at + 1 } % found.len();
        self.claude.mention.at = next;
        self.claude.mention.moved = true;
        announce(ui.ctx(), menus::candidate_label(&found[next]), Politeness::Polite);
    }

    /// The controls: what to add on the left, the model and Send on the right. Returns where the two
    /// that open a menu are.
    fn claude_composer_row(&self, ui: &mut Ui, row: Rect, enter: bool, acts: &mut Vec<Act>) -> (Rect, Rect) {
        let c = Colors::of(ui);
        let square = |x: f32| Rect::from_min_size(pos2(x, row.top()), Vec2::splat(ROW));
        let mut face = Face::new(Look::Ghost, tl!("Add files, folders or pages")).id_salt("claude add");
        if self.claude.menu == Some(Menu::Add) {
            // No tooltip next to the open menu.
            face = face.written();
        }
        let add = face.show_at(ui, square(row.left()));
        glyph(ui, square(row.left()), icons::PLUS, 18.0, Ink::Muted);
        if add.clicked() {
            acts.push(Act::Toggle(Menu::Add, add.response.id));
        }
        let send = square(row.right() - ROW);

        let (model, effort) = (self.claude.chats.model(), self.claude.chats.effort());
        let name = cut(ui, model.label(), regular(12.5), c.text, f32::INFINITY, 1);
        let level = cut(ui, effort.label(), regular(12.5), c.muted, f32::INFINITY, 1);
        let width = 8.0 + name.size().x + 6.0 + level.size().x + 4.0 + 12.0 + 8.0;
        let rect = Rect::from_min_max(pos2(send.left() - 6.0 - width, row.top()), pos2(send.left() - 6.0, row.bottom()));
        let label = fmt(tl!("Model and effort: {model}, {effort}"), &[("model", model.label()), ("effort", effort.label())]);
        let mut face = Face::new(Look::Ghost, label).written().id_salt("claude model");
        if self.claude.menu != Some(Menu::Model) {
            face = face.tooltip(tl!("Model and effort"));
        }
        let button = face.show_at(ui, rect);
        let menu_buttons = (square(row.left()), rect);
        if button.clicked() {
            acts.push(Act::Toggle(Menu::Model, button.response.id));
        }
        let x = rect.left() + 8.0;
        let after = x + name.size().x + 6.0;
        text_at(ui, x, row.center().y, name);
        glyph(ui, Rect::from_center_size(pos2(rect.right() - 14.0, row.center().y), Vec2::splat(12.0)), icons::CHEVRON, 12.0, Ink::Muted);
        text_at(ui, after, row.center().y, level);

        if self.claude.answering_here() {
            if Face::new(Look::Ghost, tl!("Stop answering (Esc)")).id_salt("claude stop").show_at(ui, send).clicked() {
                acts.push(Act::Stop);
            }
            ui.painter().rect_filled(Rect::from_center_size(send.center(), Vec2::splat(14.0)), CornerRadius::same(3), c.text);
            return menu_buttons;
        }
        let pending = &self.claude.chats.tabs[self.claude.chats.active].pending;
        let elsewhere = self.claude.running.is_some();
        let can_send = !elsewhere && pending.iter().all(Chip::ready) && (!pending.is_empty() || !self.claude.input.trim().is_empty());
        let mut face = Face::new(Look::Send, tl!("Send")).enabled(can_send).id_salt("claude send");
        if elsewhere {
            face = face.tooltip(tl!("Claude is answering in another chat"));
        }
        if face.show_at(ui, send).clicked() || (enter && can_send) {
            acts.push(Act::Send);
        }
        arrow_up(ui, send.center(), 16.0, if can_send { c.on_strong } else { c.faint });
        menu_buttons
    }
}

/// Whether the text has the keys.
pub(super) fn has_focus(ctx: &egui::Context) -> bool {
    focus::is_focused(ctx, input_id())
}

/// Gives the text the keys.
pub(super) fn focus_text(ctx: &egui::Context) {
    focus::request(ctx, FocusTarget::Id(input_id()));
}

/// Where a menu of the input goes: just above it, at its left or right edge.
pub(super) fn above(field: Rect, corner: Align2, width: f32) -> (Align2, egui::Pos2, f32) {
    let x = if corner == Align2::RIGHT_BOTTOM { field.right() } else { field.left() };
    (corner, pos2(x, field.top() - 6.0), width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_wrap_inside_the_room_and_a_wide_one_has_its_own_row() {
        let widths = [100.0, 100.0, 300.0, 50.0];
        let places = wrap(&widths, 300.0);
        assert_eq!(places[0].y, places[1].y);
        assert!(places[1].y < places[2].y && places[2].y < places[3].y);
        assert!(places.iter().zip(widths).all(|(at, w)| at.x + w <= 300.0));
    }
}
