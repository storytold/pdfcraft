//! OCR model add-ons: discovery and verification. No network, no settings file.
//!
//! An add-on is a folder holding one engine's model files plus a [`MANIFEST_FILE`]. Installing is
//! dropping the folder under a search root ([`crate::addon_manage`] checks it first); uninstalling
//! is deleting it. Hidden folders are passed over. The caller supplies the roots in priority order
//! and may limit which folders and files are read. Discovery reads folder listings and manifests
//! only; model bytes are read only by [`OcrModel::verify_within`].
//!
//! Links are not followed below a root: a linked folder, manifest or model file (a symbolic link,
//! or a junction on Windows) is skipped with a note or refused, so an add-on cannot reach outside
//! the folder it was found in. A manifest or model file is looked at first, then opened, and the
//! open handle is checked against the look:
//! - On Unix the open is a plain open, so a link swapped in at the file's own name is followed;
//!   the handle must then be the very file that was looked at (same device and inode), which
//!   refuses the swapped link and also a folder on the way swapped for one. A FIFO swapped in
//!   between the look and the open makes the open wait for a writer before any check runs.
//! - On Windows a link or junction at the file's own name is opened itself, not followed, and
//!   refused. A plain file swapped for another plain file is not detected (std has no stable file
//!   index to compare), and a folder on the way swapped for a junction is still followed.
//!
//! The folders are ones the user installed; these checks stop an add-on reaching outside its
//! folder through a link, not a local process racing the reader.
//!
//! A folder named after an in-process engine ([`BARE_ENGINE_FOLDERS`]) directly under a root,
//! with no manifest, is a *bare* model of that engine, named after it.

use std::collections::HashSet;
use std::fs::Metadata;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use sha2::Digest as _;

pub use crate::addon_manifest::MANIFEST_FILE;
use crate::addon_manifest::{MAX_MANIFEST_BYTES, ManifestError, OcrModelManifest, parse_manifest_bytes, to_hex};

/// Folder names that are a bare model of the engine of the same name.
pub const BARE_ENGINE_FOLDERS: [&str; 1] = ["ocrs"];

/// The folder, under each of [`Models::search_dirs`](crate::Models::search_dirs), that
/// [`default_roots`] names.
pub const ADDONS_FOLDER: &str = "ocr-addons";

/// Folder levels below a root searched for add-ons.
pub const MAX_ADDON_DEPTH: usize = 3;

/// Ceiling on folders visited across all roots.
pub const MAX_FOLDERS_VISITED: usize = 2_000;

/// Ceiling on entries read from one folder listing.
pub const MAX_ENTRIES_PER_FOLDER: usize = 4_096;

/// Ceiling on folder entries read across all roots.
pub const MAX_ENTRIES_READ: usize = 20_000;

/// Ceiling on models registered across all roots.
pub const MAX_MODELS: usize = 256;

/// Largest single file [`OcrModel::verify_within`] hashes, in bytes (1 GiB).
pub const MAX_VERIFY_FILE_BYTES: u64 = 1 << 30;

/// Bytes a [`VerifyBudget::default`] lets one caller hash across models (4 GiB).
pub const MAX_VERIFY_BYTES: u64 = 4 << 30;

/// Names another folder as the suite's shared OCR folder ([`shared_root`]). ArtCraft Launcher
/// reads the same variable.
pub const SHARED_FOLDER_ENV: &str = "CRAFT_OCR_MODELS";

/// The suite's shared OCR folder, where ArtCraft Launcher's OCR page installs packs
/// (storytold/craft-launcher#1821): [`SHARED_FOLDER_ENV`] when it names an absolute folder, else
/// `artcraft/ocr-models` under the per-user data folder (`%LOCALAPPDATA%`,
/// `~/Library/Application Support`, `$XDG_DATA_HOME` or `~/.local/share`). `None` where there is
/// no such folder. The folder may not exist.
#[must_use]
pub fn shared_root() -> Option<PathBuf> {
    let os = if cfg!(windows) {
        SharedOs::Windows
    } else if cfg!(target_os = "macos") {
        SharedOs::MacOs
    } else {
        SharedOs::Unix
    };
    shared_root_from(|key| std::env::var_os(key), os)
}

#[derive(Clone, Copy)]
enum SharedOs {
    Windows,
    MacOs,
    Unix,
}

fn shared_root_from(var: impl Fn(&str) -> Option<std::ffi::OsString>, os: SharedOs) -> Option<PathBuf> {
    let absolute = |key: &str| var(key).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(dir) = absolute(SHARED_FOLDER_ENV) {
        return Some(dir);
    }
    let base = match os {
        SharedOs::Windows => absolute("LOCALAPPDATA")?,
        SharedOs::MacOs => absolute("HOME")?.join("Library").join("Application Support"),
        SharedOs::Unix => absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|h| h.join(".local").join("share")))?,
    };
    Some(base.join("artcraft").join("ocr-models"))
}

/// Where packs are looked for beyond the app's own `ocr-addons` folders: the user's choice, which
/// the app sets from its settings ([`set_pack_sources`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackSources {
    /// Read the shared folder ArtCraft Launcher installs into ([`shared_root`]).
    pub launcher: bool,
    /// More folders, read before the shared one: a portable copy's own pack folder, a folder the
    /// user chose. Relative paths are ignored.
    pub folders: Vec<PathBuf>,
}

impl Default for PackSources {
    fn default() -> Self {
        PackSources { launcher: true, folders: Vec::new() }
    }
}

static SOURCES: std::sync::RwLock<Option<PackSources>> = std::sync::RwLock::new(None);

/// Sets where [`default_roots`] looks beyond the app's own folders, for the whole process.
pub fn set_pack_sources(sources: PackSources) {
    *SOURCES.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sources);
}

/// The sources [`set_pack_sources`] set, or the default: the shared folder only.
#[must_use]
pub fn pack_sources() -> PackSources {
    SOURCES.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone().unwrap_or_default()
}

/// The default search roots, first found wins: [`ADDONS_FOLDER`] under each model search
/// directory (beside the executable, so a portable copy carries its own), then the folders in
/// [`pack_sources`], then the shared folder ArtCraft Launcher installs into, when that is on.
#[must_use]
pub fn default_roots() -> Vec<PathBuf> {
    roots_with(crate::Models::search_dirs(), pack_sources(), shared_root())
}

fn roots_with(search_dirs: Vec<PathBuf>, sources: PackSources, shared: Option<PathBuf>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = search_dirs.into_iter().map(|d| d.join(ADDONS_FOLDER)).collect();
    roots.extend(sources.folders.into_iter().filter(|f| f.is_absolute()));
    if sources.launcher {
        roots.extend(shared);
    }
    roots
}

/// The search roots for `sources`: [`default_roots`] as they would be with `sources` set. Lets a
/// caller (an automation call) look in other folders without changing the process-wide choice.
#[must_use]
pub fn roots_for(sources: &PackSources) -> Vec<PathBuf> {
    roots_with(crate::Models::search_dirs(), sources.clone(), shared_root())
}

/// A file's modified time and length, which a verified pack is remembered against.
type Stamp = (Option<std::time::SystemTime>, u64);

/// The stamps of a pack's manifest and of every file it lists, in manifest order; `None` when one
/// of them is missing, a link or not a plain file.
fn pack_stamp(model: &OcrModel) -> Option<Vec<Stamp>> {
    std::iter::once(MANIFEST_FILE)
        .chain(model.listed_files())
        .map(|rel| plain_file(&model.folder, rel).ok().map(|(_, meta)| (meta.modified().ok(), meta.len())))
        .collect()
}

/// Folders that verified, with the stamps of their manifest and listed files when they did: a
/// pack is hashed once per change, not for every page.
static VERIFIED: std::sync::Mutex<Vec<(PathBuf, Vec<Stamp>)>> = std::sync::Mutex::new(Vec::new());

/// Whether `model` verifies. A pass is remembered until the manifest or any file it lists changes
/// its modified time or length; then every listed file is hashed again. Known limit: a file
/// rewritten in place with the same length and modified time is not noticed until something else
/// about the pack changes.
fn verified_once(model: &OcrModel) -> bool {
    let Some(before) = pack_stamp(model) else { return false };
    let known = VERIFIED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|(f, s)| *f == model.folder && *s == before);
    if known {
        return true;
    }
    if model.verify().is_err() {
        return false;
    }
    // A pack that changed while it was hashed is not used this time, and not remembered.
    if pack_stamp(model).as_ref() != Some(&before) {
        return false;
    }
    let mut cache = VERIFIED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|(f, _)| *f != model.folder);
    if cache.len() < MAX_MODELS {
        cache.push((model.folder.clone(), before));
    }
    true
}

/// The first add-on of `engine` under `roots` whose manifest lists every file in `required` and
/// whose listed files all verify (see [`verified_once`] for when they are hashed again). A folder
/// that fails is passed over, never used.
#[must_use]
pub fn verified_for_engine_in(roots: &[PathBuf], engine: &str, required: &[&str]) -> Option<OcrModel> {
    discover_ocr_models(roots).models.into_iter().filter(|m| m.engine == engine && m.lists_all(required)).find(verified_once)
}

/// Every add-on of `engine` under `roots` whose listed files all verify, in root order.
fn verified_of_engine_in(roots: &[PathBuf], engine: &str) -> Vec<OcrModel> {
    discover_ocr_models(roots).models.into_iter().filter(|m| m.engine == engine && m.manifest.is_some() && verified_once(m)).collect()
}

/// How long [`verified_among`] reuses a lookup before it searches the roots again: a recognition
/// run asks once per page, and a pack installed meanwhile is found within this time.
const LOOKUP_TTL: std::time::Duration = std::time::Duration::from_secs(10);

/// One remembered lookup: what was asked, when, and the answer.
struct Lookup {
    roots: Vec<PathBuf>,
    engine: String,
    required: Vec<String>,
    at: std::time::Instant,
    found: Option<OcrModel>,
}

static LOOKUPS: std::sync::Mutex<Vec<Lookup>> = std::sync::Mutex::new(Vec::new());

/// [`verified_for_engine_in`], remembered for [`LOOKUP_TTL`] so the roots are not searched for
/// every page. A remembered pack is still checked each time ([`verified_once`]: its stamps, and a
/// new hash once they change); one that fails is dropped and the roots are searched again.
fn verified_among(roots: &[PathBuf], engine: &str, required: &[&str], now: std::time::Instant) -> Option<OcrModel> {
    let same = |l: &Lookup| l.roots == roots && l.engine == engine && l.required.iter().map(String::as_str).eq(required.iter().copied());
    let remembered = LOOKUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|l| same(l) && now.checked_duration_since(l.at).is_some_and(|age| age < LOOKUP_TTL))
        .map(|l| l.found.clone());
    match remembered {
        Some(None) => return None,
        Some(Some(model)) if model.has_files(required) && verified_once(&model) => return Some(model),
        _ => {}
    }
    let found = verified_for_engine_in(roots, engine, required);
    let mut lookups = LOOKUPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    lookups.retain(|l| !same(l));
    if lookups.len() >= 16 {
        lookups.remove(0);
    }
    lookups.push(Lookup {
        roots: roots.to_vec(),
        engine: engine.to_string(),
        required: required.iter().map(|r| (*r).to_string()).collect(),
        at: now,
        found: found.clone(),
    });
    found
}

/// [`verified_for_engine_in`] over [`default_roots`], remembered briefly (see `verified_among`).
#[must_use]
pub fn verified_for_engine(engine: &str, required: &[&str]) -> Option<OcrModel> {
    verified_among(&default_roots(), engine, required, std::time::Instant::now())
}

/// The `<code>.traineddata` file names for `languages` (`eng`, or `eng+fra`); `None` when a code
/// is empty or holds anything but ASCII letters, digits and `_`.
fn traineddata_files(languages: &str) -> Option<Vec<String>> {
    languages
        .split('+')
        .map(|c| (!c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then(|| format!("{c}.traineddata")))
        .collect()
}

/// The folder of a verified Tesseract add-on under `roots` that holds `<code>.traineddata` for
/// every code in `languages` (`eng`, or `eng+fra`), for `--tessdata-dir`. `None` when no single
/// add-on holds them all: Tesseract then reads its own language data.
#[must_use]
pub fn verified_tessdata_dir_in(roots: &[PathBuf], languages: &str) -> Option<PathBuf> {
    let files = traineddata_files(languages)?;
    let required: Vec<&str> = files.iter().map(String::as_str).collect();
    verified_for_engine_in(roots, "tesseract", &required).map(|m| m.folder)
}

/// [`verified_tessdata_dir_in`] over `roots` (or [`default_roots`] when `None`), remembered
/// briefly like [`verified_for_engine`].
#[must_use]
pub fn verified_tessdata_dir(roots: Option<&[PathBuf]>, languages: &str) -> Option<PathBuf> {
    let files = traineddata_files(languages)?;
    let required: Vec<&str> = files.iter().map(String::as_str).collect();
    let roots = roots.map_or_else(default_roots, <[PathBuf]>::to_vec);
    verified_among(&roots, "tesseract", &required, std::time::Instant::now()).map(|m| m.folder)
}

/// The Tesseract languages verified packs under `roots` (or [`default_roots`]) hold, each with
/// the first pack folder that holds it: every listed `<code>.traineddata` at the top of a pack.
/// Tesseract's own `--list-langs` does not see these, since they are only read with
/// `--tessdata-dir`.
#[must_use]
pub fn verified_tesseract_languages(roots: Option<&[PathBuf]>) -> Vec<(String, PathBuf)> {
    let roots = roots.map_or_else(default_roots, <[PathBuf]>::to_vec);
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for model in verified_of_engine_in(&roots, "tesseract") {
        for file in model.listed_files() {
            let Some(code) = file.strip_suffix(".traineddata") else { continue };
            if !code.contains('+') && traineddata_files(code).is_some() && !out.iter().any(|(c, _)| c == code) {
                out.push((code.to_string(), model.folder.clone()));
            }
        }
    }
    out
}

/// One discovered model folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrModel {
    /// Unique id: the manifest's `name`, or the engine for a bare folder.
    pub name: String,
    /// The engine token.
    pub engine: String,
    /// The model folder.
    pub folder: PathBuf,
    /// The search root it was found under.
    pub root: PathBuf,
    /// The manifest; `None` for a bare engine folder.
    pub manifest: Option<OcrModelManifest>,
}

impl OcrModel {
    /// The manifest's label, if any.
    #[must_use]
    pub fn label(&self) -> Option<&str> {
        self.manifest.as_ref().and_then(|m| m.label.as_deref())
    }

    /// The manifest's language tags; empty when unstated.
    #[must_use]
    pub fn languages(&self) -> &[String] {
        self.manifest.as_ref().map_or(&[], |m| &m.languages)
    }

    /// The manifest's version, if stated.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.manifest.as_ref().and_then(|m| m.version.as_deref())
    }

    /// The manifest's licence, if stated.
    #[must_use]
    pub fn licence(&self) -> Option<&str> {
        self.manifest.as_ref().and_then(|m| m.licence.as_deref())
    }

    /// The manifest paths [`verify_within`](Self::verify_within) checks, in manifest order.
    pub fn listed_files(&self) -> impl Iterator<Item = &str> {
        self.manifest.iter().flat_map(|m| m.files.iter().map(|f| f.file.as_str()))
    }

    /// `rel` (a manifest path, `/`-separated) under the model folder.
    #[must_use]
    pub fn file_path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.folder.clone(), |p, c| p.join(c))
    }

    /// Whether the manifest lists every file in `required` and each is a plain file reached
    /// without a link (before any is hashed).
    #[must_use]
    pub fn lists_all(&self, required: &[&str]) -> bool {
        self.manifest.is_some() && required.iter().all(|r| self.listed_files().any(|f| f == *r)) && self.has_files(required)
    }

    /// Whether every file in `required` (relative to the folder) is a plain file reached without
    /// a link.
    #[must_use]
    pub fn has_files(&self, required: &[&str]) -> bool {
        required.iter().all(|f| plain_file(&self.folder, f).is_ok())
    }

    /// [`verify_within`](Self::verify_within) with the default budget and every path allowed.
    ///
    /// # Errors
    ///
    /// As [`verify_within`](Self::verify_within).
    pub fn verify(&self) -> Result<usize, VerifyError> {
        self.verify_within(&mut VerifyBudget::default(), |_| true)
    }

    /// Check every `sha256` line of the manifest against the file on disk. Returns how many files
    /// were checked: 0 for a bare folder or a manifest without digests.
    ///
    /// Each file must be one `allowed` accepts, a plain file reached without a link, at most
    /// [`MAX_VERIFY_FILE_BYTES`] and within what is left of `budget`. It is opened once, and the
    /// open handle must still be the plain file of the size seen before opening (see the module
    /// docs for what is checked on each system).
    ///
    /// # Errors
    ///
    /// [`VerifyError`] for the first file that is refused, missing, unreadable or does not match.
    pub fn verify_within(&self, budget: &mut VerifyBudget, mut allowed: impl FnMut(&Path) -> bool) -> Result<usize, VerifyError> {
        let Some(manifest) = &self.manifest else {
            return Ok(0);
        };
        for digest in &manifest.files {
            let path = self.file_path(&digest.file);
            if !allowed(&path) {
                return Err(VerifyError::Outside { path });
            }
            let (path, seen) = plain_file(&self.folder, &digest.file)?;
            let len = seen.len();
            if len > MAX_VERIFY_FILE_BYTES {
                return Err(VerifyError::TooLarge { path, len, limit: MAX_VERIFY_FILE_BYTES });
            }
            if len > budget.remaining {
                return Err(VerifyError::TooLarge { path, len, limit: budget.remaining });
            }
            budget.remaining = budget.remaining.saturating_sub(len);
            let file = open_unfollowed(&path).map_err(|e| unreadable(&path, &e))?;
            let opened = file.metadata().map_err(|e| unreadable(&path, &e))?;
            if !same_plain_file(&seen, &opened) || opened.len() != len {
                return Err(VerifyError::Changed { path });
            }
            let (actual, read) = hash_capped(&path, &mut file.take(len.saturating_add(1)))?;
            if read != len {
                return Err(VerifyError::Changed { path });
            }
            compare(&path, actual, &digest.sha256)?;
        }
        Ok(manifest.files.len())
    }

    /// Read `rel` (a `/`-separated path under the folder) for use: a plain file reached without a
    /// link, at most `limit` bytes (never over [`MAX_VERIFY_FILE_BYTES`]), opened once. When the
    /// manifest lists a SHA-256 for `rel`, the bytes returned are the bytes checked, so the file
    /// cannot change between the check and the use.
    ///
    /// # Errors
    ///
    /// [`VerifyError`] when the file is refused, missing, too large, unreadable, changes while it
    /// is read, or does not match its listed digest.
    pub fn read_file(&self, rel: &str, limit: u64) -> Result<Vec<u8>, VerifyError> {
        let (path, seen) = plain_file(&self.folder, rel)?;
        let len = seen.len();
        let limit = limit.min(MAX_VERIFY_FILE_BYTES);
        if len > limit {
            return Err(VerifyError::TooLarge { path, len, limit });
        }
        let file = open_unfollowed(&path).map_err(|e| unreadable(&path, &e))?;
        let opened = file.metadata().map_err(|e| unreadable(&path, &e))?;
        if !same_plain_file(&seen, &opened) || opened.len() != len {
            return Err(VerifyError::Changed { path });
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(usize::try_from(len).unwrap_or(0)).map_err(|_| VerifyError::TooLarge { path: path.clone(), len, limit })?;
        file.take(len.saturating_add(1)).read_to_end(&mut bytes).map_err(|e| unreadable(&path, &e))?;
        if u64::try_from(bytes.len()).ok() != Some(len) {
            return Err(VerifyError::Changed { path });
        }
        let listed = self.manifest.iter().flat_map(|m| m.files.iter()).find(|f| f.file == rel);
        if let Some(digest) = listed {
            compare(&path, sha2::Sha256::digest(&bytes).into(), &digest.sha256)?;
        }
        Ok(bytes)
    }

    /// The bytes of the listed file `rel`, read once and checked as [`verify_within`](Self::verify_within)
    /// checks it (a plain file reached without a link, at most [`MAX_VERIFY_FILE_BYTES`], the
    /// same file when opened as when looked at), with their SHA-256 compared to the manifest's.
    /// What a caller loads from here is what matched, even if the file changes afterwards.
    ///
    /// # Errors
    ///
    /// [`VerifyError::NotAFile`] when the manifest does not list `rel`; otherwise as
    /// [`verify_within`](Self::verify_within).
    pub fn read_verified(&self, rel: &str) -> Result<Vec<u8>, VerifyError> {
        let expected = self.manifest.as_ref().and_then(|m| m.files.iter().find(|f| f.file == rel)).map(|f| f.sha256);
        let Some(expected) = expected else { return Err(VerifyError::NotAFile { path: self.file_path(rel) }) };
        let (path, seen) = plain_file(&self.folder, rel)?;
        let len = seen.len();
        if len > MAX_VERIFY_FILE_BYTES {
            return Err(VerifyError::TooLarge { path, len, limit: MAX_VERIFY_FILE_BYTES });
        }
        let file = open_unfollowed(&path).map_err(|e| unreadable(&path, &e))?;
        let opened = file.metadata().map_err(|e| unreadable(&path, &e))?;
        if !same_plain_file(&seen, &opened) || opened.len() != len {
            return Err(VerifyError::Changed { path });
        }
        let mut data = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(len.saturating_add(1)).read_to_end(&mut data).map_err(|e| unreadable(&path, &e))?;
        if u64::try_from(data.len()).ok() != Some(len) {
            return Err(VerifyError::Changed { path });
        }
        compare(&path, sha2::Sha256::digest(&data).into(), &expected)?;
        Ok(data)
    }
}

/// How many bytes [`OcrModel::verify_within`] may still hash; share one across a call's models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyBudget {
    remaining: u64,
}

impl VerifyBudget {
    /// A budget of `bytes`.
    #[must_use]
    pub fn new(bytes: u64) -> Self {
        Self { remaining: bytes }
    }

    /// Bytes left.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.remaining
    }
}

impl Default for VerifyBudget {
    /// [`MAX_VERIFY_BYTES`].
    fn default() -> Self {
        Self::new(MAX_VERIFY_BYTES)
    }
}

/// Why [`OcrModel::verify_within`] refused a model.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// A listed file could not be read.
    #[error("{}: {reason}", path.display())]
    Unreadable {
        /// The file.
        path: PathBuf,
        /// The I/O error, as text.
        reason: String,
    },
    /// A listed file's SHA-256 differs from the manifest's.
    #[error("{}: SHA-256 is {actual}, the manifest says {expected}", path.display())]
    Mismatch {
        /// The file.
        path: PathBuf,
        /// Manifest value, lower-case hex.
        expected: String,
        /// Computed value, lower-case hex.
        actual: String,
    },
    /// A listed path, or a folder on the way to it, is a link or not a plain file.
    #[error("{}: not a plain file in the add-on folder (links are not followed)", path.display())]
    NotAFile {
        /// The path.
        path: PathBuf,
    },
    /// A listed file is larger than the per-file limit or what is left of the budget.
    #[error("{}: {len} bytes, over the {limit}-byte limit left for checking", path.display())]
    TooLarge {
        /// The file.
        path: PathBuf,
        /// Its size.
        len: u64,
        /// The limit it exceeded.
        limit: u64,
    },
    /// The caller does not allow reading this file.
    #[error("{}: outside the folders that may be read", path.display())]
    Outside {
        /// The path.
        path: PathBuf,
    },
    /// The file changed between being looked at and being read.
    #[error("{}: changed while it was being checked", path.display())]
    Changed {
        /// The file.
        path: PathBuf,
    },
}

fn unreadable(path: &Path, e: &std::io::Error) -> VerifyError {
    VerifyError::Unreadable { path: path.to_path_buf(), reason: e.to_string() }
}

/// `rel` under `folder`, looked at one component at a time without following links: every
/// folder on the way must be a real folder and the last component a plain file.
fn plain_file(folder: &Path, rel: &str) -> Result<(PathBuf, Metadata), VerifyError> {
    let mut path = folder.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = std::fs::symlink_metadata(&path).map_err(|e| unreadable(&path, &e))?;
        let last = parts.peek().is_none();
        let ok = !meta.file_type().is_symlink() && if last { meta.is_file() } else { meta.is_dir() };
        if !ok {
            return Err(VerifyError::NotAFile { path });
        }
        if last {
            return Ok((path, meta));
        }
    }
    Err(VerifyError::NotAFile { path })
}

/// `FILE_FLAG_OPEN_REPARSE_POINT`: open a link or junction itself rather than what it names.
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Open `path` for reading. On Windows a link or junction at its last name is opened itself, not
/// followed, so [`same_plain_file`] sees it; on Unix this is a plain open that follows it, and
/// [`same_plain_file`] refuses the result by device and inode.
fn open_unfollowed(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, FILE_FLAG_OPEN_REPARSE_POINT);
    options.open(path)
}

/// Whether the open handle's metadata `opened` is still the plain file `seen` described: not a
/// link (on Windows, any name-surrogate reparse point: symbolic link or junction), and on Unix the
/// same device and inode. Other reparse points, such as cloud placeholders and deduplicated or
/// compressed files, are plain files here.
fn same_plain_file(seen: &Metadata, opened: &Metadata) -> bool {
    if !opened.is_file() || opened.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (seen.dev(), seen.ino()) == (opened.dev(), opened.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = seen;
        true
    }
}

/// Hash everything `reader` yields; returns the digest and the byte count.
fn hash_capped(path: &Path, reader: &mut impl std::io::Read) -> Result<([u8; 32], u64), VerifyError> {
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| unreadable(path, &e))?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
        total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
    }
    Ok((hasher.finalize().into(), total))
}

fn compare(path: &Path, actual: [u8; 32], expected: &[u8; 32]) -> Result<(), VerifyError> {
    if actual == *expected {
        return Ok(());
    }
    Err(VerifyError::Mismatch { path: path.to_path_buf(), expected: to_hex(expected), actual: to_hex(&actual) })
}

/// Hash everything `reader` yields and compare it with `expected`; `path` only names the file in
/// the error. A caller that keeps the file open while it is used opens it itself and passes it.
///
/// # Errors
///
/// [`VerifyError::Unreadable`] on a read error, [`VerifyError::Mismatch`] when the digest differs.
pub fn check_digest(path: &Path, reader: &mut impl std::io::Read, expected: &[u8; 32]) -> Result<(), VerifyError> {
    let (actual, _) = hash_capped(path, reader)?;
    compare(path, actual, expected)
}

/// Something discovery skipped or chose; each is a line a caller should show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DiscoveryNote {
    /// A search root does not exist or is not a folder.
    #[error("OCR model folder {} does not exist", .0.display())]
    RootMissing(PathBuf),
    /// A folder's manifest did not parse; the folder was skipped.
    #[error("skipped {}: {MANIFEST_FILE}: {error}", folder.display())]
    BadManifest {
        /// The add-on folder.
        folder: PathBuf,
        /// Why.
        error: ManifestError,
    },
    /// A folder or manifest could not be read; it was skipped.
    #[error("skipped {}: {reason}", path.display())]
    Unreadable {
        /// The path.
        path: PathBuf,
        /// The I/O error, as text.
        reason: String,
    },
    /// A linked folder or manifest below a root; links are not followed.
    #[error("skipped {}: links are not followed", .0.display())]
    Link(PathBuf),
    /// A second model with an already-seen name; the first one wins.
    #[error("OCR model `{name}` in {} is shadowed by the one in {}", ignored.display(), kept.display())]
    Shadowed {
        /// The shared name.
        name: String,
        /// The folder in use.
        kept: PathBuf,
        /// The folder ignored.
        ignored: PathBuf,
    },
    /// A manifest carries keys this build does not know; they were ignored.
    #[error("{}: ignored unknown manifest key(s): {}", folder.display(), keys.join(", "))]
    UnknownKeys {
        /// The add-on folder.
        folder: PathBuf,
        /// The keys.
        keys: Vec<String>,
    },
    /// A ceiling stopped the walk or a listing; what lay beyond it was not searched.
    #[error("stopped searching for OCR models at {}: {limit}", at.display())]
    Ceiling {
        /// Where it stopped.
        at: PathBuf,
        /// Which ceiling.
        limit: String,
    },
}

/// What [`discover_ocr_models`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OcrModelDiscovery {
    /// Models in priority order: root order, then sorted folder order.
    pub models: Vec<OcrModel>,
    /// Everything skipped or shadowed, in walk order.
    pub notes: Vec<DiscoveryNote>,
    /// Roots and folders the caller's filter refused: counted, never read or named.
    pub outside: usize,
}

/// The result of [`OcrModelDiscovery::for_engine`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineMatch<'a> {
    /// The first model of the engine holding every required file.
    pub chosen: Option<&'a OcrModel>,
    /// Earlier models of the engine passed over for lacking a required file.
    pub incomplete: Vec<&'a OcrModel>,
}

impl OcrModelDiscovery {
    /// The model named `name`.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&OcrModel> {
        self.models.iter().find(|m| m.name == name)
    }

    /// The first model for `engine` that holds every file in `required`, plus the ones passed
    /// over on the way (a caller discloses those).
    #[must_use]
    pub fn for_engine(&self, engine: &str, required: &[&str]) -> EngineMatch<'_> {
        let mut out = EngineMatch::default();
        for m in self.models.iter().filter(|m| m.engine == engine) {
            if m.has_files(required) {
                out.chosen = Some(m);
                break;
            }
            out.incomplete.push(m);
        }
        out
    }
}

/// [`discover_ocr_models_within`] with every folder allowed.
#[must_use]
pub fn discover_ocr_models(roots: &[PathBuf]) -> OcrModelDiscovery {
    discover_ocr_models_within(roots, |_| true)
}

/// Find every OCR model under `roots`, earlier roots first, reading only folders and manifests
/// `allowed` accepts. A refused root, folder, manifest or link is counted in
/// [`OcrModelDiscovery::outside`] before anything in it is looked at, and is never named in a note.
///
/// Each root is either itself an add-on folder (it holds a manifest) or a folder whose
/// subfolders, up to [`MAX_ADDON_DEPTH`] levels down, are searched. A folder with a manifest is a
/// model and is not descended into; a bare engine folder directly under a root is a model;
/// anything else is descended into. Linked folders and manifests below a root are skipped with a
/// [`DiscoveryNote::Link`]. A folder reached twice (a root listed twice) is walked once, by
/// canonical path. On a duplicate name the first model found wins and a
/// [`DiscoveryNote::Shadowed`] is recorded. The ceilings stop the walk with a
/// [`DiscoveryNote::Ceiling`].
#[must_use]
pub fn discover_ocr_models_within(roots: &[PathBuf], allowed: impl FnMut(&Path) -> bool) -> OcrModelDiscovery {
    let mut walk = Walk { out: OcrModelDiscovery::default(), seen_dirs: HashSet::new(), visited: 0, entries: 0, stopped: false, allowed };
    for root in roots {
        if walk.stopped {
            break;
        }
        if !(walk.allowed)(root) {
            walk.out.outside = walk.out.outside.saturating_add(1);
            continue;
        }
        if !root.is_dir() {
            walk.out.notes.push(DiscoveryNote::RootMissing(root.clone()));
            continue;
        }
        if walk.enter(root) {
            walk.folder(root, root, 0);
        }
    }
    walk.out
}

struct Walk<F> {
    out: OcrModelDiscovery,
    seen_dirs: HashSet<PathBuf>,
    visited: usize,
    entries: usize,
    stopped: bool,
    allowed: F,
}

/// What a manifest path holds, looked at without following a link.
enum ManifestEntry {
    Absent,
    File(Metadata),
    Link,
}

fn manifest_entry(folder: &Path) -> ManifestEntry {
    match std::fs::symlink_metadata(folder.join(MANIFEST_FILE)) {
        Ok(m) if m.file_type().is_symlink() => ManifestEntry::Link,
        Ok(m) if m.is_file() => ManifestEntry::File(m),
        _ => ManifestEntry::Absent,
    }
}

impl<F: FnMut(&Path) -> bool> Walk<F> {
    /// Record `dir` as visited; false on a revisit or a ceiling.
    fn enter(&mut self, dir: &Path) -> bool {
        if self.stopped {
            return false;
        }
        if self.visited >= MAX_FOLDERS_VISITED {
            self.stop(dir, format!("{MAX_FOLDERS_VISITED} folders visited"));
            return false;
        }
        self.visited = self.visited.saturating_add(1);
        let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        self.seen_dirs.insert(key)
    }

    fn stop(&mut self, at: &Path, limit: String) {
        self.stopped = true;
        self.out.notes.push(DiscoveryNote::Ceiling { at: at.to_path_buf(), limit });
    }

    /// Note a skipped link, or only count it when `allowed` refuses its path.
    fn link(&mut self, path: PathBuf) {
        if (self.allowed)(&path) {
            self.out.notes.push(DiscoveryNote::Link(path));
        } else {
            self.out.outside = self.out.outside.saturating_add(1);
        }
    }

    /// `dir`, at `depth` below `root` (0 is the root): a model, or searched further.
    fn folder(&mut self, root: &Path, dir: &Path, depth: usize) {
        match manifest_entry(dir) {
            ManifestEntry::File(seen) => self.manifest_folder(root, dir, &seen),
            ManifestEntry::Link => self.link(dir.join(MANIFEST_FILE)),
            ManifestEntry::Absent => {
                if let Some(engine) = bare_engine(dir).filter(|_| depth == 1) {
                    self.register(root, dir, engine.to_owned(), engine.to_owned(), None);
                } else if depth < MAX_ADDON_DEPTH {
                    self.children(root, dir, depth.saturating_add(1));
                }
            }
        }
    }

    /// The subfolders of `dir`, sorted, links left out with a note; listings are capped.
    fn subfolders(&mut self, dir: &Path) -> Vec<PathBuf> {
        let entries = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) => {
                self.out.notes.push(DiscoveryNote::Unreadable { path: dir.to_path_buf(), reason: e.to_string() });
                return Vec::new();
            }
        };
        let mut read = 0usize;
        let mut subdirs = Vec::new();
        for entry in entries {
            if self.entries >= MAX_ENTRIES_READ {
                self.stop(dir, format!("{MAX_ENTRIES_READ} folder entries read"));
                break;
            }
            if read >= MAX_ENTRIES_PER_FOLDER {
                self.out
                    .notes
                    .push(DiscoveryNote::Ceiling { at: dir.to_path_buf(), limit: format!("{MAX_ENTRIES_PER_FOLDER} entries in one folder") });
                break;
            }
            read = read.saturating_add(1);
            self.entries = self.entries.saturating_add(1);
            let Ok(entry) = entry else { continue };
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                self.link(entry.path());
            } else if kind.is_dir() && !entry.file_name().as_encoded_bytes().starts_with(b".") {
                // A hidden folder is never a pack: it is a pack being installed or removed (here
                // or by ArtCraft Launcher), whose name would otherwise sort first and win.
                subdirs.push(entry.path());
            }
        }
        subdirs.sort();
        subdirs
    }

    fn children(&mut self, root: &Path, dir: &Path, depth: usize) {
        for sub in self.subfolders(dir) {
            if !(self.allowed)(&sub) {
                self.out.outside = self.out.outside.saturating_add(1);
                continue;
            }
            if self.enter(&sub) {
                self.folder(root, &sub, depth);
            }
        }
    }

    /// Read and register the manifest `seen` described; a manifest that is no longer that plain
    /// file once open is noted as a link and never read.
    fn manifest_folder(&mut self, root: &Path, folder: &Path, seen: &Metadata) {
        let path = folder.join(MANIFEST_FILE);
        if !(self.allowed)(&path) {
            self.out.outside = self.out.outside.saturating_add(1);
            return;
        }
        let file = match open_unfollowed(&path).and_then(|f| f.metadata().map(|m| (f, m))) {
            Ok((f, opened)) if same_plain_file(seen, &opened) => f,
            Ok(_) => {
                self.link(path);
                return;
            }
            Err(e) => {
                self.out.notes.push(DiscoveryNote::Unreadable { path, reason: e.to_string() });
                return;
            }
        };
        let mut bytes = Vec::new();
        let cap = u64::try_from(MAX_MANIFEST_BYTES).unwrap_or(u64::MAX).saturating_add(1);
        if let Err(e) = file.take(cap).read_to_end(&mut bytes) {
            self.out.notes.push(DiscoveryNote::Unreadable { path, reason: e.to_string() });
            return;
        }
        match parse_manifest_bytes(&bytes) {
            Ok(m) => {
                if !m.unknown_keys.is_empty() {
                    self.out.notes.push(DiscoveryNote::UnknownKeys { folder: folder.to_path_buf(), keys: m.unknown_keys.clone() });
                }
                self.register(root, folder, m.name.clone(), m.engine.clone(), Some(m));
            }
            Err(error) => self.out.notes.push(DiscoveryNote::BadManifest { folder: folder.to_path_buf(), error }),
        }
    }

    fn register(&mut self, root: &Path, folder: &Path, name: String, engine: String, manifest: Option<OcrModelManifest>) {
        if let Some(kept) = self.out.by_name(&name) {
            let note = DiscoveryNote::Shadowed { kept: kept.folder.clone(), ignored: folder.to_path_buf(), name };
            self.out.notes.push(note);
            return;
        }
        if self.out.models.len() >= MAX_MODELS {
            self.stop(folder, format!("{MAX_MODELS} models found"));
            return;
        }
        self.out.models.push(OcrModel { name, engine, folder: folder.to_path_buf(), root: root.to_path_buf(), manifest });
    }
}

fn bare_engine(dir: &Path) -> Option<&'static str> {
    let name = dir.file_name()?.to_str()?;
    BARE_ENGINE_FOLDERS.into_iter().find(|e| *e == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn addon(dir: &Path, manifest: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), manifest).unwrap();
    }

    fn names(found: &OcrModelDiscovery) -> Vec<&str> {
        found.models.iter().map(|m| m.name.as_str()).collect()
    }

    fn hex_of(bytes: &[u8]) -> String {
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A pack folder like the ones ArtCraft Launcher writes: files, then a manifest listing them.
    fn pack(dir: &Path, name: &str, engine: &str, files: &[(&str, &[u8])]) {
        std::fs::create_dir_all(dir).unwrap();
        let mut manifest = format!("name = {name}\nengine = {engine}\n");
        for (file, bytes) in files {
            std::fs::write(dir.join(file), bytes).unwrap();
            manifest.push_str(&format!("sha256 = {file} {}\n", hex_of(bytes)));
        }
        std::fs::write(dir.join(MANIFEST_FILE), manifest).unwrap();
    }

    #[test]
    fn the_shared_folder_is_the_one_artcraft_launcher_installs_into() {
        let abs = PathBuf::from(if cfg!(windows) { r"C:\data" } else { "/data" });
        let vars =
            |pairs: Vec<(&'static str, PathBuf)>| move |key: &str| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone().into_os_string());
        let home = || vec![("LOCALAPPDATA", abs.clone()), ("HOME", abs.clone())];
        let shared = abs.join("artcraft").join("ocr-models");
        assert_eq!(shared_root_from(vars(home()), SharedOs::Windows), Some(shared.clone()));
        assert_eq!(shared_root_from(vars(home()), SharedOs::Unix), Some(abs.join(".local").join("share").join("artcraft").join("ocr-models")));
        assert_eq!(
            shared_root_from(vars(home()), SharedOs::MacOs),
            Some(abs.join("Library").join("Application Support").join("artcraft").join("ocr-models"))
        );
        let xdg = vec![("XDG_DATA_HOME", abs.clone()), ("HOME", abs.join("elsewhere"))];
        assert_eq!(shared_root_from(vars(xdg), SharedOs::Unix), Some(shared));
        let mut over = home();
        over.push((SHARED_FOLDER_ENV, abs.join("mine")));
        assert_eq!(shared_root_from(vars(over), SharedOs::Windows), Some(abs.join("mine")), "the override wins");
        let relative = vec![("LOCALAPPDATA", PathBuf::from("relative")), ("HOME", PathBuf::from("relative"))];
        assert_eq!(shared_root_from(vars(relative), SharedOs::Windows), None, "a relative folder is never used");
    }

    #[test]
    fn the_shared_folder_comes_after_the_apps_own_and_only_while_it_is_on() {
        let base = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
        let (own, extra, shared) = (base.join("app").join("models"), base.join("portable").join("ocr-addons"), base.join("shared"));
        let on = PackSources { launcher: true, folders: vec![extra.clone(), PathBuf::from("relative")] };
        assert_eq!(roots_with(vec![own.clone()], on, Some(shared.clone())), [own.join(ADDONS_FOLDER), extra.clone(), shared.clone()]);
        let off = PackSources { launcher: false, folders: vec![extra.clone()] };
        assert_eq!(roots_with(vec![own.clone()], off, Some(shared)), [own.join(ADDONS_FOLDER), extra]);
    }

    #[test]
    fn only_a_pack_whose_listed_files_verify_is_used() {
        let r = scratch();
        let root = r.path().to_path_buf();
        // First in folder order, but tampered after its manifest was written.
        pack(&root.join("a-tampered"), "a-tampered", "tesseract", &[("eng.traineddata", b"good")]);
        std::fs::write(root.join("a-tampered").join("eng.traineddata"), b"evil").unwrap();
        // Holds the file but doesn't list it, so nothing would check it.
        pack(&root.join("b-unlisted"), "b-unlisted", "tesseract", &[]);
        std::fs::write(root.join("b-unlisted").join("eng.traineddata"), b"good").unwrap();
        pack(&root.join("c-good"), "c-good", "tesseract", &[("eng.traineddata", b"good"), ("fra.traineddata", b"bon")]);
        let roots = [root.clone()];
        assert_eq!(verified_tessdata_dir_in(&roots, "eng"), Some(root.join("c-good")));
        assert_eq!(verified_tessdata_dir_in(&roots, "eng+fra"), Some(root.join("c-good")));
        assert_eq!(verified_tessdata_dir_in(&roots, "eng+deu"), None, "no single pack holds both");
        for hostile in ["", "../eng", "eng+", "e/ng"] {
            assert_eq!(verified_tessdata_dir_in(&roots, hostile), None, "{hostile:?}");
        }
        assert!(verified_for_engine_in(&roots, "ocrs", &["eng.traineddata"]).is_none(), "the engine must match");
        // A changed manifest is read and checked again.
        std::fs::write(
            root.join("c-good").join(MANIFEST_FILE),
            format!("name = c-good\nengine = tesseract\nsha256 = eng.traineddata {}\n", "0".repeat(64)),
        )
        .unwrap();
        assert_eq!(verified_tessdata_dir_in(&roots, "eng"), None);
    }

    /// Moves `file`'s modified time `secs` seconds on, so a change is seen however coarse the
    /// file system's clock is.
    fn touch_later(file: &Path, secs: u64) {
        let at = std::fs::metadata(file).unwrap().modified().unwrap() + std::time::Duration::from_secs(secs);
        std::fs::File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
    }

    /// A pass is remembered against the listed files too, not only the manifest: a listed file
    /// swapped for other bytes of the same length is hashed again and refused.
    #[test]
    fn a_listed_file_swapped_after_a_pass_is_checked_again() {
        let r = scratch();
        let root = r.path().to_path_buf();
        pack(&root.join("p"), "p", "tesseract", &[("eng.traineddata", b"good")]);
        let roots = [root.clone()];
        assert_eq!(verified_tessdata_dir_in(&roots, "eng"), Some(root.join("p")));
        let data = root.join("p").join("eng.traineddata");
        std::fs::write(&data, b"evil").unwrap();
        touch_later(&data, 5);
        assert_eq!(verified_tessdata_dir_in(&roots, "eng"), None, "the manifest is unchanged, but its file is not");
    }

    /// A remembered lookup is reused for a while, so the roots aren't searched for every page,
    /// but the pack it names is still checked each time; after the time is up the roots are
    /// searched again and a pack installed meanwhile is found.
    #[test]
    fn a_remembered_lookup_is_rechecked_and_expires() {
        let r = scratch();
        let (first, second) = (r.path().join("first"), r.path().join("second"));
        std::fs::create_dir_all(&first).unwrap();
        pack(&second.join("p"), "p", "tesseract", &[("eng.traineddata", b"good")]);
        let roots = [first.clone(), second.clone()];
        let need = ["eng.traineddata"];
        let t0 = std::time::Instant::now();
        assert_eq!(verified_among(&roots, "tesseract", &need, t0).map(|m| m.folder), Some(second.join("p")));
        pack(&first.join("q"), "q", "tesseract", &[("eng.traineddata", b"good")]);
        assert_eq!(verified_among(&roots, "tesseract", &need, t0).map(|m| m.folder), Some(second.join("p")), "reused within the time");
        let later = t0 + LOOKUP_TTL;
        assert_eq!(verified_among(&roots, "tesseract", &need, later).map(|m| m.folder), Some(first.join("q")), "searched again after it");
        let data = first.join("q").join("eng.traineddata");
        std::fs::write(&data, b"evil").unwrap();
        touch_later(&data, 5);
        assert_eq!(
            verified_among(&roots, "tesseract", &need, later).map(|m| m.folder),
            Some(second.join("p")),
            "a remembered pack that no longer verifies is dropped at once"
        );
    }

    /// The languages verified Tesseract packs hold, first pack first; a tampered pack adds none.
    #[test]
    fn pack_languages_come_from_verified_packs() {
        let r = scratch();
        let root = r.path().to_path_buf();
        pack(&root.join("a"), "a", "tesseract", &[("fra.traineddata", b"bon"), ("readme.txt", b"hi")]);
        pack(&root.join("b"), "b", "tesseract", &[("fra.traineddata", b"bon"), ("deu.traineddata", b"gut")]);
        pack(&root.join("c"), "c", "tesseract", &[("ita.traineddata", b"buono")]);
        std::fs::write(root.join("c").join("ita.traineddata"), b"cattivo").unwrap();
        let langs = verified_tesseract_languages(Some(std::slice::from_ref(&root)));
        assert_eq!(langs, [("fra".to_string(), root.join("a")), ("deu".to_string(), root.join("b"))]);
    }

    /// `read_verified` hands back only bytes that match the manifest, and only for listed files.
    #[test]
    fn read_verified_returns_only_matching_listed_bytes() {
        let r = scratch();
        let dir = r.path().join("p");
        pack(&dir, "p", "ocrs", &[("text-detection.onnx", b"det")]);
        std::fs::write(dir.join("extra.bin"), b"x").unwrap();
        let model = verified_for_engine_in(&[r.path().to_path_buf()], "ocrs", &["text-detection.onnx"]).unwrap();
        assert_eq!(model.read_verified("text-detection.onnx").unwrap(), b"det");
        assert!(matches!(model.read_verified("extra.bin"), Err(VerifyError::NotAFile { .. })), "not listed");
        std::fs::write(dir.join("text-detection.onnx"), b"bad").unwrap();
        assert!(matches!(model.read_verified("text-detection.onnx"), Err(VerifyError::Mismatch { .. })));
    }

    #[test]
    fn bare_engine_folders_and_manifest_addons_are_found_in_root_order() {
        let (a, b) = (scratch(), scratch());
        let (a, b) = (a.path().to_path_buf(), b.path().to_path_buf());
        std::fs::create_dir_all(a.join("ocrs")).unwrap();
        std::fs::create_dir_all(a.join("notes")).unwrap();
        addon(&a.join("vendor").join("ja"), "name = tess-ja\nengine = tesseract\n");
        addon(&b.join("x"), "name = big\nengine = ocrs\nlicence = MIT\n");
        let found = discover_ocr_models(&[a.clone(), b]);
        assert_eq!(names(&found), ["ocrs", "tess-ja", "big"]);
        assert!(found.models[0].manifest.is_none());
        assert_eq!(found.models[1].root, a);
        assert_eq!(found.models[2].licence(), Some("MIT"));
        assert!(found.notes.is_empty(), "{:?}", found.notes);
    }

    #[test]
    fn a_bare_engine_name_counts_only_directly_under_a_root() {
        let r = scratch();
        std::fs::create_dir_all(r.path().join("group").join("ocrs")).unwrap();
        assert!(discover_ocr_models(&[r.path().to_path_buf()]).models.is_empty());
    }

    #[test]
    fn a_manifest_wins_over_a_bare_engine_folder_name() {
        let r = scratch();
        let r = r.path().to_path_buf();
        addon(
            &r.join("ocrs"),
            "name = custom
engine = ocrs
",
        );
        let found = discover_ocr_models(std::slice::from_ref(&r));
        assert_eq!(names(&found), ["custom"]);
        assert!(found.models[0].manifest.is_some());
        assert_eq!(found.models[0].file_path("a/b"), r.join("ocrs").join("a").join("b"));
    }

    #[test]
    fn a_root_that_is_itself_an_addon_is_one_model() {
        let r = scratch();
        let r = r.path().to_path_buf();
        addon(&r, "name = solo\nengine = tesseract\n");
        addon(&r.join("inner"), "name = inner\nengine = ocrs\n");
        let found = discover_ocr_models(std::slice::from_ref(&r));
        assert_eq!(names(&found), ["solo"]);
        assert_eq!(found.models[0].folder, r);
    }

    #[test]
    fn the_first_name_wins_and_the_shadow_is_reported() {
        let (a, b) = (scratch(), scratch());
        let (a, b) = (a.path().to_path_buf(), b.path().to_path_buf());
        std::fs::create_dir_all(a.join("ocrs")).unwrap();
        addon(&b.join("mine"), "name = ocrs\nengine = ocrs\n");
        let found = discover_ocr_models(&[a.clone(), b.clone()]);
        assert_eq!(found.models.len(), 1);
        assert_eq!(found.models[0].folder, a.join("ocrs"));
        assert_eq!(found.notes, [DiscoveryNote::Shadowed { name: "ocrs".into(), kept: a.join("ocrs"), ignored: b.join("mine") }]);
    }

    #[test]
    fn a_hidden_folder_is_never_read_as_a_pack() {
        let r = scratch();
        let r = r.path().to_path_buf();
        addon(&r.join(".tess.old"), "name = tess\nengine = tesseract\nversion = 1\n");
        addon(&r.join("tess"), "name = tess\nengine = tesseract\nversion = 2\n");
        let found = discover_ocr_models(std::slice::from_ref(&r));
        assert_eq!(found.models.len(), 1);
        assert_eq!(found.models[0].folder, r.join("tess"), "the copy being swapped out does not win the name");
        assert!(found.notes.is_empty(), "{:?}", found.notes);
    }

    #[test]
    fn a_bad_manifest_skips_only_its_folder_and_names_it() {
        let r = scratch();
        let r = r.path().to_path_buf();
        addon(&r.join("broken"), "name = x\n");
        addon(&r.join("good"), "name = g\nengine = ocrs\nfuture = 1\n");
        let missing = r.join("nope");
        let found = discover_ocr_models(&[r.clone(), missing.clone()]);
        assert_eq!(names(&found), ["g"]);
        let text: Vec<String> = found.notes.iter().map(ToString::to_string).collect();
        assert!(text[0].contains("broken") && text[0].contains("no `engine` line"), "{text:?}");
        assert!(text[1].contains("future"), "{text:?}");
        assert_eq!(found.notes[2], DiscoveryNote::RootMissing(missing));
    }

    #[test]
    fn depth_is_bounded() {
        let r = scratch();
        let r = r.path().to_path_buf();
        addon(&r.join("a").join("b").join("c"), "name = ok\nengine = ocrs\n");
        addon(&r.join("a").join("b").join("c2").join("d"), "name = deep\nengine = ocrs\n");
        assert_eq!(names(&discover_ocr_models(&[r])), ["ok"]);
    }

    #[test]
    fn a_root_listed_twice_is_walked_once() {
        let r = scratch();
        let r = r.path().to_path_buf();
        addon(&r.join("m"), "name = m\nengine = ocrs\n");
        let found = discover_ocr_models(&[r.clone(), r.join(".").join("")]);
        assert_eq!(found.models.len(), 1);
        assert!(found.notes.is_empty(), "{:?}", found.notes);
    }

    #[test]
    fn the_model_ceiling_stops_the_walk_and_says_so() {
        let r = scratch();
        let r = r.path().to_path_buf();
        for i in 0..=MAX_MODELS {
            addon(&r.join(format!("m{i:04}")), &format!("name = m{i}\nengine = ocrs\n"));
        }
        let found = discover_ocr_models(&[r]);
        assert_eq!(found.models.len(), MAX_MODELS);
        assert!(matches!(found.notes.last(), Some(DiscoveryNote::Ceiling { .. })), "{:?}", found.notes.last());
    }

    #[test]
    fn for_engine_skips_and_reports_incomplete_folders() {
        let (a, b) = (scratch(), scratch());
        let (a, b) = (a.path().to_path_buf(), b.path().to_path_buf());
        std::fs::create_dir_all(a.join("ocrs")).unwrap();
        addon(&b.join("full"), "name = full\nengine = ocrs\n");
        std::fs::write(b.join("full").join("det.onnx"), b"x").unwrap();
        let found = discover_ocr_models(&[a.clone(), b]);
        let m = found.for_engine("ocrs", &["det.onnx"]);
        assert_eq!(m.chosen.map(|m| m.name.as_str()), Some("full"));
        assert_eq!(m.incomplete.len(), 1);
        assert_eq!(m.incomplete[0].folder, a.join("ocrs"));
        assert!(found.for_engine("tesseract", &[]).chosen.is_none());
    }

    #[test]
    fn verify_checks_every_listed_file() {
        let r = scratch();
        let dir = r.path().join("m");
        // SHA-256("abc").
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        addon(&dir, &format!("name = m\nengine = ocrs\nsha256 = sub/f.bin {abc}\n"));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("f.bin"), b"abc").unwrap();
        let found = discover_ocr_models(&[r.path().to_path_buf()]);
        assert_eq!(found.models[0].verify().unwrap(), 1);

        std::fs::write(dir.join("sub").join("f.bin"), b"abd").unwrap();
        let err = found.models[0].verify().unwrap_err().to_string();
        assert!(err.contains("the manifest says") && err.contains(abc) && err.contains("f.bin"), "{err}");

        std::fs::remove_file(dir.join("sub").join("f.bin")).unwrap();
        assert!(matches!(found.models[0].verify(), Err(VerifyError::Unreadable { .. })));
    }

    #[test]
    fn read_file_returns_only_bytes_that_match_their_listed_digest() {
        let r = scratch();
        let dir = r.path().join("m");
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        addon(&dir, &format!("name = m\nengine = ocrs\nsha256 = f.bin {abc}\n"));
        std::fs::write(dir.join("f.bin"), b"abc").unwrap();
        std::fs::write(dir.join("unlisted.bin"), b"anything").unwrap();
        let found = discover_ocr_models(&[r.path().to_path_buf()]);
        let m = &found.models[0];
        assert_eq!(m.read_file("f.bin", 1024).unwrap(), b"abc");
        assert_eq!(m.read_file("unlisted.bin", 1024).unwrap(), b"anything", "a file with no digest is read as it is");
        assert!(matches!(m.read_file("unlisted.bin", 3), Err(VerifyError::TooLarge { .. })));

        std::fs::write(dir.join("f.bin"), b"abd").unwrap();
        assert!(matches!(m.read_file("f.bin", 1024), Err(VerifyError::Mismatch { .. })));
        std::fs::create_dir_all(dir.join("d")).unwrap();
        assert!(matches!(m.read_file("d", 1024), Err(VerifyError::NotAFile { .. })));
    }

    #[test]
    fn refused_roots_and_folders_are_counted_but_never_read_or_named() {
        let (r, away) = (scratch(), scratch());
        let (r, away) = (r.path().to_path_buf(), away.path().to_path_buf());
        addon(
            &r.join("in"),
            "name = in
engine = ocrs
",
        );
        addon(
            &r.join("out"),
            "name = broken
",
        );
        addon(
            &r.join("out2").join("deep"),
            "name = deep
engine = ocrs
",
        );
        addon(
            &away,
            "name = x
",
        );
        let found = discover_ocr_models_within(&[away.clone(), r.clone()], |p| p.starts_with(&r) && !p.ends_with("out") && !p.ends_with("out2"));
        assert_eq!(names(&found), ["in"]);
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        assert_eq!(found.outside, 3);

        let unread = discover_ocr_models_within(std::slice::from_ref(&r), |p| p.starts_with(&r) && !p.ends_with(MANIFEST_FILE));
        assert!(unread.models.is_empty(), "{:?}", unread.models);
        assert!(unread.notes.is_empty(), "a refused manifest is not read or named: {:?}", unread.notes);
        assert!(unread.outside >= 3);
    }

    #[test]
    fn verify_refuses_folders_refused_paths_and_spent_budgets() {
        let r = scratch();
        let dir = r.path().join("m");
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        addon(
            &dir,
            &format!(
                "name = m
engine = ocrs
sha256 = f.bin {abc}
sha256 = sub {abc}
"
            ),
        );
        std::fs::write(dir.join("f.bin"), b"abc").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let found = discover_ocr_models(&[r.path().to_path_buf()]);
        let model = &found.models[0];
        assert!(matches!(model.verify(), Err(VerifyError::NotAFile { path }) if path.ends_with("sub")));
        assert!(!model.has_files(&["sub"]) && model.has_files(&["f.bin"]));
        let outside = model.verify_within(&mut VerifyBudget::default(), |p| !p.ends_with("f.bin"));
        assert!(matches!(outside, Err(VerifyError::Outside { .. })), "{outside:?}");
        let mut small = VerifyBudget::new(2);
        assert!(matches!(model.verify_within(&mut small, |_| true), Err(VerifyError::TooLarge { len: 3, .. })));
        let mut budget = VerifyBudget::new(5);
        let _ = model.verify_within(&mut budget, |_| true);
        assert!(budget.remaining() < 5, "the hashed bytes are charged");
    }

    /// Links are made where the system allows it (Unix; Windows with symbolic-link rights) and
    /// the test returns early elsewhere.
    #[test]
    fn links_below_a_root_are_skipped_and_never_verified_through() {
        let (r, away) = (scratch(), scratch());
        let (r, away) = (r.path().to_path_buf(), away.path().to_path_buf());
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        addon(
            &away.join("x"),
            "name = far
engine = ocrs
",
        );
        std::fs::write(away.join("f.bin"), b"abc").unwrap();
        addon(
            &r.join("near"),
            &format!(
                "name = near
engine = ocrs
sha256 = sub/f.bin {abc}
"
            ),
        );
        std::fs::create_dir_all(r.join("lm")).unwrap();
        if !link_dir(&away.join("x"), &r.join("linked"))
            || !link_dir(&away, &r.join("near").join("sub"))
            || !link_file(&away.join("x").join(MANIFEST_FILE), &r.join("lm").join(MANIFEST_FILE))
        {
            eprintln!("symbolic links are not allowed here; skipped");
            return;
        }
        let found = discover_ocr_models(std::slice::from_ref(&r));
        assert_eq!(names(&found), ["near"]);
        assert!(found.notes.iter().any(|n| matches!(n, DiscoveryNote::Link(p) if p.ends_with("linked"))), "{:?}", found.notes);
        assert!(found.notes.iter().any(|n| matches!(n, DiscoveryNote::Link(p) if p.ends_with(MANIFEST_FILE))), "{:?}", found.notes);
        let refused = discover_ocr_models_within(std::slice::from_ref(&r), |p| !p.ends_with("linked") && !p.ends_with(MANIFEST_FILE));
        assert!(!refused.notes.iter().any(|n| matches!(n, DiscoveryNote::Link(_))), "{:?}", refused.notes);
        assert!(refused.outside >= found.outside.saturating_add(2));
        assert!(matches!(found.models[0].verify(), Err(VerifyError::NotAFile { .. })));
    }

    /// A path that was a plain file when looked at and is a link to another file when opened is
    /// refused, both for a model file and for a manifest.
    #[test]
    fn a_file_swapped_for_a_link_after_the_look_is_refused_once_open() {
        let (r, away) = (scratch(), scratch());
        let (r, away) = (r.path().to_path_buf(), away.path().to_path_buf());
        let file = r.join("f.bin");
        std::fs::write(&file, b"abc").unwrap();
        std::fs::write(away.join("g.bin"), b"abc").unwrap();
        let seen = std::fs::symlink_metadata(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        if !link_file(&away.join("g.bin"), &file) {
            eprintln!("symbolic links are not allowed here; skipped");
            return;
        }
        let opened = open_unfollowed(&file).and_then(|f| f.metadata());
        assert!(opened.is_err() || !same_plain_file(&seen, &opened.unwrap()));

        let folder = r.join("m");
        addon(&folder, "name = m\nengine = ocrs\n");
        let manifest = folder.join(MANIFEST_FILE);
        let seen = std::fs::symlink_metadata(&manifest).unwrap();
        addon(&away.join("far"), "name = far\nengine = ocrs\n");
        std::fs::remove_file(&manifest).unwrap();
        assert!(link_file(&away.join("far").join(MANIFEST_FILE), &manifest));
        let mut walk =
            Walk { out: OcrModelDiscovery::default(), seen_dirs: HashSet::new(), visited: 0, entries: 0, stopped: false, allowed: |_: &Path| true };
        walk.manifest_folder(&r, &folder, &seen);
        assert!(walk.out.models.is_empty(), "{:?}", walk.out.models);
        assert!(!walk.out.notes.iter().any(|n| matches!(n, DiscoveryNote::BadManifest { .. })), "{:?}", walk.out.notes);
    }

    fn link_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(target, link).is_ok();
        #[cfg(not(any(unix, windows)))]
        return false;
    }

    fn link_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        return std::os::windows::fs::symlink_dir(target, link).is_ok();
        #[cfg(not(any(unix, windows)))]
        return false;
    }
}
