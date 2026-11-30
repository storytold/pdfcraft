use super::ocr_ui::OcrDraft;
use crate::{Dialog, PdfCraftApp};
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
            self.start("Checking Tesseract…", || {
                let engine = TesseractCli::find().ok_or("Install Tesseract or configure PDFCRAFT_TESSERACT to manage OCR packs.")?;
                engine.data_directory().map(Change::Directory)
            });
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
            for part in id.split('+') {
                let pack = packs::pack(part).ok_or("Unknown language")?;
                if !packs::installed(&dir, pack) {
                    packs::install(&dir, pack)?;
                }
            }
            pdfcraft_engine::ocr::refresh_ocr_language_packs();
            Ok(Change::Enable(id))
        });
    }
}

fn set_enabled(d: &mut OcrDraft, id: &str, on: bool) {
    if let Some((_, enabled)) = d.languages.iter_mut().find(|(s, _)| s == id) {
        *enabled = on;
    } else {
        d.languages.push((id.into(), on));
    }
}

fn picker(ui: &mut egui::Ui, key: &str, id: &mut String) {
    let filter_id = ui.make_persistent_id((key, "filter"));
    let previous = ui.data(|data| data.get_temp::<String>(filter_id));
    let opening = previous.is_none();
    let mut filter = previous.unwrap_or_default();
    let popup = craft_ui::ComboBox::from_id_salt(key)
        .width(220.)
        .selected_text(packs::label(id))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui_with_header(
            ui,
            |ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut filter).hint_text(tl!("Find a language")));
                if opening {
                    field.request_focus();
                }
                filter.trim().to_lowercase()
            },
            |ui, query| {
                for p in packs::catalog().iter().filter(|p| p.name.to_lowercase().contains(&query) || p.id.to_lowercase().contains(&query)) {
                    if ui.selectable_value(id, p.id.into(), p.name).clicked() {
                        ui.close();
                    }
                }
            },
        );
    ui.data_mut(|data| {
        if popup.inner.is_some() {
            data.insert_temp(filter_id, filter);
        } else {
            data.remove::<String>(filter_id);
        }
    });
}

pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp) {
    let m = &mut app.ocr_languages;
    let d = &mut app.ocr_draft;
    m.poll(d);
    ui.heading(tl!("Manage Languages"));
    ui.label("Choose a language to use on its own or as the first language in a pair.");
    let busy = m.work.is_some();
    if busy {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 180.).max(80.)).show(ui, |ui| {
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label(tl!("Language"));
                picker(ui, "managed-language", &mut m.selected);
            });
            if let Some(dir) = m.dir.clone() {
                let id = m.selected.clone();
                let pack = packs::pack(&id).expect("catalog selection");
                let installed = packs::installed(&dir, pack);
                let enabled = d.languages.iter().any(|(s, on)| s == &id && *on);
                ui.horizontal(|ui| {
                    if !installed {
                        if id == "en" && !enabled && ui.button(tl!("Enable built-in English")).clicked() {
                            set_enabled(d, &id, true);
                        }
                        if ui.button(tl!("Download and install")).clicked() {
                            m.enable(dir.clone(), id.clone());
                        }
                    } else {
                        if !enabled && ui.button(tl!("Enable")).clicked() {
                            set_enabled(d, &id, true);
                        }
                        if ui.button(tl!("Delete pack…")).clicked() {
                            m.confirm = Some(id.clone());
                        }
                    }
                    if enabled {
                        let others = d.choices().iter().any(|s| !s.contains('+') && s != &id);
                        if ui
                            .add_enabled(others, egui::Button::new(tl!("Disable")))
                            .on_disabled_hover_text("Keep at least one document language enabled.")
                            .clicked()
                        {
                            set_enabled(d, &id, false);
                            d.reconcile_language();
                        }
                    }
                });
                if m.confirm.as_ref() == Some(&id) {
                    ui.label(format!("Delete {}.traineddata from Tesseract? Other apps using this pack will also lose access.", pack.model));
                    ui.horizontal(|ui| {
                        if ui.button(tl!("Confirm deletion")).clicked() {
                            m.confirm = None;
                            let dir = dir.clone();
                            let id = id.clone();
                            m.start("Deleting pack…", move || {
                                packs::remove(&dir, pack)?;
                                pdfcraft_engine::ocr::refresh_ocr_language_packs();
                                Ok(Change::Removed(id))
                            });
                        }
                        if ui.button(tl!("Keep pack")).clicked() {
                            m.confirm = None;
                        }
                    });
                } else {
                    m.confirm = None;
                }
                ui.separator();
                ui.label(tl!("Language pairs"));
                ui.horizontal(|ui| {
                    ui.label(tl!("Second language"));
                    picker(ui, "pair-second", &mut m.second);
                });
                let pair = format!("{}+{}", m.selected, m.second);
                ui.label(format!("{} + {}. Adding a pair downloads any missing packs.", pack.name, packs::label(&m.second)));
                let pair_ready = installed && packs::pack(&m.second).is_some_and(|p| packs::installed(&dir, p)) && d.choices().contains(&pair);
                if ui.add_enabled(m.selected != m.second && !pair_ready, egui::Button::new(tl!("Add or enable pair"))).clicked() {
                    m.enable(dir.clone(), pair);
                }
                for (id, on) in d.languages.clone().into_iter().filter(|(s, _)| s.contains('+')) {
                    ui.push_id(&id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(packs::label(&id));
                            if on && d.choices().contains(&id) {
                                if ui.button(tl!("Disable pair")).clicked() {
                                    set_enabled(d, &id, false);
                                }
                            } else if ui.button(tl!("Enable pair")).clicked() {
                                m.enable(dir.clone(), id.clone());
                            }
                            if ui.button(tl!("Remove pair")).clicked() {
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
    if ui.add_enabled(!busy && m.work.is_none(), egui::Button::new(tl!("Done"))).clicked() {
        app.dialog = Some(Dialog::RecognizeText);
    }
}
