//! OCR model add-ons: discovery and verification. No network, no settings file.
//!
//! An add-on is a folder holding one engine's data files (or an engine program) plus a
//! [`MANIFEST_FILE`]. Installing is dropping the folder under a search root; uninstalling is
//! deleting it. The caller supplies the roots in priority order. Discovery reads folder listings
//! and manifests only; model bytes are read only by [`OcrModel::verify`].
//!
//! A folder named after an in-process engine ([`BARE_ENGINE_FOLDERS`]) directly under a root,
//! with no manifest, is a *bare* model of that engine, named after it. A program is never bare.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use sha2::Digest as _;

pub use crate::addon_manifest::MANIFEST_FILE;
use crate::addon_manifest::{AddonKind, MAX_MANIFEST_BYTES, ManifestError, OcrModelManifest, parse_manifest_bytes, to_hex};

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

/// Ceiling on models registered across all roots.
pub const MAX_MODELS: usize = 256;

/// The default search roots: [`ADDONS_FOLDER`] under each model search directory, in its order.
#[must_use]
pub fn default_roots() -> Vec<PathBuf> {
    crate::Models::search_dirs().into_iter().map(|d| d.join(ADDONS_FOLDER)).collect()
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

    /// `data`, or `program` for an add-on carrying an engine executable. A bare folder is `data`.
    #[must_use]
    pub fn kind(&self) -> AddonKind {
        self.manifest.as_ref().map_or(AddonKind::Data, |m| m.kind)
    }

    /// The program's file name, for a `program` add-on.
    #[must_use]
    pub fn program(&self) -> Option<&str> {
        self.manifest.as_ref().and_then(|m| m.program.as_deref())
    }

    /// The manifest paths [`verify`](Self::verify) checks, in manifest order.
    pub fn listed_files(&self) -> impl Iterator<Item = &str> {
        self.manifest.iter().flat_map(|m| m.files.iter().map(|f| f.file.as_str()))
    }

    /// `rel` (a manifest path, `/`-separated) under the model folder.
    #[must_use]
    pub fn file_path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.folder.clone(), |p, c| p.join(c))
    }

    /// Whether every file in `required` (relative to the folder) exists.
    #[must_use]
    pub fn has_files(&self, required: &[&str]) -> bool {
        required.iter().all(|f| self.file_path(f).is_file())
    }

    /// Check every `sha256` line of the manifest against the file on disk. Returns how many files
    /// were checked: 0 for a bare folder or a manifest without digests.
    ///
    /// # Errors
    ///
    /// [`VerifyError`] for the first file that is missing, unreadable or does not match.
    pub fn verify(&self) -> Result<usize, VerifyError> {
        let Some(manifest) = &self.manifest else {
            return Ok(0);
        };
        for digest in &manifest.files {
            let path = self.file_path(&digest.file);
            let mut file = std::fs::File::open(&path).map_err(|e| unreadable(&path, &e))?;
            check_digest(&path, &mut file, &digest.sha256)?;
        }
        Ok(manifest.files.len())
    }
}

/// Why [`OcrModel::verify`] refused a model.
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
}

fn unreadable(path: &Path, e: &std::io::Error) -> VerifyError {
    VerifyError::Unreadable { path: path.to_path_buf(), reason: e.to_string() }
}

/// Hash everything `reader` yields and compare it with `expected`; `path` only names the file in
/// the error. A caller that keeps the file open while it is used opens it itself and passes it.
///
/// # Errors
///
/// [`VerifyError::Unreadable`] on a read error, [`VerifyError::Mismatch`] when the digest differs.
pub fn check_digest(path: &Path, reader: &mut impl std::io::Read, expected: &[u8; 32]) -> Result<(), VerifyError> {
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = reader.read(&mut buf).map_err(|e| unreadable(path, &e))?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if actual == *expected {
        return Ok(());
    }
    Err(VerifyError::Mismatch { path: path.to_path_buf(), expected: to_hex(expected), actual: to_hex(&actual) })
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

/// Find every OCR model under `roots`, earlier roots first.
///
/// Each root is either itself an add-on folder (it holds a manifest) or a folder whose
/// subfolders, up to [`MAX_ADDON_DEPTH`] levels down, are searched. A folder with a manifest is a
/// model and is not descended into; a bare engine folder directly under a root is a model;
/// anything else is descended into. A folder reached twice (a root listed twice, a link cycle) is
/// walked once, by canonical path. On a duplicate name the first model found wins and a
/// [`DiscoveryNote::Shadowed`] is recorded. The ceilings stop the walk with a
/// [`DiscoveryNote::Ceiling`].
#[must_use]
pub fn discover_ocr_models(roots: &[PathBuf]) -> OcrModelDiscovery {
    let mut walk = Walk::default();
    for root in roots {
        if walk.stopped {
            break;
        }
        if !root.is_dir() {
            walk.out.notes.push(DiscoveryNote::RootMissing(root.clone()));
            continue;
        }
        if !walk.enter(root) {
            continue;
        }
        if root.join(MANIFEST_FILE).is_file() {
            walk.manifest_folder(root, root);
        } else {
            walk.children(root, root, 1);
        }
    }
    walk.out
}

#[derive(Default)]
struct Walk {
    out: OcrModelDiscovery,
    seen_dirs: HashSet<PathBuf>,
    visited: usize,
    stopped: bool,
}

impl Walk {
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

    /// The subfolders of `dir`, sorted; at most [`MAX_ENTRIES_PER_FOLDER`] entries are read.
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
            if read >= MAX_ENTRIES_PER_FOLDER {
                self.out
                    .notes
                    .push(DiscoveryNote::Ceiling { at: dir.to_path_buf(), limit: format!("{MAX_ENTRIES_PER_FOLDER} entries in one folder") });
                break;
            }
            read = read.saturating_add(1);
            if let Ok(entry) = entry {
                let path = entry.path();
                if path.is_dir() {
                    subdirs.push(path);
                }
            }
        }
        subdirs.sort();
        subdirs
    }

    fn children(&mut self, root: &Path, dir: &Path, depth: usize) {
        for sub in self.subfolders(dir) {
            if !self.enter(&sub) {
                continue;
            }
            if sub.join(MANIFEST_FILE).is_file() {
                self.manifest_folder(root, &sub);
            } else if let Some(engine) = bare_engine(&sub).filter(|_| depth == 1) {
                self.register(root, &sub, engine.to_owned(), engine.to_owned(), None);
            } else if depth < MAX_ADDON_DEPTH {
                self.children(root, &sub, depth.saturating_add(1));
            }
        }
    }

    fn manifest_folder(&mut self, root: &Path, folder: &Path) {
        let path = folder.join(MANIFEST_FILE);
        let read = std::fs::File::open(&path).and_then(|f| {
            let mut bytes = Vec::new();
            let cap = u64::try_from(MAX_MANIFEST_BYTES).unwrap_or(u64::MAX).saturating_add(1);
            f.take(cap).read_to_end(&mut bytes).map(|_| bytes)
        });
        let bytes = match read {
            Ok(b) => b,
            Err(e) => {
                self.out.notes.push(DiscoveryNote::Unreadable { path, reason: e.to_string() });
                return;
            }
        };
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
    fn a_program_is_never_bare_and_its_kind_is_reported() {
        let r = scratch();
        let r = r.path().to_path_buf();
        std::fs::create_dir_all(r.join("tesseract")).unwrap();
        addon(&r.join("tess"), "name = tess\nengine = tesseract\nkind = program\nprogram = t.exe\n");
        let found = discover_ocr_models(std::slice::from_ref(&r));
        assert_eq!(names(&found), ["tess"]);
        assert_eq!(found.models[0].kind(), AddonKind::Program);
        assert_eq!(found.models[0].program(), Some("t.exe"));
        assert_eq!(found.models[0].file_path("a/b"), r.join("tess").join("a").join("b"));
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
}
