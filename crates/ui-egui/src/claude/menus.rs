//! The panel's popovers and the row they share.

use craft::ui::contract::{Props as _, Role, Show as _};
use craft::ui::runtime::focus::{FocusTarget, request};
use std::path::{Path, PathBuf};

use egui::{Align2, CornerRadius, Id, Pos2, Rect, Sense, Ui, vec2};

use super::composer::above;
use super::context::Chip;
use craft::behavior::IconId;

use super::face::{Colors, Face, FaceOutput, Ink, Look, cut, glyph, icon_button_at, icons, regular, text_at};
use super::markdown::semibold;
use super::mention::{self, Candidate};
use super::model::{Effort, Model};
use super::panel::Act;
use super::store::ChatTab;
use super::turn::doc_of;
use crate::PdfCraftApp;
use crate::i18n::fmt;

/// The popover that is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Menu {
    Chats,
    Add,
    Model,
    Mention,
}

/// The room inside a popover's border.
const PAD: f32 = 6.0;
pub(super) const ROW: f32 = 34.0;

/// Draws `body` in a card over the panel, with `corner` at `at` and `width` wide, inside `panel`. Returns what `body` did, and
/// whether a press outside the card and its `opener` closes it.
pub(super) fn popover<R>(
    ui: &Ui,
    menu: Menu,
    name: &str,
    panel: Rect,
    (corner, at, width): (Align2, Pos2, f32),
    opener: Rect,
    body: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let c = Colors::of(ui);
    let width = width.min(panel.width() - 16.0);
    let shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: c.shadow };
    let card = egui::Frame::new()
        .fill(c.raised)
        .stroke(egui::Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(c.radius as u8 + 2))
        .inner_margin(PAD)
        .shadow(shadow);
    let shown = egui::Area::new(Id::unique(("claude-menu", menu)))
        .order(egui::Order::Foreground)
        .pivot(corner)
        .fixed_pos(at)
        .constrain_to(panel.shrink(4.0))
        .fade_in(false)
        .role(egui::accesskit::Role::Menu)
        .accessible_name(name)
        .show(ui.ctx(), |ui| {
            card.show(ui, |ui| {
                ui.set_width(width - 2.0 * PAD - 2.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                body(ui)
            })
            .inner
        });
    let pressed = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
    let close = pressed.is_some_and(|p| !shown.response.rect.contains(p) && !opener.contains(p));
    (shown.inner, close)
}

/// What one row shows.
#[derive(Default)]
pub(super) struct Row<'a> {
    pub icon: Option<IconId>,
    pub label: &'a str,
    pub trailing: &'a str,
    pub selected: bool,
    pub disabled: bool,
    /// The row is one of a set of which one is chosen.
    pub choice: bool,
    /// Shown when the pointer rests on the row, when it says more than the label.
    pub tooltip: Option<String>,
}

/// The rows of one open menu, in order: it moves the focus between them with Up and Down.
pub(super) struct Rows<'a> {
    /// Set until the menu has taken the focus.
    fresh: &'a mut bool,
    rows: Vec<(Id, bool, bool)>,
    moved: Option<(usize, isize)>,
}

impl<'a> Rows<'a> {
    pub fn new(fresh: &'a mut bool) -> Self {
        Rows { fresh, rows: Vec::new(), moved: None }
    }

    /// Notes a row drawn elsewhere.
    pub fn note(&mut self, out: &FaceOutput, enabled: bool, selected: bool) {
        if out.moved != 0 {
            self.moved = Some((self.rows.len(), out.moved));
        }
        self.rows.push((out.response.id, enabled, selected));
    }

    /// Draws a row; true when it was picked.
    pub fn row(&mut self, ui: &mut Ui, row: &Row<'_>) -> bool {
        let out = self::row(ui, row, self.rows.len());
        self.note(&out, !row.disabled, row.selected);
        out.clicked()
    }

    /// Gives a new menu the focus, and moves it by the arrow pressed.
    pub fn finish(self, ui: &Ui) {
        if ui.is_sizing_pass() {
            return;
        }
        let enabled = |i: usize| self.rows[i].1;
        let count = self.rows.len();
        let target = if let Some((from, step)) = self.moved {
            let step = step.rem_euclid(count as isize) as usize;
            (1..=count).map(|n| (from + n * step) % count).find(|i| enabled(*i))
        } else if std::mem::take(self.fresh) {
            (0..count).find(|i| self.rows[*i].2 && enabled(*i)).or_else(|| (0..count).find(|i| enabled(*i)))
        } else {
            None
        };
        if let Some(i) = target {
            request(ui.ctx(), FocusTarget::Id(self.rows[i].0));
        }
    }
}

/// One line of a menu: an icon, a label cut to fit, and a muted note at the end.
pub(super) fn row(ui: &mut Ui, row: &Row<'_>, salt: usize) -> FaceOutput {
    let c = Colors::of(ui);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let role = if row.choice { Role::MENU_ITEM_RADIO } else { Role::MENU_ITEM };
    let mut face = Face::new(Look::Ghost, row.label).menu_row(role).enabled(!row.disabled).selected(row.selected).id_salt(("menu row", salt));
    if !row.trailing.is_empty() {
        face = face.description(row.trailing);
    }
    let (ink, color) = if row.disabled { (Ink::Faint, c.faint) } else { (Ink::Muted, c.text) };
    let mut left = rect.left() + 10.0;
    let mut right = rect.right() - 10.0;
    if row.icon.is_some() {
        left += 26.0;
    }
    let trailing = (!row.trailing.is_empty()).then(|| {
        let galley = cut(ui, row.trailing, regular(12.0), if row.disabled { c.faint } else { c.muted }, (right - left) / 2.0, 1);
        right -= galley.size().x;
        let at = right;
        right -= 10.0;
        (at, galley)
    });
    let label = cut(ui, row.label, regular(13.0), color, right - left, 1);
    if let Some(tip) = &row.tooltip {
        face = face.tooltip(tip.clone());
    } else if label.elided {
        face = face.tooltip(row.label.to_owned());
    }
    let out = face.show_at(ui, rect);
    if let Some(icon) = &row.icon {
        glyph(ui, Rect::from_min_size(rect.left_top() + vec2(10.0, 0.0), vec2(16.0, ROW)), icon.clone(), 16.0, ink);
    }
    text_at(ui, left, rect.center().y, label);
    if let Some((x, galley)) = trailing {
        text_at(ui, x, rect.center().y, galley);
    }
    out
}

/// A line between two groups of rows.
pub(super) fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 13.0), Sense::hover());
    ui.painter().hline(rect.shrink2(vec2(4.0, 0.0)).x_range(), rect.center().y, egui::Stroke::new(1.0, Colors::of(ui).border));
}

/// The name of a chat in the header and the list.
pub(super) fn title_of(chat: &ChatTab) -> String {
    if chat.title.is_empty() { tl!("New chat").to_string() } else { chat.title.split_whitespace().collect::<Vec<_>>().join(" ") }
}

/// What a chat is about, under its title: "Lecture 04.pdf and 2 more, 7 questions".
fn summary(chat: &ChatTab) -> String {
    let mut docs: Vec<String> = Vec::new();
    for chip in chat.turns.iter().flat_map(|t| &t.chips) {
        if doc_of(chip).is_none() {
            continue;
        }
        let name = match chip {
            Chip::ThisDoc { name, .. } | Chip::ThisPage { name, .. } | Chip::Text { name, .. } | Chip::Area { name, .. } => name.clone(),
            Chip::File { path } => super::context::file_name(path),
            Chip::Said { .. } => continue,
        };
        if !docs.contains(&name) {
            docs.push(name);
        }
    }
    let questions = crate::i18n::trn(crate::i18n::current(), chat.turns.len() as u64, "{n} question", "{n} questions");
    match &docs[..] {
        [] => questions,
        [doc] => format!("{doc}, {questions}"),
        [doc, rest @ ..] => {
            let docs = fmt(tl!("{file} and {count} more"), &[("file", doc), ("count", &rest.len().to_string())]);
            format!("{docs}, {questions}")
        }
    }
}

/// The list of chats under the header: a new one, then the chats, newest first.
pub(super) fn chats(app: &mut PdfCraftApp, ui: &Ui, panel: Rect, opener: Rect, acts: &mut Vec<Act>) {
    const HEIGHT: f32 = 48.0;
    let c = Colors::of(ui);
    let strong = egui::FontId::new(13.0, semibold(ui));
    let chats = &app.claude.chats;
    let at = (Align2::LEFT_TOP, panel.left_top() + vec2(8.0, 42.0), panel.width() - 16.0);
    let (_, close) = popover(ui, Menu::Chats, tl!("Chats"), panel, at, opener, |ui| {
        let mut rows = Rows::new(&mut app.claude.menu_fresh);
        if rows.row(ui, &Row { icon: Some(icons::PLUS), label: tl!("New chat"), ..Row::default() }) {
            acts.push(Act::New);
        }
        let listed: Vec<usize> = (0..chats.tabs.len()).rev().filter(|i| *i == chats.active || !chats.tabs[*i].is_empty()).collect();
        rule(ui);
        let room = (panel.height() - 140.0).clamp(HEIGHT, 8.5 * HEIGHT);
        egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
            for i in listed {
                let (chat, active) = (&chats.tabs[i], i == chats.active);
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), HEIGHT));
                let (title, about) = (title_of(chat), summary(chat));
                let room = rect.width() - 20.0 - 30.0;
                let shown = cut(ui, &title, if active { strong.clone() } else { regular(13.0) }, c.text, room, 1);
                let mut face = Face::new(Look::Ghost, title.clone()).menu_row(Role::MENU_ITEM_RADIO).selected(active).id_salt(("chat", i));
                if !chat.turns.is_empty() {
                    face = face.description(about.clone());
                }
                if shown.elided {
                    face = face.tooltip(chat.title.clone());
                }
                let out = face.show_at(ui, rect);
                rows.note(&out, true, active);
                if out.clicked() {
                    acts.push(Act::Select(i));
                }
                if chat.turns.is_empty() {
                    text_at(ui, rect.left() + 10.0, rect.center().y, shown);
                } else {
                    text_at(ui, rect.left() + 10.0, rect.top() + 16.0, shown);
                    text_at(ui, rect.left() + 10.0, rect.top() + 33.0, cut(ui, &about, regular(12.0), c.muted, room, 1));
                }
                let delete = Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), egui::Vec2::splat(28.0));
                let name = fmt(tl!("Delete chat: {title}"), &[("title", &title)]);
                if ui.push_id(i, |ui| icon_button_at(ui, delete, icons::CLOSE, &name, 13.0, true)).inner.clicked() {
                    acts.push(Act::Delete(i));
                }
            }
        });
        rows.finish(ui);
    });
    if close {
        acts.push(Act::CloseMenu);
    }
}

/// What the `+` button adds.
pub(super) fn add(app: &mut PdfCraftApp, ui: &Ui, panel: Rect, field: Rect, opener: Rect, acts: &mut Vec<Act>) {
    let notes = page_notes(app);
    let (page, pages) = notes.clone().unwrap_or_default();
    let mac = crate::commands::mac_shortcuts(ui.ctx());
    let keys = crate::commands::shortcut_text(crate::menus::ADD_FILES_KEY, mac);
    let place = above(field, Align2::LEFT_BOTTOM, 264.0);
    let (_, close) = popover(ui, Menu::Add, tl!("Add files, folders or pages"), panel, place, opener, |ui| {
        let mut rows = Rows::new(&mut app.claude.menu_fresh);
        let mut pick = |ui: &mut Ui, icon, label, trailing: &str, disabled, act| {
            if rows.row(ui, &Row { icon: Some(icon), label, trailing, disabled, ..Row::default() }) {
                acts.push(act);
            }
        };
        pick(ui, icons::CLIP, tl!("Add files or photos"), &keys, false, Act::AddFiles);
        pick(ui, icons::FOLDER, tl!("Add folder"), "", false, Act::AddFolder);
        rule(ui);
        pick(ui, icons::FILE, tl!("This page"), &page, notes.is_none(), Act::Add(Candidate::ThisPage));
        pick(ui, icons::DOCUMENT, tl!("Whole document"), &pages, notes.is_none(), Act::Add(Candidate::ThisDoc));
        pick(ui, icons::FILES, tl!("Mention a PDF"), "@", false, Act::TypeAt);
        rows.finish(ui);
    });
    if close {
        acts.push(Act::CloseMenu);
    }
}

/// Which model answers and how hard it thinks. It stays open, so that both can be chosen in one go.
pub(super) fn model(app: &mut PdfCraftApp, ui: &Ui, panel: Rect, field: Rect, opener: Rect, acts: &mut Vec<Act>) {
    let (chosen, level) = (app.claude.chats.model(), app.claude.chats.effort());
    let c = Colors::of(ui);
    let strong = |size: f32, ui: &Ui| egui::FontId::new(size, semibold(ui));
    let place = above(field, Align2::RIGHT_BOTTOM, 312.0);
    let (_, close) = popover(ui, Menu::Model, tl!("Model and effort"), panel, place, opener, |ui| {
        let mut rows = Rows::new(&mut app.claude.menu_fresh);
        heading(ui, tl!("Model"));
        for model in Model::ALL {
            let on = model == chosen;
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
            let face = Face::new(Look::Choice, model.label()).menu_row(Role::MENU_ITEM_RADIO).selected(on).id_salt(("model", model.id()));
            let out = face.show_at(ui, rect);
            rows.note(&out, true, on);
            if out.clicked() {
                acts.push(Act::Model(model));
            }
            let font = if on { strong(13.0, ui) } else { regular(13.0) };
            text_at(ui, rect.left() + 10.0, rect.center().y, cut(ui, model.label(), font, c.text, rect.width() - 50.0, 1));
            if on {
                glyph(ui, Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), vec2(16.0, 16.0)), icons::CHECK, 16.0, Ink::Accent);
            }
        }
        rule(ui);
        heading(ui, tl!("Effort"));
        let (_, area) = ui.allocate_space(vec2(ui.available_width(), 38.0));
        let track = Rect::from_min_max(area.min + vec2(4.0, 2.0), area.max - vec2(4.0, 4.0));
        ui.painter().rect_filled(track, CornerRadius::same(7), c.fill);
        let inner = track.shrink(2.0);
        let width = inner.width() / Effort::ALL.len() as f32;
        for (i, effort) in Effort::ALL.into_iter().enumerate() {
            let on = effort == level;
            let rect = Rect::from_min_size(inner.min + vec2(width * i as f32, 0.0), vec2(width, inner.height()));
            let face = Face::new(Look::Segment, effort.label()).menu_row(Role::MENU_ITEM_RADIO).description(tl!("Effort"));
            let out = face.selected(on).id_salt(("effort", effort.id())).show_at(ui, rect);
            rows.note(&out, true, false);
            if out.clicked() {
                acts.push(Act::Effort(effort));
            }
            let (font, color) = if on { (strong(12.0, ui), c.on_strong) } else { (regular(12.0), c.muted) };
            let label = cut(ui, effort.label(), font, color, width, 1);
            text_at(ui, rect.center().x - label.size().x / 2.0, rect.center().y, label);
        }
        rows.finish(ui);
    });
    if close {
        acts.push(Act::CloseMenu);
    }
}

/// The heading of a group of rows.
fn heading(ui: &mut Ui, text: &str) {
    let c = Colors::of(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    let label = cut(ui, text, regular(12.0), c.muted, rect.width() - 20.0, 1);
    text_at(ui, rect.left() + 10.0, rect.top() + 16.0, label);
}

/// What a row of the `@` menu says.
pub(super) fn candidate_label(candidate: &Candidate) -> String {
    match candidate {
        Candidate::ThisPage => tl!("This page").to_owned(),
        Candidate::ThisDoc => tl!("Whole document").to_owned(),
        Candidate::Open(path) | Candidate::Folder(path) => super::context::file_name(path),
        Candidate::Typed(path) => fmt(tl!("Add {name}"), &[("name", &super::context::file_name(path))]),
    }
}

/// The page on screen and the number of pages, as the menus say them.
fn page_notes(app: &PdfCraftApp) -> Option<(String, String)> {
    let (index, id) = app.active_ids()?;
    let page = app.views.get(index)?.current() + 1;
    let pages = app.session.get(id)?.info.pages.len() as u64;
    Some((fmt(tl!("Page {page}"), &[("page", &page.to_string())]), crate::i18n::trn(crate::i18n::current(), pages, "{n} page", "{n} pages")))
}

impl PdfCraftApp {
    /// Reads the folder of the active document, once per opening of the `@` menu and document.
    pub(super) fn claude_read_folder(&mut self) {
        if self.claude.menu != Some(Menu::Mention) {
            return;
        }
        let dir = self.active_doc_path().and_then(|p| p.parent().map(Path::to_path_buf));
        if self.claude.mention.folder.as_ref().map(|(d, _)| d) != dir.as_ref() {
            self.claude.mention.folder = dir.map(|dir| (dir.clone(), mention::files_of(&dir)));
        }
    }

    /// What the `@` menu offers for `query`.
    pub(super) fn claude_candidates(&self, query: &str) -> Vec<Candidate> {
        let open: Vec<PathBuf> = self.session.docs().iter().filter_map(|d| d.path.as_ref().map(PathBuf::from)).collect();
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let folder = self.claude.mention.folder.as_ref().map(|(dir, files)| (dir.as_path(), files.as_slice()));
        mention::candidates(query, self.active_ids().is_some(), &open, folder, &home)
    }
}

/// The `@` menu, as wide as the input. The text keeps the focus; the input takes the menu's keys.
pub(super) fn mention(app: &mut PdfCraftApp, ui: &Ui, panel: Rect, field: Rect, acts: &mut Vec<Act>) {
    let Some((start, end, query)) = app.claude_mention_at() else { return };
    let found = app.claude_candidates(&query);
    let at = app.claude.mention.at.min(found.len().saturating_sub(1));
    let moved = std::mem::take(&mut app.claude.mention.moved);
    let (notes, doc) = (page_notes(app), app.active_doc_name().unwrap_or_default());
    let names: Vec<String> = found.iter().map(candidate_label).collect();
    let place = above(field, Align2::LEFT_BOTTOM, field.width());
    let room = (field.top() - panel.top() - 24.0).clamp(ROW, 320.0);
    let (_, close) = popover(ui, Menu::Mention, tl!("Mention a PDF"), panel, place, field, |ui| {
        egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
            if found.is_empty() {
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                let none = tl!("No matching files");
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, none));
                let muted = Colors::of(ui).muted;
                text_at(ui, rect.left() + 10.0, rect.center().y, cut(ui, none, regular(13.0), muted, rect.width(), 1));
            }
            let mut group = "";
            for (i, candidate) in found.iter().enumerate() {
                let (title, icon) = match candidate {
                    Candidate::ThisPage => (doc.as_str(), icons::FILE),
                    Candidate::ThisDoc => (doc.as_str(), icons::DOCUMENT),
                    Candidate::Open(_) => (tl!("Open in PdfCraft"), icons::DOCUMENT),
                    Candidate::Folder(_) => (tl!("Same folder"), icons::FILE),
                    Candidate::Typed(_) => ("", icons::PLUS),
                };
                if title != group && !title.is_empty() {
                    heading(ui, title);
                }
                group = title;
                let (path, trailing) = match candidate {
                    Candidate::ThisPage => (None, notes.as_ref().map(|n| n.0.clone())),
                    Candidate::ThisDoc => (None, notes.as_ref().map(|n| n.1.clone())),
                    Candidate::Open(path) | Candidate::Folder(path) | Candidate::Typed(path) => {
                        // Two files of one name are told apart by their folders.
                        let twin = names.iter().filter(|n| **n == names[i]).count() > 1;
                        let folder = path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
                        (Some(path), folder.filter(|_| twin))
                    }
                };
                let shown = Row {
                    icon: Some(icon),
                    label: &names[i],
                    trailing: trailing.as_deref().unwrap_or_default(),
                    selected: i == at,
                    tooltip: path.map(|p| p.display().to_string()),
                    ..Row::default()
                };
                let out = row(ui, &shown, i);
                if moved && i == at {
                    out.response.scroll_to_me(None);
                }
                if out.clicked() {
                    acts.push(Act::Pick(candidate.clone(), start, end));
                }
            }
        });
    });
    if close {
        acts.push(Act::CloseMenu);
    }
}
