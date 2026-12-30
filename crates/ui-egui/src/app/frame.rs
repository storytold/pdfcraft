use super::PdfCraftApp;

use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::shell::embed;

impl PdfCraftApp {
    /// The app's part of [`eframe::App::raw_input_hook`], before egui reads the frame's input:
    /// the runtime hands over what it gathered since the last frame (the commands fired) and takes this frame's root values,
    /// command states and host. eframe calls the hook once per frame, before the first pass, so
    /// a second pass of the same frame runs on what this call set and fires nothing twice.
    pub(super) fn prepare_raw_input(&mut self, ctx: &egui::Context, _raw: &mut egui::RawInput) {
        // The toolkit gives the undecorated window its caption back whenever it changes the window's flags (maximize,
        // restore, ...): take it off again before the frame is laid out.
        #[cfg(target_os = "windows")]
        if let Some(window_frame) = self.window_frame.as_mut() {
            window_frame();
        }
        // The root owns the title-bar policy; apply preference changes only once.
        if !self.detached_document_window && ctx.viewport_id() == egui::ViewportId::ROOT && self.applied_title_bar != Some(self.title_bar_choice) {
            self.applied_title_bar = Some(self.title_bar_choice);
            self.set_title_bar_choice(ctx, self.title_bar_choice);
        }
        self.control_before_input(ctx);
        embed::before_input(ctx, |output| {
            self.handle_frame_output(ctx, output, ctx.viewport_id());
            self.sync_host_locale();
            let commands = crate::commands::catalog::command_input(self, ctx);
            FrameInput::new(self.root_env(ctx)).commands(commands).host(self.host.clone())
        });
        self.last_frame_active = self.active_ids().map(|(_, id)| id);
    }

    pub(crate) fn handle_frame_output(&mut self, ctx: &egui::Context, output: FrameOutput, viewport: egui::ViewportId) {
        let scope = self.take_agent_command_guard();
        crate::agent_scope::confine(scope.as_ref(), || {
            let typing_refused = std::mem::take(&mut self.typing_refused);
            for fired in &output.fired {
                // Rejected field input also rejects a following key command in its
                // owning window; menu and automation requests keep their own checks.
                if typing_refused && fired.source == craft::ui::runtime::commands::FireSource::Key {
                    continue;
                }
                self.run_fired(ctx, fired, viewport);
            }
            for declined in &output.declined {
                self.run_declined(declined);
            }
        });
    }

    fn sync_host_locale(&mut self) {
        let Some(catalogs) = self.host.i18n() else { return };
        let language = crate::i18n::Lang::from_pref(&self.language);
        let date_language = self.session.date_language().unwrap_or(language.code());
        if self.host_date_language.as_deref() != Some(date_language) {
            catalogs.set_dates(craft_i18n::DateFormat::new(&craft_i18n::Region::from_tag(date_language)));
            self.host_date_language = Some(date_language.to_string());
        }
        // The shared widgets' own words (Preferences' title, page list, OK, Apply, Cancel) follow open Preferences'
        // language pick, as the app's strings do, so the preview is one language. Dates keep the saved one.
        let drawn = self.drawn_language();
        let lang = catalogs.from_code(drawn.code()).unwrap_or(craft_i18n::Lang::EN);
        if self.host.lang() != lang {
            self.host = std::sync::Arc::new(self.host.with_lang(lang));
        }
    }
}
