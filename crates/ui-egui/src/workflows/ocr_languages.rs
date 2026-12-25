use super::ocr_ui::OcrDraft;
use craft::ui::contract::{Bind, Entry, Show as _, ShowContainer as _};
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
    /// A pack to delete once the user confirms.
    Confirm(Deletion),
}

/// A pack the user is asked about deleting.
struct Deletion {
    id: String,
    /// The file as it was when the user was asked: no other is deleted.
    fingerprint: String,
}

type Outcome = Result<Change, String>;

#[derive(Default)]
pub(crate) struct Manager {
    dir: Option<PathBuf>,
    work: Option<Receiver<Outcome>>,
    selected: String,
    second: String,
    confirm: Option<Deletion>,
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
            Ok(Change::Confirm(deletion)) => {
                self.confirm = Some(deletion);
                String::new()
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

pub(super) struct LanguageDialog {
    manager: Manager,
    draft: OcrDraft,
}
impl LanguageDialog {
    pub(super) fn new(draft: OcrDraft) -> Self {
        let mut manager = Manager::default();
        manager.open();
        Self { manager, draft }
    }
}
impl StackDialog for LanguageDialog {
    type Result = OcrDraft;
    fn id(&self) -> DialogId {
        dialog_id("ocr.languages")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<OcrDraft>> {
        let mut done = false;
        let shown = Dialog::new(tl!("Manage Languages")).show(ui, |ui, _| {
            done = body(ui, &mut self.manager, &mut self.draft);
        });
        if !self.manager.busy() && (done || shown.output.result(|| ()).is_some()) { Some(DialogResult::Ok(self.draft.clone())) } else { None }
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
            // Without a Tesseract folder no pack can be added or deleted, but what is on offer can still be changed: the
            // built-in English needs no pack.
            let dir = m.dir.clone();
            if let Some(pack) = packs::pack(&m.selected) {
                let id = m.selected.clone();
                let installed = dir.as_deref().is_some_and(|dir| packs::installed(dir, pack));
                let enabled = d.languages.iter().any(|(s, on)| s == &id && *on);
                ui.horizontal(|ui| {
                    if !installed {
                        if id == "en" && !enabled && ui.button(tl!("Enable built-in English")).clicked() {
                            set_enabled(d, &id, true);
                        }
                        if let Some(dir) = &dir
                            && ui.button(tl!("Download and install")).clicked()
                        {
                            m.enable(dir.clone(), id.clone());
                        }
                    } else {
                        if !enabled && ui.button(tl!("Enable")).clicked() {
                            set_enabled(d, &id, true);
                        }
                        if let Some(dir) = &dir
                            && ui.button(tl!("Delete pack…")).clicked()
                        {
                            let (dir, id) = (dir.clone(), id.clone());
                            m.start(tl!("Checking the pack…"), move || {
                                packs::fingerprint(&dir, pack).map(|fingerprint| Change::Confirm(Deletion { id, fingerprint }))
                            });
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
                if let Some(dir) = &dir
                    && let Some(fingerprint) = m.confirm.as_ref().filter(|c| c.id == id).map(|c| c.fingerprint.clone())
                {
                    ui.label(format!("Delete {}.traineddata from Tesseract? Other apps using this pack will also lose access.", pack.model));
                    ui.label(if packs::is_downloadable(pack, &fingerprint) {
                        tl!("You can download this pack again here.")
                    } else {
                        tl!("This is not the version PdfCraft downloads. Only the program that installed it can bring it back.")
                    });
                    ui.horizontal(|ui| {
                        if ui.button(tl!("Confirm deletion")).clicked() {
                            m.confirm = None;
                            let dir = dir.clone();
                            let id = id.clone();
                            m.start("Deleting pack…", move || {
                                packs::remove(&dir, pack, &fingerprint)?;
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
                    picker(ui, "Second language", &mut m.second);
                });
                let pair = format!("{}+{}", m.selected, m.second);
                ui.label(format!("{} + {}. Adding a pair downloads any missing packs.", pack.name, packs::label(&m.second)));
                let pair_ready = installed
                    && packs::pack(&m.second).is_some_and(|p| dir.as_deref().is_some_and(|dir| packs::installed(dir, p)))
                    && d.choices().contains(&pair);
                if ui.add_enabled(dir.is_some() && m.selected != m.second && !pair_ready, egui::Button::new(tl!("Add or enable pair"))).clicked()
                    && let Some(dir) = &dir
                {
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
                            } else if let Some(dir) = &dir
                                && ui.button(tl!("Enable pair")).clicked()
                            {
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
    ui.add_enabled(!busy && m.work.is_none(), egui::Button::new(tl!("Done"))).clicked()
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

    /// Tesseract is gone and English was turned off: the built-in English can still be turned on again.
    #[test]
    fn built_in_english_can_be_enabled_without_tesseract() {
        let draft = OcrDraft { languages: vec![("en".into(), false), ("de".into(), true)], ..Default::default() };
        let manager = Manager { selected: "en".into(), second: "de".into(), ..Default::default() };
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(800.0, 600.0)).build_ui_state(
            |ui, (m, d): &mut (Manager, OcrDraft)| {
                body(ui, m, d);
            },
            (manager, draft),
        );
        crate::PdfCraftApp::install_runtime(&h.ctx);
        h.run_steps(2);
        use egui_kittest::kittest::Queryable as _;
        assert!(h.query_by_label("Download and install").is_none(), "there is nowhere to install a pack");
        h.get_by_label("Enable built-in English").click();
        h.run_steps(2);
        assert!(h.state().1.choices().contains(&"en".to_owned()));
    }

    /// Deleting another program's version of a pack says that PdfCraft cannot bring it back, and a file
    /// replaced while the question was open is left alone.
    #[test]
    fn deleting_a_pack_warns_about_a_foreign_file_and_spares_a_replaced_one() {
        use egui_kittest::kittest::Queryable as _;
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("deu.traineddata");
        std::fs::write(&file, "one version").unwrap();
        let manager = Manager { dir: Some(folder.path().into()), selected: "de".into(), second: "en".into(), ..Default::default() };
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(900.0, 700.0)).build_ui_state(
            |ui, (m, d): &mut (Manager, OcrDraft)| {
                body(ui, m, d);
            },
            (manager, OcrDraft::default()),
        );
        crate::PdfCraftApp::install_runtime(&h.ctx);
        let settle = |h: &mut egui_kittest::Harness<'_, (Manager, OcrDraft)>| {
            for _ in 0..500 {
                h.run_steps(2);
                if !h.state().0.busy() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("the worker never finished");
        };
        settle(&mut h);
        h.get_by_label("Delete pack…").click();
        h.run_steps(1);
        settle(&mut h);
        assert!(h.query_by_label_contains("not the version PdfCraft downloads").is_some());
        std::fs::write(&file, "two version").unwrap();
        h.get_by_label("Confirm deletion").click();
        h.run_steps(1);
        settle(&mut h);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two version");
        assert!(h.query_by_label_contains("was not deleted").is_some(), "and the dialog says so");
    }
}
