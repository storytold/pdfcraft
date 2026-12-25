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
        draft.image = match &preset.graphic {
            SignGraphic::Image(image) => Some(image.clone()),
            _ => None,
        };
        draft.appearance = preset.appearance;
        draft.graphic = preset.graphic;
        draft.preset = name;
        Ok(())
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, draft: &mut SignDraft, saved: Option<&SavedSignature>) {
        if !self.0.is_empty() {
            let mut selected = draft.preset.clone();
            let mut entries = vec![Entry::new(String::new(), tl!("Custom"))];
            entries.extend(self.0.keys().map(|name| Entry::new(name.clone(), name.clone())));
            Field::new(tl!("Appearance preset")).show(ui, |ui, _| {
                Select::new(tl!("Appearance preset"), Bind::bound(&mut selected), &entries).show(ui);
            });
            if selected != draft.preset {
                if selected.is_empty() {
                    draft.preset.clear();
                } else {
                    draft.error = self.select(draft, selected, saved).err();
                }
            }
        }
        Field::new(tl!("Preset name")).show(ui, |ui, _| {
            TextField::new(tl!("Preset name"), Bind::bound(&mut draft.preset_name)).show(ui);
        });
        Row::new().show(ui, |ui, _| {
            if Button::new(tl!("Save preset")).enabled(!draft.preset_name.trim().is_empty()).show(ui).clicked() {
                draft.error = self.save(draft, saved).err();
            }
            if Button::new(tl!("Remove preset")).enabled(self.0.contains_key(&draft.preset)).show(ui).clicked() {
                self.0.remove(&draft.preset);
                draft.preset.clear();
                draft.error = None;
            }
        });
    }
}
