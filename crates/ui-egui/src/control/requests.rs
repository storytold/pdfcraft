use craft::automation::Reply;
use craft::automation::screenshot::CaptureGeometry;
#[cfg(not(target_arch = "wasm32"))]
use craft::automation::window::window_method;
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
        "ui.command" if str_param("id")? == "ui.detach" => {
            let sub = p.get("params").unwrap_or(p);
            let id = parse_doc_or_tab(sub, app, "ui.detach")?;
            app.detach(id)
        }
        "ui.command" if str_param("id")? == "ui.attach" => {
            let sub = p.get("params").unwrap_or(p);
            let id = parse_doc_or_tab(sub, app, "ui.attach")?;
            app.attach(id)
        }
        "ui.command" => app.command(ctx, str_param("id")?),
        "ui.detach" | "ui.tab.detach" => {
            let id = parse_doc_or_tab(p, app, method)?;
            app.detach(id)
        }
        "ui.attach" | "ui.tab.attach" => {
            let id = parse_doc_or_tab(p, app, method)?;
            app.attach(id)
        }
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
            let quitting = app.request_quit(ctx);
            Ok(json!({ "quitting": quitting, "needs_confirmation": !quitting }))
        }
        other => Err(format!(
            "unknown method {other:?} (ui.state, ui.inspect, ui.click, ui.focus, ui.move, ui.release, ui.wheel, ui.key, ui.type, ui.ime, ui.drop, ui.capsLock, ui.dialog.*, ui.window, ui.dock.apply, ui.dock.reset, ui.panel, ui.resize, ui.quit, ui.command, ui.commands, ui.set, ui.open, ui.screenshot)"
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
fn parse_doc_or_tab(p: &Value, app: &PdfCraftApp, method: &str) -> Result<pdfcraft_engine::DocId, String> {
    only_params(p, method, &["doc", "id", "tab", "index", "params"])?;
    if let Some(doc_val) = p.get("doc") {
        let id_num = doc_val
            .as_u64()
            .or_else(|| doc_val.as_str().and_then(|s| s.parse::<u64>().ok()))
            .ok_or_else(|| format!("{method}: doc id must be an integer"))?;
        return Ok(pdfcraft_engine::DocId(id_num));
    }
    if let Some(tab_val) = p.get("tab").or_else(|| p.get("index")) {
        let tab_num = tab_val
            .as_u64()
            .or_else(|| tab_val.as_str().and_then(|s| s.parse::<u64>().ok()))
            .ok_or_else(|| format!("{method}: tab index must be a non-negative integer"))?;
        let tab_idx = usize::try_from(tab_num).map_err(|_| format!("{method}: tab index out of range"))?;
        return app.doc_id_from_tab(tab_idx).ok_or_else(|| format!("{method}: tab index {tab_idx} out of range"));
    }
    if let Some(id_val) = p.get("id")
        && let Some(id_num) = id_val.as_u64().or_else(|| id_val.as_str().and_then(|s| s.parse::<u64>().ok()))
    {
        return Ok(pdfcraft_engine::DocId(id_num));
    }
    Err(format!("{method}: pass doc id (doc) or tab index (tab)"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use craft::automation::{ControlRequest, Reply};
    use craft::dialogs::{Answer, service::FileService};
    use craft::host::{Host, Wake};
    use serde_json::json;

    use crate::editing::SaveTarget;

    /// Refusing a queued Save answer still lets the person save the document with the live file service.
    #[test]
    fn a_refused_save_answer_still_lets_the_person_save_the_document() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-control-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chosen = dir.join("chosen.pdf");
        let (files, mut panels) = FileService::scripted(Wake::none(), [Answer::Saved { path: chosen.clone(), filter: None }]);
        let files = crate::confined_files::ConfinedFiles::new(Arc::new(files));
        let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
        let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "source.pdf", None, bytes.to_vec()).unwrap();

        let request = ControlRequest::new("ui.pick", json!({ "save": chosen.to_string_lossy(), "cancel": null })).0;
        let reply = app.answer(&ctx, &request);
        assert!(matches!(reply, Reply::Done(answer) if answer["ok"] == false
            && answer["error"].as_str().is_some_and(|error| error.contains("picker answers cannot be queued"))));
        assert!(!chosen.exists(), "the refused answer writes nothing");
        app.save_active(&ctx, SaveTarget::As);
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
        app.save_flow_pass(&ctx);

        assert!(std::fs::read(&chosen).unwrap_or_default().starts_with(b"%PDF"), "the document is at the path the person chose");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Refusing a queued Save answer leaves an Open pick for the person, whose answer remains a path.
    #[test]
    fn a_refused_save_answer_preserves_the_persons_open_pick() {
        let chosen = std::env::temp_dir().join("pdfcraft-control-open.pdf");
        let (files, mut panels) = FileService::scripted(Wake::none(), [Answer::Paths(vec![chosen.clone()])]);
        let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
        let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        let asked = app.host.files().pick(craft::host::PickRequest::open("document"));

        let request = ControlRequest::new("ui.pick", json!({ "save": chosen.to_string_lossy() })).0;
        let reply = app.answer(&ctx, &request);
        assert!(matches!(reply, Reply::Done(answer) if answer["ok"] == false
            && answer["error"].as_str().is_some_and(|error| error.contains("picker answers cannot be queued"))));
        assert!(app.host.files().take_answer(asked).is_none(), "the refused answer does not settle the Open pick");
        assert!(app.host.files().pending_pick().is_some(), "the Open pick still waits for the person");
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);

        assert_eq!(app.host.files().take_answer(asked), Some(craft::host::Picked::Paths(vec![chosen])));
    }
}
