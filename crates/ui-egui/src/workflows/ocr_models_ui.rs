//! The OCR models part of Manage OCR Models (storytold/pdfcraft#9300, step 4), shown above the
//! Tesseract languages of #8786's Manage Languages dialog ([`super::ocr_languages`]): every engine
//! and pack this app reads, with its languages, version, size, folder and whether it can be used
//! and why not; the default model; installing a pack from a folder or ZIP file, or a single
//! Tesseract `.traineddata` file for the language the user picks (most community models come so,
//! and the official ones change rarely); removing one, with the space freed; and each pack folder,
//! with why this app can't write to it when it can't.
//!
//! Nothing here downloads: new packs come from ArtCraft Launcher's OCR page, which installs into
//! the shared folder this app reads. The list is read, and packs installed and removed, on a
//! worker thread; the dialog stays open and says what is happening.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use pdfcraft_engine::ocr::addon_manage::{self, InstallError, Installed, Removed};
use pdfcraft_engine::ocr::engines::EntrySource;
use pdfcraft_engine::ocr::language_packs;
use pdfcraft_engine::ocr::models::{FolderKind, ModelRow, ModelsOverview, PackFolder, models_overview_within};

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Outcome as _, Politeness, Props as _, Show as _};
use craft::ui::notices::Notice;
use craft::ui::pickers::Select;
use craft::ui::runtime::focus::FocusRequest;

use super::ocr_ui::OcrDraft;

/// A pick the dialog asks the app for; the answer comes back through [`Models::install_from`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Folder,
    Zip,
    /// A single Tesseract `.traineddata` file.
    Traineddata,
}

/// What an install reads.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    /// A pack folder or a ZIP file holding one.
    Pack(PathBuf),
    /// A `.traineddata` file, installed for the catalog language with this id.
    Traineddata(PathBuf, String),
}

impl Source {
    fn path(&self) -> &PathBuf {
        match self {
            Source::Pack(p) | Source::Traineddata(p, _) => p,
        }
    }
}

enum Done {
    Listed(ModelsOverview),
    Installed { source: Source, folder: PathBuf, result: Result<Installed, InstallError> },
    Removed { name: String, result: Result<Removed, String> },
}

/// What waits for a second click.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
    /// Remove the pack `name` in `pack` from the pack folder `root`.
    Remove { name: String, pack: PathBuf, root: PathBuf, bytes: Option<u64> },
    /// Replace the pack of the same name in `folder` with the one in `source`.
    Replace { name: String, source: Source, folder: PathBuf },
    /// Ask which language the `.traineddata` file `file` reads (a catalog id, empty until chosen)
    /// before installing it into `folder`.
    Language { file: PathBuf, folder: PathBuf, language: String },
}

#[derive(Default)]
pub(crate) struct Models {
    overview: Option<ModelsOverview>,
    work: Option<Receiver<Done>>,
    /// What is happening now, while [`Self::busy`].
    activity: String,
    /// What the last action did.
    message: String,
    confirm: Option<Confirm>,
    /// The pack folder installs go into.
    target: Option<PathBuf>,
    pick: Option<Pick>,
    /// The question just appeared: give its first button the keyboard focus once.
    focus_prompt: bool,
}

impl Models {
    pub(crate) fn busy(&self) -> bool {
        self.work.is_some()
    }

    fn start(&mut self, activity: String, job: impl FnOnce() -> Done + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.work = Some(rx);
        self.activity = activity;
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    /// Read the list again (the packs, their sizes and checks, and the folders).
    pub(crate) fn refresh(&mut self, d: &OcrDraft) {
        let settings = d.settings();
        // The folders the draft's pack rows name, not the process-wide choice: the dialog lists
        // what Recognize Text's rows say, even before they are confirmed.
        let roots = pdfcraft_engine::ocr::addons::roots_for(&d.pack_sources());
        self.start(tl!("Checking OCR models…").to_string(), move || Done::Listed(models_overview_within(&settings, Some(&roots), &|_| true, true)));
    }

    /// The pick the dialog asked for, once.
    pub(crate) fn take_pick(&mut self) -> Option<Pick> {
        self.pick.take()
    }

    /// Install what the user picked into the chosen pack folder. A `.traineddata` file first asks
    /// which language it reads, suggesting the one its name points to.
    pub(crate) fn install_from(&mut self, source: PathBuf) {
        let Some(folder) = self.target.clone() else { return };
        if addon_manage::is_traineddata(&source) {
            let language = addon_manage::language_from_file_name(&source).map(|p| p.id.to_owned()).unwrap_or_default();
            self.message.clear();
            self.confirm = Some(Confirm::Language { file: source, folder, language });
            self.focus_prompt = true;
            return;
        }
        self.install(Source::Pack(source), folder, false);
    }

    fn install(&mut self, source: Source, folder: PathBuf, replace: bool) {
        self.confirm = None;
        let shown = source.path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let message = crate::i18n::fmt(tl!("Installing {name}…"), &[("name", &shown)]);
        self.start(message, move || {
            let result = match &source {
                Source::Pack(path) => addon_manage::install(path, &folder, replace),
                Source::Traineddata(file, id) => match language_packs::pack(id) {
                    Some(language) => addon_manage::install_traineddata(file, language, &folder, replace),
                    None => Err(InstallError::Refused(format!("`{id}` is not a Tesseract language this app knows"))),
                },
            };
            Done::Installed { result, source, folder }
        });
    }

    fn remove(&mut self, name: String, pack: PathBuf, root: PathBuf) {
        self.confirm = None;
        let message = crate::i18n::fmt(tl!("Removing {name}…"), &[("name", &name)]);
        self.start(message, move || Done::Removed { result: addon_manage::remove(&pack, &root), name });
    }

    fn poll(&mut self, d: &mut OcrDraft) {
        let Some(rx) = &self.work else { return };
        let done = match rx.try_recv() {
            Ok(done) => done,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.work = None;
                self.message = tl!("The OCR model operation stopped.").to_string();
                return;
            }
        };
        self.work = None;
        match done {
            Done::Listed(overview) => {
                let writable = |f: &&PackFolder| f.writable.is_ok();
                if self.target.as_ref().is_none_or(|t| !overview.folders.iter().filter(writable).any(|f| &f.path == t)) {
                    self.target = default_target(&overview.folders);
                }
                self.overview = Some(overview);
            }
            Done::Installed { result: Ok(done), .. } => {
                let text = if done.replaced { tl!("Replaced {name} ({size}).") } else { tl!("Installed {name} ({size}).") };
                self.message = crate::i18n::fmt(text, &[("name", &done.name), ("size", &size(done.bytes))]);
                self.refresh(d);
            }
            Done::Installed { result: Err(InstallError::Taken { name, .. }), source, folder } => {
                self.message.clear();
                self.confirm = Some(Confirm::Replace { name, source, folder });
                self.focus_prompt = true;
            }
            Done::Installed { result: Err(e), .. } => {
                self.message = crate::i18n::fmt(tl!("Nothing was installed: {reason}"), &[("reason", &e.to_string())]);
            }
            Done::Removed { name, result: Ok(removed) } => {
                let mut text = crate::i18n::fmt(tl!("Removed {name}, freeing {size}."), &[("name", &name), ("size", &size(removed.freed))]);
                if let Some((why, left)) = removed.leftover {
                    text.push(' ');
                    text.push_str(&crate::i18n::fmt(
                        tl!("Part of it couldn't be deleted ({reason}); it is left in {folder}."),
                        &[("reason", &why), ("folder", &left.display().to_string())],
                    ));
                }
                if d.model.as_deref() == Some(name.as_str()) {
                    d.model = None;
                    text.push(' ');
                    text.push_str(tl!("It was the default model; the built-in engine is the default now."));
                }
                self.message = text;
                self.refresh(d);
            }
            Done::Removed { name, result: Err(e) } => {
                self.message = crate::i18n::fmt(tl!("{name} was not removed: {reason}"), &[("name", &name), ("reason", &e)]);
            }
        }
    }

    /// The models list and the folders it is read from; `d.model` is the default model it sets.
    /// The install controls, the prompts and the message are in [`Self::actions`], below it.
    pub(crate) fn section(&mut self, ui: &mut egui::Ui, d: &mut OcrDraft) {
        self.poll(d);
        if self.busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        ui.heading(tl!("OCR models"));
        ui.label(tl!(
            "To download more models and language packs, use the OCR page of ArtCraft Launcher. You can also install a pack from a folder or ZIP file, or a single Tesseract model file (.traineddata)."
        ));
        let busy = self.busy();
        let Some(overview) = self.overview.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&self.activity);
            });
            return;
        };
        ui.add_enabled_ui(!busy, |ui| {
            if let Some(name) = d.model.clone()
                && let Some(why) = default_problem(&overview, &name)
            {
                ui.label(crate::i18n::fmt(
                    tl!("The default model {name} {why}. Text recognition stops with this reason until you choose another."),
                    &[("name", &name), ("why", &why)],
                ));
            }
            for row in &overview.models {
                ui.push_id(&row.entry.name, |ui| self.model_row(ui, &overview, row, d));
            }
            if !overview.notes.is_empty() {
                ui.collapsing(tl!("Folders that were passed over"), |ui| {
                    for note in &overview.notes {
                        ui.label(note);
                    }
                });
            }
            ui.separator();
            self.folders(ui, &overview);
        });
    }

    /// Below the models list: where installs go and the install buttons, the question an install or
    /// a removal waits on, what is happening, and what the last action did. It is drawn outside the
    /// list's scroll area, so none of it is ever below the area's edge (storytold/pdfcraft#9450).
    pub(crate) fn actions(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy();
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if let Some(overview) = self.overview.clone() {
            ui.add_enabled_ui(!busy, |ui| self.install_controls(ui, &overview));
        }
        if let Some(Confirm::Replace { name, source, folder }) = self.confirm.clone() {
            ui.label(crate::i18n::fmt(
                tl!("{name} is already installed in {folder}. Replace it?"),
                &[("name", &name), ("folder", &folder.display().to_string())],
            ));
            ui.horizontal(|ui| {
                let mut replace = Button::new(tl!("Replace"));
                if self.focus_prompt {
                    replace = replace.request_focus(FocusRequest::Take);
                }
                if replace.show(ui).response().clicked() {
                    self.install(source, folder, true);
                }
                if Button::new(tl!("Keep the Installed One")).show(ui).response().clicked() {
                    self.confirm = None;
                }
            });
        }
        if let Some(Confirm::Language { file, folder, mut language }) = self.confirm.clone() {
            self.language_prompt(ui, file, folder, &mut language);
        }
        if let Some(Confirm::Remove { name, pack, root, bytes }) = self.confirm.clone() {
            let freed = bytes.map(size).unwrap_or_default();
            ui.label(crate::i18n::fmt(
                tl!("Delete {name} ({size}) from {folder}? This can't be undone, and other apps reading this folder, such as ArtCraft Launcher, lose it too."),
                &[("name", &name), ("size", &freed), ("folder", &root.display().to_string())],
            ));
            ui.horizontal(|ui| {
                let mut remove = Button::new(tl!("Remove"));
                if self.focus_prompt {
                    remove = remove.request_focus(FocusRequest::Take);
                }
                if remove.show(ui).response().clicked() {
                    self.remove(name, pack, root);
                }
                if Button::new(tl!("Keep It")).show(ui).response().clicked() {
                    self.confirm = None;
                }
            });
        }
        self.focus_prompt = false;
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&self.activity);
            });
        }
        if !self.message.is_empty() {
            // The result of an action finishing off the user's focus: announced, not only drawn.
            Notice::new(Tone::Neutral, self.message.clone()).announce(Politeness::Polite).show(ui);
        }
    }

    /// Which language the `.traineddata` file reads: Tesseract finds a language by its file name,
    /// so the file is installed under that language's code.
    fn language_prompt(&mut self, ui: &mut egui::Ui, file: PathBuf, folder: PathBuf, language: &mut String) {
        let shown = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ui.label(crate::i18n::fmt(
            tl!("Which language does {name} read? Tesseract uses it for that language, so choose the one the model was trained for."),
            &[("name", &shown)],
        ));
        let entries: Vec<Entry<String>> = language_packs::catalog().iter().map(|p| Entry::new(p.id.to_owned(), p.name)).collect();
        let mut select = Select::new(tl!("Model language"), Bind::bound(language), &entries).searchable();
        if self.focus_prompt {
            select = select.request_focus(FocusRequest::Take);
        }
        select.show(ui);
        let chosen = language_packs::pack(language).map(|p| p.id.to_owned());
        ui.horizontal(|ui| {
            let install = ui.add_enabled(chosen.is_some(), egui::Button::new(tl!("Install")));
            let install = install.on_disabled_hover_text(tl!("Choose the language the model reads first."));
            if install.clicked()
                && let Some(id) = chosen.clone()
            {
                self.install(Source::Traineddata(file.clone(), id), folder.clone(), false);
            } else if Button::new(tl!("Cancel")).show(ui).response().clicked() {
                self.confirm = None;
            } else {
                self.confirm = Some(Confirm::Language { file, folder, language: language.clone() });
            }
        });
    }

    fn model_row(&mut self, ui: &mut egui::Ui, overview: &ModelsOverview, row: &ModelRow, d: &mut OcrDraft) {
        let e = &row.entry;
        ui.group(|ui| {
            let title = match (e.source, e.label.as_deref()) {
                (EntrySource::BuiltIn, _) => crate::i18n::fmt(tl!("Built-in engine ({name})"), &[("name", &e.name)]),
                (EntrySource::Program, _) => tl!("Tesseract program").to_string(),
                (EntrySource::AddOn, Some(label)) => format!("{label} ({})", e.name),
                (EntrySource::AddOn, None) => e.name.clone(),
                // Not listed here (the engine list holds only what is installed); named in full if it were.
                (EntrySource::Online, label) => label.unwrap_or(&e.name).to_string(),
            };
            ui.strong(title);
            let mut facts = Vec::new();
            if e.source == EntrySource::AddOn {
                facts.push(crate::i18n::fmt(tl!("Engine: {engine}"), &[("engine", &e.engine)]));
            }
            if !e.languages.is_empty() {
                facts.push(crate::i18n::fmt(tl!("Languages: {list}"), &[("list", &e.languages.join(", "))]));
            }
            if let Some(v) = &row.version {
                facts.push(crate::i18n::fmt(tl!("Version {version}"), &[("version", v)]));
            }
            if let Some(l) = &row.licence {
                facts.push(crate::i18n::fmt(tl!("Licence: {licence}"), &[("licence", l)]));
            }
            if let Some(b) = row.bytes {
                facts.push(size(b));
            }
            if !facts.is_empty() {
                ui.label(facts.join(" · "));
            }
            if let Some(folder) = &e.folder {
                ui.label(folder.display().to_string());
            }
            ui.label(status(row));
            ui.horizontal(|ui| {
                let is_default = match e.source {
                    EntrySource::BuiltIn => d.model.is_none(),
                    EntrySource::AddOn => d.model.as_deref() == Some(e.name.as_str()),
                    EntrySource::Program | EntrySource::Online => false,
                };
                let may_default = match e.source {
                    EntrySource::BuiltIn => true,
                    EntrySource::AddOn => row.usable_as_engine(),
                    // A service is never a default: it reads only when chosen for a run.
                    EntrySource::Program | EntrySource::Online => false,
                };
                if is_default {
                    ui.label(tl!("Default model"));
                } else if may_default && ui.button(tl!("Use by Default")).clicked() {
                    d.model = (e.source == EntrySource::AddOn).then(|| e.name.clone());
                    self.message = crate::i18n::fmt(tl!("{name} is the default model."), &[("name", &e.name)]);
                }
                if let (EntrySource::AddOn, Some(pack), Some(root)) = (e.source, &e.folder, &row.root) {
                    let writable = overview.folder_of(row).map_or(Err(String::new()), |f| f.writable.clone());
                    let remove = ui.add_enabled(writable.is_ok(), egui::Button::new(tl!("Remove…")));
                    let remove = match &writable {
                        Err(why) => {
                            remove.on_disabled_hover_text(crate::i18n::fmt(tl!("This app can't write to its folder: {reason}"), &[("reason", why)]))
                        }
                        Ok(()) => remove,
                    };
                    if remove.clicked() {
                        self.confirm = Some(Confirm::Remove { name: e.name.clone(), pack: pack.clone(), root: root.clone(), bytes: row.bytes });
                        self.focus_prompt = true;
                    }
                }
            });
        });
    }

    fn folders(&mut self, ui: &mut egui::Ui, overview: &ModelsOverview) {
        ui.label(tl!("Pack folders, in the order they are read:"));
        for folder in &overview.folders {
            let kind = match folder.kind {
                FolderKind::Launcher => tl!("ArtCraft Launcher's shared folder"),
                FolderKind::App => tl!("Beside the app"),
                FolderKind::Chosen => tl!("OCR pack folder"),
            };
            let mut line = format!("{kind}: {}", folder.path.display());
            if !folder.exists {
                line.push(' ');
                line.push_str(tl!("(not made yet)"));
            }
            ui.label(line);
            if let Err(why) = &folder.writable {
                ui.label(crate::i18n::fmt(
                    tl!("This app can't write here, so it can't install into it or remove from it: {reason}"),
                    &[("reason", why)],
                ));
            }
        }
    }

    /// Where a pack installs into, and the buttons that pick one.
    fn install_controls(&mut self, ui: &mut egui::Ui, overview: &ModelsOverview) {
        let writable: Vec<&PackFolder> = overview.folders.iter().filter(|f| f.writable.is_ok()).collect();
        if writable.is_empty() {
            ui.label(tl!("No pack folder can be written, so nothing can be installed. Choose an OCR pack folder in Recognize Text."));
        }
        if !writable.is_empty() {
            let entries: Vec<Entry<String>> =
                writable.iter().map(|f| Entry::new(f.path.display().to_string(), f.path.display().to_string())).collect();
            let mut chosen = self.target.as_ref().map(|t| t.display().to_string()).unwrap_or_default();
            Select::new(tl!("Install into"), Bind::bound(&mut chosen), &entries).show(ui);
            self.target = writable.iter().find(|f| f.path.display().to_string() == chosen).map(|f| f.path.clone()).or(self.target.take());
        }
        ui.horizontal(|ui| {
            let can = self.target.is_some();
            if ui.add_enabled(can, egui::Button::new(tl!("Install from Folder…"))).clicked() {
                self.pick = Some(Pick::Folder);
            }
            if ui.add_enabled(can, egui::Button::new(tl!("Install from ZIP File…"))).clicked() {
                self.pick = Some(Pick::Zip);
            }
            if ui.add_enabled(can, egui::Button::new(tl!("Install a Tesseract Model File…"))).clicked() {
                self.pick = Some(Pick::Traineddata);
            }
        });
    }
}

/// Where installs go first, of the folders this app can write: the launcher's shared folder, so
/// every Craft app sees the pack; then a pack folder set up for packs (the user's, or a portable
/// copy's); then one beside the app.
fn default_target(folders: &[PackFolder]) -> Option<PathBuf> {
    [FolderKind::Launcher, FolderKind::Chosen, FolderKind::App]
        .into_iter()
        .find_map(|kind| folders.iter().find(|f| f.kind == kind && f.writable.is_ok()))
        .map(|f| f.path.clone())
}

/// Why the default model `name` can't be used now, if it can't.
fn default_problem(overview: &ModelsOverview, name: &str) -> Option<String> {
    match overview.models.iter().find(|m| m.entry.source == EntrySource::AddOn && m.entry.name == name) {
        None => Some(tl!("is not installed").to_string()),
        Some(row) if row.usable_as_engine() => None,
        Some(row) => Some(crate::i18n::fmt(tl!("can't be used: {reason}"), &[("reason", &status(row))])),
    }
}

/// Whether a row can be used, and why not.
fn status(row: &ModelRow) -> String {
    if let Some(Err(e)) = &row.check {
        return crate::i18n::fmt(tl!("Damaged: {reason}"), &[("reason", e)]);
    }
    if row.tesseract_languages() {
        return crate::i18n::fmt(
            tl!("Tesseract language data ({list}): read by the Tesseract program when a document's language needs it."),
            &[("list", &row.entry.languages.join(", "))],
        );
    }
    match &row.entry.why_not {
        None => tl!("Ready").to_string(),
        Some(why) => crate::i18n::fmt(tl!("Can't be used: {reason}"), &[("reason", why)]),
    }
}

fn size(bytes: u64) -> String {
    crate::panels::human_size(usize::try_from(bytes).unwrap_or(usize::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str, kind: FolderKind, writable: bool) -> PackFolder {
        PackFolder { path: path.into(), kind, exists: true, writable: if writable { Ok(()) } else { Err("read-only".into()) } }
    }

    #[test]
    fn installs_go_to_the_shared_folder_first_and_never_to_one_that_cannot_be_written() {
        let app = folder("/app/ocr-addons", FolderKind::App, true);
        let mine = folder("/mine", FolderKind::Chosen, true);
        let shared = folder("/shared", FolderKind::Launcher, true);
        assert_eq!(default_target(&[app.clone(), mine.clone(), shared.clone()]), Some("/shared".into()));
        let locked = folder("/shared", FolderKind::Launcher, false);
        assert_eq!(default_target(&[app.clone(), mine, locked.clone()]), Some("/mine".into()), "a pack folder before one beside the app");
        assert_eq!(default_target(&[folder("/app", FolderKind::App, false), locked]), None);
    }
}
