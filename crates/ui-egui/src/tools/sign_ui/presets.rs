//! Named appearances for visible certificate signatures. Keep only the graphic and the choices
//! of what to show. The signer, date, password, reason and location belong to each signing.

use std::collections::BTreeMap;

use craft::review::SavedSignature;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Props as _, Show, ShowContainer as _};
use craft::ui::form::Field;
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::text::TextField;
use serde::{Deserialize, Serialize};

use super::{Appearance, SignDraft, SignGraphic};

const MAX_PRESETS: usize = 16;
const MAX_BYTES: usize = 2 << 20;

#[derive(Serialize, Deserialize)]
#[serde(remote = "Appearance")]
struct Fields {
    name: bool,
    date: bool,
    reason: bool,
    location: bool,
    distinguished_name: bool,
    labels: bool,
}

#[derive(Serialize, Deserialize)]
struct Preset {
    #[serde(with = "Fields")]
    appearance: Appearance,
    graphic: SignGraphic,
}

/// Keep the encoded graphic so taking a settings snapshot never recompresses the images.
#[derive(Default)]
pub(crate) struct Presets(BTreeMap<String, String>);

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 48 && !name.chars().any(char::is_control)
}

pub(super) enum Change {
    Added(String),
    Removed(String, String),
}

impl Presets {
    pub(crate) fn snapshot(&self) -> Option<BTreeMap<String, String>> {
        (!self.0.is_empty()).then(|| self.0.clone())
    }

    pub(crate) fn restore(saved: Option<&BTreeMap<String, String>>) -> Self {
        let mut presets = Self::default();
        let mut remaining = MAX_BYTES;
        for (name, data) in saved.into_iter().flatten().take(MAX_PRESETS) {
            if valid_name(name) && data.len() <= remaining {
                remaining -= data.len();
                presets.0.insert(name.clone(), data.clone());
            }
        }
        presets
    }

    fn save(&mut self, draft: &mut SignDraft, saved: Option<&SavedSignature>) -> Result<(), String> {
        let name = draft.preset_name.trim();
        if !valid_name(name) {
            return Err(tl!("Enter a preset name of up to 48 characters.").into());
        }
        if self.0.contains_key(name) {
            return Err(tl!("A preset already has this name. Choose another name.").into());
        }
        if self.0.len() >= MAX_PRESETS {
            return Err(tl!("Remove a preset before saving another one.").into());
        }
        let graphic = match (&draft.graphic, saved) {
            (SignGraphic::FillSign, Some(SavedSignature::Image(image))) => SignGraphic::Image(image.clone()),
            (graphic, _) => graphic.clone(),
        };
        let preset = Preset { appearance: draft.appearance.clone(), graphic };
        let data = serde_json::to_string(&preset).map_err(|_| tl!("The appearance could not be saved.").to_string())?;
        if data.len() + self.0.values().map(String::len).sum::<usize>() > MAX_BYTES {
            return Err(tl!("The saved appearances would exceed 2 MiB. Choose a smaller image or remove a preset.").into());
        }
        self.0.insert(name.to_owned(), data);
        draft.preset = name.to_owned();
        draft.unavailable_preset = None;
        draft.preset_name.clear();
        Ok(())
    }

    fn select(&self, draft: &mut SignDraft, name: String, saved: Option<&SavedSignature>) -> Result<(), String> {
        let preset = self
            .0
            .get(&name)
            .and_then(|data| serde_json::from_str::<Preset>(data).ok())
            .ok_or_else(|| tl!("The saved appearance could not be read.").to_string())?;
        if preset.graphic == SignGraphic::FillSign && saved.is_none() {
            return Err(tl!("This appearance needs a saved Fill & Sign signature.").into());
        }
        if let SignGraphic::Image(image) = &preset.graphic {
            draft.image = Some(image.clone());
        }
        draft.appearance = preset.appearance;
        draft.graphic = preset.graphic;
        draft.preset = name;
        Ok(())
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, draft: &mut SignDraft, saved: Option<&SavedSignature>) -> Option<Change> {
        if !self.0.is_empty() {
            let mut selected = draft.unavailable_preset.as_ref().unwrap_or(&draft.preset).clone();
            let previous = selected.clone();
            let mut entries = vec![Entry::new(String::new(), tl!("Custom"))];
            entries.extend(self.0.keys().map(|name| Entry::new(name.clone(), name.clone())));
            Field::new(tl!("Appearance preset")).show(ui, |ui, _| {
                Select::new(tl!("Appearance preset"), Bind::bound(&mut selected), &entries).show(ui);
            });
            if selected != previous {
                draft.unavailable_preset = None;
                draft.preset.clear();
                if selected.is_empty() {
                    draft.error = None;
                } else {
                    draft.error = self.select(draft, selected.clone(), saved).err();
                    if draft.error.is_some() {
                        draft.unavailable_preset = Some(selected);
                    }
                }
            }
        }
        Field::new(tl!("Preset name")).show(ui, |ui, _| {
            TextField::new(tl!("Preset name"), Bind::bound(&mut draft.preset_name)).show(ui);
        });
        let mut change = None;
        Row::new().show(ui, |ui, _| {
            if Button::new(tl!("Save preset")).enabled(!draft.preset_name.trim().is_empty()).show(ui).clicked() {
                draft.error = self.save(draft, saved).err();
                if draft.error.is_none() {
                    change = Some(Change::Added(draft.preset.clone()));
                }
            }
            let target = draft.unavailable_preset.as_ref().unwrap_or(&draft.preset);
            if Button::new(tl!("Remove preset")).enabled(self.0.contains_key(target)).show(ui).clicked()
                && let Some(data) = self.0.remove(target)
            {
                change = Some(Change::Removed(target.clone(), data));
                draft.unavailable_preset = None;
                draft.preset.clear();
                draft.error = None;
            }
        });
        change
    }

    /// Check the actual combined settings write, including the browser's storage limit.
    pub(super) fn persist_change(app: &mut crate::PdfCraftApp, change: Change) {
        let snapshot = app.settings_snapshot();
        let Some(store) = app.settings.as_mut() else { return };
        store.set(snapshot);
        if store.flush().is_ok() {
            return;
        }
        match change {
            Change::Added(name) => {
                app.sign_presets.0.remove(&name);
                if let Some(draft) = app.sign_draft.as_mut() {
                    draft.preset.clear();
                    draft.preset_name = name;
                    draft.error = Some(tl!("The appearance could not be saved. Choose a smaller image or remove a preset.").into());
                }
            }
            Change::Removed(name, data) => {
                app.sign_presets.0.insert(name, data);
                if let Some(draft) = app.sign_draft.as_mut() {
                    draft.error = Some(tl!("The appearance could not be removed from settings.").into());
                }
            }
        }
        let snapshot = app.settings_snapshot();
        if let Some(store) = app.settings.as_mut() {
            store.set(snapshot);
        }
    }
}
