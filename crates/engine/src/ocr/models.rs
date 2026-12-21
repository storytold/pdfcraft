//! What the Manage OCR models dialog and the `ocr_models` tool show: every engine and pack in the
//! engine list ([`super::engines`]) with its version, licence, size and pack folder, and each pack
//! folder with whether this app can write to it. A Tesseract pack is language data, not an engine:
//! the installed Tesseract program reads it when a document's language needs it.

use std::path::{Path, PathBuf};

use super::OcrSettings;
use super::engines::{EngineEntry, EntrySource, engine_list_within};

/// One engine or pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRow {
    /// Its engine-list entry: name, engine, label, languages, folder, and why it can't run.
    pub entry: EngineEntry,
    /// A pack's own version and licence, as its manifest states them.
    pub version: Option<String>,
    pub licence: Option<String>,
    /// A pack's size on disk.
    pub bytes: Option<u64>,
    /// The pack folder it was found in.
    pub root: Option<PathBuf>,
    /// The result of checking a pack's files against its manifest; `None` when not checked.
    pub check: Option<Result<(), String>>,
}

impl ModelRow {
    /// Whether it is language data for the Tesseract program rather than an engine of its own.
    pub fn tesseract_languages(&self) -> bool {
        self.entry.source == EntrySource::AddOn && self.entry.engine == "tesseract"
    }

    /// Whether a recognition run may name it as its engine (and so whether it may be the default).
    pub fn usable_as_engine(&self) -> bool {
        self.entry.runnable() && !matches!(self.check, Some(Err(_)))
    }
}

/// Where a pack folder comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderKind {
    /// The `ocr-addons` folder of a model search folder (beside the app, or a portable copy's).
    App,
    /// A folder the user chose.
    Chosen,
    /// The shared folder ArtCraft Launcher installs into.
    Launcher,
}

impl FolderKind {
    /// The name tools report.
    pub fn name(self) -> &'static str {
        match self {
            FolderKind::App => "app",
            FolderKind::Chosen => "chosen",
            FolderKind::Launcher => "launcher",
        }
    }
}

/// One pack folder, in the order recognition reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackFolder {
    pub path: PathBuf,
    pub kind: FolderKind,
    pub exists: bool,
    /// `Err` says why this app can't install into it or remove from it.
    pub writable: Result<(), String>,
}

/// Everything the dialog lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelsOverview {
    pub models: Vec<ModelRow>,
    pub folders: Vec<PackFolder>,
    /// What discovery skipped or shadowed, one sentence each.
    pub notes: Vec<String>,
    /// Pack folders and packs the caller's filter refused (counted, never read).
    pub outside: usize,
}

impl ModelsOverview {
    /// The pack folder `row` was found in.
    pub fn folder_of(&self, row: &ModelRow) -> Option<&PackFolder> {
        let root = row.root.as_ref()?;
        self.folders.iter().find(|f| &f.path == root)
    }
}

/// The overview over `roots` (the default pack folders when `None`), reading only what `allowed`
/// accepts, with each pack's files checked when `verify` is set (one call checks up to
/// [`addons::MAX_VERIFY_BYTES`](super::addons::MAX_VERIFY_BYTES); past that a pack is left
/// unchecked). Probes Tesseract and hashes files: call it off the UI thread.
pub fn models_overview_within(settings: &OcrSettings, roots: Option<&[PathBuf]>, allowed: &dyn Fn(&Path) -> bool, verify: bool) -> ModelsOverview {
    let list = engine_list_within(settings, roots, allowed);
    #[cfg(not(target_arch = "wasm32"))]
    {
        use super::addons;
        let roots = roots.map_or_else(addons::default_roots, <[PathBuf]>::to_vec);
        let found = addons::discover_ocr_models_within(&roots, allowed);
        let mut budget = addons::VerifyBudget::default();
        let models = list
            .entries
            .into_iter()
            .map(|entry| {
                let model = entry.folder.as_ref().and_then(|f| found.models.iter().find(|m| &m.folder == f));
                let Some(m) = model else {
                    return ModelRow { entry, version: None, licence: None, bytes: None, root: None, check: None };
                };
                // A pack past what one call may hash is left unchecked, not called damaged.
                let check = match (verify && m.manifest.is_some()).then(|| m.verify_within(&mut budget, |p| allowed(p))) {
                    None | Some(Err(addons::VerifyError::TooLarge { .. })) => None,
                    Some(Ok(_)) => Some(Ok(())),
                    Some(Err(e)) => Some(Err(e.to_string())),
                };
                ModelRow {
                    version: m.version().map(str::to_string),
                    licence: m.licence().map(str::to_string),
                    bytes: Some(pdfcraft_ocr::addon_manage::size_on_disk(&m.folder)),
                    root: Some(m.root.clone()),
                    check,
                    entry,
                }
            })
            .collect();
        let shared = addons::shared_root();
        let app: Vec<PathBuf> = pdfcraft_ocr::Models::search_dirs().into_iter().map(|d| d.join(addons::ADDONS_FOLDER)).collect();
        let folders = roots
            .iter()
            .filter(|r| allowed(r))
            .map(|r| PackFolder {
                path: r.clone(),
                kind: if Some(r) == shared.as_ref() {
                    FolderKind::Launcher
                } else if app.contains(r) {
                    FolderKind::App
                } else {
                    FolderKind::Chosen
                },
                exists: r.is_dir(),
                writable: pdfcraft_ocr::addon_manage::writable(r),
            })
            .collect();
        ModelsOverview { models, folders, notes: list.notes, outside: list.outside }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = verify;
        let models =
            list.entries.into_iter().map(|entry| ModelRow { entry, version: None, licence: None, bytes: None, root: None, check: None }).collect();
        ModelsOverview { models, folders: Vec::new(), notes: list.notes, outside: list.outside }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;

    #[test]
    fn a_pack_is_listed_with_its_folder_size_and_check_and_a_tesseract_pack_as_language_data() {
        let root = std::env::temp_dir().join(format!("pdfcraft-ocr-models-overview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pack = root.join("tess-fra");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join("fra.traineddata"), b"french").unwrap();
        // SHA-256 of "abc", not of the file: the check must fail and say so.
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        std::fs::write(
            pack.join(super::super::addons::MANIFEST_FILE),
            format!("name = tess-fra\nengine = tesseract\nversion = 4\nsha256 = fra.traineddata {abc}\n"),
        )
        .unwrap();
        let roots = [root.clone()];
        let o = models_overview_within(&OcrSettings::default(), Some(&roots), &|_| true, true);
        let row = o.models.iter().find(|m| m.entry.name == "tess-fra").unwrap();
        assert!(row.tesseract_languages() && !row.usable_as_engine());
        assert_eq!(row.version.as_deref(), Some("4"));
        assert!(row.bytes.is_some_and(|b| b > 0));
        assert!(matches!(&row.check, Some(Err(e)) if e.contains("fra.traineddata")), "{:?}", row.check);
        assert_eq!(o.folder_of(row).map(|f| f.writable.is_ok()), Some(true));
        let unchecked = models_overview_within(&OcrSettings::default(), Some(&roots), &|_| true, false);
        assert!(unchecked.models.iter().all(|m| m.check.is_none()));
        let refused = models_overview_within(&OcrSettings::default(), Some(&roots), &|_| false, true);
        assert!(refused.folders.is_empty() && refused.outside > 0, "a folder the caller refuses is counted, not listed");
        let _ = std::fs::remove_dir_all(&root);
    }
}
