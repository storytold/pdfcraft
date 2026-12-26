use craft::automation::Reply;
use craft::automation::files::pick_method;
use craft::automation::protocol::Params;
use craft::automation::screenshot::CaptureGeometry;
#[cfg(not(target_arch = "wasm32"))]
use craft::automation::window::window_method;
use craft::host::{FileError, PickKind, Picked};
use craft::ui::runtime::windows::WindowHost;
use egui::ViewportId;
use serde_json::{Value, json};

use crate::PdfCraftApp;

/// Validate and dispatch one of the app's own control methods (and the dock, window and pick tables),
/// rejecting unknown methods and malformed parameters with actionable errors.
pub(super) fn handle(app: &mut PdfCraftApp, ctx: &egui::Context, method: &str, p: &Value) -> Reply {
    let host = WindowHost::of(ctx);
    if let Some(result) = crate::side_panels::dock_method(app, method, p) {
        return Reply::from_result(result);
    }
    // The window table (size, position, minimise) is the desktop's: the page owns the web build's window.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(result) = window_method(&host, ViewportId::ROOT, method, p) {
        return match result {
            Ok(_) => Reply::AfterInput,
            Err(e) => Reply::from_result(Err(e)),
        };
    }
    // The save flow takes only `Picked::Saved` as an answer and reads any other as Cancel, and the pinned craft-libs'
    // `pick_method` answers `save` with `Picked::Paths`, so an agent's save would write nothing. The answer still goes
    // through the host's files, which hold it to the agent folders. A null field is one left out, as `pick_method` reads it.
    // Only a save takes it: with another pick open (a file to open, a folder), `pick_method` answers with the path as before.
    // shortcut: craft-libs main answers `Saved` itself; drop this arm when the pinned rev moves past that change.
    if method == "ui.pick"
        && app.host.files().pending_pick().is_none_or(|pick| pick.request.kind == PickKind::Save)
        && let Ok(given) = Params(p).only(None, &["files", "folder", "save", "cancel"])
        && given.as_object().is_some_and(|fields| fields.len() == 1)
        && let Some(path) = given.get("save").and_then(Value::as_str)
    {
        let answered = app.host.files().answer_next(Picked::Saved { path: path.into(), file_type: None });
        // `pick_method`'s own words for a service without automated answers.
        return Reply::from_result(answered.map(|()| json!({ "answered": "next" })).map_err(|e| match e {
            FileError::Unsupported => "this window's file service takes no automated answers".to_owned(),
            other => other.to_string(),
        }));
    }
    if let Some(result) = pick_method(app.host.files(), method, p) {
        return Reply::from_result(result);
    }
    let str_param = |k: &str| p.get(k).and_then(Value::as_str).ok_or_else(|| format!("{method}: missing string parameter {k}"));
    let r: Result<Value, String> = (|| match method {
        "ui.state" => {
            let mut state = app.state(ctx);
            // The viewport's facts are fresh in `logic`; the last UI pass's rectangle can be stale.
            if let Some(facts) = host.screenshot_facts(ViewportId::ROOT) {
                let geometry = CaptureGeometry::from_facts(facts, None);
                let [width, height] = geometry.size_points;
                state["window"] = json!({ "width": width, "height": height, "pixels_per_point": geometry.pixels_per_point });
            }
            Ok(state)
        }
        "ui.commands" => Ok(app.commands()),
        "ui.panel" | "ui.dock.reset" => app.panel(method == "ui.dock.reset", p),
        "ui.command" if str_param("id")? == "ui.panel" => app.panel(false, p.get("params").unwrap_or(p)),
        "ui.command" => app.command(ctx, str_param("id")?),
        "ui.set" => {
            let value = match p.get("value") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => return Err("ui.set: missing parameter value".into()),
            };
            app.set(ctx, str_param("key")?, &value)
        }
        "ui.open" => app.open(str_param("path")?),
        "ui.resize" => {
            only_params(p, method, &["width", "height"])?;
            let dimension = |key: &str| -> Result<f32, String> {
                p.get(key)
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && (320.0..=8192.0).contains(n))
                    .map(|n| n as f32)
                    .ok_or_else(|| format!("ui.resize: {key} must be between 320 and 8192 logical points"))
            };
            let size = egui::vec2(dimension("width")?, dimension("height")?);
            if cfg!(target_arch = "wasm32") {
                return Err("ui.resize needs a native window".into());
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            ctx.request_repaint();
            Ok(json!({ "requested": [size.x, size.y] }))
        }
        "ui.quit" => {
            only_params(p, method, &[])?;
            if cfg!(target_arch = "wasm32") {
                return Err("ui.quit needs a native window".into());
            }
            #[cfg(target_os = "macos")]
            if app.native_close_pending() && app.close_guard.as_ref().is_some_and(|guard| guard.scope() == craft::quit::CloseScope::Close) {
                return Err("ui.quit: a document is closing. Answer its save sheet and retry Quit.".into());
            }
            let quitting = app.request_quit(ctx);
            Ok(json!({ "quitting": quitting, "needs_confirmation": !quitting }))
        }
        other => Err(format!(
            "unknown method {other:?} (ui.state, ui.inspect, ui.click, ui.focus, ui.move, ui.release, ui.wheel, ui.key, ui.type, ui.ime, ui.drop, ui.capsLock, ui.dialog.*, ui.pick, ui.window, ui.dock.apply, ui.dock.reset, ui.panel, ui.resize, ui.quit, ui.command, ui.commands, ui.set, ui.open, ui.screenshot)"
        )),
    })();
    Reply::from_result(r)
}

fn only_params(p: &Value, method: &str, allowed: &[&str]) -> Result<(), String> {
    // The JSON-RPC transport represents omitted params as null.
    if p.is_null() && allowed.is_empty() {
        return Ok(());
    }
    let object = p.as_object().ok_or_else(|| format!("{method}: params must be an object"))?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("{method}: unknown parameter {key:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use craft::dialogs::service::FileService;
    use craft::host::{Host, Wake};
    use serde_json::json;

    use crate::editing::SaveTarget;

    /// An agent's `ui.pick {save}` answers Save As with a file to write. Any answer but a saved one is a Cancel there,
    /// which writes nothing and says nothing.
    #[test]
    fn a_save_answer_from_the_control_channel_writes_the_document() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-control-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chosen = dir.join("chosen.pdf");
        let (files, mut panels) = FileService::scripted(Wake::none(), []);
        let files = crate::confined_files::ConfinedFiles::new(Arc::new(files));
        let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
        let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "source.pdf", None, bytes.to_vec()).unwrap();

        let _ = super::handle(&mut app, &ctx, "ui.pick", &json!({ "save": chosen.to_string_lossy(), "cancel": null }));
        app.save_active(&ctx, SaveTarget::As);
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
        app.save_flow_pass(&ctx);

        assert!(std::fs::read(&chosen).unwrap_or_default().starts_with(b"%PDF"), "the document is at the path the agent gave");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `ui.pick {save}` while a pick to open a file waits is that pick's file, as before: a saved answer there is dropped
    /// without a word.
    #[test]
    fn a_save_answer_to_an_open_pick_stays_a_path() {
        let chosen = std::env::temp_dir().join("pdfcraft-control-open.pdf");
        let (files, mut panels) = FileService::scripted(Wake::none(), []);
        let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
        let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        let asked = app.host.files().pick(craft::host::PickRequest::open("document"));

        let _ = super::handle(&mut app, &ctx, "ui.pick", &json!({ "save": chosen.to_string_lossy() }));
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);

        assert_eq!(app.host.files().take_answer(asked), Some(craft::host::Picked::Paths(vec![chosen])));
    }
}
