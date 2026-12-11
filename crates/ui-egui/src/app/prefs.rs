use super::*;
use pidf_engine::print::names as print_names;

/// [`PiDFApp::date_text`] for callers that already borrow other parts of the app.
pub(crate) fn date_text(session: &Session, fmt: Option<&str>) -> Result<String, String> {
    let lang = session.date_language().unwrap_or(i18n::current().code());
    session.today_text(fmt, Some(lang))
}

/// Today in Preferences ▸ Date format for stamping into a PDF; refused when it has characters
/// Fill & Sign can't write yet (see [`pidf_engine::dates::unwritable`]).
pub(crate) fn date_text_for_pdf(session: &Session) -> Result<String, String> {
    let lang = session.date_language().unwrap_or(i18n::current().code());
    session.today_text_for_pdf(None, Some(lang))
}

/// The longest author name kept (Preferences ▸ Identity, restored settings).
pub(crate) const MAX_AUTHOR_CHARS: usize = 200;

/// A restored colour: an `[r, g, b]` array of finite numbers, each clamped to 0–1 (restored
/// settings are untrusted). Anything else (a string, a wrong length, a null or a non-finite
/// number) is refused whole, so the caller keeps its default.
fn rgb_triple(v: &serde_json::Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let mut out = [0.0f64; 3];
    for (slot, x) in out.iter_mut().zip(a.iter()) {
        let n = x.as_f64()?;
        if !n.is_finite() {
            return None;
        }
        *slot = n.clamp(0.0, 1.0);
    }
    Some(out)
}

impl PiDFApp {
    /// Sets the user's interface theme preference (Light, Dark, or System).
    /// Choosing one goes back from a theme file to the built-in theme.
    pub fn set_theme_preference(&mut self, preference: ThemePreference) {
        self.theme_preference = preference;
        self.theme_file = None;
        if let Some(ctx) = self.ctx.clone() {
            self.sync_theme(&ctx);
            self.apply_theme(&ctx);
        } else {
            self.theme = preference.resolve(None, ThemeKind::Light);
        }
    }

    /// The app-wide reading-colours preference: sets it and applies it to every open document,
    /// not just the active one (Preferences ▸ Reading colours, Acrobat's Replace Document
    /// Colors). A document the change actually touches re-renders.
    pub fn set_reading_colors(&mut self, colors: pidf_render::ReadingColors) {
        self.reading_colors = colors;
        for i in 0..self.views.len() {
            // Idempotent per document: the engine says whether anything changed.
            if self.session.set_reading_colors(self.views[i].id, colors) {
                self.views[i].invalidate_content();
            }
        }
        if let Some(gamma) = colors.dark_gamma() {
            self.dark_gamma = gamma;
        }
    }

    /// Whether the documents are shown in the dark mode (View ▸ Dark mode for documents).
    pub fn dark_documents(&self) -> bool {
        self.reading_colors.dark_gamma().is_some()
    }

    /// Turn the documents' dark mode on, at the last gamma chosen, or off (back to the
    /// documents' own colours).
    pub fn set_dark_documents(&mut self, on: bool) {
        self.set_reading_colors(if on { pidf_render::ReadingColors::dark(self.dark_gamma) } else { pidf_render::ReadingColors::default() });
    }

    /// Set the dark mode's gamma (hundredths, kept to its range); the documents re-render when
    /// they are shown dark.
    pub fn set_dark_gamma(&mut self, gamma: u16) {
        self.dark_gamma = gamma.clamp(pidf_render::DARK_GAMMA_RANGE.0, pidf_render::DARK_GAMMA_RANGE.1);
        if let Some(mut colors) = self.reading_colors.params.filter(|p| p.gamma.is_some()) {
            colors.gamma = Some(self.dark_gamma);
            self.set_reading_colors(pidf_render::ReadingColors { params: Some(colors) });
        }
    }

    /// Enable the Linux desktop portal in a native window. Headless contexts keep
    /// their supplied input and never connect to the user's session bus.
    #[cfg(target_os = "linux")]
    pub fn enable_desktop_theme(&mut self) {
        self.desktop_theme_enabled = true;
    }

    /// Today in `fmt` (or Preferences ▸ Date format), with month and weekday names in the date
    /// language, or the interface language when it follows that.
    pub fn date_text(&self, fmt: Option<&str>) -> Result<String, String> {
        date_text(&self.session, fmt)
    }

    /// Serialize the user's persistent state (recent files, theme). Local only.
    pub fn persist(&self) -> String {
        let trusted: Vec<String> = self.session.trusted_certificates().iter().map(pidf_engine::sign::x509::to_pem).collect();
        // The Print dialog's choices that describe how this computer prints (#2001), named as
        // `doc_print` names them. Copies, pages, layout and orientation are one job's.
        let print = serde_json::json!({
            "duplex": print_names::duplex(self.print_draft.duplex),
            "grayscale": self.print_draft.grayscale,
            "collate": self.print_draft.collate,
            "size": print_names::size_mode(self.print_draft.size),
            "custom_scale": self.print_draft.custom_scale,
            "comments_forms": print_names::content(self.print_draft.content),
            "binding": print_names::binding(self.print_draft.binding),
            "as_image": self.print_draft.as_image,
            "dpi": self.print_draft.dpi,
        });
        let mut v = serde_json::json!({
            "side_panels": self.side_panels.to_json(self.left_open),
            "docking_right": self.right,
            "recent": self.recent.iter().take(self.recent_limit).collect::<Vec<_>>(),
            "reopen_last_session": self.reopen_last_session,
            "restore_last_view": self.restore_last_view,
            "last_views": self.last_views_to_save(),
            // Kept only while the preference is on.
            "last_session": self.reopen_last_session.then(|| self.session_to_save()),
            "reload_changed_files": self.reload_changed_files,
            "system_title_bar": self.system_title_bar,
            "pinned_folders": self.pinned.folders,
            "pinned_folders_collapsed": self.pinned.collapsed,
            "theme": self.theme_preference,
            "scroll_speed": self.scroll_speed,
            "invert_middle_drag": self.invert_middle_drag,
            "animation_effects": self.animation_effects,
            "default_mode": self.default_mode,
            "default_layout": canvas::display_token(self.view_defaults.layout, self.view_defaults.continuous),
            "default_zoom": self.view_defaults.zoom_name(),
            "default_view_always": self.always_default_view,
            "highlight_fields": self.view_defaults.highlight_fields,
            "units": self.units,
            "language": self.language,
            "reading_colors": self.reading_colors,
            "dark_gamma": self.dark_gamma,
            // Null follows the system's text scaling.
            "ui_scale": self.ui_scale,
            "text_size": self.text_size,
            "ui_font": self.ui_font,
            "link_preview_size": self.link_preview_size,
            "link_preview_hover": self.link_preview_hover,
            "inferred_previews": self.inferred_previews,
            "flatten_fill_sign": self.flatten_fill_sign_on_save,
            "ask_to_lock_signatures": self.ask_to_lock_signatures,
            "fill_text_size": self.fill_text_size,
            "fill_text_border": self.fill_text_default.width,
            "fill_text_border_color": self.fill_text_default.color,
            "fill_text_border_shape": self.fill_text_default.shape.name(),
            "date_format": self.session.date_format(),
            // Null follows the interface language.
            "date_language": self.session.date_language(),
            "author": self.comment_prefs.author,
            // Per-tool comment defaults (colours, opacity, widths), so Make Current
            // Properties Default survives a restart (#340).
            "comment_styles": self
                .comment_prefs
                .styles()
                .map(|(t, s)| serde_json::json!({
                    "tool": t.command(),
                    "color": s.color,
                    "opacity": s.opacity,
                    "fill_opacity": s.fill_opacity,
                    "text_opacity": s.text_opacity,
                    "width": s.width,
                    "fill": s.fill,
                    "border_color": s.border_color,
                    "border_shape": s.border_shape.name(),
                }))
                .collect::<Vec<_>>(),
            // Default font sizes of new text boxes and callouts (#5767).
            "comment_font_sizes": self
                .comment_prefs
                .font_sizes()
                .map(|(t, size)| serde_json::json!({ "tool": t.command(), "font_size": size }))
                .collect::<Vec<_>>(),
            // Drawn signatures keep their original form (older settings read the same).
            "signature": match &self.signature { Some(fill_sign::SavedSig::Drawn(s)) => Some(s), _ => None },
            "signature_text": match &self.signature { Some(fill_sign::SavedSig::Typed(t)) => Some(t), _ => None },
            "signature_image": match &self.signature { Some(s @ fill_sign::SavedSig::Image(_)) => Some(s), _ => None },
            "initials": self.initials,
            "sign_graphic": self.sign_graphic,
            // macOS Keychain and Windows store identities are read from their OS key stores each time.
            "digital_ids": self.digital_ids.iter().filter(|e| !e.path.starts_with("keychain:") && !e.path.starts_with("windows:")).collect::<Vec<_>>(),
            "trusted": trusted,
            "custom_stamps": stamps_ui::encode(&self.custom_stamps),
            "javascript": self.session.javascript(),
            "actions": actions_ui::encode(&self.custom_actions),
            "combine_columns": self.combine_columns.to_json(),
            "combine_view": self.combine_view.as_str(),
            "combine_zoom": self.combine_zoom,
            "comments_panel_closed": self.comments_panel_closed,
            "right_panel_closed": self.right_panel_closed,
            "ocr": self.ocr_draft.to_pref(),
        });
        // Set apart: one more key inside the macro above passes serde_json's recursion limit.
        v["default_page_gaps"] = serde_json::Value::Bool(self.view_defaults.show_page_gaps);
        v["recent_limit"] = serde_json::json!(self.recent_limit);
        v["fill_text_color"] = serde_json::json!(self.fill_text_color);
        v["full_screen_fill"] = serde_json::Value::Bool(self.view_defaults.full_screen_fill);
        v["full_screen_escape_exits"] = serde_json::Value::Bool(self.full_screen_escape_exits);
        v["redact_prefs"] = self.redact_defaults.to_json();
        v["pinned_tools"] = serde_json::json!(self.pinned_tools);
        // Set outside json! above, which is at serde_json's macro recursion limit.
        v["hide_empty_highlight_hover"] = serde_json::Value::Bool(self.comment_prefs.hide_empty_highlight_hover);
        // The Print dialog's own paper sizes (print.page-setup).
        v["print_custom_papers"] = serde_json::json!(self.print_draft.custom_papers);
        v["show_page_edge_shadows"] = self.show_page_edge_shadows.into();
        v["comment_tool_pinned"] = serde_json::Value::Bool(self.comment_prefs.pinned);
        v["show_secured_notice"] = serde_json::Value::Bool(self.show_secured_notice);
        v["text_links"] = serde_json::Value::Bool(self.text_links);
        v["organize_zoom"] = serde_json::json!(self.organize_zoom);
        // Canonical names survive changes to the order of PAPERS and do not depend on UI language;
        // a custom paper is stored by the name it was given.
        let d = &self.print_draft;
        v["print_paper"] = serde_json::json!((d.paper < d.paper_count()).then(|| d.paper_name()));
        let size = self.print_draft.paper_size();
        v["print_paper_size"] = serde_json::json!([size.0, size.1]);
        v["print_paper_overridden"] = serde_json::json!(self.print_draft.paper_overridden);
        // Also set outside json! above, which is at serde_json's macro recursion limit.
        v["print"] = print;
        // Each printer's paper, sizing and two-sided choice, the one printed to last first (#2001).
        v["print_printers"] = crate::print_ui::setups_to_json(&self.print_draft.setups);
        // The theme file's path only (`app/customize.rs`); a path that isn't Unicode isn't kept.
        v["theme_file"] = self.theme_file.as_ref().and_then(|f| f.path.to_str()).map_or(serde_json::Value::Null, Into::into);
        v.to_string()
    }

    /// Restore state written by `persist`. Unknown or malformed data is ignored.
    pub fn restore(&mut self, json: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
        let panels = side_panels::restore(&v);
        self.side_panels = panels.panels;
        if let Some(open) = panels.tools_open {
            self.left_open = open;
        }
        if let Some(right) = v.get("docking_right") {
            self.right = serde_json::from_value(right.clone()).ok().flatten().filter(|_| !panels.side_closed);
        }
        self.combine_columns = combine_ui::Columns::from_json(&v["combine_columns"]);
        if let Some(view) = v["combine_view"].as_str().and_then(combine_ui::CombineView::parse) {
            self.combine_view = view;
        }
        if let Some(zoom) = v["combine_zoom"].as_f64() {
            self.set_combine_zoom(zoom as f32);
        }
        // Clamped like any grid zoom when the grid next shows; nonsense keeps the usual size.
        if let Some(zoom) = v["organize_zoom"].as_f64().map(|z| z as f32).filter(|z| z.is_finite()) {
            self.organize_zoom = zoom.clamp(*canvas::GRID_ZOOM_RANGE.start(), *canvas::GRID_ZOOM_RANGE.end());
        }
        if let Ok(r) = serde_json::from_value::<Vec<RecentFile>>(v["recent"].clone()) {
            // Entries whose files are gone leave once the window is up: asking here could block
            // startup on a mount that has stopped answering (#5682).
            self.recent_check.restored(r.iter().map(|f| f.path.clone()).collect());
            self.recent = r;
        }
        // Nonsense keeps the limit it had; settings from before the limit have none.
        if let Some(limit) = v["recent_limit"].as_u64() {
            self.recent_limit = usize::try_from(limit).map_or(crate::RECENT_FILES_MAX, |n| n.min(crate::RECENT_FILES_MAX));
        }
        self.recent.truncate(self.recent_limit);
        self.restore_layout_prefs(&v);
        self.restore_behavior_prefs(&v);
        self.restore_view_prefs(&v);
        self.restore_comment_prefs(&v);
        self.restore_signature_prefs(&v);
        // Last: restoring the theme preference goes back to the built-in theme. A theme file that
        // doesn't load now is kept undrawn with its error, so fixing it brings it back.
        if let Some(path) = v["theme_file"].as_str().filter(|p| !p.is_empty() && p.len() <= 4096) {
            let file = crate::theme_file::ThemeFile::remembered(std::path::Path::new(path));
            if let Some(theme) = &file.theme {
                self.theme = theme::kind_of(theme.spec.base);
            }
            self.theme_file = Some(file);
        }
    }

    /// The panels, combine view, zoom and recent files.
    fn restore_layout_prefs(&mut self, v: &serde_json::Value) {
        if let Some(on) = v["reopen_last_session"].as_bool() {
            self.reopen_last_session = on;
        }
        if let Some(on) = v["restore_last_view"].as_bool() {
            self.restore_last_view = on;
        }
        self.restore_last_views(&v["last_views"]);
        self.last_session = last_session::LastSession::from_json(&v["last_session"]);
        if let Some(on) = v["system_title_bar"].as_bool() {
            self.system_title_bar = on;
        }
        if let Some(on) = v["reload_changed_files"].as_bool() {
            self.reload_changed_files = on;
        }
        if let Some(on) = v["show_secured_notice"].as_bool() {
            self.show_secured_notice = on;
        }
        if let Some(on) = v["text_links"].as_bool() {
            self.text_links = on;
        }
        self.pinned.restore(&v["pinned_folders"]);
        self.pinned.restore_collapsed(&v["pinned_folders_collapsed"]);
        if let Some(items) = v.get("pinned_tools").and_then(serde_json::Value::as_array) {
            let mut tools = Vec::new();
            for item in items {
                if let Some(id) = item.as_str()
                    && pidf_engine::catalog::group(id).is_some()
                    && !tools.iter().any(|t| t == id)
                {
                    tools.push(id.to_string());
                }
            }
            self.pinned_tools = tools;
        }
        if let Ok(preference) = serde_json::from_value::<ThemePreference>(v["theme"].clone()) {
            self.set_theme_preference(preference);
        }
        if let Ok(speed) = serde_json::from_value::<scroll_speed::ScrollSpeed>(v["scroll_speed"].clone()) {
            self.scroll_speed = speed;
        }
        if let Some(invert) = v["invert_middle_drag"].as_bool() {
            self.invert_middle_drag = invert;
        }
        if let Ok(effects) = serde_json::from_value::<motion::AnimationEffects>(v["animation_effects"].clone()) {
            self.animation_effects = effects;
        }
        if let Ok(mode) = serde_json::from_value::<Mode>(v["default_mode"].clone()) {
            self.default_mode = mode;
        }
        if let Some((layout, continuous)) = v["default_layout"].as_str().and_then(canvas::parse_display_token) {
            (self.view_defaults.layout, self.view_defaults.continuous) = (layout, continuous);
        }
    }

    /// The page gaps and full screen's switches: fill the screen, and whether Esc leaves it.
    fn restore_page_display_prefs(&mut self, v: &serde_json::Value) {
        if let Some(show) = v["default_page_gaps"].as_bool() {
            self.view_defaults.show_page_gaps = show;
        }
        if let Some(fill) = v["full_screen_fill"].as_bool() {
            self.view_defaults.full_screen_fill = fill;
        }
        if let Some(exits) = v["full_screen_escape_exits"].as_bool() {
            self.full_screen_escape_exits = exits;
        }
    }

    /// The Print dialog's papers, each printer's setup and the choices it keeps (#2001).
    fn restore_print_prefs(&mut self, v: &serde_json::Value) {
        // The Print dialog's own paper sizes; settings are untrusted, so each custom paper is
        // checked as if it were typed.
        if v.get("print_custom_papers").is_some() {
            self.print_draft.custom_papers = print_paper::read_custom(&v["print_custom_papers"]);
        }
        // After the custom papers, so a custom paper chosen last time is found by its name.
        if let Some(name) = v.get("print_paper").and_then(serde_json::Value::as_str) {
            let saved_size = v.get("print_paper_size").and_then(|s| {
                let w = s.get(0)?.as_f64()?;
                let h = s.get(1)?.as_f64()?;
                if w >= 72.0 && h >= 72.0 && w.is_finite() && h.is_finite() { Some((w, h)) } else { None }
            });
            let matched_pos = self
                .print_draft
                .papers
                .iter()
                .position(|(n, s)| n == name && saved_size.is_none_or(|sz| (s.0 - sz.0).abs() <= 1.0 && (s.1 - sz.1).abs() <= 1.0))
                .or_else(|| {
                    pidf_engine::print::PAPERS.iter().position(|(canonical, s)| {
                        *canonical == name && saved_size.is_none_or(|sz| (s.0 - sz.0).abs() <= 1.0 && (s.1 - sz.1).abs() <= 1.0)
                    })
                })
                .or_else(|| self.print_draft.paper_index(name));
            if let Some(paper) = matched_pos {
                self.print_draft.paper = paper;
                self.print_draft.paper_overridden = v.get("print_paper_overridden").and_then(serde_json::Value::as_bool).unwrap_or(false);
            } else if let Some(size) = saved_size {
                self.print_draft.papers.push((name.to_string(), size));
                self.print_draft.paper = self.print_draft.papers.len() - 1;
                self.print_draft.paper_overridden = v.get("print_paper_overridden").and_then(serde_json::Value::as_bool).unwrap_or(false);
            }
        }
        if let Some(setups) = crate::print_ui::setups_from_json(&v["print_printers"]) {
            self.print_draft.setups = setups;
        }
        // The Print dialog's remembered choices (#2001). Settings are untrusted: an unknown name
        // or a scale outside the dialog's range keeps the default. The scale is read before the
        // size mode, which carries it.
        let print = &v["print"];
        let draft = &mut self.print_draft;
        if let Some(duplex) = print["duplex"].as_str().and_then(print_names::parse_duplex) {
            draft.duplex = duplex;
        }
        if let Some(on) = print["grayscale"].as_bool() {
            draft.grayscale = on;
        }
        if let Some(on) = print["collate"].as_bool() {
            draft.collate = on;
        }
        if let Some(scale) = print["custom_scale"].as_f64().filter(|s| print_ui::CUSTOM_SCALE.contains(s)) {
            draft.custom_scale = scale;
        }
        if let Some(size) = print["size"].as_str().and_then(|name| print_names::parse_size_mode(name, draft.custom_scale)) {
            draft.size = size;
        }
        if let Some(content) = print["comments_forms"].as_str().and_then(print_names::parse_content) {
            draft.content = content;
        }
        // A booklet's binding side, as Acrobat keeps it (#2707).
        if let Some(binding) = print["binding"].as_str().and_then(print_names::parse_binding) {
            draft.binding = binding;
        }
        // Print as image and its resolution (#6392), so a printer that needs pictures keeps getting
        // them; a resolution the dialog doesn't offer keeps the default.
        if let Some(on) = print["as_image"].as_bool() {
            draft.as_image = on;
        }
        if let Some(dpi) = print["dpi"].as_f64().filter(|d| print_ui::IMAGE_DPI.contains(d)) {
            draft.dpi = dpi;
        }
    }

    /// Switches for reopening, window chrome and file watching.
    fn restore_behavior_prefs(&mut self, v: &serde_json::Value) {
        self.restore_page_display_prefs(v);
        if let Ok(units) = serde_json::from_value::<units::Unit>(v["units"].clone()) {
            self.units = units;
        }
        // `always_default_view` was saved by versions where the switch was off by default, so
        // its `false` is that old default, not a choice: only its `true` carries over. The
        // switch is now saved as `default_view_always`, whose `false` is a choice.
        if let Some(on) = v["default_view_always"].as_bool().or_else(|| v["always_default_view"].as_bool().filter(|on| *on)) {
            self.always_default_view = on;
        }
        self.restore_print_prefs(v);
        if let Some(on) = v["highlight_fields"].as_bool() {
            self.view_defaults.highlight_fields = on;
        }
        if let Some(closed) = v["comments_panel_closed"].as_bool() {
            self.comments_panel_closed = closed;
        }
        if let Some(closed) = v["right_panel_closed"].as_bool() {
            self.right_panel_closed = closed;
        }
        // Scan & OCR choices (language, engine, strategy, output mode, preprocessing and skip
        // flags); unknown or malformed values keep the defaults.
        self.ocr_draft.apply_pref(&v["ocr"]);
        if let Some(defaults) = v["default_zoom"].as_str().and_then(|zoom| self.view_defaults.with_zoom(zoom)) {
            self.view_defaults = defaults;
        }
        if let Some(language) = v["language"].as_str().and_then(i18n::normalize_pref) {
            self.language = language.to_string();
        }
        if let Some(on) = v["flatten_fill_sign"].as_bool() {
            self.flatten_fill_sign_on_save = on;
        }
        if let Some(on) = v["ask_to_lock_signatures"].as_bool() {
            self.ask_to_lock_signatures = on;
        }
        if let Some(size) = v["fill_text_size"].as_f64().and_then(fill_sign::valid_text_size) {
            self.fill_text_size = size;
        }
        if let Ok(color) = serde_json::from_value::<[f64; 3]>(v["fill_text_color"].clone())
            && let Some(color) = fill_sign::valid_text_color(color)
        {
            self.fill_text_color = color;
        }
        if let Some(show) = v["show_page_edge_shadows"].as_bool() {
            self.show_page_edge_shadows = show;
        }
        if let Some(width) = v["fill_text_border"].as_f64().and_then(fill_sign::valid_text_border) {
            self.fill_text_default.width = width;
        }
        if let Some(shape) = v["fill_text_border_shape"].as_str().and_then(pidf_engine::BorderShape::parse) {
            self.fill_text_default.shape = shape;
        }
        // `null` is a saved "the text's colour"; a missing or malformed one keeps the setting.
        match v.get("fill_text_border_color") {
            Some(serde_json::Value::Null) => self.fill_text_default.color = None,
            Some(c) => {
                if let Some(c) = rgb_triple(c) {
                    self.fill_text_default.color = Some(c.map(|x| x.clamp(0.0, 1.0)));
                }
            }
            None => {}
        }
        // Fill & Sign text starts from the saved border.
        self.fill_text_border = self.fill_text_default.width;
        self.fill_text_border_color = self.fill_text_default.color;
        self.fill_text_border_shape = self.fill_text_default.shape;
        if let Some(prefs) = RedactPrefs::from_json(&v["redact_prefs"]) {
            self.redact_prefs = prefs.clone();
            self.redact_defaults = prefs;
        }
    }

    /// Display defaults, units, language and sign-in details.
    fn restore_view_prefs(&mut self, v: &serde_json::Value) {
        // Settings are untrusted: an unreadable value (a colour that isn't three bytes, say)
        // fails to deserialize and keeps Off.
        if let Ok(colors) = serde_json::from_value::<pidf_render::ReadingColors>(v["reading_colors"].clone()) {
            self.reading_colors = colors.checked();
        }
        // Settings are untrusted: a gamma out of range is kept to it.
        self.dark_gamma = self.reading_colors.dark_gamma().unwrap_or_else(|| {
            v["dark_gamma"].as_u64().map_or(pidf_render::DARK_GAMMA_DEFAULT, |g| {
                u16::try_from(g).unwrap_or(u16::MAX).clamp(pidf_render::DARK_GAMMA_RANGE.0, pidf_render::DARK_GAMMA_RANGE.1)
            })
        });
        // Settings are untrusted: a size out of range follows the system instead.
        self.ui_scale = v["ui_scale"].as_f64().and_then(ui_scale::valid);
        // Settings are untrusted: a size the menus don't offer keeps 100%.
        let offered = |key: &str, sizes: &[u16]| v[key].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| sizes.contains(n)).unwrap_or(100);
        self.text_size = offered("text_size", &theme::TEXT_SIZES);
        // Settings are untrusted: an unknown face, or one this build lacks, is Inter.
        self.ui_font = serde_json::from_value::<theme::UiFont>(v["ui_font"].clone()).ok().filter(|f| f.available()).unwrap_or_default();
        self.link_preview_size = offered("link_preview_size", &crate::canvas::link_peek::PREVIEW_SIZES);
        // Settings are untrusted: anything but a boolean keeps the default (on).
        self.link_preview_hover = v["link_preview_hover"].as_bool().unwrap_or(true);
        self.inferred_previews = v["inferred_previews"].as_bool().unwrap_or(true);
        // Settings are untrusted: an unusable pattern keeps the default.
        if let Some(f) = v["date_format"].as_str() {
            let _ = self.session.set_date_format(f);
        }
        if let Some(l) = v["date_language"].as_str() {
            let _ = self.session.set_date_language(Some(l));
        }
        // An empty or missing name keeps the login-name default; settings are untrusted, so the
        // name is cut to a sane length.
        if let Some(author) = v["author"].as_str().map(str::trim).filter(|a| !a.is_empty()) {
            self.comment_prefs.author = author.chars().take(MAX_AUTHOR_CHARS).collect();
        }
        if let Some(hide) = v["hide_empty_highlight_hover"].as_bool() {
            self.comment_prefs.hide_empty_highlight_hover = hide;
        }
        if let Some(pinned) = v["comment_tool_pinned"].as_bool() {
            self.comment_prefs.pinned = pinned;
        }
    }

    /// The author and per-tool comment styles.
    fn restore_comment_prefs(&mut self, v: &serde_json::Value) {
        // Per-tool comment styles (#340): each field goes through its clamping setter, so a
        // malformed or hostile entry is clamped or ignored rather than trusted.
        if let Some(styles) = v["comment_styles"].as_array() {
            for e in styles {
                let Some(tool) = e["tool"].as_str().and_then(crate::comments::CommentTool::from_command) else { continue };
                if let Some(c) = rgb_triple(&e["color"]) {
                    self.comment_prefs.set_color(tool, c);
                }
                if let Some(o) = e["opacity"].as_f64() {
                    self.comment_prefs.set_opacity(tool, o);
                }
                // The fill's and text's own opacities, where saved (older settings have none).
                self.comment_prefs.set_part_opacity(tool, e["fill_opacity"].as_f64(), e["text_opacity"].as_f64());
                if let Some(w) = e["width"].as_f64() {
                    self.comment_prefs.set_width(tool, w);
                }
                // `"fill": null` is a saved "no fill", which clears a tool's default fill; a
                // missing or malformed fill keeps it.
                let fill = match e.get("fill") {
                    Some(serde_json::Value::Null) => Some(None),
                    Some(v) => rgb_triple(v).map(Some),
                    None => None,
                };
                if let Some(fill) = fill {
                    let mut s = self.comment_prefs.style(tool);
                    s.fill = fill;
                    self.comment_prefs.set_style(tool, s);
                }
                // `"border_color": null` is a saved "Same as text", which clears a tool's own border
                // colour; a missing or malformed one keeps it.
                match e.get("border_color") {
                    Some(serde_json::Value::Null) => self.comment_prefs.set_border_color(tool, None),
                    Some(c) => {
                        if let Some(c) = rgb_triple(c) {
                            self.comment_prefs.set_border_color(tool, Some(c));
                        }
                    }
                    None => {}
                }
                if let Some(shape) = e["border_shape"].as_str().and_then(pidf_engine::BorderShape::parse) {
                    self.comment_prefs.set_border_shape(tool, shape);
                }
            }
        }
        // Default font sizes (#5767), clamped by the setter; a missing or malformed size keeps
        // the tool's own.
        if let Some(sizes) = v["comment_font_sizes"].as_array() {
            for e in sizes {
                let Some(tool) = e["tool"].as_str().and_then(crate::comments::CommentTool::from_command) else { continue };
                if let Some(size) = e["font_size"].as_f64() {
                    self.comment_prefs.set_font_size(tool, size);
                }
            }
        }
    }

    /// Saved signatures, stamps, actions and trusted certificates.
    fn restore_signature_prefs(&mut self, v: &serde_json::Value) {
        if let Ok(s) = serde_json::from_value::<Vec<Vec<[f32; 2]>>>(v["signature"].clone())
            && s.iter().all(|st| st.iter().all(|p| p.iter().all(|x| x.is_finite())))
        {
            self.signature = Some(fill_sign::SavedSig::Drawn(s));
        }
        if let Some(t) = v["signature_text"].as_str().filter(|t| !t.trim().is_empty()) {
            self.signature = Some(fill_sign::SavedSig::Typed(t.to_string()));
        }
        if let Ok(s @ fill_sign::SavedSig::Image(_)) = serde_json::from_value::<fill_sign::SavedSig>(v["signature_image"].clone()) {
            self.signature = Some(s);
        }
        if let Ok(i) = serde_json::from_value::<fill_sign::SavedSig>(v["initials"].clone()) {
            self.initials = Some(i);
        }
        // An unreadable choice (a damaged image) falls back to the name.
        self.sign_graphic = serde_json::from_value(v["sign_graphic"].clone()).unwrap_or_default();
        if let Ok(ids) = serde_json::from_value::<Vec<DigitalIdEntry>>(v["digital_ids"].clone()) {
            self.digital_ids = ids;
        }
        self.custom_stamps = stamps_ui::decode(&v["custom_stamps"]);
        self.custom_actions = actions_ui::decode(&v["actions"]);
        if let Some(on) = v["javascript"].as_bool() {
            self.session.set_javascript(on);
        }
        if let Ok(pems) = serde_json::from_value::<Vec<String>>(v["trusted"].clone()) {
            let certs = pems.iter().filter_map(|p| pidf_engine::sign::x509::load_certificates(p.as_bytes()).ok()).flatten().collect();
            self.apply_trusted_certificates(certs);
        }
    }
}
