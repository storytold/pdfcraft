use super::{PdfCraftApp, QuickTool, RightPanel, object_ui, prepare};

impl PdfCraftApp {
    /// The keys the app reads itself, after the runtime has fired the catalog's commands (V and H
    /// are the chords of `view.select_tool` and `view.hand_tool`; the held Space is the tool host's
    /// momentary Hand) and the tool host has taken its tools' keys.
    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        // Dialogs and prompts are modal: nothing runs underneath them (⌘W closed the file behind
        // Preferences, #870).
        if self.modal_open() || self.prompts.full_screen.is_some() {
            return;
        }
        // The window's Escape: the one no component took this pass (a dialog, a menu, a field, the
        // canvas's tool and sessions all take theirs first). Escape moves nothing, so the
        // direction does not matter.
        let cancel = craft::ui::runtime::keys::with_window_intents(ctx, false, |window| window.take_exact(&craft::behavior::Intent::Cancel));
        if cancel {
            self.escape(ctx);
        }
    }

    /// The app's one Escape arm, run once after the tool host has taken Escape: it ends Select All
    /// of the document, or else closes Find, or else leaves full screen, or else leaves the tool in
    /// use for the Select tool (as V does). Select and Hand are the tools one rests on, so Escape
    /// keeps them. Esc closes one thing at a time (#5302): the camera, a field, a
    /// selection, a drawing in progress and an open menu took theirs before this arm, so full screen
    /// and the tool stay while any of them is open; a second Escape then leaves the tool. With
    /// Preferences ▸ Esc leaves full screen off, only ⌘L / Ctrl+L leaves it. A Combine file shown
    /// large keeps Escape for itself.
    fn escape(&mut self, _ctx: &egui::Context) {
        let view = self.active.and_then(|i| self.views.get_mut(i));
        // Select All of the document holds no page selection, so no tool clears it (#9397): under
        // any tool, Escape ends it here.
        if let Some(view) = view.filter(|v| v.all_text_active()) {
            view.session.all_text = false;
        } else if let Some(view) = self.active.and_then(|i| self.views.get_mut(i))
            && view.escape_closes_find()
        {
            view.find = None;
        } else if self.full_screen() && self.full_screen_escape_exits && self.combine_tab.preview.is_none() {
            self.set_full_screen(false);
        } else if !matches!(self.quick_tool, QuickTool::Select | QuickTool::Hand) && self.combine_tab.preview.is_none() {
            self.quick_tool = QuickTool::Select;
        }
    }
}

impl PdfCraftApp {
    /// Select all (`edit.select_all`): the page grid's pages while the Pages panel has the
    /// keyboard, the comments shown while the Comments panel has it, else the document's objects,
    /// fields or text for the tool in use. The runtime fires the command only when no modal or text
    /// field has the key.
    pub(crate) fn select_all(&mut self, i: usize, ctx: &egui::Context) {
        if self.views.get(i).is_none() {
            return;
        }
        let view = &self.views[i];
        let owns_keyboard = |panel, focus: Option<egui::Id>| self.right() == Some(panel) && focus.is_some_and(|id| ctx.memory(|m| m.has_focus(id)));
        let pages_owns_keyboard = owns_keyboard(RightPanel::Pages, view.pages_focus_id);
        let comments_owns_keyboard = owns_keyboard(RightPanel::Comments, view.session.comments.panel_focus_id);
        // A paragraph or text box open for typing keeps ⌘A for its own text.
        let edit_objects = self.quick_tool == QuickTool::EditText && view.session.line_editor.is_none() && view.session.content.draft.is_none();
        if pages_owns_keyboard {
            self.views[i].select_all_pages();
        } else if comments_owns_keyboard {
            self.views[i].session.comments.select_all_request = true;
        } else if let Some(doc) = self.session.get(view.id).filter(|d| edit_objects && d.allows_modification()) {
            object_ui::select_all(&mut self.views[i], doc);
        } else if self.is_preparing() {
            if let Some(doc) = self.session.get(self.views[i].id) {
                prepare::select_all(&mut self.views[i], &doc.form);
            }
        } else {
            self.views[i].select_all();
        }
    }
}
