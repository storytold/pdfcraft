//! The engine list: the built-in engines and every installed OCR add-on, each with whether this
//! build can run it and why not; loading the add-on a job names; the languages a choice reads;
//! and the choice a new dialog starts on. A named add-on that is gone or cannot run is reported,
//! never replaced by another engine.

use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};

use super::{EngineChoice, EngineStatus, LANGUAGES, OcrSettings};
#[cfg(not(target_arch = "wasm32"))]
use super::{Recognizer, addons};

/// Where a listed engine comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntrySource {
    /// Compiled in (ocrs, with the bundled models).
    BuiltIn,
    /// An installed program (Tesseract).
    Program,
    /// An OCR add-on folder ([`addons`]).
    AddOn,
}

impl EntrySource {
    /// The name tools report.
    pub fn name(self) -> &'static str {
        match self {
            EntrySource::BuiltIn => "built-in",
            EntrySource::Program => "program",
            EntrySource::AddOn => "add-on",
        }
    }
}

/// One engine a job may name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineEntry {
    /// What a job names it by: `ocrs`, `tesseract`, or the add-on's name.
    pub name: String,
    /// The engine token that reads it (an add-on's manifest `engine`).
    pub engine: String,
    pub source: EntrySource,
    /// An add-on's label, if its manifest has one.
    pub label: Option<String>,
    /// The language codes it reads; for an add-on, as its manifest states them (empty: unstated).
    pub languages: Vec<String>,
    /// An add-on's folder.
    pub folder: Option<PathBuf>,
    /// Why this build cannot run it; `None` when it can.
    pub why_not: Option<String>,
}

impl EngineEntry {
    /// Whether this build can run it.
    pub fn runnable(&self) -> bool {
        self.why_not.is_none()
    }
}

/// Everything [`engine_list`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineList {
    /// The built-in engines first (ocrs, tesseract), then add-ons in discovery order.
    pub entries: Vec<EngineEntry>,
    /// What add-on discovery skipped or shadowed, one sentence each.
    pub notes: Vec<String>,
    /// Add-on roots and folders the caller's filter refused (counted, never read).
    pub outside: usize,
}

/// [`engine_list_within`] reading every folder.
pub fn engine_list(settings: &OcrSettings) -> EngineList {
    engine_list_within(settings, None, &|_| true)
}

/// The engines `settings` could name, reading add-ons under `roots` (the default roots when
/// `None`) and only in folders `allowed` accepts. Waits for the (cached) Tesseract probe, like
/// [`engines_status_for`](super::engines_status_for): tools call it, never the UI thread.
pub fn engine_list_within(settings: &OcrSettings, roots: Option<&[PathBuf]>, allowed: &dyn Fn(&Path) -> bool) -> EngineList {
    let mut list =
        EngineList { entries: super::engines_status_for(settings).into_iter().map(|s| built_in(s, settings)).collect(), ..Default::default() };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let defaults;
        let roots = match roots {
            Some(r) => r,
            None => {
                defaults = addons::default_roots();
                &defaults
            }
        };
        let found = addons::discover_ocr_models_within(roots, allowed);
        list.entries.extend(found.models.iter().map(addon_entry));
        list.notes = found.notes.iter().map(ToString::to_string).collect();
        list.outside = found.outside;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (roots, allowed);
    list
}

fn built_in(status: EngineStatus, settings: &OcrSettings) -> EngineEntry {
    let (source, languages) = match status.id {
        "tesseract" => (EntrySource::Program, if status.available { installed_tesseract_languages(settings) } else { Vec::new() }),
        _ => (EntrySource::BuiltIn, built_in_languages()),
    };
    EngineEntry { name: status.id.into(), engine: status.id.into(), source, label: None, languages, folder: None, why_not: status.why_not }
}

fn built_in_languages() -> Vec<String> {
    LANGUAGES.iter().map(|(c, _)| (*c).to_string()).collect()
}

/// The allow-listed codes whose pack the found Tesseract reports.
#[cfg(not(target_arch = "wasm32"))]
fn installed_tesseract_languages(settings: &OcrSettings) -> Vec<String> {
    let Some(engine) = super::tesseract_engine(super::configured_tesseract(settings).as_deref()) else {
        return Vec::new();
    };
    let packs = engine.languages();
    pdfcraft_ocr::tesseract::LANGUAGE_CODES.iter().filter(|(_, t)| packs.iter().any(|(p, _)| p == t)).map(|(c, _)| (*c).to_string()).collect()
}

#[cfg(target_arch = "wasm32")]
fn installed_tesseract_languages(_: &OcrSettings) -> Vec<String> {
    Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
fn addon_entry(m: &addons::OcrModel) -> EngineEntry {
    EngineEntry {
        name: m.name.clone(),
        engine: m.engine.clone(),
        source: EntrySource::AddOn,
        label: m.label().map(str::to_string),
        languages: m.languages().to_vec(),
        folder: Some(m.folder.clone()),
        why_not: addon_unrunnable(m),
    }
}

/// The (detection, recognition) file pairs a model folder may hold, preferred first.
#[cfg(not(target_arch = "wasm32"))]
const MODEL_PAIRS: [(&str, &str); 2] =
    [(pdfcraft_ocr::DETECTION_MODEL, pdfcraft_ocr::RECOGNITION_MODEL), ("text-detection.rten", "text-recognition.rten")];

/// The ocrs model pair `m` holds, preferring the current files.
#[cfg(not(target_arch = "wasm32"))]
fn ocrs_pair(m: &addons::OcrModel) -> Option<(&'static str, &'static str)> {
    MODEL_PAIRS.into_iter().find(|(d, r)| m.has_files(&[d, r]))
}

/// Whether `m`'s manifest lists a SHA-256 for `rel`.
#[cfg(not(target_arch = "wasm32"))]
fn listed(m: &addons::OcrModel, rel: &str) -> bool {
    m.manifest.iter().flat_map(|mf| mf.files.iter()).any(|f| f.file == rel)
}

/// The most bytes one add-on model file may hold: well above any ocrs model.
#[cfg(not(target_arch = "wasm32"))]
const MAX_MODEL_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Why this build cannot run the add-on `m`; `None` when it can.
#[cfg(not(target_arch = "wasm32"))]
pub fn addon_unrunnable(m: &addons::OcrModel) -> Option<String> {
    match m.engine.as_str() {
        "ocrs" => match ocrs_pair(m) {
            None => {
                let [(d, r), (ld, lr)] = MODEL_PAIRS;
                Some(format!("the folder holds neither {d} and {r} nor {ld} and {lr}"))
            }
            // The model parser can spin forever on bytes that are not a model, so a model file
            // is loaded only when the manifest pins its bytes.
            Some((d, r)) => [d, r].into_iter().find(|f| !listed(m, f)).map(|f| format!("its manifest lists no sha256 for {f}")),
        },
        "tesseract" => Some("Tesseract reads the language packs of the installed program; this build does not run a Tesseract add-on folder".into()),
        other => Some(format!("this build has no `{other}` engine")),
    }
}

/// The language codes `engine` reads: an add-on's stated languages (the built-in ones when it
/// states none), or the allow-listed Tesseract codes (the packs are checked when it runs).
/// Automatic offers only its first engine's codes: the second engine reads only when the first
/// reading is weak, and may not be installed, so it never stands in for a language.
pub fn offered_languages(engine: EngineChoice, addon: Option<&[String]>) -> Vec<String> {
    let ocrs = || addon.filter(|l| !l.is_empty()).map_or_else(built_in_languages, <[String]>::to_vec);
    match engine {
        EngineChoice::Ocrs | EngineChoice::Auto => ocrs(),
        #[cfg(not(target_arch = "wasm32"))]
        EngineChoice::Tesseract => pdfcraft_ocr::tesseract::LANGUAGE_CODES.iter().map(|(c, _)| (*c).to_string()).collect(),
        #[cfg(target_arch = "wasm32")]
        EngineChoice::Tesseract => Vec::new(),
    }
}

/// The codes of `language` that `engine` (reading `addon`'s languages, if one is named) does not
/// read. A malformed set is an error.
///
/// # Errors
///
/// The set's syntax error ([`pdfcraft_ocr::languages::parse_set`]).
pub fn unread_languages(language: &str, engine: EngineChoice, addon: Option<&[String]>) -> Result<Vec<String>, String> {
    let offered = offered_languages(engine, addon);
    let codes = pdfcraft_ocr::languages::parse_set(language)?;
    Ok(codes.into_iter().filter(|c| !offered.iter().any(|o| o.eq_ignore_ascii_case(c))).collect())
}

/// Refuse a set of languages (`en+fr`) the chosen engine does not read in full, and any code an
/// add-on does not state: reading either would quietly drop a language. One code for a built-in
/// engine keeps the engine's own fallback.
pub(crate) fn check_language_set(settings: &OcrSettings, addon: Option<&[String]>) -> Result<(), String> {
    if addon.is_none() && !pdfcraft_ocr::languages::is_set(&settings.language) {
        return Ok(());
    }
    let unread = unread_languages(&settings.language, settings.engine, addon)?;
    if unread.is_empty() {
        return Ok(());
    }
    let offered = offered_languages(settings.engine, addon);
    Err(format!("the engine does not read {} (it reads {}); nothing was read", unread.join(", "), offered.join(", ")))
}

/// What a new engine choice starts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// The entry at this index.
    Chosen(usize),
    /// The remembered entry, which is not found or cannot run: nothing is chosen in its place.
    Remembered {
        name: String,
        /// Why it cannot run; `None` when it was not found at all.
        why: Option<String>,
    },
    /// Nothing this build can run.
    Nothing,
}

/// The starting choice: the remembered entry `name` when it can run, else nothing with the
/// reason; with nothing remembered, the first runnable entry of `engine`, else of ocrs, then
/// tesseract, else the first runnable entry.
pub fn start(entries: &[EngineEntry], name: Option<&str>, engine: Option<&str>) -> Start {
    if let Some(name) = name {
        let found = entries.iter().find(|e| e.name == name);
        return match found {
            Some(e) if e.runnable() => entries.iter().position(|x| x.name == name).map_or(Start::Nothing, Start::Chosen),
            _ => Start::Remembered { name: name.to_string(), why: found.and_then(|e| e.why_not.clone()) },
        };
    }
    let first_of = |token: &str| entries.iter().position(|e| e.engine == token && e.runnable());
    engine
        .and_then(first_of)
        .or_else(|| ["ocrs", "tesseract"].into_iter().find_map(first_of))
        .or_else(|| entries.iter().position(EngineEntry::runnable))
        .map_or(Start::Nothing, Start::Chosen)
}

/// A loaded add-on recogniser and the add-on (its manifest's digests and languages included) it
/// was loaded from.
#[cfg(not(target_arch = "wasm32"))]
type Loaded = (addons::OcrModel, Arc<dyn Recognizer>);

/// Add-on recognisers loaded so far; the oldest goes past [`MAX_LOADED`].
#[cfg(not(target_arch = "wasm32"))]
static LOADED: Mutex<Vec<Loaded>> = Mutex::new(Vec::new());

/// Add-on recognisers kept loaded at once (each holds its models in memory).
#[cfg(not(target_arch = "wasm32"))]
const MAX_LOADED: usize = 4;

/// The recogniser for the add-on `name`, found under `roots` (the default roots when `None`) in
/// folders `allowed` accepts: refused when it is not installed, is of another engine than `settings.engine`
/// names, cannot run here, or reads a language set it does not state. Every file its manifest
/// lists is checked before the models are loaded, and the model bytes loaded are the bytes
/// checked. Loading happens outside every lock.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn addon_recognizer(
    settings: &OcrSettings,
    roots: Option<&[PathBuf]>,
    name: &str,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<Arc<dyn Recognizer>, String> {
    match roots {
        Some(roots) => addon_recognizer_in(roots, settings, name, allowed),
        None => addon_recognizer_in(&addons::default_roots(), settings, name, allowed),
    }
}

/// [`addon_recognizer`] under `roots`.
#[cfg(not(target_arch = "wasm32"))]
fn addon_recognizer_in(
    roots: &[PathBuf],
    settings: &OcrSettings,
    name: &str,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<Arc<dyn Recognizer>, String> {
    let found = addons::discover_ocr_models_within(roots, allowed);
    let Some(m) = found.by_name(name) else {
        return Err(format!(
            "the OCR add-on `{name}` is not installed (looked in the {} folder of each model folder); no other engine was used in its place",
            addons::ADDONS_FOLDER
        ));
    };
    if settings.engine == EngineChoice::Tesseract && m.engine != "tesseract" {
        return Err(format!("`{name}` is an `{}` model, but the engine asked for is `tesseract`", m.engine));
    }
    if let Some(why) = addon_unrunnable(m) {
        return Err(format!("the OCR add-on `{name}` cannot run: {why}"));
    }
    check_language_set(settings, Some(m.languages()))?;
    let cached = cached(&LOADED.lock().unwrap_or_else(|e| e.into_inner()), m);
    if let Some(r) = cached {
        return Ok(r);
    }
    let loaded = load_addon(m)?;
    remember(&mut LOADED.lock().unwrap_or_else(|e| e.into_inner()), m, &loaded);
    Ok(loaded)
}

/// The recogniser already loaded from `m` as it is now: one loaded before its manifest changed
/// does not count.
#[cfg(not(target_arch = "wasm32"))]
fn cached(loaded: &[Loaded], m: &addons::OcrModel) -> Option<Arc<dyn Recognizer>> {
    loaded.iter().find(|(from, _)| from == m).map(|(_, r)| r.clone())
}

/// Keep `r` as loaded from `m`, in place of one loaded from an earlier version of it.
#[cfg(not(target_arch = "wasm32"))]
fn remember(loaded: &mut Vec<Loaded>, m: &addons::OcrModel, r: &Arc<dyn Recognizer>) {
    loaded.retain(|(from, _)| from.name != m.name || from.folder != m.folder);
    if loaded.len() >= MAX_LOADED {
        loaded.remove(0);
    }
    loaded.push((m.clone(), r.clone()));
}

/// An add-on's `ocrs` recognizer wrapped with the languages declared in its manifest.
#[cfg(not(target_arch = "wasm32"))]
struct AddonRecognizer {
    inner: pdfcraft_ocr::OcrsRecognizer,
    languages: Vec<(String, String)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Recognizer for AddonRecognizer {
    fn id(&self) -> &'static str {
        self.inner.id()
    }

    fn available(&self) -> bool {
        self.inner.available()
    }

    fn languages(&self) -> Vec<(String, String)> {
        self.languages.clone()
    }

    fn recognize(
        &self,
        image: &pdfcraft_ocr::OcrImage,
        options: &pdfcraft_ocr::RecognizeOptions,
    ) -> Result<Vec<pdfcraft_ocr::Line>, pdfcraft_ocr::OcrError> {
        self.inner.recognize(image, options)
    }
}

/// Check `m`'s listed files, then read and load its ocrs model pair.
#[cfg(not(target_arch = "wasm32"))]
fn load_addon(m: &addons::OcrModel) -> Result<Arc<dyn Recognizer>, String> {
    let name = &m.name;
    let (d, r) = ocrs_pair(m).ok_or_else(|| format!("the OCR add-on `{name}` lost its model files"))?;
    m.verify().map_err(|e| format!("the OCR add-on `{name}` failed its check: {e}"))?;
    for rel in [d, r] {
        let len = std::fs::metadata(m.folder.join(rel)).map_err(|e| format!("the OCR add-on `{name}`: {e}"))?.len();
        if len > MAX_MODEL_FILE_BYTES {
            return Err(format!("the OCR add-on `{name}`: {rel} exceeds {MAX_MODEL_FILE_BYTES} bytes"));
        }
    }
    let models = pdfcraft_ocr::Models { detection: m.folder.join(d), recognition: m.folder.join(r) };
    let inner = pdfcraft_ocr::OcrsRecognizer::load(&models).map_err(|e| format!("the OCR add-on `{name}`: {e}"))?;
    let languages = m.languages().iter().map(|l| (l.clone(), l.clone())).collect();
    Ok(Arc::new(AddonRecognizer { inner, languages }))
}

/// The web build reads no add-on folders.
#[cfg(target_arch = "wasm32")]
pub(crate) fn addon_recognizer(
    _settings: &OcrSettings,
    _roots: Option<&[PathBuf]>,
    name: &str,
    _allowed: &dyn Fn(&Path) -> bool,
) -> Result<std::sync::Arc<dyn super::Recognizer>, String> {
    Err(format!("the OCR add-on `{name}` cannot run: the web build reads no add-on folders"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, engine: &str, why_not: Option<&str>) -> EngineEntry {
        EngineEntry {
            name: name.into(),
            engine: engine.into(),
            source: EntrySource::AddOn,
            label: None,
            languages: Vec::new(),
            folder: None,
            why_not: why_not.map(str::to_string),
        }
    }

    #[test]
    fn a_remembered_choice_that_is_gone_is_reported_not_replaced() {
        let entries = [entry("ocrs", "ocrs", None), entry("big", "ocrs", None)];
        assert_eq!(start(&entries, Some("big"), None), Start::Chosen(1));
        assert_eq!(start(&entries, Some("gone"), Some("ocrs")), Start::Remembered { name: "gone".into(), why: None });
    }

    #[test]
    fn a_remembered_choice_that_cannot_run_says_why() {
        let entries = [entry("ocrs", "ocrs", None), entry("vl", "paddle-vl", Some("this build has no `paddle-vl` engine"))];
        let Start::Remembered { why: Some(why), .. } = start(&entries, Some("vl"), None) else { panic!("not reported") };
        assert!(why.contains("paddle-vl"));
    }

    #[test]
    fn with_nothing_remembered_the_engine_order_decides() {
        let entries = [entry("tess", "tesseract", None), entry("x", "ocrs", Some("no files")), entry("big", "ocrs", None)];
        assert_eq!(start(&entries, None, Some("tesseract")), Start::Chosen(0));
        assert_eq!(start(&entries, None, None), Start::Chosen(2), "ocrs comes before tesseract and an unrunnable entry is passed over");
        assert_eq!(start(&[entry("x", "ocrs", Some("no files"))], None, None), Start::Nothing);
    }

    #[test]
    fn a_language_set_must_be_read_in_full() {
        let mut settings = OcrSettings { language: "en+fr".into(), ..Default::default() };
        let err = check_language_set(&settings, None).unwrap_err();
        assert!(err.contains("fr") && err.contains("nothing was read"), "{err}");
        let stated = ["en".to_string(), "fr".to_string()];
        assert!(check_language_set(&settings, Some(&stated)).is_ok(), "an add-on that states both reads both");
        settings.language = "de".into();
        assert!(check_language_set(&settings, None).is_ok(), "one code keeps the engine's own fallback");
        assert!(check_language_set(&settings, Some(&stated)).is_err(), "an add-on is held to the codes it states");
        let auto = OcrSettings { engine: EngineChoice::Auto, language: "en+fr".into(), ..Default::default() };
        let err = check_language_set(&auto, None).unwrap_err();
        assert!(err.contains("does not read fr"), "Automatic's second engine never stands in for a language: {err}");
        #[cfg(not(target_arch = "wasm32"))]
        {
            settings.language = "en+fr".into();
            settings.engine = EngineChoice::Tesseract;
            assert!(check_language_set(&settings, None).is_ok());
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod addon_tests {
    use super::*;

    /// A fresh folder under the system temp folder, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-engines-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn addon(root: &Path, folder: &str, manifest: &str, files: &[&str]) -> PathBuf {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(addons::MANIFEST_FILE), manifest).unwrap();
        for f in files {
            std::fs::write(dir.join(f), b"not a model").unwrap();
        }
        dir
    }

    /// SHA-256("abc"): the model files the tests write hold other bytes.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn model(root: &Path, name: &str) -> addons::OcrModel {
        addons::discover_ocr_models(&[root.to_path_buf()]).by_name(name).cloned().unwrap()
    }

    #[test]
    fn an_addon_runs_only_with_an_engine_and_files_this_build_has() {
        let r = Scratch::new("runs");
        let pinned = |name: &str, d: &str, r: &str| format!("name = {name}\nengine = ocrs\nsha256 = {d} {ABC}\nsha256 = {r} {ABC}\n");
        let (d, rec) = (pdfcraft_ocr::DETECTION_MODEL, pdfcraft_ocr::RECOGNITION_MODEL);
        addon(r.path(), "a", &pinned("full", d, rec), &[d, rec]);
        addon(r.path(), "b", &pinned("legacy", "text-detection.rten", "text-recognition.rten"), &["text-detection.rten", "text-recognition.rten"]);
        addon(r.path(), "f", &format!("name = unpinned\nengine = ocrs\nsha256 = {d} {ABC}\n"), &[d, rec]);
        addon(r.path(), "c", "name = half\nengine = ocrs\n", &[pdfcraft_ocr::DETECTION_MODEL]);
        addon(r.path(), "d", "name = tess\nengine = tesseract\n", &[]);
        addon(r.path(), "e", "name = vl\nengine = paddle-vl\n", &[]);
        assert!(addon_unrunnable(&model(r.path(), "full")).is_none());
        assert!(addon_unrunnable(&model(r.path(), "legacy")).is_none());
        assert!(addon_unrunnable(&model(r.path(), "half")).is_some_and(|w| w.contains(pdfcraft_ocr::RECOGNITION_MODEL)));
        assert!(addon_unrunnable(&model(r.path(), "tess")).is_some());
        assert!(addon_unrunnable(&model(r.path(), "vl")).is_some_and(|w| w.contains("paddle-vl")));
        let unpinned = addon_unrunnable(&model(r.path(), "unpinned"));
        assert!(unpinned.as_deref().is_some_and(|w| w.contains("no sha256") && w.contains(rec)), "{unpinned:?}");
    }

    #[test]
    fn a_named_addon_is_refused_with_its_reason_and_never_replaced() {
        let r = Scratch::new("refused");
        let roots = [r.path().to_path_buf()];
        let (d, rec) = (pdfcraft_ocr::DETECTION_MODEL, pdfcraft_ocr::RECOGNITION_MODEL);
        addon(r.path(), "a", &format!("name = latin\nengine = ocrs\nlanguages = en\nsha256 = {d} {ABC}\nsha256 = {rec} {ABC}\n"), &[d, rec]);
        addon(r.path(), "b", "name = half\nengine = ocrs\n", &[pdfcraft_ocr::DETECTION_MODEL]);
        let all = |_: &Path| true;
        let refusal = |settings: &OcrSettings, name: &str| addon_recognizer_in(&roots, settings, name, &all).err().unwrap();
        let settings = OcrSettings::default();
        assert!(refusal(&settings, "gone").contains("not installed"));
        assert!(refusal(&settings, "half").contains("cannot run"));
        let tesseract = OcrSettings { engine: EngineChoice::Tesseract, ..Default::default() };
        assert!(refusal(&tesseract, "latin").contains("engine asked for is `tesseract`"));
        let set = OcrSettings { language: "en+fr".into(), ..Default::default() };
        assert!(refusal(&set, "latin").contains("does not read fr"), "a set the add-on does not state is refused before loading");
        let outside = addon_recognizer_in(&roots, &settings, "latin", &|_| false).err().unwrap();
        assert!(outside.contains("not installed"), "a folder the caller refuses is not read: {outside}");
    }

    #[test]
    fn an_updated_addon_is_not_served_from_the_cache() {
        let r = Scratch::new("updated");
        let found = |languages: &str| {
            addon(r.path(), "a", &format!("name = latin\nengine = ocrs\nlanguages = {languages}\n"), &[]);
            model(r.path(), "latin")
        };
        let recognizer = || -> Arc<dyn Recognizer> { Arc::new(pdfcraft_ocr::tesseract::TesseractCli::new(PathBuf::new())) };
        let mut loaded = Vec::new();
        let old = found("en");
        remember(&mut loaded, &old, &recognizer());
        assert!(cached(&loaded, &found("en")).is_some(), "unchanged");
        let new = found("en, fr");
        assert!(cached(&loaded, &new).is_none(), "updated in the same folder");
        remember(&mut loaded, &new, &recognizer());
        assert!(cached(&loaded, &new).is_some());
        assert!(cached(&loaded, &old).is_none(), "the old one is dropped");
    }

    #[test]
    fn a_listed_file_that_does_not_match_stops_the_load() {
        let r = Scratch::new("stops");
        let abc = ABC;
        let manifest = format!("name = bad\nengine = ocrs\nsha256 = {} {abc}\n", pdfcraft_ocr::DETECTION_MODEL);
        addon(r.path(), "bad", &manifest, &[pdfcraft_ocr::DETECTION_MODEL, pdfcraft_ocr::RECOGNITION_MODEL]);
        let err = load_addon(&model(r.path(), "bad")).err().unwrap();
        assert!(err.contains("failed its check") && err.contains(abc), "{err}");
    }
}
