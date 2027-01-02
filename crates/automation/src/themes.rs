//! PdfCraft's theme tools use the same library, edit validation and conflict checks as ThemeCraft.
use crate::error::{Result, ToolError, failed};
use crate::json::Args;
use craft::theme::format::keys::Spelled;
use craft::theme::{AppId, ThemeDef, ThemeId, edit, format};
use craft::theme_automation::{self as commands, Loaded};
use craft::theme_store::{Scope, SelectionChange, Store, StoreOptions, SuiteDir};
use pdfcraft_platform::theme_presets::PRESETS;
use serde_json::{Value, json};

impl crate::Automation {
    /// Let an unrestricted local CLI command use the shared theme folder.
    /// Embedded and remote callers use a private, in-memory library by default.
    pub fn with_suite_themes(mut self) -> Self {
        self.suite_themes = true;
        self
    }

    pub(crate) fn theme_tool(&mut self, name: &str, args: &Args<'_>) -> Result<Value> {
        // A document root does not grant access to the user's settings. Confined clients can
        // still design and exchange complete themes as JSON without ever opening a file.
        let confined = !self.suite_themes || self.root.is_some() || self.roots.is_some();
        let dir = if confined { SuiteDir::memory() } else { SuiteDir::resolve(false) };
        let open = || Store::open(&dir, StoreOptions::new("PdfCraft CLI"));
        let mut native;
        let store = if dir.is_memory() {
            self.session_themes.get_or_insert_with(|| Box::new(open())).as_mut()
        } else {
            native = open();
            &mut native
        };
        let mut result = execute(store, name, args)?;
        result["storage"] = json!(if dir.is_memory() { "session" } else { "suite" });
        Ok(result)
    }
}

fn preset(id: &ThemeId) -> Option<Value> {
    PRESETS.iter().find(|p| p.id == id.as_str()).map(|p| p.document())
}

fn definition(store: &mut Store, id: &ThemeId) -> Result<ThemeDef> {
    if let Some(theme) = store.theme(id) {
        return Ok(theme);
    }
    if let Some(doc) = preset(id) {
        return Ok(format::parse(doc.to_string().as_bytes()).map_err(failed)?.theme);
    }
    Err(failed(format!("Unknown theme {id}")))
}

fn patch(loaded: &Loaded, palette: &Value) -> Result<ThemeDef> {
    let object = palette.as_object().ok_or_else(|| Args::wrong("palette", "an object of theme roles and colours"))?;
    if object.is_empty() || object.len() > 256 {
        return Err(failed("Supply 1 to 256 palette roles"));
    }
    let mut ops = Vec::new();
    for (role, source) in object {
        let source = source
            .as_str()
            .filter(|s| s.starts_with('#') && matches!(s.len(), 7 | 9) && s[1..].bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| failed(format!("{role} needs #RRGGBB or #RRGGBBAA")))?;
        // A few original PdfCraft spellings differ from the suite role paths.
        let role = match role.as_str() {
            "accent" => "accent.indicator",
            "accent_text" => "accent.text",
            "accent_soft" => "accent.soft",
            "text" => "text.normal",
            "text_muted" => "text.muted",
            "text_faint" => "text.faint",
            "selection_text" => "text.on_selected",
            "titlebar" => "surface.title",
            "pasteboard" => "surface.canvas",
            "border" => "line.border",
            "divider" => "line.divider",
            "hover" => "state.hover",
            "pressed" => "state.pressed",
            "selected" => "state.selected",
            "success" => "status.good.text",
            "warning" => "status.warn.text",
            "error" => "status.bad.text",
            "info" => "status.info.text",
            "panel" => "surface.panel",
            "card" => "surface.raised",
            "field" => "surface.sunken",
            "chrome" => "surface.chrome",
            "focus" => "line.focus",
            "on_accent" => "text.on_accent_indicator",
            other => other,
        };
        ops.push(json!({"role":role, "source":source, "app":"pdfcraft"}));
    }
    commands::plan("theme.edit", &json!({"ops":ops}), loaded).map_err(failed)?.apply(loaded.theme()).map_err(failed)
}

fn execute(store: &mut Store, name: &str, args: &Args<'_>) -> Result<Value> {
    store.load_selection().map_err(failed)?;
    let scope = Scope::App(AppId::parse("pdfcraft").map_err(failed)?);
    let id = || ThemeId::parse(args.str("id")?).map_err(failed);
    match name {
        "theme_list" => {
            let library = store.library();
            let mut themes = Vec::new();
            for t in craft::theme::builtins().iter().chain(library.entries.iter().map(|e| &e.theme)) {
                themes.push(json!({"id":t.id.as_str(),"name":t.name, "variants":t.variants.spelling(), "builtin":t.id.is_builtin()}));
            }
            for p in PRESETS {
                if !library.entries.iter().any(|entry| entry.theme.id.as_str() == p.id) {
                    themes.push(json!({"id":p.id,"name":p.name,"preset":true,"variants":p.document()["variants"]}));
                }
            }
            let selected = store.accepted().choice(&scope);
            Ok(json!({"themes":themes, "revision":store.accepted().revision, "light":selected.theme_light.as_ref().map(ThemeId::as_str),
                "dark":selected.theme_dark.as_ref().map(ThemeId::as_str)}))
        }
        "theme_export" | "theme_inspect" => {
            let id = id()?;
            let text = if id.is_builtin() || store.theme_stamp(&id).map_err(failed)?.is_none() {
                format::write(&format::to_file(&definition(store, &id)?).map_err(failed)?).map_err(failed)?
            } else {
                format::write(&store.export_shared(&id).map_err(failed)?.0).map_err(failed)?
            };
            let doc: Value = serde_json::from_str(&text).map_err(failed)?;
            Ok(json!({"document":doc, "diagnostics":commands::check_bytes(text.as_bytes())}))
        }
        "theme_import" => {
            let doc = args.get("document").filter(|d| d.is_object()).ok_or_else(|| Args::wrong("document", "a Craft theme object"))?;
            let bytes = serde_json::to_vec(doc).map_err(failed)?;
            let parsed = format::parse_shared(&bytes).map_err(failed)?;
            if let Some(base) = &parsed.theme.based_on {
                definition(store, &base.id)?;
            }
            let imported = store.import_with(&bytes, false, true).map_err(failed)?;
            Ok(json!({"id":imported.record.theme.id.as_str(),"already":imported.already,"diagnostics":commands::check_bytes(&bytes)}))
        }
        "theme_create" | "theme_clone" => {
            let base = if name == "theme_clone" {
                id()?
            } else {
                ThemeId::parse(args.opt_str("base_theme_id")?.unwrap_or("craft.graphite")).map_err(failed)?
            };
            let original = definition(store, &base)?;
            let mut theme = edit::copy_of(&original, args.str("name")?).ok_or_else(|| failed("Choose a valid theme name"))?;
            if let Some(palette) = args.get("palette") {
                let loaded = Loaded { file: format::to_file(&theme).map_err(failed)?, stamp: None, base: Some(original) };
                theme = patch(&loaded, palette)?;
            }
            let text = format::write(&format::to_file(&theme).map_err(failed)?).map_err(failed)?;
            let imported = store.import_with(text.as_bytes(), true, true).map_err(failed)?;
            Ok(json!({"id":imported.record.theme.id.as_str(),"diagnostics":commands::check_bytes(text.as_bytes())}))
        }
        "theme_update" | "theme_rename" => {
            let id = id()?;
            let stamp = store.theme_stamp(&id).map_err(failed)?.ok_or_else(|| failed("Choose an installed library theme"))?;
            let record = store.load_theme(&id).map_err(failed)?;
            let loaded = Loaded { file: format::parse(&record.bytes).map_err(failed)?, stamp: Some(stamp), base: None };
            let next = if name == "theme_rename" {
                let args = json!({"ops":[{"name":args.str("name")?}]});
                commands::plan("theme.edit", &args, &loaded).map_err(failed)?.apply(loaded.theme()).map_err(failed)?
            } else {
                patch(&loaded, args.get("palette").ok_or_else(|| Args::missing("palette"))?)?
            };
            let text = format::write(&loaded.file.next_save(next)).map_err(failed)?;
            let saved = store.save_theme(&id, text.as_bytes(), stamp).map_err(failed)?;
            Ok(json!({"id":id.as_str(),"version":saved.record.theme.version,"diagnostics":commands::check_bytes(text.as_bytes())}))
        }
        "theme_activate" => {
            let id = id()?;
            if let Some(doc) = preset(&id)
                && store.theme_stamp(&id).map_err(failed)?.is_none()
            {
                store.import_with(doc.to_string().as_bytes(), false, true).map_err(failed)?;
            }
            let theme = definition(store, &id)?;
            let accepted = store.update(&store.accepted().clone(), scope, SelectionChange::pick_theme(&theme)).map_err(failed)?;
            Ok(json!({"id":id.as_str(),"variants":theme.variants.spelling(),"revision":accepted.revision}))
        }
        "theme_delete" => {
            let id = id()?;
            store.delete(&id).map_err(failed)?;
            Ok(json!({"deleted":id.as_str()}))
        }
        _ => Err(ToolError::UnknownTool(name.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Automation, Content};

    #[test]
    fn presets_validate_and_selection_survives_a_new_store() {
        let temp = tempfile::tempdir().unwrap();
        let dir = SuiteDir::at(temp.path());
        let open = || Store::open(&dir, StoreOptions::new("theme test"));
        for p in PRESETS {
            let file = format::parse(p.document().to_string().as_bytes()).unwrap();
            assert!(file.unknown_keys.is_empty(), "{:?}", file.unknown_keys);
            let result = execute(&mut open(), "theme_activate", &Args(&json!({"id": p.id}))).unwrap();
            assert_eq!(result["id"], p.id);
            let list = execute(&mut open(), "theme_list", &Args(&json!({}))).unwrap();
            assert_eq!(list[p.document()["variants"].as_str().unwrap()], p.id);
        }
    }

    #[test]
    fn confined_theme_lifecycle_and_invalid_edits_are_atomic() {
        let temp = tempfile::tempdir().unwrap();
        let mut automation = Automation::new().with_suite_themes().with_root(temp.path()).unwrap();
        let mut run = |name: &str, args: Value| -> Result<Value> {
            let result = automation.call(name, &args)?;
            let [Content::Json(value)] = result.as_slice() else { panic!("theme result") };
            assert_eq!(value["storage"], "session");
            Ok(value.clone())
        };
        let created = run("theme_create", json!({"name":"Blue sky","base_theme_id":"ocean","palette":{"accent":"#abcdef"}})).unwrap();
        let id = &created["id"];
        let copy = run("theme_clone", json!({"name":"Second","id":id})).unwrap();
        assert_ne!(copy["id"], *id);
        run("theme_rename", json!({"id":id,"name":"Renamed"})).unwrap();
        run("theme_update", json!({"id":id,"palette":{"card":"#e0effa"}})).unwrap();
        let before = run("theme_export", json!({"id":id})).unwrap();
        assert_eq!(before["document"]["name"], "Renamed");
        assert!(before["diagnostics"]["warnings"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(run("theme_update", json!({"id":id,"palette":{"card":"#ffffff","bad.role":"#112233"}})).is_err());
        assert_eq!(run("theme_inspect", json!({"id":id})).unwrap()["document"], before["document"]);
        run("theme_activate", json!({"id":id})).unwrap();
        assert_eq!(run("theme_list", json!({})).unwrap()["dark"], *id);
        let doc = run("theme_export", json!({"id":copy["id"]})).unwrap();
        run("theme_delete", json!({"id":copy["id"]})).unwrap();
        assert!(run("theme_inspect", json!({"id":copy["id"]})).is_err());
        assert_eq!(run("theme_import", json!({"document":doc["document"]})).unwrap()["id"], copy["id"]);
        assert!(run("theme_create", json!({"base_theme_id":"missing","name":"Unknown"})).is_err());
        assert_eq!(temp.path().read_dir().unwrap().count(), 0);
    }
}
