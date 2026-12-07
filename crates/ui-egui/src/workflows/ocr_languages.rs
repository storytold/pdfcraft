use super::ocr_models_ui::{Models, Pick};
use super::ocr_ui::OcrDraft;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::pickers::Select;
use pdfcraft_ocr::{language_packs as packs, tesseract::TesseractCli};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

enum Change {
    Directory(PathBuf),
    Enable(String),
    Removed(String),
}
type Outcome = Result<Change, String>;

#[derive(Default)]
pub(crate) struct Manager {
    dir: Option<PathBuf>,
    work: Option<Receiver<Outcome>>,
    selected: String,
    second: String,
    confirm: Option<String>,
    message: String,
}

impl Manager {
    pub(crate) fn busy(&self) -> bool {
        self.work.is_some()
    }

    fn start(&mut self, message: &str, job: impl FnOnce() -> Outcome + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.work = Some(rx);
        self.message = message.into();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    pub(super) fn open(&mut self) {
        if self.selected.is_empty() {
            self.selected = "zh-Hant".into();
            self.second = "en".into();
        }
        self.confirm = None;
        if self.work.is_none() {
            self.dir = None;
            self.start("Checking Tesseract…", || TesseractCli::find_data_directory().map(Change::Directory));
        }
    }

    fn poll(&mut self, d: &mut OcrDraft) {
        let Some(rx) = &self.work else { return };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(_) => Err("Language operation stopped.".into()),
        };
        self.work = None;
        self.message = match result {
            Ok(Change::Directory(dir)) => {
                self.dir = Some(dir);
                String::new()
            }
            Ok(Change::Enable(id)) => {
                for part in id.split('+') {
                    set_enabled(d, part, true);
                }
                set_enabled(d, &id, true);
                format!("{} is enabled.", packs::label(&id))
            }
            Ok(Change::Removed(id)) => {
                d.languages.retain(|(s, _)| s != &id);
                for (key, on) in &mut d.languages {
                    if key.split('+').any(|p| p == id) {
                        *on = false;
                    }
                }
                if d.choices().is_empty() {
                    set_enabled(d, "en", true);
                }
                format!("Removed the {} pack.", packs::label(&id))
            }
            Err(e) => e,
        };
        d.reconcile_language();
    }

    fn enable(&mut self, dir: PathBuf, id: String) {
        self.start("Preparing language packs…", move || {
            install_missing(
                &id,
                |pack| {
                    if !packs::installed(&dir, pack) {
                        packs::install(&dir, pack)?;
                    }
                    Ok(())
                },
                pdfcraft_engine::ocr::refresh_ocr_language_packs,
            )?;
            Ok(Change::Enable(id))
        });
    }
}

/// Refresh even if installing the second pack fails after the first has reached disk.
fn install_missing(id: &str, mut ensure: impl FnMut(&packs::Pack) -> Result<(), String>, refresh: impl FnOnce()) -> Result<(), String> {
    let result = id.split('+').try_for_each(|part| ensure(packs::pack(part).ok_or("Unknown language")?));
    refresh();
    result
}

fn set_enabled(d: &mut OcrDraft, id: &str, on: bool) {
    if let Some((_, enabled)) = d.languages.iter_mut().find(|(s, _)| s == id) {
        *enabled = on;
    } else {
        d.languages.push((id.into(), on));
    }
}

fn picker(ui: &mut egui::Ui, label: &'static str, id: &mut String) {
    let entries: Vec<_> = packs::catalog().iter().map(|p| Entry::new(p.id.to_owned(), p.name)).collect();
    Select::new(tl!(label), Bind::bound(id), &entries).searchable().show(ui);
}

/// Manage OCR Models: the OCR models ([`super::ocr_models_ui`]) above the Tesseract languages.
pub(super) struct LanguageDialog {
    manager: Manager,
    models: Models,
    draft: OcrDraft,
}
impl LanguageDialog {
    pub(super) fn new(draft: OcrDraft) -> Self {
        let mut manager = Manager::default();
        manager.open();
        let mut models = Models::default();
        models.refresh(&draft);
        Self { manager, models, draft }
    }

    /// The pack pick Install from Folder… or Install from ZIP File… asked for, once.
    pub(super) fn take_pick(&mut self) -> Option<Pick> {
        self.models.take_pick()
    }

    /// Install the pack the user picked.
    pub(super) fn install_from(&mut self, source: std::path::PathBuf) {
        self.models.install_from(source);
    }
}
impl StackDialog for LanguageDialog {
    type Result = OcrDraft;
    fn id(&self) -> DialogId {
        dialog_id("ocr.languages")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<OcrDraft>> {
        let mut done = false;
        let shown = Dialog::new(tl!("Manage OCR Models")).show(ui, |ui, _| {
            let half = (ui.ctx().content_rect().height() * 0.45).max(80.);
            egui::ScrollArea::vertical().id_salt("ocr-models").max_height(half).show(ui, |ui| self.models.section(ui, &mut self.draft));
            self.models.actions(ui);
            ui.separator();
            ui.heading(tl!("Tesseract languages"));
            done = body(ui, &mut self.manager, &mut self.draft);
        });
        let busy = self.manager.busy() || self.models.busy();
        if !busy && (done || shown.output.result(|| ()).is_some()) { Some(DialogResult::Ok(self.draft.clone())) } else { None }
    }
}
fn body(ui: &mut egui::Ui, m: &mut Manager, d: &mut OcrDraft) -> bool {
    m.poll(d);
    ui.label("Choose a language to use on its own or as the first language in a pair.");
    let busy = m.work.is_some();
    if busy {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 180.).max(80.)).show(ui, |ui| {
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                picker(ui, "Language", &mut m.selected);
            });
            if let Some(dir) = m.dir.clone()
                && let Some(pack) = packs::pack(&m.selected)
            {
                let id = m.selected.clone();
                let installed = packs::installed(&dir, pack);
                let enabled = d.languages.iter().any(|(s, on)| s == &id && *on);
                ui.horizontal(|ui| {
                    if !installed {
                        if id == "en" && !enabled && Button::new(tl!("Enable built-in English")).show(ui).clicked() {
                            set_enabled(d, &id, true);
                        }
                        if Button::new(tl!("Download and install")).show(ui).clicked() {
                            m.enable(dir.clone(), id.clone());
                        }
                    } else {
                        if !enabled && Button::new(tl!("Enable")).show(ui).clicked() {
                            set_enabled(d, &id, true);
                        }
                        if Button::new(tl!("Delete pack…")).show(ui).clicked() {
                            m.confirm = Some(id.clone());
                        }
                    }
                    if enabled {
                        let others = d.choices().iter().any(|s| !s.contains('+') && s != &id);
                        let mut disable = Button::new(tl!("Disable")).enabled(others);
                        if !others {
                            let why = tl!("Keep at least one document language enabled.");
                            disable = disable.tooltip(TooltipSpec::new(why).disabled_text(why));
                        }
                        if disable.show(ui).clicked() {
                            set_enabled(d, &id, false);
                            d.reconcile_language();
                        }
                    }
                });
                if m.confirm.as_ref() == Some(&id) {
                    ui.label(format!("Delete {}.traineddata from Tesseract? Other apps using this pack will also lose access.", pack.model));
                    ui.horizontal(|ui| {
                        if Button::new(tl!("Confirm deletion")).show(ui).clicked() {
                            m.confirm = None;
                            let dir = dir.clone();
                            let id = id.clone();
                            m.start("Deleting pack…", move || {
                                packs::remove(&dir, pack)?;
                                pdfcraft_engine::ocr::refresh_ocr_language_packs();
                                Ok(Change::Removed(id))
                            });
                        }
                        if Button::new(tl!("Keep pack")).show(ui).clicked() {
                            m.confirm = None;
                        }
                    });
                } else {
                    m.confirm = None;
                }
                ui.separator();
                ui.label(tl!("Language pairs"));
                ui.horizontal(|ui| {
                    picker(ui, "Second language", &mut m.second);
                });
                let pair = format!("{}+{}", m.selected, m.second);
                ui.label(format!("{} + {}. Adding a pair downloads any missing packs.", pack.name, packs::label(&m.second)));
                let pair_ready = installed && packs::pack(&m.second).is_some_and(|p| packs::installed(&dir, p)) && d.choices().contains(&pair);
                if Button::new(tl!("Add or enable pair")).enabled(m.selected != m.second && !pair_ready).show(ui).clicked() {
                    m.enable(dir.clone(), pair);
                }
                for (id, on) in d.languages.clone().into_iter().filter(|(s, _)| s.contains('+')) {
                    ui.push_id(&id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(packs::label(&id));
                            if on && d.choices().contains(&id) {
                                if Button::new(tl!("Disable pair")).show(ui).clicked() {
                                    set_enabled(d, &id, false);
                                }
                            } else if Button::new(tl!("Enable pair")).show(ui).clicked() {
                                m.enable(dir.clone(), id.clone());
                            }
                            if Button::new(tl!("Remove pair")).show(ui).clicked() {
                                d.languages.retain(|(s, _)| s != &id);
                            }
                        })
                    });
                }
                d.reconcile_language();
            }
        });
    });
    if !m.message.is_empty() {
        ui.label(&m.message);
    }
    Button::new(tl!("Done")).enabled(!busy && m.work.is_none()).show(ui).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_pair_install_refreshes_available_languages_and_returns_error() {
        let installed = std::cell::RefCell::new(Vec::new());
        let mut cached = Vec::new();
        let result = install_missing(
            "de+fr",
            |pack| {
                if pack.id == "fr" {
                    return Err("download interrupted".into());
                }
                installed.borrow_mut().push(pack.id);
                Ok(())
            },
            || cached = installed.borrow().clone(),
        );
        assert_eq!(result.unwrap_err(), "download interrupted");
        assert_eq!(cached, ["de"]);
    }
}
