//! Going back to an earlier question: in a new chat (fork), in this one (rewind), or changed and sent at once (edit).

use craft::ui::contract::Props as _;
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::{self, FocusTarget};
use egui::{Color32, CornerRadius, Rect, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};

use super::composer::draft_field;
use super::context::Chip;
use super::draft::{Pasted, take_picture};
use super::face::{Colors, Look, cut, regular};
use super::field::Prompt;
use super::panel::Act;
use super::pictures::{self, Textures};
use super::store::{ChatTab, Turn};
use super::transcript::{button_width, text_button};
use crate::PdfCraftApp;
use crate::i18n::fmt;

/// A sent question that is being changed.
pub struct Editing {
    pub turn: usize,
    pub text: String,
    pub pasted: Pasted,
    caret: Option<usize>,
    /// The field has not been drawn yet. It takes the focus after that: typing isn't heard by one that had it before.
    fresh: bool,
}

/// What a fork or a rewind replaced.
pub struct Undo {
    /// What happened.
    line: String,
    was: Was,
    input: String,
    pasted: Pasted,
}

enum Was {
    /// The chat before it was rewound.
    Rewound(Box<ChatTab>),
    /// The chat the fork was made from.
    Forked(usize),
}

/// Takes question `turn` and all after it out of `chat`, whose next question then goes on from there. Returns the question.
fn back_to(chat: &mut ChatTab, turn: usize) -> Option<Turn> {
    let question = chat.turns.get(turn)?.clone();
    (chat.from, chat.session) = (chat.before(turn), None);
    chat.turns.truncate(turn);
    if turn == 0 {
        // Named after its first question.
        chat.title.clear();
    }
    Some(question)
}

/// The text field of the question being changed.
fn edit_id() -> egui::Id {
    egui::Id::unique("claude-edit-text")
}

impl PdfCraftApp {
    /// Puts a question back in the box, in place of what is there.
    fn claude_write_again(&mut self, turn: Turn) -> (String, Pasted) {
        let c = &mut self.claude;
        c.caret = Some(turn.question.len());
        c.send_when_ready = false;
        // What the question was about is known: the open document isn't offered on top.
        c.auto_doc.insert(c.chats.active);
        let pasted = Pasted { all: turn.images, ..Default::default() };
        (std::mem::replace(&mut c.input, turn.question), std::mem::replace(&mut c.pasted, pasted))
    }

    /// Goes back to before question `turn`, which can be changed and sent again.
    pub(super) fn claude_rewind(&mut self, turn: usize) {
        if self.claude.running.is_some() {
            return;
        }
        let chat = &mut self.claude.chats.tabs[self.claude.chats.active];
        let was = Box::new(chat.clone());
        let Some(question) = back_to(chat, turn) else { return };
        let waiting = std::mem::replace(&mut chat.pending, question.chips.clone());
        for chip in waiting {
            if !chat.pending.iter().any(|c| c.is_same(&chip)) {
                chat.pending.push(chip);
            }
        }
        let gone = (was.turns.len() - turn) as u64;
        let line = crate::i18n::trn(crate::i18n::current(), gone, "{n} question and its answer removed", "{n} questions and their answers removed");
        let (input, pasted) = self.claude_write_again(question);
        (self.claude.editing, self.claude.bar, self.claude.shown_turn) = (None, None, None);
        self.claude.undo = Some(Undo { line, was: Was::Rewound(was), input, pasted });
        self.claude_save();
    }

    /// Opens a chat with all that was said before question `turn`, which can be changed and sent there.
    pub(super) fn claude_fork(&mut self, turn: usize) {
        if self.claude.running.is_some() {
            return;
        }
        let from = self.claude.chats.active;
        let mut chat = self.claude.chats.tabs[from].clone();
        let Some(question) = back_to(&mut chat, turn) else { return };
        chat.pending.clone_from(&question.chips);
        if !chat.title.is_empty() {
            chat.title = fmt(tl!("{title} (fork)"), &[("title", &chat.title)]);
        }
        self.claude_open_chat(chat);
        let (input, pasted) = self.claude_write_again(question);
        if !input.trim().is_empty() {
            let line = tl!("Forked. The text you were writing was replaced").to_owned();
            self.claude.undo = Some(Undo { line, was: Was::Forked(from), input, pasted });
        }
    }

    /// Takes the last fork or rewind back.
    pub(super) fn claude_undo(&mut self) {
        let Some(undo) = self.claude.undo.take() else { return };
        let active = self.claude.chats.active;
        match undo.was {
            Was::Rewound(chat) => self.claude.chats.tabs[active] = *chat,
            Was::Forked(from) => {
                self.claude.chats.active = from;
                self.claude_drop_chat(active);
            }
        }
        self.claude.caret = Some(undo.input.len());
        (self.claude.input, self.claude.pasted) = (undo.input, undo.pasted);
        self.claude_save();
    }

    /// Makes question `turn` a text field.
    pub(super) fn claude_edit(&mut self, turn: usize) {
        let Some(asked) = self.claude.chats.tabs[self.claude.chats.active].turns.get(turn) else { return };
        let pasted = Pasted { all: asked.images.clone(), ..Default::default() };
        self.claude.editing = Some(Editing { turn, text: asked.question.clone(), caret: Some(asked.question.len()), pasted, fresh: true });
    }

    /// Sends the changed question in place of the old one and all that came after it.
    pub(super) fn claude_edit_save(&mut self) {
        if self.claude.running.is_some() {
            return;
        }
        let Some(editing) = self.claude.editing.take() else { return };
        let Some(turn) = back_to(&mut self.claude.chats.tabs[self.claude.chats.active], editing.turn) else { return };
        self.claude.shown_turn = None;
        let question = editing.text.trim().to_owned();
        let images = editing.pasted.in_text(&question);
        self.claude_start(turn.chips, question, images);
    }

    /// The line that offers Undo, in `rect`.
    pub(super) fn claude_undo_line(&self, ui: &mut Ui, rect: Rect, acts: &mut Vec<Act>) {
        let Some(undo) = &self.claude.undo else { return };
        let c = Colors::of(ui);
        let button = button_width(ui, tl!("Undo"), 8.0);
        let mut line = ui.new_child(UiBuilder::new().id_salt("claude undo").max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        line.spacing_mut().item_spacing.x = 4.0;
        let text = egui::RichText::new(&undo.line).font(regular(12.5)).color(c.muted);
        line.set_max_width(rect.width());
        line.scope(|ui| {
            ui.set_max_width(rect.width() - button - 4.0);
            ui.add(egui::Label::new(text).truncate().selectable(false));
        });
        if text_button(&mut line, tl!("Undo"), c.accent, Look::Ghost, rect.height(), 8.0, true) {
            acts.push(Act::Undo);
        }
    }
}

impl Editing {
    /// Draws the field where the question was, `width` wide from the top of `ui`, with its pictures and buttons.
    pub(super) fn show(&mut self, ui: &mut Ui, width: f32, chips: &[Chip], idle: bool, textures: &mut Textures, acts: &mut Vec<Act>) {
        const PAD: f32 = 8.0;
        let c = Colors::of(ui);
        let pictures = self.pasted.in_text(&self.text);
        if !pictures.is_empty()
            && let Some(n) = pictures::chips(ui, &pictures, textures)
        {
            take_picture(&mut self.text, n);
        }
        let body = Env::of(ui).tokens.typography.body;
        let typed = cut(ui, &self.text, regular(body.size), Color32::PLACEHOLDER, width - 2.0 * PAD, usize::MAX).rows.len().max(1) as f32;
        let height = (typed * body.line_height).clamp(2.0 * body.line_height, 200.0);
        let (_, rect) = ui.allocate_space(vec2(width, height + 2.0 * PAD));
        let focused = focus::is_focused(ui.ctx(), edit_id());
        let edge = if focused { Stroke::new(2.0, c.focus) } else { Stroke::new(1.0, c.mark) };
        ui.painter().rect(rect, CornerRadius::same(c.radius as u8), c.panel, edge, StrokeKind::Inside);
        let out = draft_field(ui, rect.shrink(PAD), &mut self.text, &mut self.pasted, self.caret, |text| {
            Prompt::new(tl!("Edit question"), text, String::new()).id(edit_id())
        });
        self.caret = out.caret.or(self.caret);
        if std::mem::take(&mut self.fresh) {
            focus::request(ui.ctx(), FocusTarget::Id(edit_id()));
            ui.ctx().request_repaint();
        }

        let can_save = idle && (!self.text.trim().is_empty() || !chips.is_empty());
        let (_, row) = ui.allocate_space(vec2(width, 28.0));
        let (cancel, save) = (button_width(ui, tl!("Cancel"), 10.0), button_width(ui, tl!("Save"), 10.0));
        let left = pos2(row.right() - cancel - save - 6.0, row.top());
        let mut row = ui.new_child(
            UiBuilder::new()
                .id_salt("edit buttons")
                .max_rect(Rect::from_min_max(left, row.max))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        row.spacing_mut().item_spacing.x = 6.0;
        if text_button(&mut row, tl!("Cancel"), c.text, Look::Outlined, 28.0, 10.0, true) || out.escaped {
            acts.push(Act::EditCancel);
        }
        if text_button(&mut row, tl!("Save"), c.text, Look::Outlined, 28.0, 10.0, can_save) || (out.submitted && can_save) {
            acts.push(Act::EditSave);
        }
    }
}

/// Draws the fork of Fork, which no icon set here has.
pub(super) fn fork_icon(ui: &Ui, center: egui::Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x - 12.0, y - 12.0) * (size / 24.0);
    let stroke = Stroke::new(size / 12.0, color);
    for (x, y) in [(6.0, 5.0), (18.0, 5.0), (12.0, 19.0)] {
        ui.painter().circle_stroke(at(x, y), 3.0 * size / 24.0, stroke);
    }
    ui.painter().add(egui::Shape::line(vec![at(6.0, 8.0), at(6.0, 12.0), at(18.0, 12.0), at(18.0, 8.0)], stroke));
    ui.painter().line_segment([at(12.0, 12.0), at(12.0, 16.0)], stroke);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::store::{Point, Side};

    fn point(message: &str) -> Option<Point> {
        Some(Point { session: "s".into(), message: Some(message.into()) })
    }

    #[test]
    fn a_chat_goes_on_from_the_answer_before_the_question_it_went_back_to() {
        let turn = |q: &str, m: &str| Turn { question: q.into(), point: point(m), ..Default::default() };
        let chat =
            ChatTab { title: "one".into(), session: Some("s".into()), turns: vec![turn("one", "m1"), turn("two", "m2")], ..Default::default() };
        let mut second = chat.clone();
        assert_eq!(back_to(&mut second, 1).unwrap().question, "two");
        assert_eq!((second.turns.len(), second.session, second.from), (1, None, point("m1")));
        let mut first = chat.clone();
        back_to(&mut first, 0);
        assert_eq!((first.turns.len(), first.session, first.from), (0, None, None), "a new conversation");
        let mut side = ChatTab { side: Some(Side { from: point("m0"), ..Default::default() }), ..chat };
        back_to(&mut side, 0);
        assert_eq!(side.from, point("m0"), "a side chat starts where it was opened");
    }
}
