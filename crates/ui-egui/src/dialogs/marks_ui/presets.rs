//! Named watermark recipes. The target page range belongs to the current document.
use super::{MAX_OFFSET, MarginUnits, MarksDraft, opening_fields};
use crate::PdfCraftApp;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use craft::host::SectionStore;
use craft::settings::presets::{PRESETS_SECTION, PresetFolder, PresetFolderError};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, dialog_id};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use pdfcraft_engine::{MarkKind, Watermark};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// Limit the input before encoding; the shared preset envelope is at most 1 MiB.
const MAX_SOURCE_BYTES: usize = 700 * 1024;
/// Leave room in the browser's settings storage for the other preferences.
const MAX_SECTION_BYTES: usize = 2 * 1024 * 1024;
const KIND: &str = "watermark";
pub(super) const SOURCE_KEY: &str = "wm.preset_file";
const NAME_DIALOG: &str = "marks.watermark.preset_name";
const NEW: &str = "wm.preset.new";
const RENAME: &str = "wm.preset.rename";
const DELETE: &str = "wm.preset.delete";
const PICKED: &str = "picked";

type Source = Option<(String, Arc<Vec<u8>>)>;

#[derive(Deserialize, Serialize)]
struct Recipe {
    text: String,
    fit: bool,
    size: f64,
    color: [f64; 3],
    scale: f64,
    opacity: f64,
    rotation: f64,
    behind: bool,
    offset: [f64; 2],
    file: Option<FileRecipe>,
}

#[derive(Deserialize, Serialize)]
struct FileRecipe {
    name: String,
    page: usize,
    data: String,
}

impl Recipe {
    fn capture(draft: &MarksDraft) -> Result<Self, String> {
        let file = if draft.use_file {
            let (name, bytes) = draft.file.as_ref().ok_or_else(|| tl!("Choose a watermark file first").to_string())?;
            if bytes.len() > MAX_SOURCE_BYTES {
                return Err(tl!("Watermark preset files must be at most 700 KiB").to_string());
            }
            // Respect the same source permissions as adding the watermark.
            pdfcraft_engine::mark_source_check(bytes).map_err(|e| e.to_string())?;
            Some(FileRecipe { name: name.clone(), page: draft.file_page, data: STANDARD.encode(bytes.as_slice()) })
        } else {
            None
        };
        let wm = &draft.wm;
        let recipe = Self {
            text: if draft.use_file { String::new() } else { wm.text.clone() },
            fit: draft.fit,
            size: wm.font_size,
            color: wm.color,
            scale: wm.scale,
            opacity: wm.opacity,
            rotation: wm.rotation,
            behind: wm.behind,
            offset: wm.offset,
            file,
        };
        recipe.draft()?;
        Ok(recipe)
    }

    fn draft(&self) -> Result<MarksDraft, String> {
        let valid = self.text.len() <= 65536
            && (6.0..=300.0).contains(&self.size)
            && (0.05..=1.0).contains(&self.scale)
            && (0.0..=1.0).contains(&self.opacity)
            && (-360.0..=360.0).contains(&self.rotation)
            && self.color.iter().all(|v| (0.0..=1.0).contains(v))
            && self.offset.iter().all(|v| (-MAX_OFFSET..=MAX_OFFSET).contains(v));
        if !valid {
            return Err(tl!("Invalid watermark preset settings").to_string());
        }
        let mut draft = MarksDraft {
            wm: Watermark {
                text: self.text.clone(),
                source: None,
                scale: self.scale,
                font_size: self.size,
                color: self.color,
                opacity: self.opacity,
                rotation: self.rotation,
                behind: self.behind,
                offset: self.offset,
            },
            fit: self.fit,
            ..MarksDraft::default()
        };
        if let Some(file) = &self.file {
            let invalid = || tl!("Invalid watermark preset file").to_string();
            if file.name.is_empty() || !(1..=9999).contains(&file.page) {
                return Err(invalid());
            }
            let bytes = STANDARD.decode(&file.data).map_err(|_| invalid())?;
            if bytes.is_empty() || bytes.len() > MAX_SOURCE_BYTES {
                return Err(invalid());
            }
            draft.use_file = true;
            draft.file = Some((file.name.clone(), Arc::new(bytes)));
            draft.file_page = file.page;
        } else if draft.wm.text.trim().is_empty() || draft.wm.first_undrawable().is_some() {
            return Err(tl!("Enter drawable watermark text first").to_string());
        }
        Ok(draft)
    }
}

struct Entry {
    name: String,
    fields: DialogFields,
    source: Source,
}

fn preset_key(name: &str) -> String {
    format!("preset:{name}")
}

/// The dialog's cached recipes and the actual bytes behind its file path field. The latter must
/// follow the preset even when two pictures have the same displayed filename.
#[derive(Default)]
pub(super) struct WatermarkPresets {
    entries: Vec<Entry>,
    pub(super) names: Arc<Mutex<Vec<String>>>,
    selected: String,
    opening: Source,
    picked: Source,
    naming: Option<NameAction>,
}

enum NameAction {
    Create,
    Rename(String),
}

enum PresetEdit {
    Create(String),
    Rename(String, String),
    Delete(String),
}

/// Keep the choice in the form and use the standard dialog footer for management, leaving
/// space for the document preview and the existing watermark controls.
pub(super) fn row(names: &Mutex<Vec<String>>) -> Param {
    let names = names.lock().unwrap_or_else(|e| e.into_inner());
    let choices = std::iter::once((String::new(), Label::from(tl!("Custom"))))
        .chain(names.iter().map(|name| (name.clone(), Label::from(name.clone()))))
        .collect();
    Param::new("preset", tl!("Preset"), ParamKind::choice(choices, Some(String::new())))
}

pub(super) fn buttons(fields: &DialogFields) -> Vec<(String, FooterButton)> {
    let selected = fields.text("preset").is_some_and(|name| !name.is_empty());
    [(NEW, tl!("Save preset…"), true), (RENAME, tl!("Rename preset…"), selected), (DELETE, tl!("Delete preset"), selected)]
        .into_iter()
        .map(|(id, label, enabled)| (id.to_owned(), FooterButton::new(label, DialogRole::Other).enabled(enabled)))
        .collect()
}

impl WatermarkPresets {
    pub(super) fn open(app: &PdfCraftApp, units: &MarginUnits) -> Self {
        let mut presets = Self { opening: app.marks_draft.file.clone(), ..Self::default() };
        presets.refresh(&app.watermark_preset_folder(), units);
        presets
    }

    fn refresh(&mut self, folder: &PresetFolder<Recipe>, units: &MarginUnits) {
        self.entries = folder
            .list()
            .into_iter()
            .filter_map(|name| {
                let draft = folder.load(&name).ok()?.draft().ok()?;
                let mut fields = opening_fields(&draft, MarkKind::Watermark, units);
                fields.remove("range");
                // Selecting a preset should leave the inactive source available when
                // the user switches back, just like switching the radio buttons.
                if draft.use_file {
                    fields.set(SOURCE_KEY, FieldValue::Text(preset_key(&name)));
                    for key in [super::WATERMARK_TEXT_KEY, "wm.fit", "wm.size", "marks.wm.colour"] {
                        fields.remove(key);
                    }
                } else {
                    for key in ["file.path", "file.is_pdf", "file.page", "file.scale"] {
                        fields.remove(key);
                    }
                }
                fields.set("preset", FieldValue::Text(name.clone()));
                Some(Entry { name, fields, source: draft.file })
            })
            .collect();
        *self.names.lock().unwrap_or_else(|e| e.into_inner()) = self.entries.iter().map(|e| e.name.clone()).collect();
    }

    /// The choice writes a complete recipe in one pass. Editing its settings leaves a custom
    /// choice, but keeps the selected source's bytes until Browse or another preset changes it.
    pub(super) fn apply_choice(&mut self, fields: &mut DialogFields) {
        let chosen = fields.text("preset").unwrap_or_default().to_owned();
        if chosen != self.selected {
            self.selected = chosen;
            if let Some(entry) = self.entries.iter().find(|e| e.name == self.selected) {
                for (key, value) in entry.fields.iter() {
                    fields.set(key, value.clone());
                }
            }
        } else if let Some(entry) = self.entries.iter().find(|e| e.name == chosen)
            && !entry.fields.iter().all(|(key, value)| fields.get(key) == Some(value))
        {
            self.selected.clear();
            fields.set("preset", FieldValue::Text(String::new()));
        }
    }

    pub(super) fn sync_source(&self, draft: &mut MarksDraft, fields: &DialogFields) {
        draft.file = match fields.text(SOURCE_KEY) {
            Some(PICKED) => self.picked.clone(),
            Some(key) if key.starts_with("preset:") => {
                self.entries.iter().find(|e| e.fields.text(SOURCE_KEY) == Some(key)).and_then(|e| e.source.clone())
            }
            _ => self.opening.clone(),
        };
    }

    pub(super) fn picked(&mut self, dialog: &mut HostedParamDialog, source: Source) {
        self.picked = source;
        dialog.set_field(SOURCE_KEY, FieldValue::Text(PICKED.into()));
    }

    pub(super) fn pass(
        &mut self,
        app: &mut PdfCraftApp,
        ctx: &egui::Context,
        id: DialogId,
        action: Option<&str>,
        fields: &mut DialogFields,
        units: &MarginUnits,
    ) {
        let result = app.dialogs.take_by_id::<HostedParamDialog>(dialog_id(NAME_DIALOG));
        let edit = if let Some(result) = result {
            let naming = self.naming.take();
            match (naming, result) {
                (Some(naming), DialogResult::Ok(answer)) => {
                    let name = answer.fields.text("name").unwrap_or_default().trim().to_owned();
                    Some(match naming {
                        NameAction::Create => PresetEdit::Create(name),
                        NameAction::Rename(from) => PresetEdit::Rename(from, name),
                    })
                }
                _ => None,
            }
        } else {
            match action {
                Some(NEW) => {
                    self.open_name(app, ctx, id, NameAction::Create);
                    None
                }
                Some(RENAME) if !self.selected.is_empty() => {
                    self.open_name(app, ctx, id, NameAction::Rename(self.selected.clone()));
                    None
                }
                Some(DELETE) if !self.selected.is_empty() => Some(PresetEdit::Delete(self.selected.clone())),
                _ => None,
            }
        };
        let Some(edit) = edit else { return };
        let folder = app.watermark_preset_folder();
        if let Err(error) = app.change_watermark_preset(&folder, &edit) {
            // A native rename can fail after moving the file. Reconcile the list
            // with disk, retaining the current file even if its old key is gone.
            self.refresh(&folder, units);
            if !self.entries.iter().any(|entry| entry.name == self.selected) {
                self.selected.clear();
                fields.set("preset", FieldValue::Text(String::new()));
            }
            if let Some(key) = fields.text(SOURCE_KEY).filter(|key| key.starts_with("preset:"))
                && !self.entries.iter().any(|entry| entry.fields.text(SOURCE_KEY) == Some(key))
            {
                self.picked = app.marks_draft.file.clone();
                fields.set(SOURCE_KEY, FieldValue::Text(PICKED.into()));
            }
            app.notify_fmt("Could not change watermark preset: {error}", &[("error", &error)]);
            return;
        }
        let source_deleted = matches!(&edit, PresetEdit::Delete(key) if fields.text(SOURCE_KEY) == Some(preset_key(key).as_str()));
        self.refresh(&folder, units);
        match edit {
            PresetEdit::Create(name) | PresetEdit::Rename(_, name) => {
                self.selected.clear();
                fields.set("preset", FieldValue::Text(name));
                self.apply_choice(fields);
            }
            PresetEdit::Delete(_) => {
                self.selected.clear();
                fields.set("preset", FieldValue::Text(String::new()));
                if source_deleted {
                    self.picked = app.marks_draft.file.clone();
                    fields.set(SOURCE_KEY, FieldValue::Text(PICKED.into()));
                }
            }
        }
    }

    fn open_name(&mut self, app: &mut PdfCraftApp, ctx: &egui::Context, parent: DialogId, naming: NameAction) {
        let original = match &naming {
            NameAction::Create => String::new(),
            NameAction::Rename(name) => name.clone(),
        };
        let folder = app.watermark_preset_folder();
        // Validate against the same rules as Save, including unreadable entries.
        // Recheck only when the name changes, not on every preview frame.
        let checked = Mutex::new((String::new(), false));
        let title = if original.is_empty() { tl!("Save watermark preset") } else { tl!("Rename watermark preset") }.to_string();
        let fields = DialogFields::from_pairs([("name", FieldValue::Text(original.clone()))]);
        let dialog = HostedParamDialog::new(ctx, NAME_DIALOG, fields, move |fields| {
            let name = fields.text("name").unwrap_or_default().trim();
            let mut last = checked.lock().unwrap_or_else(|e| e.into_inner());
            if last.0 != name {
                let available = (!original.is_empty() && original.to_lowercase() == name.to_lowercase())
                    || matches!(folder.load(name), Err(PresetFolderError::NotFound));
                *last = (name.to_owned(), available);
            }
            let available = last.1;
            ParamDialog::new(
                NAME_DIALOG,
                title.clone(),
                vec![Param::new("name", tl!("Name"), ParamKind::text("")).max_chars(craft::settings::presets::MAX_NAME_CHARS).select_on_focus()],
            )
            .values(Bind::bound(fields))
            .ok_enabled(available)
        });
        self.naming = Some(naming);
        app.dialogs.open_child(dialog, parent);
    }
}

impl PdfCraftApp {
    fn watermark_preset_folder(&self) -> PresetFolder<Recipe> {
        if let Some(store) = &self.settings {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(dir) = store.lock().dir() {
                return PresetFolder::new(Some(dir), KIND);
            }
            PresetFolder::in_settings(Arc::new(store.clone()), KIND)
        } else {
            PresetFolder::in_settings(self.watermark_preset_sections.clone(), KIND)
        }
    }

    /// The shared folder handles versioning, naming, and atomic desktop writes. Section-backed
    /// presets also need their enclosing settings flushed before the UI reports the change.
    fn change_watermark_preset(&self, folder: &PresetFolder<Recipe>, event: &PresetEdit) -> Result<(), String> {
        let store = self.settings.as_ref().filter(|_| folder.dir().is_none());
        let previous = if folder.dir().is_none() {
            match store {
                Some(store) => store.read(PRESETS_SECTION),
                None => self.watermark_preset_sections.read(PRESETS_SECTION),
            }
        } else {
            None
        };
        match event {
            PresetEdit::Create(name) => {
                // A preset may have appeared since the prompt was opened. Only a
                // confirmed missing entry is safe for the folder's replacing save.
                match folder.load(name) {
                    Err(PresetFolderError::NotFound) => {}
                    Ok(_) => return Err(tl!("A watermark preset with this name already exists").to_string()),
                    Err(error) => return Err(error.to_string()),
                }
                let recipe = Recipe::capture(&self.marks_draft)?;
                // Check the aggregate section size before the shared store accepts the entry.
                if folder.dir().is_none() {
                    let bytes = folder.to_bytes(&recipe).map_err(|e| e.to_string())?;
                    let used = previous.as_ref().map(serde_json::to_vec).transpose().map_err(|e| e.to_string())?.map_or(0, |bytes| bytes.len());
                    if used.saturating_add(bytes.len() + name.len() + 1024) > MAX_SECTION_BYTES {
                        return Err(tl!("Watermark preset storage is full").to_string());
                    }
                }
                folder.save(name, &recipe).map_err(|e| e.to_string())?;
            }
            PresetEdit::Rename(key, text) => {
                folder.rename(key, text).map_err(|e| e.to_string())?;
            }
            PresetEdit::Delete(key) => {
                folder.delete(key).map_err(|e| e.to_string())?;
            }
        }
        if let Some(store) = store {
            let written = store.lock().flush();
            if let Err(error) = written {
                store.write(PRESETS_SECTION, previous.unwrap_or_default());
                return Err(error.to_string());
            }
        }
        Ok(())
    }
}
