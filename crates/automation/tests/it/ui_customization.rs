//! `ui_theme_*` and `ui_preset_*`: theme files and layout presets, end to end, through
//! `Automation::call` (what `pdfcraft-cli run` uses) and the MCP server.

use std::path::{Path, PathBuf};

use pdfcraft_automation::mcp::McpServer;
use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ui-custom-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap()
}

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|c| match c.into_iter().next() {
        Some(Content::Json(v)) => v,
        other => panic!("{tool}: expected JSON, got {other:?}"),
    })
}

fn failed(r: Result<Value, ToolError>) -> String {
    match r {
        Err(ToolError::Failed(m) | ToolError::InvalidArgs(m)) => m,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

const PLUM: &str = "version = 1\nname = \"Plum\"\nbase = \"dark\"\n[colors]\naccent = \"#7A3E9D\"\n";

#[test]
fn ui_theme_get_reads_a_file_or_a_built_in_theme() {
    let d = dir("get");
    std::fs::write(d.join("plum.toml"), PLUM).unwrap();
    let mut a = auto(&d);
    let t = call(&mut a, "ui_theme_get", json!({ "path": "plum.toml" })).unwrap();
    assert_eq!((t["name"].as_str(), t["base"].as_str(), t["colors"]["accent"].as_str()), (Some("Plum"), Some("dark"), Some("#7A3E9D")));
    assert_eq!(t["colors"].as_object().unwrap().len(), 20);
    assert_eq!(t["overrides"], json!(["accent"]));
    let light = call(&mut a, "ui_theme_get", json!({})).unwrap();
    assert_eq!((light["base"].as_str(), light["colors"]["text"].as_str()), (Some("light"), Some("#222226")));
    let dark = call(&mut a, "ui_theme_get", json!({ "base": "dark" })).unwrap();
    assert_eq!(dark["colors"]["text"], "#ECECEF");
    assert!(failed(call(&mut a, "ui_theme_get", json!({ "path": "plum.toml", "base": "dark" }))).contains("not both"));
    assert!(failed(call(&mut a, "ui_theme_get", json!({ "base": "sepia" }))).contains("light or dark"));
    std::fs::write(d.join("bad.toml"), "version = 1\nname = \"x\"\nbase = \"dark\"\nrun = \"sh\"\n").unwrap();
    let e = failed(call(&mut a, "ui_theme_get", json!({ "path": "bad.toml" })));
    assert!(e.contains("run") && e.contains("allowed"), "{e}");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn ui_theme_validate_reports_errors_and_corrections_without_writing() {
    let d = dir("validate");
    let mut a = auto(&d);
    let ok = call(&mut a, "ui_theme_validate", json!({ "text": PLUM })).unwrap();
    assert_eq!((ok["ok"].as_bool(), ok["errors"].as_array().map(Vec::len)), (Some(true), Some(0)));
    let bad =
        call(&mut a, "ui_theme_validate", json!({ "text": "version = 1\nname = \"x\"\nbase = \"blue\"\n[colors]\ntext = \"#fff\"\n" })).unwrap();
    assert_eq!(bad["ok"], false);
    let fields: Vec<&str> = bad["errors"].as_array().unwrap().iter().filter_map(|e| e["field"].as_str()).collect();
    assert_eq!(fields, ["base", "colors.text"]);
    // Low contrast: corrected (ok) unless strict.
    let faint = "version = 1\nname = \"Faint\"\nbase = \"light\"\n[colors]\ntext = \"#DDDDDD\"\n";
    let r = call(&mut a, "ui_theme_validate", json!({ "text": faint })).unwrap();
    assert_eq!((r["ok"].as_bool(), r["corrections"][0]["key"].as_str()), (Some(true), Some("text")));
    let r = call(&mut a, "ui_theme_validate", json!({ "text": faint, "strict": true })).unwrap();
    assert_eq!(r["ok"], false);
    // Exactly one source, and not too much text.
    assert!(failed(call(&mut a, "ui_theme_validate", json!({}))).contains("exactly one"));
    std::fs::write(d.join("t.toml"), PLUM).unwrap();
    assert!(failed(call(&mut a, "ui_theme_validate", json!({ "path": "t.toml", "text": PLUM }))).contains("exactly one"));
    assert!(failed(call(&mut a, "ui_theme_validate", json!({ "text": "#".repeat(20_000) }))).contains("at most"));
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "nothing written");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn ui_theme_set_writes_checked_files_and_refuses_low_contrast_and_overwrites() {
    let d = dir("set");
    let mut a = auto(&d);
    let r =
        call(&mut a, "ui_theme_set", json!({ "path": "plum.toml", "name": "Plum", "base": "dark", "radius": 4, "colors": { "accent": "#7A3E9D" } }))
            .unwrap();
    assert!(r["apply"].as_str().unwrap().contains("theme-file"));
    let written = std::fs::read_to_string(d.join("plum.toml")).unwrap();
    assert!(written.contains("accent = \"#7A3E9D\"") && written.contains("radius = 4"), "{written}");
    // What it wrote reads back as the same theme.
    let back = call(&mut a, "ui_theme_get", json!({ "path": "plum.toml" })).unwrap();
    assert_eq!(back["colors"], r["theme"]["colors"]);

    // An existing file needs overwrite.
    let e = failed(call(&mut a, "ui_theme_set", json!({ "path": "plum.toml", "name": "Plum", "base": "dark" })));
    assert!(e.contains("overwrite"), "{e}");
    call(&mut a, "ui_theme_set", json!({ "path": "plum.toml", "name": "Plum 2", "base": "dark", "overwrite": true })).unwrap();

    // Hard-to-read text is refused unless autocorrect, which writes the corrected colour.
    let faint = json!({ "path": "faint.toml", "name": "Faint", "base": "light", "colors": { "text": "#DDDDDD" } });
    let e = failed(call(&mut a, "ui_theme_set", faint.clone()));
    assert!(e.contains("hard to read") && e.contains("autocorrect"), "{e}");
    assert!(!d.join("faint.toml").exists());
    let mut fixed = faint.clone();
    fixed["autocorrect"] = json!(true);
    let r = call(&mut a, "ui_theme_set", fixed).unwrap();
    assert_eq!(r["corrections"][0]["key"], "text");
    let again = call(&mut a, "ui_theme_validate", json!({ "path": "faint.toml", "strict": true })).unwrap();
    assert_eq!(again["ok"], true, "the written file needs no correction: {again}");

    // Copied from another file, checked again.
    call(&mut a, "ui_theme_set", json!({ "path": "copy.toml", "from": "plum.toml" })).unwrap();
    assert!(failed(call(&mut a, "ui_theme_set", json!({ "path": "x.toml", "from": "plum.toml", "name": "y" }))).contains("not both"));
    // Bad fields are named.
    let e = failed(call(
        &mut a,
        "ui_theme_set",
        json!({ "path": "x.toml", "name": "x", "base": "dark", "colors": { "txt": "#000000", "accent": "blue" } }),
    ));
    assert!(e.contains("colors.txt") && e.contains("colors.accent"), "{e}");
    // Never outside the root.
    let e = failed(call(&mut a, "ui_theme_set", json!({ "path": "../escape.toml", "name": "x", "base": "dark" })));
    assert!(e.contains("outside"), "{e}");
    assert!(!d.parent().unwrap().join("escape.toml").exists());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn ui_presets_save_list_and_plan() {
    let d = dir("presets");
    std::fs::create_dir_all(d.join("presets")).unwrap();
    let mut a = auto(&d);
    let settings = json!({ "tools-side": "right", "text-size": 120, "default-page-gaps": false, "panel": "bookmarks" });
    let r = call(&mut a, "ui_preset_save", json!({ "path": "presets/reading.toml", "name": "Reading", "settings": settings })).unwrap();
    assert_eq!(r["preset"]["settings"]["default-page-gaps"], "off");
    assert!(
        failed(call(&mut a, "ui_preset_save", json!({ "path": "presets/reading.toml", "name": "Reading", "settings": settings })))
            .contains("overwrite")
    );
    // Document settings and unknown keys are refused, by name.
    let e = failed(call(&mut a, "ui_preset_save", json!({ "path": "presets/x.toml", "name": "X", "settings": { "zoom": 200, "tools-side": "up" } })));
    assert!(e.contains("settings.zoom") && e.contains("settings.tools-side"), "{e}");
    std::fs::write(d.join("presets/broken.toml"), "version = 1\nname = \"Broken\"\n[settings]\npage = 2\n").unwrap();

    let list = call(&mut a, "ui_preset_list", json!({ "dir": "presets" })).unwrap();
    let presets = list["presets"].as_array().unwrap();
    assert_eq!(presets.len(), 2);
    assert!(presets[0]["error"].as_str().unwrap().contains("settings.page"), "{list}");
    assert_eq!(presets[1]["name"], "Reading");
    assert_eq!(list["truncated"], false);

    let plan =
        call(&mut a, "ui_preset_apply", json!({ "path": "presets/reading.toml", "current": { "tools-side": "right", "text-size": "100" } })).unwrap();
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["steps"][0], json!({ "key": "tools-side", "value": "right" }));
    let changed: Vec<&str> = plan["changes"].as_array().unwrap().iter().filter_map(|c| c["key"].as_str()).collect();
    assert_eq!(changed, ["panel", "text-size", "default-page-gaps"]);
    assert!(plan["apply"].as_str().unwrap().contains("key=preset"));
    assert!(failed(call(&mut a, "ui_preset_apply", json!({ "path": "presets/broken.toml" }))).contains("settings.page"));
    assert!(failed(call(&mut a, "ui_preset_list", json!({ "dir": "../" }))).contains("outside"));
    std::fs::remove_dir_all(&d).unwrap();
}

/// A link inside the preset folder that points out of the root is not read.
#[cfg(unix)]
#[test]
fn ui_preset_list_does_not_follow_links_out_of_the_root() {
    let base = dir("links");
    let (root, outside) = (base.join("root"), base.join("outside"));
    std::fs::create_dir_all(root.join("presets")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.toml"), "version = 1\nname = \"TOP SECRET\"\n[settings]\npanel = \"none\"\n").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.toml"), root.join("presets/link.toml")).unwrap();
    let mut a = auto(&root);
    let list = call(&mut a, "ui_preset_list", json!({ "dir": "presets" })).unwrap();
    assert!(!list.to_string().contains("TOP SECRET"), "{list}");
    assert!(list["presets"][0]["error"].as_str().unwrap().contains("outside"), "{list}");
    std::fs::remove_dir_all(&base).unwrap();
}

/// The same tools, over MCP.
#[test]
fn the_tools_are_reachable_over_mcp() {
    let d = dir("mcp");
    let mut server = McpServer::new(auto(&d));
    let rpc = |server: &mut McpServer, method: &str, params: Value| -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
        serde_json::from_str(&server.handle_line(&line).unwrap()).unwrap()
    };
    let listed = rpc(&mut server, "tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for tool in ["ui_theme_get", "ui_theme_set", "ui_theme_validate", "ui_preset_save", "ui_preset_apply", "ui_preset_list"] {
        assert!(names.contains(&tool), "{tool} listed");
    }
    let reply =
        rpc(&mut server, "tools/call", json!({ "name": "ui_theme_set", "arguments": { "path": "t.toml", "name": "Over MCP", "base": "light" } }));
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let reply = rpc(&mut server, "tools/call", json!({ "name": "ui_theme_validate", "arguments": { "path": "t.toml" } }));
    assert_eq!(reply["result"]["structuredContent"]["ok"], true, "{reply}");
    let reply = rpc(&mut server, "tools/call", json!({ "name": "ui_theme_validate", "arguments": { "text": "version = 1" , "path": "t.toml" } }));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    std::fs::remove_dir_all(&d).unwrap();
}
