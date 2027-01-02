//! The conversation: each question in a bubble on the right, then its answer; and what an empty chat offers.

use craft::ui::contract::{Props as _, Role, Show as _};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, CornerRadius, FontId, Label, Pos2, Rect, Stroke, Ui, UiBuilder, pos2, vec2};

use super::context::{Chip, quoted};
use super::draft;
use craft::behavior::IconId;

use super::face::{Colors, Face, Ink, Look, cut, glyph, icon_button_at, icons, regular, text_at};
use super::markdown::semibold;
use super::panel::Act;
use super::pictures::{self, Textures};
use super::rewind::{Editing, fork_icon};
use super::run::NOT_STARTED;
use super::store::{STOPPED, Turn};
use super::turn::status_line;
use crate::PdfCraftApp;
use crate::i18n::fmt;

/// What an empty chat about a document offers to ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starter {
    Summary,
    Page,
    Terms,
}

impl Starter {
    const ALL: [Starter; 3] = [Starter::Summary, Starter::Page, Starter::Terms];

    pub(super) fn question(self) -> &'static str {
        match self {
            Starter::Summary => tl!("Summarize this document"),
            Starter::Page => tl!("Explain the page I’m on"),
            Starter::Terms => tl!("List the key terms with definitions"),
        }
    }

    fn icon(self) -> IconId {
        match self {
            Starter::Summary => icons::DOCUMENT,
            Starter::Page => icons::FILE,
            Starter::Terms => icons::LINES,
        }
    }
}

/// The room between the turns, and between the parts of an answer.
const GAP: f32 = 18.0;
/// The height of the buttons under an answer.
const BUTTON: f32 = 28.0;
const MARGIN: egui::Margin = egui::Margin { left: 16, right: 16, top: 16, bottom: 20 };

/// Draws the active chat in what is left of the panel.
pub(super) fn show(app: &PdfCraftApp, ui: &mut Ui, editing: &mut Option<Editing>, acts: &mut Vec<Act>) {
    let active = app.claude.chats.active;
    let turns = &app.claude.chats.tabs[active].turns;
    let room = ui.available_height() - f32::from(MARGIN.top) - f32::from(MARGIN.bottom);
    egui::ScrollArea::vertical().id_salt(("claude-transcript", active)).auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
        egui::Frame::new().inner_margin(MARGIN).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            if turns.is_empty() {
                empty(app, ui, room, acts);
            }
            for (i, turn) in turns.iter().enumerate() {
                if i > 0 {
                    ui.add_space(GAP);
                }
                ui.push_id(("turn", active, i), |ui| {
                    let textures = &mut *app.claude.textures.borrow_mut();
                    let editing = editing.as_mut().filter(|e| e.turn == i);
                    question(ui, i, turn, Asked { idle: app.claude.running.is_none(), textures, editing }, acts);
                    ui.add_space(GAP - 8.0);
                    answer(app, ui, i, turn, acts);
                });
            }
        });
    });
}

/// What a question is drawn with.
struct Asked<'a> {
    idle: bool,
    textures: &'a mut Textures,
    /// The question is a text field.
    editing: Option<&'a mut Editing>,
}

/// A part of a question's text.
enum Piece {
    Text(LayoutJob),
    Picture(pictures::Sent),
}

/// The turn's quotes, its other chips and the question with its pictures, as wide as they need, and the buttons under it.
fn question(ui: &mut Ui, index: usize, turn: &Turn, asked: Asked<'_>, acts: &mut Vec<Act>) {
    const PAD: egui::Vec2 = vec2(14.0, 10.0);
    let c = Colors::of(ui);
    let room = ui.available_width() * 0.88 - 2.0 * PAD.x;
    let mut parts: Vec<Part> = Vec::new();
    for (i, chip) in turn.chips.iter().enumerate() {
        match chip {
            // The document every question of the chat is about.
            Chip::ThisDoc { .. } => {}
            Chip::Text { page, quote, note, .. } => {
                let page = fmt(tl!("p. {page}"), &[("page", &(page + 1).to_string())]);
                let lead = cut(ui, &page, regular(12.5), c.accent, room, 1);
                let left = lead.size().x + 8.0;
                let quote = quoted(quote);
                let text = cut(ui, &quote, regular(12.5), c.muted, room - left, 3);
                let note = (!note.is_empty()).then(|| cut(ui, note, regular(12.5), c.text, room - left, 3));
                let width = left + text.size().x.max(note.as_ref().map_or(0.0, |n| n.size().x));
                let height = text.size().y + note.as_ref().map_or(0.0, |n| n.size().y + 2.0);
                parts.push(Part {
                    chip: i,
                    name: format!("{page} {quote}"),
                    size: vec2(width, height),
                    body: Body::Quote { lead: Some(lead), left, text, note },
                });
            }
            Chip::Said { quote } => {
                let quote = quoted(quote);
                let text = cut(ui, &quote, regular(12.5), c.muted, room, 3);
                parts.push(Part { chip: i, name: quote, size: text.size(), body: Body::Quote { lead: None, left: 0.0, text, note: None } });
            }
            _ => {
                let label = cut(ui, &chip.label(), regular(12.5), c.text, room - 38.0, 1);
                let size = vec2(label.size().x + 38.0, 28.0);
                parts.push(Part { chip: i, name: chip.label(), size, body: Body::Chip { icon: chip.icon(), label } });
            }
        }
    }
    let mut width = parts.iter().map(|p| p.size.x).fold(0.0, f32::max);
    let mut pieces = Vec::new();
    if asked.editing.is_some() {
        width = room;
    } else {
        for part in draft::parts(&turn.question, &turn.images) {
            match part {
                draft::Part::Text(text) => {
                    let mut format = TextFormat::simple(regular(14.0), c.text);
                    format.line_height = Some(21.0);
                    let job = LayoutJob::single_section(text, format);
                    let mut wrapped = job.clone();
                    wrapped.wrap.max_width = room;
                    // A little more than the text is wide, so that it wraps the same way when it is drawn.
                    width = width.max((ui.fonts_mut(|fonts| fonts.layout_job(wrapped)).size().x + 1.0).ceil());
                    pieces.push(Piece::Text(job));
                }
                draft::Part::Picture(picture) => {
                    let sent = pictures::Sent::new(ui, picture, room, asked.textures);
                    width = width.max(sent.size.x);
                    pieces.push(Piece::Picture(sent));
                }
            }
        }
    }
    let width = width.min(room);
    let bare = parts.is_empty() && pieces.is_empty() && asked.editing.is_none();
    if !bare {
        let right = ui.max_rect().right();
        let top = ui.cursor().top();
        let bubble = ui.painter().add(egui::Shape::Noop);
        let inner = Rect::from_min_size(pos2(right - PAD.x - width, top + PAD.y), vec2(width, f32::INFINITY));
        let mut body = ui.new_child(UiBuilder::new().id_salt("question").max_rect(inner).layout(egui::Layout::top_down(Align::Min)));
        body.spacing_mut().item_spacing.y = 8.0;
        for part in parts {
            let (chip, clicked) = part.show(&mut body, turn);
            if clicked {
                acts.push(Act::ShowChip(index, chip));
            }
        }
        for piece in pieces {
            match piece {
                Piece::Text(job) => {
                    body.add(Label::new(job).selectable(true));
                }
                Piece::Picture(sent) => sent.show(&mut body),
            }
        }
        let editing = asked.editing.is_some();
        if let Some(editing) = asked.editing {
            editing.show(&mut body, width, &turn.chips, asked.idle, asked.textures, acts);
        }
        let rect = Rect::from_min_max(pos2(right - width - 2.0 * PAD.x, top), pos2(right, body.min_rect().bottom() + PAD.y));
        ui.painter().set(bubble, egui::Shape::rect_filled(rect, CornerRadius::same((c.radius * 1.5) as u8), c.fill));
        ui.allocate_rect(Rect::from_min_max(pos2(ui.max_rect().left(), top), rect.max), egui::Sense::hover());
        if editing {
            return;
        }
    }
    question_buttons(ui, index, turn, asked.idle, acts);
}

/// Fork, Rewind, Edit and Copy, at the right under the question.
fn question_buttons(ui: &mut Ui, index: usize, turn: &Turn, idle: bool, acts: &mut Vec<Act>) {
    ui.add_space(4.0);
    let c = Colors::of(ui);
    let (_, row) = ui.allocate_space(vec2(ui.available_width(), BUTTON));
    // The icons, not their buttons' edges, line up with the bubble.
    let first = Rect::from_min_size(pos2(row.right() + (BUTTON - 14.0) / 2.0 - 4.0 * BUTTON, row.top()), egui::Vec2::splat(BUTTON));
    let place = |i: f32| first.translate(vec2(i * BUTTON, 0.0));
    if Face::new(Look::Ghost, tl!("Fork from here")).enabled(idle).id_salt("fork").show_at(ui, place(0.0)).clicked() {
        acts.push(Act::Fork(index));
    }
    fork_icon(ui, place(0.0).center(), 14.0, if idle { c.muted } else { c.faint });
    if icon_button_at(ui, place(1.0), icons::REWIND, tl!("Rewind to here"), 14.0, idle).clicked() {
        acts.push(Act::Rewind(index));
    }
    let tip = tl!("Edit. Saving sends this as your latest message and restarts from here.");
    if Face::new(Look::Ghost, tl!("Edit question")).tooltip(tip).enabled(idle).id_salt("edit").show_at(ui, place(2.0)).clicked() {
        acts.push(Act::Edit(index));
    }
    glyph(ui, place(2.0), icons::EDIT, 14.0, if idle { Ink::Muted } else { Ink::Faint });
    if icon_button_at(ui, place(3.0), icons::COPY, tl!("Copy question"), 14.0, !turn.question.is_empty()).clicked() {
        acts.push(Act::CopyQuestion(index));
    }
}

/// A chip of a sent question.
struct Part {
    chip: usize,
    name: String,
    size: egui::Vec2,
    body: Body,
}

enum Body {
    Quote { lead: Option<std::sync::Arc<egui::Galley>>, left: f32, text: std::sync::Arc<egui::Galley>, note: Option<std::sync::Arc<egui::Galley>> },
    Chip { icon: IconId, label: std::sync::Arc<egui::Galley> },
}

impl Part {
    /// Draws the chip; returns its index and whether it was clicked.
    fn show(self, ui: &mut Ui, turn: &Turn) -> (usize, bool) {
        let c = Colors::of(ui);
        let (_, rect) = ui.allocate_space(self.size);
        let page = turn.chips[self.chip].page();
        let quote = matches!(self.body, Body::Quote { .. });
        let mut clicked = false;
        if let Some(page) = page {
            let tip = fmt(tl!("Go to page {page}"), &[("page", &(page + 1).to_string())]);
            let look = if quote { Look::Bare } else { Look::Outlined };
            clicked = Face::new(look, self.name).written().role(Role::LINK).tooltip(tip).id_salt(("chip", self.chip)).show_at(ui, rect).clicked();
        } else {
            // A file, a folder or a quote of the conversation: there is no page to go to.
            if !quote {
                ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, c.border), egui::StrokeKind::Inside);
            }
            let response = ui.interact(rect, ui.scope_id().with(("chip", self.chip)), egui::Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, self.name.clone()));
        }
        match self.body {
            Body::Quote { lead, left, text, note } => {
                let below = rect.top() + text.size().y + 2.0;
                if let Some(lead) = lead {
                    ui.painter().galley(rect.left_top(), lead, Color32::PLACEHOLDER);
                }
                ui.painter().galley(rect.left_top() + vec2(left, 0.0), text, Color32::PLACEHOLDER);
                if let Some(note) = note {
                    ui.painter().galley(pos2(rect.left() + left, below), note, Color32::PLACEHOLDER);
                }
            }
            Body::Chip { icon, label } => {
                glyph(ui, Rect::from_min_size(rect.min + vec2(8.0, 0.0), vec2(14.0, rect.height())), icon, 14.0, Ink::Muted);
                text_at(ui, rect.left() + 28.0, rect.center().y, label);
            }
        }
        (self.chip, clicked)
    }
}

/// The answer so far, what Claude is doing, and how the turn ended.
fn answer(app: &PdfCraftApp, ui: &mut Ui, index: usize, turn: &Turn, acts: &mut Vec<Act>) {
    let c = Colors::of(ui);
    let idle = app.claude.running.is_none();
    if !turn.answer.is_empty() {
        let target = super::markdown::show(ui, &turn.answer, (app.claude.chats.active, index), &|r| app.claude_ref_target(index, r).is_some())
            .and_then(|r| app.claude_ref_target(index, &r));
        acts.extend(target.map(|(view, page)| Act::ShowPage(view, page)));
    }
    if let Some(status) = app.claude_status().filter(|_| turn.live) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add(egui::Spinner::new().size(14.0).color(c.muted));
            ui.label(egui::RichText::new(status).font(regular(13.0)).color(c.muted));
        });
    }
    match &turn.error {
        None if turn.live || turn.answer.is_empty() => {}
        None => {
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), BUTTON));
            // The icons, not their buttons' edges, line up with the text.
            let copy = Rect::from_min_size(row.min - vec2((BUTTON - 14.0) / 2.0, 0.0), egui::Vec2::splat(BUTTON));
            if icon_button_at(ui, copy, icons::COPY, tl!("Copy answer"), 14.0, true).clicked() {
                acts.push(Act::Copy(index));
            }
            if icon_button_at(ui, copy.translate(vec2(BUTTON, 0.0)), icons::AGAIN, tl!("Ask again"), 14.0, idle).clicked() {
                acts.push(Act::AskAgain(index));
            }
        }
        Some(error) if turn.cut_off() => {
            let line = if error == STOPPED { tl!("You stopped this answer.") } else { tl!("This answer was interrupted.") };
            // As high as the button from the start, so that the text is centred beside it.
            ui.allocate_ui_with_layout(vec2(ui.available_width(), BUTTON), egui::Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(egui::RichText::new(line).font(regular(13.0)).color(c.muted));
                if text_button(ui, tl!("Ask again"), c.accent, Look::Ghost, BUTTON, 8.0, idle) {
                    acts.push(Act::AskAgain(index));
                }
            });
        }
        Some(error) => {
            if error_card(ui, error, idle) {
                acts.push(Act::AskAgain(index));
            }
        }
    }
}

/// A button that shows its label in `color`.
pub(super) fn text_button(ui: &mut Ui, label: &str, color: Color32, look: Look, height: f32, pad: f32, enabled: bool) -> bool {
    let color = if enabled { color } else { Colors::of(ui).faint };
    let text = cut(ui, label, regular(13.0), color, f32::INFINITY, 1);
    let (_, rect) = ui.allocate_space(vec2(text.size().x + 2.0 * pad, height));
    let clicked = Face::new(look, label).written().enabled(enabled).show_at(ui, rect).clicked();
    text_at(ui, rect.left() + pad, rect.center().y, text);
    clicked
}

/// What went wrong, in a title, and what to do about it or the command's own words.
fn explain(error: &str) -> (&'static str, &str) {
    let lower = error.to_lowercase();
    if ["not logged in", "/login", "invalid api key", "authentication"].iter().any(|sign| lower.contains(sign)) {
        (tl!("Claude isn’t signed in"), tl!("Run `claude` in a terminal and sign in, then ask again."))
    } else if error.starts_with(tl!(NOT_STARTED)) || error.starts_with(NOT_STARTED) {
        (tl!("Claude Code isn’t installed"), error)
    } else {
        (tl!("Claude couldn’t answer"), error)
    }
}

/// The red card of a turn that failed; true when Ask again was clicked.
fn error_card(ui: &mut Ui, error: &str, idle: bool) -> bool {
    let c = Colors::of(ui);
    let (title, body) = explain(error);
    let strong = FontId::new(13.0, semibold(ui));
    let card = egui::Frame::new().fill(c.bad_fill).corner_radius(CornerRadius::same(c.radius as u8)).inner_margin(egui::Margin::symmetric(14, 12));
    card.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.add(Label::new(egui::RichText::new(title).font(strong).color(c.bad)).selectable(true));
        let mut job = LayoutJob::default();
        for (i, piece) in body.split('`').enumerate() {
            let font = if i % 2 == 1 { FontId::monospace(12.5) } else { regular(13.0) };
            job.append(piece, 0.0, TextFormat { line_height: Some(19.0), ..TextFormat::simple(font, c.bad) });
        }
        ui.add(Label::new(job).selectable(true));
        let at = ui.cursor().min;
        let clicked = text_button(ui, tl!("Ask again"), c.bad, Look::Ghost, 30.0, 12.0, idle);
        let edge = Rect::from_min_max(at, pos2(ui.min_rect().right().min(at.x + button_width(ui, tl!("Ask again"), 12.0)), at.y + 30.0));
        ui.painter().rect_stroke(edge, CornerRadius::same(6), Stroke::new(1.0, if idle { c.bad } else { c.faint }), egui::StrokeKind::Inside);
        clicked
    })
    .inner
}

pub(super) fn button_width(ui: &Ui, label: &str, pad: f32) -> f32 {
    cut(ui, label, regular(13.0), Color32::PLACEHOLDER, f32::INFINITY, 1).size().x + 2.0 * pad
}

/// An empty chat: what it can be asked, at the bottom, next to the input.
fn empty(app: &PdfCraftApp, ui: &mut Ui, room: f32, acts: &mut Vec<Act>) {
    const STARTER: f32 = 42.0;
    let c = Colors::of(ui);
    let width = ui.available_width();
    let strong = FontId::new(17.0, semibold(ui));
    let side = app.claude.chats.tabs[app.claude.chats.active].side.as_ref();
    let doc = app.active_doc_name().filter(|_| side.is_none());
    let (title, hint) = match (side, &doc) {
        (Some(side), _) => {
            (tl!("Side chat").to_owned(), fmt(tl!("It knows what was said in “{title}”, which stays as it is."), &[("title", &side.title)]))
        }
        (None, Some(name)) => {
            (fmt(tl!("Ask about {file}"), &[("file", name)]), tl!("Select text on the page to ask about just that part.").to_owned())
        }
        (None, None) => (tl!("Ask Claude").to_owned(), tl!("Open a PDF to ask about it, or ask anything.").to_owned()),
    };
    let title = cut(ui, &title, strong, c.text, width, 2);
    let hint = cut(ui, &hint, regular(13.0), c.muted, width, 3);
    let starters: &[Starter] = if doc.is_some() { &Starter::ALL } else { &[] };
    let height = title.size().y + 4.0 + hint.size().y + if starters.is_empty() { 0.0 } else { 16.0 + 3.0 * STARTER + 16.0 };
    ui.add_space((room - height).max(0.0));
    ui.add(Label::new(title).selectable(false));
    ui.add_space(4.0);
    ui.add(Label::new(hint).selectable(false));
    for (i, starter) in starters.iter().enumerate() {
        ui.add_space(if i == 0 { 16.0 } else { 8.0 });
        let (_, rect) = ui.allocate_space(vec2(width, STARTER));
        let idle = app.claude.running.is_none();
        if Face::new(Look::Outlined, starter.question()).written().enabled(idle).id_salt(("starter", i)).show_at(ui, rect).clicked() {
            acts.push(Act::Start(*starter));
        }
        let left: Pos2 = rect.left_top() + vec2(12.0, 0.0);
        glyph(ui, Rect::from_min_size(left, vec2(16.0, STARTER)), starter.icon(), 16.0, Ink::Muted);
        let label = cut(ui, starter.question(), regular(13.5), if idle { c.text } else { c.faint }, rect.right() - left.x - 38.0, 1);
        text_at(ui, left.x + 26.0, rect.center().y, label);
    }
}

impl PdfCraftApp {
    /// What Claude is doing in the active chat, while it is worth saying: until text arrives, and again when Claude
    /// goes back to its tools after some.
    pub(super) fn claude_status(&self) -> Option<String> {
        let (running, _) = self.claude.running.as_ref()?;
        let turn = self.claude.chats.tabs[self.claude.chats.active].turns.last()?;
        let waiting = turn.answer.is_empty() || !self.claude.activity.is_empty();
        (*running == self.claude.chats.active && waiting).then(|| status_line(&self.claude.activity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_explained_by_what_it_says() {
        for (error, title) in [
            ("Not logged in · Please run /login", "Claude isn’t signed in"),
            ("Invalid API key", "Claude isn’t signed in"),
            ("Could not run the claude command. Install Claude Code and sign in first: No such file", "Claude Code isn’t installed"),
            ("Fable 5.2 requires usage credits", "Claude couldn’t answer"),
        ] {
            assert_eq!(explain(error).0, title);
        }
        assert_eq!(explain("Fable 5.2 requires usage credits").1, "Fable 5.2 requires usage credits", "the command's own words");
    }
}
