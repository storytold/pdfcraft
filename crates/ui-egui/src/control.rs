//! The UI control channel: lets an agent see and drive the running app.
//!
//! **Opt-in only.** Nothing here runs unless the app is started with `--control <file>`, the
//! ArtCraft Launcher's AI agents switch lets agents into the window ([`crate::agents`], whose
//! requests run held to the agent folders), or a test attaches a [`ControlChannel`]. The transport
//! is the framework's `server::listen`: loopback only, and every connection must first prove it
//! holds the token.
//!
//! The channel, the injected-input queue, the screenshot queue and the access tree belong to the
//! framework (`craft::automation`). This module is the app's method table over it: the framework's
//! methods first, then the app's own (`requests`).
//!
//! Methods (JSON in, JSON out):
//! - `ui.state`: open documents, active document, page, zoom, page errors, mode, panels, dialog,
//!   notice and observed window dimensions in logical points.
//! - `ui.inspect {query?, role?, focused?, limit?}`: widgets in tree order with `id` (a string), `role`, `label`,
//!   `value`, `rect` (points), `enabled`, `toggled`, `selected`, `clickable`, `focusable`, `focused`, `depth`, and
//!   the `dock` workspace.
//! - `ui.click {id}` | `{label}` | `{x, y, button?, count?, hold?}`: click a widget (through its declared
//!   action) or a point (`button`: primary, secondary, or middle).
//! - `ui.focus {id}` | `{label}`: focus one enabled widget through its action.
//! - `ui.move {x, y}`, `ui.release`, `ui.wheel`, `ui.key`, `ui.type`: pointer and keyboard input. A drag is
//!   `ui.click {hold: true}`, `ui.move`, `ui.release`; `ui.state` reports `pages_on_screen` to aim at.
//! - `ui.dialog.*`: read and answer the open dialogs.
//!   A file chooser shown in the window can be driven as a live dialog.
//! - `ui.window {maximized}`: maximize or restore the window.
//! - `ui.dock.apply {action}`: apply one dock action; `ui.dock.reset` and `ui.panel` drive the side panels.
//! - `ui.resize {width, height}`: request a native window size (320–8192 logical points per dimension).
//!   The window manager may constrain it; `ui.state.window` reports the observed result.
//! - `ui.quit {}`: normal native exit, or `quitting: false, needs_confirmation: true` and the
//!   existing save prompt when any document has unsaved edits or typing. No discard parameter.
//! - `ui.command {id}`: run a registry command (as the menu would). `ui.commands` lists them.
//! - `ui.set {key, value}`: view options (`--page`, `--zoom`, …), plus persistent preferences.
//!   `select` accepts physical page numbers and ranges such as `1,12,16-18`; blank clears the
//!   explicit selection. `ui.state.active.selected_pages` reports it.
//!   `default-mode=all|read|edit|convert|sign` applies to future PDF opens; `mode` overrides it
//!   for this session without changing the saved preference. `mode=read` puts the tool down to
//!   the default tool as the Read mode command does (the right panel stays as it is), and leaving
//!   Read from here brings back a panel the Read mode command put away. `ui.state.default_mode`
//!   reports it.
//!   `default-tool=select|hand` is the tool PdfCraft starts with and the one Read mode leaves
//!   active (in full screen Select stays, and when it ends the tool in use before it comes back:
//!   the default tool, if Read mode began during full screen). Setting it leaves the current
//!   tool, and the one full screen will give back, as they are; `ui.state.default_tool` reports it.
//!   `theme=light|dark|system` changes the saved theme preference; `ui.state.theme_preference`
//!   reports the choice and `ui.state.theme` reports the resolved light/dark colours.
//!   `form-reminder=on|off` persists ordinary form reminders. `ui.state.show_form_field_reminder` reports the setting.
//!   `show_page_edge_shadows=true|false` controls page decoration app-wide.
//!   `rulers=on|off` shows or hides horizontal and vertical canvas rulers; `ui.state.rulers` reports it.
//!   `comment-tool-pinned=true|false` remembers the annotation quick bar's pin across restarts.
//!   `folder-collapsed=<folder>=on|off` folds a pinned folder on Home down to its heading or
//!   opens it again; `ui.state.pinned_folders` lists each pinned folder and whether it is.
//! - `ui.open {path}`: open a file. A file whose tab is already open focuses it
//!   (`"focused": true`) instead of adding a tab; native opens report `pending: true` until
//!   they complete and are listed in `ui.state.pending_opens`; only a failed open replies `Err`.
//! - `ui.screenshot {region?}`: PNG of the window (base64 in `base64`), optionally cropped to a rect.

use std::sync::atomic::{AtomicU64, Ordering};

use craft::automation::dialogs::dialog_method;
use craft::automation::screenshot::{DocumentId, ScreenshotParams, settle_ms};
use craft::automation::synthetic::input_method;
use craft::automation::{ControlRequest, Reply, access};
use craft::ui::dialog::{FieldRefusal, dialog_id};
use craft::ui::patterns::form_dialogs::HostedParamDialog;
use craft::ui::runtime::motion;
use craft::ui::runtime::windows::WindowHost;
use egui::ViewportId;
use serde_json::Value;

use crate::PdfCraftApp;
use crate::marks_ui::{WATERMARK_DIALOG_KEY, WATERMARK_TEXT_KEY};

mod host;
mod requests;

/// The token the next `ui.screenshot` is admitted under; each differs from every pending one.
static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);

impl PdfCraftApp {
    /// File dialogs and their save questions are person-only while agent control is confined.
    pub(crate) fn file_dialog_pending(&self) -> bool {
        if self.host.files().pending_pick().is_some() || self.pending_lock.is_some() {
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.pending_save.as_ref().is_some_and(|pending| pending.asking())
            || self.dialogs.is_open::<craft::dialogs::ui::FileChooser>()
            || self.file_panels.as_ref().is_some_and(|panels| panels.open_questions().next().is_some())
        {
            return true;
        }
        false
    }

    /// The document and dialog identity a screenshot is attributed to.
    fn capture_document(&self) -> DocumentId {
        DocumentId::new(self.capture_epoch(), 0)
    }

    /// Answers the control requests of this frame and finishes the screenshots that are due. Runs in the
    /// logic phase; the runtime and fonts are installed at creation (L-227), so every frame can answer.
    pub(crate) fn control_logic(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        crate::agents::sync(self, ctx);
        let Some(mut channel) = self.control.take() else { return };
        let host = WindowHost::of(ctx);
        let document = Some(self.capture_document());
        channel.captures.note_windows(&host, document);
        let finished = channel.captures.drain(motion::now(), document);
        channel.finish_captures(finished, &mut |_path, _png| Err("ui.screenshot writes no files; omit path".to_string()));
        channel.poll_input(&host);
        // The agents link's requests run held to the agent folders; the launch options' as before.
        let guard = self.agent_guard.clone();
        while let Some(req) = channel.next_request() {
            let reply = crate::agent_scope::confine(guard.as_ref(), || self.answer(ctx, &req));
            if let Some(guard) = &guard
                && matches!(reply, Reply::AfterInput)
            {
                self.hold_agent_input(guard.clone());
            }
            let settle = settle_ms(ctx.global_style().animation_time);
            channel.settle(req, reply, document, settle);
        }
        self.control = Some(channel);
    }

    /// Counts the pass that just ran and issues the captures admitted for it. Call at the end of every UI pass.
    pub(crate) fn control_ui_pass(&mut self, ctx: &egui::Context) {
        // A discarded pass is layout work, not a frame an agent can observe.
        if ctx.will_discard() {
            return;
        }
        let document = Some(self.capture_document());
        let Some(channel) = self.control.as_mut() else { return };
        let host = WindowHost::of(ctx);
        channel.captures.note_pass();
        let finished = channel.captures.issue(&host, motion::now(), document);
        channel.finish_captures(finished, &mut |_path, _png| Err("ui.screenshot writes no files; omit path".to_string()));
    }

    /// Withdraws the queued synthetic input when its document or dialog changed since the last pass. Runs from
    /// the raw input hook, where the framework takes the withdrawal; a focus move is the framework's own to
    /// withdraw on, and a step that moved the focus keeps the rest of its request.
    pub(crate) fn control_before_input(&mut self, ctx: &egui::Context) {
        if self.control.is_none() {
            return;
        }
        let epoch = self.capture_epoch();
        if epoch != self.control_epoch {
            self.control_epoch = epoch;
            WindowHost::of(ctx).withdraw_injected(ViewportId::ROOT);
        }
    }

    /// The reply to one request: the framework's methods, then the app's.
    fn answer(&mut self, ctx: &egui::Context, req: &ControlRequest) -> Reply {
        let (method, params) = (req.method.as_str(), &req.params);
        // An agent's request bound to the agent folders it was checked against (`crate::agents`).
        #[cfg(not(target_arch = "wasm32"))]
        if method == crate::agents::BOUND_CALL {
            return match crate::agents::bound_request(self, params) {
                Ok((method, params)) => self.answer(ctx, &ControlRequest::new(method, params).0),
                Err(e) => Reply::from_result(Err(e)),
            };
        }
        if method == "ui.pick" {
            return Reply::from_result(Err("ui.pick: picker answers cannot be queued. Use the live dialog or document tools.".into()));
        }
        if crate::agent_scope::confined()
            && self.file_dialog_pending()
            && !matches!(method, "ui.state" | "ui.inspect" | "ui.screenshot" | "ui.commands")
        {
            return Reply::from_result(Err(crate::confined_files::AGENT_DIALOG_REFUSAL.into()));
        }
        let host = WindowHost::of(ctx);
        if let Some(queued) = input_method(method, params, &host, ViewportId::ROOT, &|_, _| None) {
            return match queued {
                Ok(()) => {
                    self.control_epoch = self.capture_epoch();
                    Reply::AfterInput
                }
                Err(e) => Reply::from_result(Err(e)),
            };
        }
        // The custom watermark editor still exposes a text field to automation.
        let watermark_dialog = dialog_id(WATERMARK_DIALOG_KEY);
        if method == "ui.dialog.set"
            && params.get("field").and_then(Value::as_str) == Some(WATERMARK_TEXT_KEY)
            && !params.get("value").is_some_and(Value::is_string)
            && params.as_object().is_some_and(|fields| fields.keys().all(|key| matches!(key.as_str(), "dialog" | "field" | "value")))
            && craft::automation::dialogs::dialog_id(&self.dialogs, params).ok() == Some(watermark_dialog)
            && self.dialogs.get_by_id::<HostedParamDialog>(watermark_dialog).is_some_and(|dialog| dialog.fields().text("source") == Some("text"))
        {
            let value = params.get("value").unwrap_or(&Value::Null);
            return Reply::from_result(Err(FieldRefusal::Rejects(value).message(WATERMARK_TEXT_KEY)));
        }
        if let Some(result) = dialog_method(&mut self.dialogs, ctx, method, params) {
            return Reply::from_result(result);
        }
        match method {
            "ui.inspect" => Reply::from_result(access::inspect(&host, ViewportId::ROOT, params).map(|mut found| {
                if let Value::Object(fields) = &mut found {
                    fields.insert("dock".into(), crate::side_panels::dock_inspect(self));
                }
                found
            })),
            "ui.screenshot" => match ScreenshotParams::from_params(params) {
                Ok(shot) => {
                    ctx.request_repaint();
                    Reply::screenshot(NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed), shot, ViewportId::ROOT)
                }
                Err(e) => Reply::from_result(Err(e)),
            },
            _ => requests::handle(self, ctx, method, params),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod live_file_dialog_tests {
    use super::*;
    use craft::dialogs::{Answer, service::FileService, ui::FileChooser};
    use craft::host::{Files, PickRequest, Picked, Wake};
    use craft::ui::dialog::StackDialog;
    use serde_json::json;
    use std::path::Path;
    use std::sync::Arc;

    fn call(app: &mut PdfCraftApp, ctx: &egui::Context, root: &Path, method: &str, params: Value) {
        let (req, _) = ControlRequest::new(method.to_owned(), params);
        let root = root.to_path_buf();
        let guard: crate::agent_scope::Guard =
            Arc::new(move |path, _| path.starts_with(&root).then_some(()).ok_or_else(|| "outside the test folder".into()));
        let reply = crate::agent_scope::confine(Some(&guard), || app.answer(ctx, &req));
        assert!(matches!(reply, Reply::Done(answer) if answer["ok"] == false), "agent file-dialog answers are refused");
        assert!(app.file_dialog_pending(), "refusal leaves the person's dialog pending");
        let reply = app.answer(ctx, &req);
        assert!(matches!(reply, Reply::Done(answer) if answer["ok"] == true), "the person's own answer still works");
    }

    #[test]
    fn agents_cannot_answer_a_persons_fallback_chooser() {
        let dir = tempfile::tempdir().expect("scratch folder");
        let path = dir.path().join("live.pdf");
        let (files, mut panels) = FileService::scripted(Wake::none(), []);
        let request = PickRequest::save("document").directory(dir.path()).suggested_extension("pdf").fallback(true);
        let ticket = files.save(request, b"test document".to_vec());
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        crate::PdfCraftApp::install_runtime(&ctx);
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
        let dialog = app.dialogs.get::<FileChooser>().expect("fallback opened").id().value().to_string();
        call(&mut app, &ctx, dir.path(), "ui.dialog.set", json!({"dialog": dialog, "field": "name", "value": "live.pdf"}));
        // A chooser accepts its destination once the file listing is ready. Let the
        // real dialog finish that listing before confirming the current ticket.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !app.dialogs.get::<FileChooser>().and_then(StackDialog::json_fields).is_some_and(|fields| fields["listed"] == true) {
            assert!(std::time::Instant::now() < deadline, "the scratch folder listing should finish");
            ctx.run_ui(egui::RawInput::default(), |ui| app.dialogs.run(ui)).textures_delta.clear();
            std::thread::yield_now();
        }
        call(&mut app, &ctx, dir.path(), "ui.dialog.confirm", json!({"dialog": dialog}));
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
        assert!(matches!(files.take_answer(ticket), Some(Picked::Saved { path: saved, .. }) if saved == path));
        assert_eq!(std::fs::read(path).expect("chosen output"), b"test document");
    }

    #[test]
    fn agents_cannot_answer_a_persons_replace_prompt() {
        let dir = tempfile::tempdir().expect("scratch folder");
        let path = dir.path().join("existing.pdf");
        std::fs::write(&path, b"old contents").expect("fixture");
        let (files, mut panels) = FileService::scripted(Wake::none(), [Answer::Saved { path: dir.path().join("existing"), filter: None }]);
        let ticket = files.save(PickRequest::save("document").suggested_extension("pdf"), b"new contents".to_vec());
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
        let dialog = panels.open_questions().next().expect("replace prompt opened").value().to_string();
        assert!(files.take_answer(ticket).is_none());
        app.file_panels = Some(panels);
        call(&mut app, &ctx, dir.path(), "ui.dialog.confirm", json!({"dialog": dialog, "choice": "proceed"}));
        app.file_panels.as_mut().expect("owned panels").pump_with::<eframe::Frame>(&mut app.dialogs, None);
        assert!(matches!(files.take_answer(ticket), Some(Picked::Saved { path: saved, .. }) if saved == path));
        assert_eq!(std::fs::read(path).expect("chosen output"), b"new contents");
    }
}
