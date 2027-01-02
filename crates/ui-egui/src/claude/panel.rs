//! The panel: a plain side panel at the window's right edge, drawn before the dock.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use craft::behavior::IconId;
use craft::host::PickRequest;
use craft::review::ui::thread::{CommentComposer, ComposerClose, ComposerDraft};
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::runtime::access::{Politeness, announce};
use egui::{Rect, pos2, vec2};

use super::cache::{self, CacheMeta};
use super::composer::focus_text;
use super::context::Chip;
use super::draft::{Pasted, marker, take_picture};
use super::face::{Colors, Face, Ink, Look, cut, glyph, icon_button_at, icons, text_at};
use super::markdown::semibold;
use super::mention::Candidate;
use super::menus::{self, Menu};
use super::model::{Effort, Model};
use super::store::{self, ChatTab};
use super::transcript::{self, Starter};
use super::{Asking, Tint};
use crate::PdfCraftApp;

/// What a click in the panel asks for, applied once the panel is drawn.
pub(super) enum Act {
    Select(usize),
    Delete(usize),
    New,
    Toggle(Menu, egui::Id),
    CloseMenu,
    ClosePanel,
    Remove(usize),
    ShowChip(usize, usize),
    ShowPage(usize, usize),
    /// Takes the picture with this number out of the question being written.
    RemovePicture(usize),
    Copy(usize),
    CopyQuestion(usize),
    Fork(usize),
    Rewind(usize),
    Edit(usize),
    EditSave,
    EditCancel,
    Undo,
    Quote,
    SideChat,
    AskAgain(usize),
    Start(Starter),
    Send,
    Stop,
    /// Adds what was picked for the `@` word between the two bytes.
    Pick(Candidate, usize, usize),
    Add(Candidate),
    AddFiles,
    AddFolder,
    /// Types an `@`, which opens its menu.
    TypeAt,
    Model(Model),
    Effort(Effort),
}

const HEADER: f32 = 44.0;

/// The text box of the input.
pub(super) fn input_id() -> egui::Id {
    egui::Id::unique("claude-input-text")
}

/// The button that opens and closes the panel; it shows as on while the panel is open. True when it was clicked.
pub fn toggle_button(open: bool, ui: &mut egui::Ui) -> bool {
    IconButton::new(IconId::new("message-square-text")).label(tl!("Claude panel")).selected(open).show(ui).clicked()
}

/// Draws the panel when it is open.
pub fn side(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    app.claude_poll();
    app.claude_comments(ui);
    if !app.claude.open {
        return;
    }
    // Reading a document's text needs a thread, which the browser build has none to give.
    #[cfg(not(target_arch = "wasm32"))]
    app.claude_offer_this_doc();
    let mut acts = Vec::new();
    // The panel's own colours come from the theme tokens, so it reads in every theme.
    let c = Colors::of(ui);
    let frame = egui::Frame::new().fill(c.panel);
    // Measured under an id of its own: egui warns of one id in two places.
    let id = if ui.is_sizing_pass() { "claude-panel-measured" } else { "claude-panel" };
    egui::Panel::right(id).frame(frame).resizable(true).default_size(400.0).min_size(320.0).show(ui, |ui| {
        ui.visuals_mut().override_text_color = Some(c.text);
        #[cfg(target_arch = "wasm32")]
        ui.label(tl!("Ask Claude is not available in the browser").to_string());
        #[cfg(not(target_arch = "wasm32"))]
        app.claude_body(ui, &mut acts);
    });
    for act in acts {
        app.claude_act(ui.ctx(), act);
    }
}

impl PdfCraftApp {
    #[cfg(not(target_arch = "wasm32"))]
    fn claude_body(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let panel = ui.max_rect();
        ui.spacing_mut().item_spacing.y = 0.0;
        let title = self.claude_header(ui, acts);
        let rest = ui.available_rect_before_wrap();
        let layout = self.claude_composer_layout(ui, rest);
        let undo = if self.claude.undo.is_some() { 32.0 } else { 0.0 };
        let talk = rest.with_max_y((layout.field.top() - undo).max(rest.top()));
        // The shell may lay its body out once before it draws it, at another height, where the transcript would keep to
        // another end.
        if !ui.is_sizing_pass() {
            // In a `Ui` of its own, so that nothing in an answer can push the panel's edge.
            let mut talk_ui = ui.new_child(egui::UiBuilder::new().id_salt("claude talk").max_rect(talk));
            talk_ui.set_clip_rect(talk_ui.clip_rect().intersect(talk));
            let mut editing = self.claude.editing.take();
            transcript::show(self, &mut talk_ui, &mut editing, acts);
            self.claude.editing = editing;
            let line = Rect::from_min_max(pos2(layout.field.left() + 4.0, talk.bottom()), pos2(layout.field.right(), layout.field.top() - 4.0));
            self.claude_undo_line(ui, line, acts);
        }
        self.claude_composer(ui, &layout, panel, acts);
        // A popover is in a layer of its own and would show twice.
        if ui.is_sizing_pass() {
            return;
        }
        if self.claude.menu == Some(Menu::Chats) {
            menus::chats(self, ui, panel, title, acts);
        }
        self.claude_keep_pictures(ui.ctx());
        self.claude_bar(ui, talk, acts);
        // What Claude is doing changes away from the focus, so it is said aloud.
        let status = self.claude_status();
        if status != self.claude.announced {
            if let Some(status) = &status {
                announce(ui.ctx(), status.clone(), Politeness::Polite);
            }
            self.claude.announced = status;
        }
    }

    /// The chat's title, which opens the list of chats, and the buttons for a new chat and for closing the panel.
    /// Returns where the title is.
    #[cfg(not(target_arch = "wasm32"))]
    fn claude_header(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) -> Rect {
        let c = Colors::of(ui);
        let (_, bar) = ui.allocate_space(vec2(ui.available_width(), HEADER));
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, c.border));
        let button = |from_right: f32| Rect::from_center_size(pos2(bar.right() - 8.0 - 15.0 - from_right, bar.center().y), egui::Vec2::splat(30.0));
        let chat = &self.claude.chats.tabs[self.claude.chats.active];
        let name = menus::title_of(chat);
        let font = egui::FontId::new(14.0, semibold(ui));
        let room = button(30.0).left() - bar.left() - 8.0 - 8.0 - 36.0;
        let label = cut(ui, &name, font, c.text, room, 1);
        let rect = Rect::from_min_size(pos2(bar.left() + 8.0, bar.center().y - 15.0), vec2(label.size().x + 36.0, 30.0));
        let mut face = Face::new(Look::Ghost, name).written().description(tl!("Chats")).id_salt("claude chats");
        // Not over the open list.
        if label.elided && self.claude.menu != Some(Menu::Chats) {
            face = face.tooltip(chat.title.clone());
        }
        let title = face.show_at(ui, rect);
        if title.clicked() {
            acts.push(Act::Toggle(Menu::Chats, title.response.id));
        }
        let chevron = pos2(rect.left() + 8.0 + label.size().x + 6.0, rect.top());
        text_at(ui, rect.left() + 8.0, rect.center().y, label);
        glyph(ui, Rect::from_min_size(chevron, vec2(14.0, 30.0)), icons::CHEVRON, 14.0, Ink::Muted);
        if icon_button_at(ui, button(30.0), icons::PLUS, tl!("New chat"), 16.0, true).clicked() {
            acts.push(Act::New);
        }
        if icon_button_at(ui, button(0.0), icons::CLOSE, tl!("Close panel"), 16.0, true).clicked() {
            acts.push(Act::ClosePanel);
        }
        rect
    }

    fn claude_act(&mut self, ctx: &egui::Context, act: Act) {
        let active = self.claude.chats.active;
        match act {
            Act::Select(i) => {
                self.claude.menu = None;
                self.claude_select(i);
                focus_text(ctx);
            }
            Act::New => {
                self.claude.menu = None;
                // An empty chat is a new one already.
                if !self.claude.chats.tabs[active].is_empty() {
                    self.claude_open_chat(ChatTab::default());
                }
                focus_text(ctx);
            }
            Act::Delete(i) => self.claude_delete_chat(i),
            Act::Toggle(menu, opener) => self.claude.toggle_menu(menu, Some(opener)),
            Act::CloseMenu => self.claude_close_menu(),
            Act::ClosePanel => self.claude.open = false,
            Act::Start(starter) => self.claude_start_with(ctx, starter),
            Act::Remove(i) => {
                let pending = &mut self.claude.chats.tabs[active].pending;
                if i < pending.len() {
                    pending.remove(i);
                    self.claude_save();
                }
            }
            Act::RemovePicture(n) => {
                take_picture(&mut self.claude.input, n);
                self.claude.caret = Some(self.claude.input.len());
                focus_text(ctx);
            }
            Act::ShowChip(turn, chip) => self.claude_show_chip(turn, chip),
            Act::ShowPage(view, page) => self.claude_show_page(view, page),
            Act::Copy(turn) => {
                if let Some(turn) = self.claude.chats.tabs[active].turns.get(turn) {
                    ctx.copy_text(turn.answer.clone());
                }
            }
            Act::CopyQuestion(turn) => {
                if let Some(turn) = self.claude.chats.tabs[active].turns.get(turn) {
                    ctx.copy_text(turn.question.clone());
                }
            }
            Act::Fork(turn) => {
                self.claude_fork(turn);
                focus_text(ctx);
            }
            Act::Rewind(turn) => {
                self.claude_rewind(turn);
                focus_text(ctx);
            }
            Act::Edit(turn) => self.claude_edit(turn),
            Act::EditSave => {
                self.claude_edit_save();
                focus_text(ctx);
            }
            Act::EditCancel => {
                self.claude.editing = None;
                focus_text(ctx);
            }
            Act::Undo => {
                self.claude_undo();
                focus_text(ctx);
            }
            Act::Quote => {
                self.claude_quote(ctx);
                focus_text(ctx);
            }
            Act::SideChat => {
                self.claude_side_chat(ctx);
                focus_text(ctx);
            }
            Act::AskAgain(turn) => self.claude_ask_again(turn),
            // Send and Stop take each other's place, and the keys would go to the page with the one that is gone.
            Act::Send => {
                self.claude_send();
                focus_text(ctx);
            }
            Act::Stop => {
                self.claude_stop();
                focus_text(ctx);
            }
            Act::Pick(candidate, start, end) => {
                if self.claude.input.get(start..end).is_some() {
                    self.claude.input.replace_range(start..end, "");
                    self.claude.caret = Some(start);
                    focus_text(ctx);
                }
                self.claude_add(ctx, candidate);
            }
            Act::Add(candidate) => {
                self.claude_add(ctx, candidate);
                focus_text(ctx);
            }
            Act::AddFiles => self.claude_add_files(),
            Act::AddFolder => self.claude_pick(PickRequest::folder("claude")),
            Act::TypeAt => {
                self.claude.menu = None;
                self.claude.mention.dismissed = None;
                let input = &mut self.claude.input;
                let at = self.claude.caret.filter(|at| input.is_char_boundary(*at)).unwrap_or(input.len());
                // An `@` inside a word is part of the word.
                let word = if input[..at].ends_with(|c: char| !c.is_whitespace()) { " @" } else { "@" };
                input.insert_str(at, word);
                self.claude.caret = Some(at + word.len());
                focus_text(ctx);
            }
            Act::Model(model) => {
                self.claude.chats.set_model(model);
                self.claude_save();
            }
            Act::Effort(effort) => {
                self.claude.chats.set_effort(effort);
                self.claude_save();
            }
        }
    }

    /// Adds what a menu offers to the next question of the active chat.
    fn claude_add(&mut self, ctx: &egui::Context, candidate: Candidate) {
        self.claude.menu = None;
        let chip = match candidate {
            Candidate::ThisPage => self.claude_this_page(ctx),
            Candidate::ThisDoc => self.claude_this_doc(),
            Candidate::Typed(path) if !path.exists() => {
                self.notify(format!("{} {}", tl!("No such file or folder:"), path.display()));
                None
            }
            Candidate::Open(path) | Candidate::Folder(path) | Candidate::Typed(path) => Some(Chip::File { path }),
        };
        if let Some(chip) = chip {
            self.claude_add_chip(chip);
        }
    }

    /// Asks for files or a folder and adds them to the chat that is showing now, if it is still there by then.
    fn claude_pick(&mut self, request: PickRequest) {
        self.claude.menu = None;
        let ticket = self.claude.picking.iter().map(|(t, _)| t + 1).max().unwrap_or(0);
        self.claude.picking.push((ticket, Some(self.claude.chats.active)));
        self.pick_file(request, None, move |app, _, picked| {
            let Some(at) = app.claude.picking.iter().position(|(t, _)| *t == ticket) else { return };
            let (_, Some(chat)) = app.claude.picking.swap_remove(at) else { return };
            for path in picked.paths() {
                app.claude_add_chip_to(chat, Chip::File { path });
            }
        });
    }

    /// The Add files to Claude command.
    pub(crate) fn claude_add_files(&mut self) {
        self.claude_pick(PickRequest::open_many("claude"));
    }

    /// Adds `chat` and shows it.
    pub(super) fn claude_open_chat(&mut self, chat: ChatTab) {
        let new = self.claude.chats.tabs.len();
        self.claude.chats.tabs.push(chat);
        self.claude_select(new);
    }

    /// Saves the pictures that were just pasted and puts their markers in the text.
    fn claude_keep_pictures(&mut self, ctx: &egui::Context) {
        let written = self.claude_keep_picture(self.claude.pasted.arrived.clone(), self.claude.pasted.next());
        let arrived = self.claude.editing.as_ref().and_then(|e| e.pasted.arrived.clone());
        let edited = self.claude_keep_picture(arrived, self.claude.editing.as_ref().map_or(1, |e| e.pasted.next()));
        let keep = |pasted: &mut Pasted, picture: Option<super::draft::Picture>| {
            pasted.arrived = None;
            if let Some(picture) = picture {
                pasted.insert = Some(marker(picture.n));
                pasted.all.push(picture);
                ctx.request_repaint();
            }
        };
        keep(&mut self.claude.pasted, written);
        if let Some(editing) = &mut self.claude.editing {
            keep(&mut editing.pasted, edited);
        }
    }

    /// Saves `image` as picture `n`; a failure is shown.
    fn claude_keep_picture(&mut self, image: Option<Arc<egui::ColorImage>>, n: usize) -> Option<super::draft::Picture> {
        let image = image?;
        let [w, h] = image.size.map(|side| u32::try_from(side).unwrap_or(u32::MAX));
        let saved = pdfcraft_engine::export::encode_png(w, h, bytemuck::cast_slice(&image.pixels))
            .and_then(|png| self.claude_store_png(&png, n - 1, "pasted"));
        match saved {
            Ok(png) => Some(super::draft::Picture { n, png }),
            Err(e) => {
                self.notify(format!("{} {e}", tl!("Couldn't save the picture for Claude:")));
                None
            }
        }
    }

    /// Shows chat `i`. An empty chat that is left behind is dropped.
    fn claude_select(&mut self, i: usize) {
        let left = self.claude.chats.active;
        if i == left || i >= self.claude.chats.tabs.len() {
            return;
        }
        self.claude.chats.active = i;
        self.claude.shown_turn = None;
        self.claude.send_when_ready = false;
        (self.claude.undo, self.claude.editing, self.claude.bar) = (None, None, None);
        if self.claude.chats.tabs[left].is_empty() {
            self.claude_drop_chat(left);
        }
        self.claude_save();
    }

    /// Deletes chat `i`; an answer that is still coming in it is stopped.
    fn claude_delete_chat(&mut self, i: usize) {
        if self.claude.running.as_ref().is_some_and(|(r, _)| *r == i) {
            self.claude_stop();
        }
        if i == self.claude.chats.active {
            self.claude.shown_turn = None;
            self.claude.send_when_ready = false;
        }
        self.claude_drop_chat(i);
        self.claude_save();
    }

    /// Takes chat `i` out, keeping what is known by a chat's index with its chat.
    pub(super) fn claude_drop_chat(&mut self, i: usize) {
        (self.claude.undo, self.claude.editing, self.claude.bar) = (None, None, None);
        if let Some((r, _)) = self.claude.running.as_mut()
            && *r > i
        {
            *r -= 1;
        }
        for (_, chat) in &mut self.claude.picking {
            *chat = chat.filter(|c| *c != i).map(|c| if c > i { c - 1 } else { c });
        }
        self.claude.auto_doc = self.claude.auto_doc.iter().filter(|t| **t != i).map(|t| if *t > i { t - 1 } else { *t }).collect();
        self.claude.chats.close_tab(i);
    }

    /// Asks `starter`, with the document or the page it is about, as soon as the document's text is read.
    fn claude_start_with(&mut self, ctx: &egui::Context, starter: Starter) {
        let active = self.claude.chats.active;
        let whole = self.claude.chats.tabs[active].pending.iter().any(|c| matches!(c, Chip::ThisDoc { .. }));
        let chip = match starter {
            Starter::Page => self.claude_this_page(ctx),
            _ if whole => None,
            _ => self.claude_this_doc(),
        };
        if chip.is_none() && (starter == Starter::Page || !whole) {
            return;
        }
        if let Some(chip) = chip {
            self.claude_add_chip(chip);
        }
        self.claude.input = starter.question().to_owned();
        self.claude.send_when_ready = true;
    }

    /// Escape in the panel, when no control took it: it closes the open menu, else it stops the answer that is showing.
    /// With neither, the key is left to the window.
    pub(crate) fn claude_escape(&mut self, ctx: &egui::Context) {
        let in_text = std::mem::take(&mut self.claude.escaped);
        if !self.claude.open || self.modal_open() || (self.claude.menu.is_none() && self.claude.bar.is_none() && !self.claude.answering_here()) {
            return;
        }
        if !in_text && !craft::ui::runtime::keys::with_window_intents(ctx, false, |window| window.take_exact(&craft::behavior::Intent::Cancel)) {
            return;
        }
        if self.claude.menu.is_none() && self.claude.bar.take().is_some() {
            ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().clear_selection();
            return;
        }
        let opener = self.claude.menu_opener.take().filter(|_| self.claude.menu.is_some());
        if self.claude.menu.is_some() {
            self.claude_close_menu();
        } else {
            self.claude_stop();
        }
        match opener {
            Some(opener) => {
                craft::ui::runtime::focus::request(ctx, craft::ui::runtime::focus::FocusTarget::Id(opener));
            }
            None => focus_text(ctx),
        }
    }

    /// Closes the open menu; that of an `@` stays closed until another `@` is typed.
    fn claude_close_menu(&mut self) {
        if self.claude.menu.take() == Some(Menu::Mention) {
            self.claude.mention.dismissed = self.claude_mention_at().map(|(start, ..)| start);
        }
    }

    /// The name of the active document.
    pub(super) fn active_doc_name(&self) -> Option<String> {
        let (_, id) = self.active_ids()?;
        Some(self.session.get(id)?.name.clone())
    }

    /// The path of the active document, when it has one.
    pub(super) fn active_doc_path(&self) -> Option<PathBuf> {
        let (_, id) = self.active_ids()?;
        self.session.get(id)?.path.as_ref().map(PathBuf::from)
    }

    /// Writes the chats; a failure is logged, never shown as an answer.
    pub fn claude_save(&self) {
        if let Err(e) = store::save(&self.claude.settings_dir, &self.claude.chats) {
            log::warn!("couldn't save the Claude chats: {e}");
        }
    }

    /// Adds a chip to the active chat's next question and shows the panel.
    pub fn claude_add_chip(&mut self, chip: Chip) {
        self.claude.open = true;
        self.claude_add_chip_to(self.claude.chats.active, chip);
    }

    fn claude_add_chip_to(&mut self, chat: usize, chip: Chip) {
        let pending = &mut self.claude.chats.tabs[chat].pending;
        if !pending.iter().any(|c| c.is_same(&chip)) {
            pending.push(chip);
        }
        self.claude_save();
    }

    /// A new chat over a document starts with `@this-doc`, once.
    fn claude_offer_this_doc(&mut self) {
        let active = self.claude.chats.active;
        let tab = &self.claude.chats.tabs[active];
        if !tab.turns.is_empty() || !tab.pending.is_empty() || self.claude.auto_doc.contains(&active) || self.active_ids().is_none() {
            return;
        }
        self.claude.auto_doc.insert(active);
        if let Some(chip) = self.claude_this_doc() {
            self.claude_add_chip(chip);
        }
    }

    /// The `@this-doc` chip of the active document. Its cache is found or written on a thread, so the chip starts
    /// without one and `claude_poll` fills it in.
    pub fn claude_this_doc(&mut self) -> Option<Chip> {
        let (_, id) = self.active_ids()?;
        if !self.may_copy(id) {
            return None;
        }
        let doc = self.session.get(id)?;
        let doc_path = doc.path.as_ref().map(PathBuf::from);
        let name = doc.name.clone();
        let key = doc_key(doc_path.as_deref(), &name);
        if !self.claude.caching.contains_key(&key) {
            let meta = CacheMeta {
                path: doc_path.clone(),
                title: doc.info.title.clone().unwrap_or_else(|| name.clone()),
                outline: flatten(&doc.info.outline),
            };
            let (bytes, password) = (doc.bytes.clone(), doc.password.as_deref().map(Arc::<str>::from));
            let (root, wake) = (self.claude.root.clone(), self.wake.clone());
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let found = cache::cached(&root, &cache::key(&bytes)).or_else(|| {
                    let key = cache::key(&bytes);
                    let pages = cache::read_page_texts(bytes, password, &AtomicBool::new(false))?;
                    cache::write_cache(&root, &key, &meta, &pages).ok()
                });
                let _ = tx.send(found);
                wake.wake();
            });
            self.claude.caching.insert(key, rx);
        }
        Some(Chip::ThisDoc { doc_path, name, cache: None })
    }

    /// The `@this-page` chip: the page on screen as text and a picture.
    pub fn claude_this_page(&mut self, _ctx: &egui::Context) -> Option<Chip> {
        let (index, id) = self.active_ids()?;
        if !self.may_copy(id) {
            return None;
        }
        let doc = self.session.get(id)?;
        let view = self.views.get(index)?;
        let page = view.current();
        let size = doc.info.pages.get(page).map(|p| (p.width, p.height))?;
        let text = view.session.texts.get(&page).map(|t| t.text_of(0..t.glyphs.len())).unwrap_or_default();
        let (doc_path, name) = (doc.path.as_ref().map(PathBuf::from), doc.name.clone());
        let png = match self.claude_write_png(index, page, [0.0, 0.0, size.0, size.1], &name) {
            Ok(png) => png,
            Err(e) => {
                self.notify(format!("{} {e}", tl!("Couldn't save the page for Claude:")));
                return None;
            }
        };
        Some(Chip::ThisPage { doc_path, name, page, text, png })
    }

    /// Renders `rect` (page view points) of `page` in view `index` and writes it under `<root>/shots/`.
    pub(crate) fn claude_write_png(&self, index: usize, page: usize, rect: [f32; 4], stem: &str) -> Result<PathBuf, String> {
        use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind, Tile};
        let view = self.views.get(index).ok_or("no document")?;
        let doc = self.session.get(view.id).ok_or("no document")?;
        let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
        // 300 ppi, or as fine as one tile can be drawn.
        let scale = (300.0_f32 / 72.0).min(4095.0 / w.max(h).max(1.0)).max(0.01);
        let tile = Tile {
            x: (rect[0] * scale).floor().max(0.0) as u32,
            y: (rect[1] * scale).floor().max(0.0) as u32,
            w: (w * scale).ceil().max(1.0) as u32,
            h: (h * scale).ceil().max(1.0) as u32,
        };
        let config = RenderConfig { password: doc.password.as_deref().map(Arc::from), ..RenderConfig::default() };
        let out = PageRenderer::new(doc.bytes.clone(), config).render(RenderRequest {
            page,
            kind: RequestKind::Pixels,
            tile: Some(tile),
            scale,
            tag: 0,
            preview: false,
        });
        if let Some(e) = out.error {
            return Err(e);
        }
        let png = pdfcraft_engine::export::encode_png(out.width, out.height, &out.rgba)?;
        self.claude_store_png(&png, page, stem)
    }

    /// Writes PNG bytes under `<root>/shots/` and returns the file.
    fn claude_store_png(&self, png: &[u8], page: usize, stem: &str) -> Result<PathBuf, String> {
        let dir = self.claude.root.join("shots");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let stem: String = stem.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        let path = dir.join(format!("{stem}-p{}-{ms}.png", page + 1));
        std::fs::write(&path, png).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// Shows the page a chip of the history was made on, and tints it again.
    pub fn claude_show_chip(&mut self, turn: usize, chip: usize) {
        let active = self.claude.chats.active;
        let Some(c) = self.claude.chats.tabs[active].turns.get(turn).and_then(|t| t.chips.get(chip)).cloned() else { return };
        let (doc_path, name, page) = match c {
            Chip::Text { doc_path, name, page, .. } | Chip::Area { doc_path, name, page, .. } | Chip::ThisPage { doc_path, name, page, .. } => {
                (doc_path, name, page)
            }
            Chip::ThisDoc { .. } | Chip::File { .. } | Chip::Said { .. } => return,
        };
        let open = self.claude_view_of(doc_path.as_deref(), &name);
        let Some(i) = open else {
            self.notify_tr("The document of this comment is not open");
            return;
        };
        self.claude_show_page(i, page);
        self.claude.shown_turn = Some((turn, chip));
    }

    /// Brings view `index` to the front, at `page`.
    fn claude_show_page(&mut self, index: usize, page: usize) {
        self.active = Some(index);
        self.views[index].session.pending_page = Some((page, None));
    }

    /// Per frame, panel open or not: takes "Ask Claude" requests from the selection bar, draws the comment popover and
    /// hands each page the tints it paints.
    fn claude_comments(&mut self, ui: &mut egui::Ui) {
        for i in 0..self.views.len() {
            let Some((page, quote, quads)) = self.views[i].session.ask_claude.take() else { continue };
            if !self.may_copy(self.views[i].id) {
                continue;
            }
            let Some(doc) = self.session.get(self.views[i].id) else { continue };
            let last = quads.last().copied().unwrap_or_default();
            let corner = doc.info.pages.get(page).map_or([0.0; 2], |p| p.user_to_view(last[2].max(last[6]) as f32, last[1].max(last[3]) as f32));
            let chip = Chip::Text { doc_path: doc.path.as_ref().map(PathBuf::from), name: doc.name.clone(), page, quote, note: String::new(), quads };
            self.claude.asking = Some(Asking { view: i, page, at: [f64::from(corner[0]), f64::from(corner[1])], draft: String::new(), chip });
        }
        let mut finished = None;
        if let Some(asking) = self.claude.asking.as_mut() {
            match self.views.get(asking.view) {
                None => finished = Some(None),
                Some(view) => {
                    // Scrolled away: the draft waits for the page to come back.
                    let anchor = view
                        .page_xform(asking.page)
                        .map(|xf| xf.norm_to_screen(asking.at[0] as f32 / xf.pw, asking.at[1] as f32 / xf.ph))
                        .filter(|p| view.viewport_rect().contains(*p));
                    if anchor.is_some() {
                        let out = CommentComposer::new(anchor, &mut asking.draft)
                            .header(tl!("Ask Claude"), "")
                            .hint(tl!("Add an optional comment…"))
                            .draft_kind(ComposerDraft::Edit)
                            .close(ComposerClose::OnPostOrCancel)
                            .fixed_rows()
                            .show(ui);
                        if out.cancelled {
                            finished = Some(None);
                        } else if let Some(note) = out.posted {
                            finished = Some(Some(note));
                        }
                    }
                }
            }
        }
        if let Some(result) = finished
            && let Some(asking) = self.claude.asking.take()
            && let Some(note) = result
        {
            let mut chip = asking.chip;
            if let Chip::Text { note: n, .. } | Chip::Area { note: n, .. } = &mut chip {
                *n = note;
            }
            self.claude_add_chip(chip);
        }
        for i in 0..self.views.len() {
            let Some(doc) = self.session.get(self.views[i].id) else { continue };
            let path = doc.path.as_ref().map(PathBuf::from);
            let mut tints = self.claude.tints_for(path.as_deref(), &doc.name);
            for (page, tint) in &mut tints {
                // Text quads are kept in user space; the pages tint in view space.
                if let (Tint::Quads(quads), Some(info)) = (tint, doc.info.pages.get(*page)) {
                    for q in quads {
                        for k in 0..4 {
                            let v = info.user_to_view(q[2 * k] as f32, q[2 * k + 1] as f32);
                            (q[2 * k], q[2 * k + 1]) = (f64::from(v[0]), f64::from(v[1]));
                        }
                    }
                }
            }
            if self.views[i].session.claude_tints != tints {
                self.views[i].session.claude_tints = tints;
            }
        }
    }

    /// Ask Claude about an area picked with the Snapshot tool.
    pub(crate) fn claude_ask_area(&mut self, _ctx: &egui::Context, index: usize, page: usize, view_rect: [f32; 4]) {
        let Some(view) = self.views.get(index) else { return };
        if !self.may_copy(view.id) {
            return;
        }
        let Some(view) = self.views.get(index) else { return };
        let Some(doc) = self.session.get(view.id) else { return };
        let (doc_path, name) = (doc.path.as_ref().map(PathBuf::from), doc.name.clone());
        // The picture the Snapshot tool just took, when it is of this area; otherwise the area is drawn again.
        let saved = match self.last_snapshot.as_ref() {
            Some((w, h, pixels)) if self.last_snapshot_of == Some((view.id, page, view_rect)) => {
                pdfcraft_engine::export::encode_png(*w, *h, pixels).and_then(|png| self.claude_store_png(&png, page, &name))
            }
            _ => self.claude_write_png(index, page, view_rect, &name),
        };
        let png = match saved {
            Ok(png) => png,
            Err(e) => {
                self.notify(format!("{} {e}", tl!("Couldn't save the area for Claude:")));
                return;
            }
        };
        self.views[index].session.area_pick = None;
        let chip = Chip::Area { doc_path, name, page, rect: view_rect, png, note: String::new() };
        let at = [f64::from(view_rect[2]), f64::from(view_rect[3])];
        self.claude.asking = Some(Asking { view: index, page, at, draft: String::new(), chip });
    }
}

/// What identifies a document while its cache is written.
pub(super) fn doc_key(path: Option<&Path>, name: &str) -> String {
    format!("{}|{name}", path.map(|p| p.display().to_string()).unwrap_or_default())
}

/// The outline as (depth, title, page) rows.
fn flatten(items: &[pdfcraft_render::OutlineItem]) -> Vec<(usize, String, usize)> {
    fn walk(items: &[pdfcraft_render::OutlineItem], depth: usize, out: &mut Vec<(usize, String, usize)>) {
        for item in items.iter().take(2000) {
            if let Some(page) = item.page {
                out.push((depth, item.title.clone(), page));
            }
            if depth < 16 {
                walk(&item.children, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(items, 0, &mut out);
    out
}
