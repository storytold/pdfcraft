use super::*;

impl PiDFApp {
    /// Run a catalogue command. Commands that aren't implemented yet say which milestone ships them.
    pub fn run_command(&mut self, command: &str) {
        if let Some(spec) = pidf_engine::commands::command(command) {
            use pidf_engine::commands::Needs;
            // A tool that needs a document, chosen with none open, asks for the file and then
            // runs on it, instead of only saying to open one first.
            let needs_document = !matches!(spec.needs, Needs::Nothing | Needs::Undo | Needs::Redo);
            let is_tool =
                pidf_engine::catalog::TOOL_GROUPS.iter().flat_map(|g| g.sections.iter().flat_map(|s| s.items.iter())).any(|i| i.command == spec.id);
            if self.active.is_none() && needs_document && is_tool && !self.command_enabled(spec) {
                self.open_then_run(spec);
                return;
            }
            self.execute(command);
            return;
        }
        // Not implemented yet: say which milestone ships it.
        let when = pidf_engine::catalog::TOOL_GROUPS
            .iter()
            .flat_map(|g| g.sections.iter().flat_map(|s| s.items.iter()))
            .find(|i| i.command == command)
            .map(|i| match i.availability {
                pidf_engine::catalog::Availability::Planned(m) => crate::i18n::fmt(tl!("ships in milestone {m}"), &[("m", m)]),
                pidf_engine::catalog::Availability::Provider => tl!("needs an AI provider (off by default)").to_string(),
                pidf_engine::catalog::Availability::Ready => tl!("is available").to_string(),
            })
            .unwrap_or_else(|| tl!("is not available yet").to_string());
        self.notify_fmt("`{command}` {when}", &[("command", command), ("when", &when)]);
    }

    /// Ask for a file to open, then run `spec` on it once it is open (or unlocked). Nothing runs
    /// when the picker is cancelled or the file doesn't open.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_then_run(&mut self, spec: &'static pidf_engine::commands::CommandSpec) {
        self.startup_superseded = true;
        let dialog = Self::open_picker().set_title(tl!(spec.label).trim_end_matches('…'));
        let command = spec.id;
        self.ask_one(pickers::Ask::File(dialog), None, move |app, path| {
            let path = path.to_string_lossy().into_owned();
            app.open_path_then(&path, Some(command));
        });
    }

    /// Browsers read the picked file asynchronously; it opens, and the tool can be chosen again.
    #[cfg(target_arch = "wasm32")]
    fn open_then_run(&mut self, _spec: &'static pidf_engine::commands::CommandSpec) {
        self.open_dialog();
    }

    /// Show the Tools pane, leaving Read for the workspace that shows it.
    pub(crate) fn reveal_tools(&mut self) {
        self.leave_read_for_tools();
        self.left_open = true;
    }

    /// Read shows the document with no tools around it, and PDFs open in it. A tool chosen there
    /// (from the Edit and Sign menus, View ▸ Tools, the command search or a shortcut) brings the
    /// tools back: the workspace with the quick toolbar and the Tools pane, the side panel as it
    /// was before Read, and the tool kept.
    pub(crate) fn leave_read_for_tools(&mut self) {
        if self.mode != Mode::Read {
            return;
        }
        self.mode = Mode::AllTools;
        let before = self.right_before_read.take();
        if self.right.is_none() {
            self.right = before;
        }
    }

    /// Checked each frame: in Read, a tool other than Select and Hand (which read) in use, or a
    /// tool's panel just chosen, brings the tools back, where the tool, its options and its panel
    /// show. The commands, menus and keys that pick a tool need not know about Read.
    pub(crate) fn leave_read_for_chosen_tool(&mut self) {
        let tool_in_use = !matches!(self.quick_tool, QuickTool::Select | QuickTool::Hand);
        let panel_chosen = self.left_open && self.left != self.left_last_frame && !matches!(self.left, LeftPanel::AllTools);
        if self.mode == Mode::Read && (tool_in_use || panel_chosen) {
            self.leave_read_for_tools();
        }
        self.left_last_frame = self.left;
    }

    /// Close the Tools pane (the Edit panel's Close, the pane's own close, View ▸ Tools pane).
    /// The Edit, Convert and E-Sign workspaces have no tab to leave them by, so closing their
    /// pane leaves the workspace as well: Edit text & images goes down with the Edit panel
    /// instead of staying lit in the quick toolbar with no panel open. Under All tools the pane
    /// only hides, and keeps its tool for when it is shown again.
    pub(crate) fn close_tools_pane(&mut self) {
        if matches!(self.mode, Mode::Edit | Mode::Convert | Mode::Sign) {
            self.left = LeftPanel::AllTools;
            self.enter_mode(Mode::AllTools);
        }
        self.left_open = false;
    }

    /// Enter a tool from the catalogue, Home, palette or control channel. Organize is a
    /// workspace, so opening its panel also opens the page grid (without toggling it off).
    pub(crate) fn select_tool(&mut self, id: &'static str) {
        // Edit a PDF turns on Edit text & images at once, as the Edit workspace does
        // (`enter_mode`), so the page is editable without a second click. Leaving it for another
        // tool from All tools puts editing down again; the Edit workspace keeps it, as before. A
        // tool chosen in Read leaves Read first, for the workspace that shows it.
        self.leave_read_for_tools();
        if id == "edit" {
            self.quick_tool = QuickTool::EditText;
        } else if self.mode != Mode::Edit
            && self.left == LeftPanel::Tool("edit")
            && matches!(self.quick_tool, QuickTool::EditText | QuickTool::AddText)
        {
            self.put_down_edit_text();
        }
        self.left = LeftPanel::Tool(id);
        self.reveal_tools();
        if let Some(view) = self.active.and_then(|i| self.views.get_mut(i)) {
            if id == "organize" {
                view.open_organize();
            } else {
                view.organize = false;
            }
        }
    }

    /// Select the workspace and its matching tool panel, just like the mode bar. The tool goes
    /// with the workspace as [`Self::enter_mode`] sets it.
    pub(crate) fn select_mode(&mut self, mode: Mode) {
        self.enter_mode(mode);
        if mode == Mode::Read {
            self.left_open = true;
        } else {
            self.reveal_tools();
        }
        if let Some(view) = self.active.and_then(|i| self.views.get_mut(i)) {
            view.organize = false;
        }
        self.left = match mode {
            Mode::Edit => LeftPanel::Tool("edit"),
            Mode::Convert => LeftPanel::Tool("export"),
            Mode::Sign => LeftPanel::Tool("fill_sign"),
            _ => LeftPanel::AllTools,
        };
    }

    /// Changes the workspace and the tool that goes with it. The mode bar (through
    /// [`Self::select_mode`]), the Read mode command and the tool panels' back arrows all come
    /// here, so they leave Edit alike. Edit turns on Edit text & images at once, as Acrobat does:
    /// every paragraph and image on the page gets its box and is editable with one click. Leaving
    /// Edit puts the editing tools down again and applies a paragraph still open in the editor.
    pub(crate) fn enter_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode == Mode::Edit {
            self.quick_tool = QuickTool::EditText;
        } else if matches!(self.quick_tool, QuickTool::EditText | QuickTool::AddText) {
            self.put_down_edit_text();
        }
        // Read mode hides the quick toolbar, so no other tool may stay active there. Opening a
        // document (which opens in Read) comes here without `switch_mode`. The tool panel kept
        // while reading isn't one just chosen (`leave_read_for_chosen_tool`).
        if mode == Mode::Read {
            self.quick_tool = QuickTool::Select;
            self.left_last_frame = self.left;
        }
    }

    /// Back to the Select tool from an editing tool. A paragraph still open in the editor is
    /// applied, as clicking away from it does; left open, its page would keep showing the
    /// paragraph's text removed with no editor over it.
    pub(crate) fn put_down_edit_text(&mut self) {
        self.quick_tool = QuickTool::Select;
        if let Some(ed) = self.active.and_then(|i| self.views.get_mut(i)).and_then(|v| v.line_editor.take())
            && let Some(edit) = edit_text_ui::finished_edit(ed)
        {
            self.apply_edit(edit);
        }
    }

    /// Switches workspace because the user chose to (mode bar, Read mode command). Entering Read
    /// mode closes the right panel, as Acrobat's Read mode hides its panes, and leaving it reopens
    /// that panel. The rail stays in Read mode, and its buttons open panels there too (#932).
    /// Read mode hides the quick toolbar, so entering it also puts the current tool down.
    pub(crate) fn switch_mode(&mut self, mode: Mode, select_tools: bool) {
        let was_read = self.mode == Mode::Read;
        if select_tools {
            self.select_mode(mode);
        } else {
            self.enter_mode(mode);
        }
        if mode == Mode::Read && !was_read {
            self.right_before_read = self.right.take();
            // An editing tool is put down so its open paragraph is applied, as `select_mode` does.
            if matches!(self.quick_tool, QuickTool::EditText | QuickTool::AddText) {
                self.put_down_edit_text();
            } else {
                self.quick_tool = QuickTool::Select;
            }
        } else if mode != Mode::Read && was_read {
            let before = self.right_before_read.take();
            if self.right.is_none() {
                self.right = before;
            }
        }
    }

    /// Opens a right panel, or closes it with `None`, because the user chose to. Closing Comments
    /// keeps comment tools from reopening it; opening it again lets them (#225). A choice made in
    /// Read mode replaces the pane saved on the way in, so leaving Read mode doesn't undo it.
    pub fn choose_right_panel(&mut self, panel: Option<RightPanel>) {
        if self.mode == Mode::Read {
            self.right_before_read = None;
        }
        if panel == Some(RightPanel::Comments) {
            self.comments_panel_closed = false;
        } else if panel.is_none() && self.right == Some(RightPanel::Comments) {
            self.comments_panel_closed = true;
        }
        if panel.is_some() {
            self.right_panel_closed = false;
        } else if self.right.is_some() {
            self.right_panel_closed = true;
        }
        self.right = panel;
        if let Some(panel) = panel {
            self.last_right = panel;
        }
    }

    /// F4: closes the side panel, or reopens the one open last.
    pub(crate) fn toggle_side_panel(&mut self) {
        self.choose_right_panel(if self.right.is_some() { None } else { Some(self.last_right) });
    }
}
