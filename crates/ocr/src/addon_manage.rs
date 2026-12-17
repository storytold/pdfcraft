//! Installing OCR packs into a pack folder from a folder, a ZIP file or a single Tesseract
//! `.traineddata` file (for which this app writes the manifest), removing them, and the facts the
//! Manage OCR models dialog shows: a pack's size on disk and whether a folder can be written. No
//! network: new packs come from ArtCraft Launcher's OCR page or from a file the user picks.
//!
//! A pack is staged in a hidden folder inside the destination, checked (its manifest parses and
//! every file it lists matches its SHA-256), and only then renamed into place, so a half-copied
//! pack is never offered; discovery passes hidden folders over ([`crate::addons`]). A pack goes
//! into `<folder>/<name>`, the layout ArtCraft Launcher uses, so either app sees what the other
//! installed. Removing renames the pack aside first, so a removal that stops halfway leaves no
//! half a pack in the list.

use std::path::{Path, PathBuf};

use crate::addon_manifest::to_hex;
use crate::addons::{self, MANIFEST_FILE, MAX_VERIFY_BYTES, MAX_VERIFY_FILE_BYTES, OcrModel};
use crate::language_packs::Pack;

/// The extension of Tesseract language data files.
pub const TRAINEDDATA: &str = "traineddata";

/// The largest ZIP file read: it is read into memory to be checked before anything is written.
pub const MAX_ZIP_BYTES: u64 = 1 << 30;

/// The most files one pack may hold.
pub const MAX_PACK_FILES: usize = 4_096;

/// The deepest folder nesting copied from a pack, and walked when a pack is measured.
const MAX_DEPTH: usize = 8;

/// The prefix of the hidden folders a pack is staged and removed through.
const STAGING_PREFIX: &str = ".pdfcraft-";

/// A pack that was installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The pack's name (its manifest's `name`).
    pub name: String,
    /// Where it now is.
    pub folder: PathBuf,
    /// Its size on disk.
    pub bytes: u64,
    /// Whether it took the place of a pack of the same name.
    pub replaced: bool,
}

/// Why a pack was not installed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    /// A pack of the same name is already in the folder, and replacing it was not asked for.
    #[error("a pack named `{name}` is already installed in {}; remove it first, or replace it", folder.display())]
    Taken { name: String, folder: PathBuf },
    /// What was wrong with the source or the destination.
    #[error("{0}")]
    Refused(String),
}

impl From<String> for InstallError {
    fn from(why: String) -> Self {
        InstallError::Refused(why)
    }
}

/// A pack that was removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    /// The bytes freed.
    pub freed: u64,
    /// When part of it could not be deleted: why, and where what is left now is (a hidden folder,
    /// which is never read as a pack).
    pub leftover: Option<(String, PathBuf)>,
}

/// Whether `folder` can be written: `Ok` when a file can be made in it or, when it does not exist
/// yet, in the nearest folder above it that does. The error says why not.
///
/// # Errors
///
/// The folder (or the nearest existing one above it) is not a folder, or a file can't be made in it.
pub fn writable(folder: &Path) -> Result<(), String> {
    let mut at = folder;
    while std::fs::symlink_metadata(at).is_err() {
        at = at.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| format!("{} has no folder above it that exists", folder.display()))?;
    }
    if !at.is_dir() {
        return Err(format!("{} is not a folder", at.display()));
    }
    tempfile::Builder::new()
        .prefix(&format!("{STAGING_PREFIX}write-check-"))
        .tempfile_in(at)
        .map(drop)
        .map_err(|e| format!("this app can't write to {}: {e}", at.display()))
}

/// The bytes the plain files under `folder` take, without following links; a folder that can't be
/// read counts what could be. Stops past [`MAX_DEPTH`] levels.
#[must_use]
pub fn size_on_disk(folder: &Path) -> u64 {
    fn walk(dir: &Path, depth: usize, total: &mut u64) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_file() {
                *total = total.saturating_add(entry.metadata().map_or(0, |m| m.len()));
            } else if kind.is_dir() && depth < MAX_DEPTH {
                walk(&entry.path(), depth + 1, total);
            }
        }
    }
    let mut total = 0;
    walk(folder, 0, &mut total);
    total
}

/// Install the pack in `source` (a folder, or a `.zip` file) into `folder` as `folder/<name>`.
/// The source must hold exactly one pack whose manifest parses and whose listed files all match
/// their SHA-256; the pack may sit inside one or two enclosing folders. A pack of the same name
/// already there is refused unless `replace` is set, in which case it is swapped out only after
/// the new one checked. Links in a source folder and link entries in a ZIP file are refused.
///
/// # Errors
///
/// What was wrong with the source or the destination; nothing is left behind in `folder` then.
pub fn install(source: &Path, folder: &Path, replace: bool) -> Result<Installed, InstallError> {
    let meta = std::fs::symlink_metadata(source).map_err(|e| format!("{}: {e}", source.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a link; choose the folder or file itself", source.display()).into());
    }
    std::fs::create_dir_all(folder).map_err(|e| format!("can't make {}: {e}", folder.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(&format!("{STAGING_PREFIX}install-"))
        .tempdir_in(folder)
        .map_err(|e| format!("this app can't write to {}: {e}", folder.display()))?;
    let into = staging.path().join("pack");
    if meta.is_dir() {
        copy_folder(source, &into)?;
    } else if is_zip(source) {
        unzip(source, &into, meta.len())?;
    } else {
        return Err(format!("{} is neither a folder nor a .zip file", source.display()).into());
    }
    put_in_place(staging, folder, replace)
}

/// Install one Tesseract language data file (`.traineddata`, as most community models come) into
/// `folder` as a pack this app writes the manifest of: the file goes in as
/// `<code>.traineddata`, where `<code>` is `language`'s Tesseract code, because Tesseract finds a
/// language by its file name, and the manifest lists the SHA-256 computed while copying it. The
/// pack is named after the file ([`traineddata_pack_name`]). It is staged, checked and put in
/// place as [`install`] does, and a pack of the same name is replaced only when `replace` is set.
///
/// # Errors
///
/// The file is not plain, not named `.traineddata`, too large or not Tesseract language data, or
/// the destination can't be written; nothing is left behind in `folder` then.
pub fn install_traineddata(file: &Path, language: &Pack, folder: &Path, replace: bool) -> Result<Installed, InstallError> {
    let meta = std::fs::symlink_metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("{} is not a plain file", file.display()).into());
    }
    if !is_traineddata(file) {
        return Err(format!("{} is not a .{TRAINEDDATA} file", file.display()).into());
    }
    if meta.len() > MAX_VERIFY_FILE_BYTES {
        return Err(format!("{} is over the {} GiB limit for one file", file.display(), MAX_VERIFY_FILE_BYTES >> 30).into());
    }
    let name = traineddata_pack_name(file, language);
    std::fs::create_dir_all(folder).map_err(|e| format!("can't make {}: {e}", folder.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(&format!("{STAGING_PREFIX}install-"))
        .tempdir_in(folder)
        .map_err(|e| format!("this app can't write to {}: {e}", folder.display()))?;
    let into = staging.path().join("pack");
    std::fs::create_dir(&into).map_err(|e| format!("can't make {}: {e}", into.display()))?;
    let data = format!("{}.{TRAINEDDATA}", language.model);
    let digest = copy_hashing(file, &into.join(&data))?;
    let manifest = format!(
        "# Written by PdfCraft when a single .{TRAINEDDATA} file was installed.\nname = {name}\nengine = tesseract\nlabel = {}\nlanguages = {}\nsha256 = {data} {}\n",
        language.name,
        language.id,
        to_hex(&digest)
    );
    write_new(&into.join(MANIFEST_FILE), manifest.as_bytes()).map_err(|e| format!("can't write {MANIFEST_FILE}: {e}"))?;
    put_in_place(staging, folder, replace)
}

/// Whether `path` is named like Tesseract language data (`.traineddata`), which
/// [`install_traineddata`] installs.
#[must_use]
pub fn is_traineddata(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(TRAINEDDATA))
}

/// The language a `.traineddata` file's name points to, if any: the catalog language whose
/// Tesseract code is the whole name (`tam.traineddata`) or begins it before `_`, `-` or `.`
/// (`tam_v3.1.traineddata`); the longest code wins, so `aze_cyrl_new` is Azerbaijani (Cyrillic).
/// A suggestion for the user to confirm, never a check of what the file holds.
#[must_use]
pub fn language_from_file_name(path: &Path) -> Option<&'static Pack> {
    let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
    crate::language_packs::catalog()
        .iter()
        .filter(|p| stem.strip_prefix(p.model).is_some_and(|rest| rest.is_empty() || rest.starts_with(['_', '-', '.'])))
        .max_by_key(|p| p.model.len())
}

/// The name a `.traineddata` file installs as: its name without the extension, each character a
/// pack name can't hold turned into `-`, so `tam_v3.1.traineddata` is the pack `tam_v3.1` and
/// installing a newer file of the same name asks to replace it. `tesseract-<code>` when the file's
/// name leaves nothing usable.
#[must_use]
pub fn traineddata_pack_name(path: &Path, language: &Pack) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    let cleaned: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' }).collect();
    let trimmed = cleaned.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).chars().take(64).collect::<String>();
    let trimmed = trimmed.trim_end_matches(['.', '-']);
    if crate::addon_manifest::checked_name(trimmed).is_ok() && checked_folder_name(trimmed).is_ok() {
        trimmed.to_owned()
    } else {
        format!("tesseract-{}", language.model)
    }
}

/// Copy `from` into the new file `to`, refusing what isn't Tesseract language data, and return the
/// SHA-256 of the bytes written.
fn copy_hashing(from: &Path, to: &Path) -> Result<[u8; 32], String> {
    use sha2::Digest as _;
    use std::io::{Read as _, Write as _};
    let mut src = std::fs::File::open(from).map_err(|e| format!("can't read {}: {e}", from.display()))?;
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(|e| format!("can't write {}: {e}", to.display()))?;
    let mut hash = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut head = Vec::with_capacity(4);
    let mut total = 0u64;
    loop {
        let n = src.read(&mut buf).map_err(|e| format!("can't read {}: {e}", from.display()))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_VERIFY_FILE_BYTES {
            return Err(format!("{} is over the {} GiB limit for one file", from.display(), MAX_VERIFY_FILE_BYTES >> 30));
        }
        let chunk = buf.get(..n).unwrap_or_default();
        let want = 4usize.saturating_sub(head.len()).min(chunk.len());
        head.extend_from_slice(chunk.get(..want).unwrap_or_default());
        hash.update(chunk);
        out.write_all(chunk).map_err(|e| format!("can't write {}: {e}", to.display()))?;
    }
    if !looks_like_traineddata(&head, total) {
        return Err(format!("{} is not Tesseract language data", from.display()));
    }
    out.sync_all().map_err(|e| format!("can't write {}: {e}", to.display()))?;
    Ok(hash.finalize().into())
}

/// Whether a file starting with `head` and `len` bytes long can be Tesseract language data: it
/// opens with a count of its parts (1 to 1,000, in either byte order) followed by an 8-byte offset
/// for each. A cheap guard against picking the wrong file, not a full check: Tesseract reads the
/// rest when it runs.
fn looks_like_traineddata(head: &[u8], len: u64) -> bool {
    let Ok(bytes) = <[u8; 4]>::try_from(head) else { return false };
    [i32::from_le_bytes(bytes), i32::from_be_bytes(bytes)]
        .into_iter()
        .filter_map(|n| u64::try_from(n).ok())
        .any(|n| (1..=1_000).contains(&n) && len >= 4 + 8 * n)
}

/// Check the one pack staged in `staging` and rename it into `folder` under its name, swapping out
/// a pack of the same name only when `replace` is set.
fn put_in_place(staging: tempfile::TempDir, folder: &Path, replace: bool) -> Result<Installed, InstallError> {
    let model = staged_pack(staging.path())?;
    let target = folder.join(checked_folder_name(&model.name)?);
    let replaced = std::fs::symlink_metadata(&target).is_ok();
    if replaced && !replace {
        return Err(InstallError::Taken { name: model.name, folder: folder.to_path_buf() });
    }
    if replaced {
        let old = staging.path().join("old");
        std::fs::rename(&target, &old).map_err(|e| format!("can't move the installed `{}` aside: {e}", model.name))?;
        if let Err(e) = std::fs::rename(&model.folder, &target) {
            // Put the old pack back; it is still whole.
            let _ = std::fs::rename(&old, &target);
            return Err(format!("can't put the new `{}` in place: {e}", model.name).into());
        }
    } else {
        std::fs::rename(&model.folder, &target).map_err(|e| format!("can't put `{}` in place: {e}", model.name))?;
    }
    // Dropping `staging` deletes the old copy and what else the source held, best effort.
    drop(staging);
    Ok(Installed { bytes: size_on_disk(&target), name: model.name, folder: target, replaced })
}

/// The one pack staged under `dir`, checked file by file.
fn staged_pack(dir: &Path) -> Result<OcrModel, String> {
    let found = addons::discover_ocr_models(&[dir.to_path_buf()]);
    let mut packs: Vec<OcrModel> = found.models.into_iter().filter(|m| m.manifest.is_some()).collect();
    if packs.len() != 1 {
        let skipped = found.notes.iter().map(ToString::to_string).collect::<Vec<_>>();
        return Err(match packs.len() {
            0 if skipped.is_empty() => format!("it holds no OCR pack: no {MANIFEST_FILE} was found"),
            0 => format!("it holds no OCR pack that can be read: {}", skipped.join("; ")),
            n => format!("it holds {n} OCR packs; install them one at a time"),
        });
    }
    let model = packs.remove(0);
    if model.listed_files().next().is_none() {
        return Err(format!("`{}` lists no SHA-256 for its files, so they can't be checked", model.name));
    }
    model.verify().map_err(|e| format!("`{}` failed its check: {e}", model.name))?;
    Ok(model)
}

/// `name` as a folder name: refused when it could name another place or a hidden folder.
fn checked_folder_name(name: &str) -> Result<&str, String> {
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
        && !is_device_name(name);
    if ok { Ok(name) } else { Err(format!("the pack's name `{name}` can't be used as a folder name")) }
}

/// Windows device names, which no folder may take.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit())
}

fn is_zip(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Copy the plain files and folders of `from` into `to`, the manifests last; links are refused.
fn copy_folder(from: &Path, to: &Path) -> Result<(), String> {
    let mut files = Vec::new();
    list_files(from, Path::new(""), 0, &mut files)?;
    let mut total = 0u64;
    for (rel, len) in &files {
        if *len > MAX_VERIFY_FILE_BYTES {
            return Err(format!("{} is over the {} GiB limit for one file", rel.display(), MAX_VERIFY_FILE_BYTES >> 30));
        }
        total = total.saturating_add(*len);
    }
    if total > MAX_VERIFY_BYTES {
        return Err(format!("it holds more than {} GiB", MAX_VERIFY_BYTES >> 30));
    }
    files.sort_by_key(|(rel, _)| rel.file_name().is_some_and(|n| n == MANIFEST_FILE));
    for (rel, _) in files {
        let dest = to.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("can't make {}: {e}", parent.display()))?;
        }
        std::fs::copy(from.join(&rel), &dest).map_err(|e| format!("can't copy {}: {e}", rel.display()))?;
    }
    Ok(())
}

fn list_files(root: &Path, rel: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>) -> Result<(), String> {
    let dir = root.join(rel);
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("can't read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("can't read {}: {e}", dir.display()))?;
        let kind = entry.file_type().map_err(|e| format!("can't read {}: {e}", entry.path().display()))?;
        let sub = rel.join(entry.file_name());
        if kind.is_symlink() {
            return Err(format!("{} is a link; a pack holds only plain files and folders", sub.display()));
        } else if kind.is_dir() {
            if depth >= MAX_DEPTH {
                return Err(format!("{} is nested more than {MAX_DEPTH} folders deep", sub.display()));
            }
            list_files(root, &sub, depth + 1, out)?;
        } else if kind.is_file() {
            if out.len() >= MAX_PACK_FILES {
                return Err(format!("it holds more than {MAX_PACK_FILES} files"));
            }
            let len = entry.metadata().map_err(|e| format!("{}: {e}", sub.display()))?.len();
            out.push((sub, len));
        }
    }
    Ok(())
}

/// Unpack the ZIP file at `zip` (`len` bytes) into `to`, the manifests last.
fn unzip(zip: &Path, to: &Path, len: u64) -> Result<(), String> {
    if len > MAX_ZIP_BYTES {
        return Err(format!("{} is over the {} GiB limit for a ZIP file", zip.display(), MAX_ZIP_BYTES >> 30));
    }
    let bytes = std::fs::read(zip).map_err(|e| format!("can't read {}: {e}", zip.display()))?;
    let limits = craft_zip::Limits { max_entries: MAX_PACK_FILES as u64, max_total_bytes: MAX_VERIFY_BYTES };
    let bad = |e: craft_zip::Error| format!("{} is not a ZIP file this app can read: {e}", zip.display());
    let mut archive = craft_zip::Archive::open(&bytes, limits).map_err(bad)?;
    if archive.has_duplicate_names() || archive.has_overlapping_files().map_err(bad)? {
        return Err(format!("{} names a file twice or overlaps its entries", zip.display()));
    }
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let name = archive.entry_name(index).map_err(bad)?.unwrap_or_default();
        if archive.entry_is_symlink(index).map_err(bad)?.unwrap_or(false) {
            return Err(format!("{name} is a link; a pack holds only plain files and folders"));
        }
        if archive.entry_is_dir(index).map_err(bad)?.unwrap_or(false) {
            continue;
        }
        entries.push((index, safe_entry_path(&name)?));
    }
    entries.sort_by_key(|(_, rel)| rel.file_name().is_some_and(|n| n == MANIFEST_FILE));
    for (index, rel) in entries {
        let data = archive.read_index(index, MAX_VERIFY_FILE_BYTES).map_err(bad)?.unwrap_or_default();
        let dest = to.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("can't make {}: {e}", parent.display()))?;
        }
        write_new(&dest, &data).map_err(|e| format!("can't write {}: {e}", rel.display()))?;
    }
    Ok(())
}

fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)?.write_all(data)
}

/// A ZIP entry's name as a relative path inside the pack, refused when it could reach outside it.
/// `\` separates folders too: some Windows tools write it in place of `/`.
fn safe_entry_path(name: &str) -> Result<PathBuf, String> {
    let refuse = || format!("the entry `{name}` names a place outside the pack");
    if name.is_empty() || name.starts_with(['/', '\\']) || name.contains(':') {
        return Err(refuse());
    }
    let mut rel = PathBuf::new();
    for part in name.split(['/', '\\']).filter(|p| !p.is_empty()) {
        if part == "." || part == ".." || is_device_name(part) {
            return Err(refuse());
        }
        rel.push(part);
    }
    if rel.as_os_str().is_empty() { Err(refuse()) } else { Ok(rel) }
}

/// Remove the pack in `pack`, which must lie inside `folder` (a pack folder) and not be it. The
/// pack is renamed aside first, so it leaves the list at once even if deleting stops halfway.
///
/// # Errors
///
/// `pack` is a link, is not inside `folder`, or could not be moved aside (nothing was removed).
pub fn remove(pack: &Path, folder: &Path) -> Result<Removed, String> {
    let meta = std::fs::symlink_metadata(pack).map_err(|e| format!("{}: {e}", pack.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("{} is not a pack folder", pack.display()));
    }
    let inside = match (std::fs::canonicalize(pack), std::fs::canonicalize(folder)) {
        (Ok(p), Ok(f)) => p != f && p.starts_with(&f),
        _ => false,
    };
    if !inside {
        return Err(format!("{} is not inside the pack folder {}", pack.display(), folder.display()));
    }
    let bytes = size_on_disk(pack);
    let parent = pack.parent().ok_or_else(|| format!("{} has no parent folder", pack.display()))?;
    let aside = tempfile::Builder::new()
        .prefix(&format!("{STAGING_PREFIX}remove-"))
        .tempdir_in(parent)
        .map_err(|e| format!("this app can't write to {}: {e}", parent.display()))?
        .keep();
    let moved = aside.join("pack");
    if let Err(e) = std::fs::rename(pack, &moved) {
        let _ = std::fs::remove_dir(&aside);
        return Err(format!("can't remove {}: {e}", pack.display()));
    }
    match std::fs::remove_dir_all(&aside) {
        Ok(()) => Ok(Removed { freed: bytes, leftover: None }),
        Err(e) => Ok(Removed { freed: bytes.saturating_sub(size_on_disk(&aside)), leftover: Some((e.to_string(), aside)) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon_manifest::to_hex;
    use sha2::Digest as _;

    fn manifest(name: &str, files: &[(&str, &[u8])]) -> String {
        let mut m = format!("name = {name}\nengine = tesseract\n");
        for (file, data) in files {
            m.push_str(&format!("sha256 = {file} {}\n", to_hex(&sha2::Sha256::digest(data).into())));
        }
        m
    }

    fn pack_folder(at: &Path, name: &str, data: &[u8]) -> PathBuf {
        std::fs::create_dir_all(at).unwrap();
        std::fs::write(at.join("fra.traineddata"), data).unwrap();
        std::fs::write(at.join(MANIFEST_FILE), manifest(name, &[("fra.traineddata", data)])).unwrap();
        at.to_path_buf()
    }

    /// A ZIP of `entries`. The writer refuses a name that climbs out (`../x`), which is what a
    /// hostile pack holds, so such a name is written as a stand-in of the same length and put
    /// back in the finished archive: a ZIP stores names as they are, in the local and central
    /// headers, and no checksum covers them.
    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = craft_zip::Writer::new();
        let mut hostile = Vec::new();
        for (name, data) in entries {
            let written = name.replace("..", "~~");
            if written != *name {
                hostile.push((written.clone(), (*name).to_owned()));
            }
            if name.ends_with('/') {
                w.add_directory(&written).unwrap();
            } else {
                w.add(&written, data, craft_zip::Compression::Deflated).unwrap();
            }
        }
        let mut zip = w.finish().unwrap();
        for (written, name) in hostile {
            let (from, to) = (written.as_bytes(), name.as_bytes());
            let mut at = 0;
            while let Some(found) = zip.get(at..).and_then(|rest| rest.windows(from.len()).position(|w| w == from)) {
                zip.splice(at + found..at + found + from.len(), to.iter().copied());
                at += found + from.len();
            }
        }
        zip
    }

    fn listed(folder: &Path) -> Vec<String> {
        addons::discover_ocr_models(&[folder.to_path_buf()]).models.into_iter().map(|m| m.name).collect()
    }

    #[test]
    fn a_folder_pack_is_checked_then_installed_under_its_name() {
        let t = tempfile::tempdir().unwrap();
        let source = pack_folder(&t.path().join("download").join("inner"), "tess-fra", b"french");
        let dest = t.path().join("packs");
        let done = install(&t.path().join("download"), &dest, false).unwrap();
        assert_eq!(done.folder, dest.join("tess-fra"));
        assert!(done.bytes > 0 && !done.replaced);
        assert_eq!(listed(&dest), ["tess-fra"], "only the pack is left, with no staging folder listed");
        assert!(source.exists(), "the source is copied, not moved");
    }

    #[test]
    fn a_pack_whose_file_does_not_match_is_refused_and_nothing_is_left() {
        let t = tempfile::tempdir().unwrap();
        let source = pack_folder(&t.path().join("src"), "tess-fra", b"french");
        std::fs::write(source.join("fra.traineddata"), b"changed").unwrap();
        let dest = t.path().join("packs");
        let err = install(&source, &dest, false).unwrap_err().to_string();
        assert!(err.contains("failed its check"), "{err}");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0, "no staging folder or half a pack is left behind");
    }

    #[test]
    fn a_pack_of_the_same_name_is_replaced_only_when_asked() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("packs");
        install(&pack_folder(&t.path().join("one"), "tess-fra", b"old"), &dest, false).unwrap();
        let newer = pack_folder(&t.path().join("two"), "tess-fra", b"newer bytes");
        assert!(matches!(install(&newer, &dest, false), Err(InstallError::Taken { name, .. }) if name == "tess-fra"));
        assert_eq!(std::fs::read(dest.join("tess-fra").join("fra.traineddata")).unwrap(), b"old", "a refused install changes nothing");
        assert!(install(&newer, &dest, true).unwrap().replaced);
        assert_eq!(std::fs::read(dest.join("tess-fra").join("fra.traineddata")).unwrap(), b"newer bytes");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1, "the old copy is gone");
    }

    #[test]
    fn a_zip_pack_installs_and_one_reaching_outside_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let data: &[u8] = b"french";
        let m = manifest("tess-fra", &[("fra.traineddata", data)]);
        let good = t.path().join("good.zip");
        std::fs::write(&good, zip_of(&[("tess-fra/", b""), ("tess-fra/fra.traineddata", data), ("tess-fra/pdfcraft-ocr-model.txt", m.as_bytes())]))
            .unwrap();
        let dest = t.path().join("packs");
        assert_eq!(install(&good, &dest, false).unwrap().folder, dest.join("tess-fra"));
        let windows = t.path().join("windows.zip");
        std::fs::write(&windows, zip_of(&[("tess-fra\\fra.traineddata", data), ("tess-fra\\pdfcraft-ocr-model.txt", m.as_bytes())])).unwrap();
        assert!(install(&windows, &t.path().join("win"), false).is_ok(), "a ZIP written with \\ between folders installs");
        for bad in ["\\abs.traineddata", "..\\up.traineddata", "C:\\x.traineddata"] {
            assert!(safe_entry_path(bad).is_err(), "{bad}");
        }
        let evil = t.path().join("evil.zip");
        std::fs::write(&evil, zip_of(&[("../escaped.traineddata", data), ("pdfcraft-ocr-model.txt", m.as_bytes())])).unwrap();
        let err = install(&evil, &t.path().join("other"), false).unwrap_err().to_string();
        assert!(err.contains("outside the pack"), "{err}");
        assert!(!t.path().join("escaped.traineddata").exists());
    }

    #[test]
    fn a_source_with_no_pack_or_two_packs_is_refused() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("empty")).unwrap();
        assert!(install(&t.path().join("empty"), &t.path().join("p"), false).unwrap_err().to_string().contains("no OCR pack"));
        pack_folder(&t.path().join("two").join("a"), "a", b"1");
        pack_folder(&t.path().join("two").join("b"), "b", b"2");
        assert!(install(&t.path().join("two"), &t.path().join("p"), false).unwrap_err().to_string().contains("2 OCR packs"));
    }

    /// Bytes shaped like Tesseract language data: a part count, an offset per part, then `body`.
    fn traineddata(body: &[u8]) -> Vec<u8> {
        let mut out = 2i32.to_le_bytes().to_vec();
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(body);
        out
    }

    fn language(id: &str) -> &'static Pack {
        crate::language_packs::pack(id).unwrap()
    }

    #[test]
    fn a_traineddata_file_installs_as_a_pack_tesseract_reads_for_the_chosen_language() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("tam_v3.1.traineddata");
        std::fs::write(&file, traineddata(b"tamil v3.1")).unwrap();
        let dest = t.path().join("packs");
        let done = install_traineddata(&file, language("ta"), &dest, false).unwrap();
        assert_eq!(done.name, "tam_v3.1");
        assert_eq!(std::fs::read(done.folder.join("tam.traineddata")).unwrap(), traineddata(b"tamil v3.1"), "named for the language picked");
        assert_eq!(addons::verified_tessdata_dir_in(std::slice::from_ref(&dest), "tam"), Some(done.folder.clone()), "Tesseract reads it");
        assert!(file.exists(), "the picked file is copied, not moved");

        std::fs::write(&file, traineddata(b"tamil v3.2")).unwrap();
        assert!(matches!(install_traineddata(&file, language("ta"), &dest, false), Err(InstallError::Taken { .. })));
        assert!(install_traineddata(&file, language("ta"), &dest, true).unwrap().replaced);
        assert_eq!(std::fs::read(done.folder.join("tam.traineddata")).unwrap(), traineddata(b"tamil v3.2"));

        let wrong = t.path().join("notes.traineddata");
        std::fs::write(&wrong, b"just some text, not language data").unwrap();
        let err = install_traineddata(&wrong, language("ta"), &t.path().join("other"), false).unwrap_err().to_string();
        assert!(err.contains("not Tesseract language data"), "{err}");
        assert_eq!(std::fs::read_dir(t.path().join("other")).unwrap().count(), 0, "nothing is left behind");
    }

    #[test]
    fn a_traineddata_files_name_suggests_its_language_and_gives_a_safe_pack_name() {
        let lang = |n: &str| language_from_file_name(Path::new(n)).map(|p| p.id);
        assert_eq!(lang("tam_v3.1.traineddata"), Some("ta"));
        assert_eq!(lang("aze_cyrl-best.traineddata"), Some("az-Cyrl"), "the longest code wins");
        assert_eq!(lang("tamil.traineddata"), None, "a code must end at a separator");
        for file in ["tam_v3.1.traineddata", "Tamil best (2025).traineddata", "....traineddata", "nul.traineddata", "ü.traineddata"] {
            let name = traineddata_pack_name(Path::new(file), language("ta"));
            assert!(crate::addon_manifest::checked_name(&name).is_ok() && checked_folder_name(&name).is_ok(), "{file} gave {name}");
        }
        assert!(traineddata_pack_name(Path::new("Tamil best.traineddata"), language("ta")).starts_with("Tamil"), "named after the file");
    }

    #[test]
    fn a_name_that_would_be_another_place_is_refused() {
        for bad in ["..", ".hidden", "a/b", "NUL", "com1.txt", "trailing."] {
            assert!(checked_folder_name(bad).is_err(), "{bad}");
        }
        assert!(checked_folder_name("Latin v2_large").is_ok());
    }

    #[test]
    fn removing_frees_the_packs_space_and_refuses_anything_outside_the_folder() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("packs");
        let done = install(&pack_folder(&t.path().join("src"), "tess-fra", b"french"), &dest, false).unwrap();
        assert!(remove(&dest, &dest).is_err(), "the pack folder itself is not a pack");
        assert!(remove(&t.path().join("src"), &dest).is_err(), "a folder outside the pack folder is not removed");
        assert!(t.path().join("src").exists());
        let removed = remove(&done.folder, &dest).unwrap();
        assert_eq!(removed.freed, done.bytes);
        assert!(removed.leftover.is_none());
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_this_app_cannot_write_is_said_to_be_so() {
        use std::os::unix::fs::PermissionsExt as _;
        let t = tempfile::tempdir().unwrap();
        let locked = t.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let probe = writable(&locked.join("not-yet"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if std::fs::write(locked.join("root-can"), b"").is_ok() && probe.is_ok() {
            return; // running as root: every folder can be written
        }
        assert!(probe.unwrap_err().contains("can't write"));
        assert!(writable(&t.path().join("missing").join("deeper")).is_ok(), "a folder that doesn't exist yet is judged by the one above it");
    }
}
