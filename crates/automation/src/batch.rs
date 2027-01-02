//! One-shot folder jobs shared by CLI and MCP. Discovery finishes before any output is made.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use pdfcraft_engine::{CopyOf, Session, ocr, optimize};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, failed};

const MAX_ENTRIES: usize = 10_000;
const MAX_DEPTH: usize = 64;
const MAX_INPUT: u64 = 512 * 1024 * 1024;
const HOT_FOLDER_SETTLE: Duration = Duration::from_secs(5);

type FileStamp = (SystemTime, u64);

fn file_stamp(path: &Path) -> Result<FileStamp> {
    let metadata = path.symlink_metadata().map_err(failed)?;
    if linked(&metadata) || !metadata.is_file() {
        return Err(failed("hot folder input must still be a regular file"));
    }
    Ok((metadata.modified().map_err(failed)?, metadata.len()))
}

/// The complete source filename is the job key: `scan.png` and `scan.pdf` are separate jobs.
fn hot_folder_target(out: &Path, relative: &Path) -> Result<PathBuf> {
    let input = relative.file_name().and_then(std::ffi::OsStr::to_str).ok_or_else(|| failed("input name is not UTF-8"))?;
    let name = format!("{input}.pdf");
    let dir = out.join(relative.parent().ok_or_else(|| failed("input has no parent"))?);
    let target = crate::paths::child(&dir, &name);
    // Replacing characters would merge distinct jobs, for example scan:1 and scan_1.
    if target.file_name().and_then(std::ffi::OsStr::to_str) != Some(name.as_str()) {
        return Err(failed("rename the hot folder input to remove separators, colons or control characters"));
    }
    Ok(target)
}

struct Recipe<'a> {
    steps: Vec<&'a str>,
    images: optimize::ImageSettings,
    mono: optimize::MonoSettings,
    ocr: ocr::OcrSettings,
    /// The calling session's JavaScript preference, carried into each file's own session.
    javascript: bool,
}

impl<'a> Recipe<'a> {
    /// Read and validate `doc_batch`'s steps and settings, taking the JavaScript preference from
    /// `auto`'s session.
    fn parse(auto: &Automation, args: &'a Args) -> Result<Self> {
        let steps = args.strs("steps")?;
        if steps.is_empty() || steps.len() > 3 {
            return Err(Args::wrong("steps", "one to three unique steps: convert, ocr, optimize"));
        }
        let mut seen = HashSet::new();
        for (i, step) in steps.iter().enumerate() {
            if !matches!(*step, "convert" | "ocr" | "optimize") || !seen.insert(*step) || (*step == "convert" && i != 0) {
                return Err(Args::wrong("steps", "unique convert/ocr/optimize steps, with convert first when present"));
            }
        }
        for (keys, step) in [(&["ppi", "quality"][..], "optimize"), (&["dpi", "language", "skip_text_pages"][..], "ocr")] {
            if !steps.contains(&step) && keys.iter().any(|k| args.get(k).is_some()) {
                return Err(failed(format!("{} settings need the {step} step", keys.join("/"))));
            }
        }
        let mut images = optimize::ImageSettings::REDUCE;
        let mut mono = optimize::MonoSettings::REDUCE;
        if let Some(ppi) = args.opt_num("ppi")? {
            if !(9.0..=1600.0).contains(&ppi) {
                return Err(Args::wrong("ppi", "9 to 1600"));
            }
            images.target_ppi = ppi;
            images.above_ppi = ppi * 1.5;
            // Black-and-white images keep Reduce File Size's higher resolution, at which text
            // stays legible, and are never taken below a higher `ppi` asked for.
            mono.target_ppi = mono.target_ppi.max(ppi);
            mono.above_ppi = mono.target_ppi * 1.5;
        }
        if let Some(q) = args.opt_int("quality")? {
            if !(1..=100).contains(&q) {
                return Err(Args::wrong("quality", "1 to 100"));
            }
            images.compression = optimize::Compression::Jpeg(q as u8);
        }
        if args.opt_num("dpi")?.is_some_and(|dpi| !(72.0..=600.0).contains(&dpi)) {
            return Err(Args::wrong("dpi", "72 to 600"));
        }
        Ok(Self { steps, images, mono, ocr: auto.ocr_settings(args)?, javascript: auto.session.javascript() })
    }

    fn accepts(&self, path: &Path) -> bool {
        let extension = path.extension().and_then(std::ffi::OsStr::to_str).unwrap_or("").to_ascii_lowercase();
        extension == "pdf" || (self.steps.contains(&"convert") && pdfcraft_engine::CONVERTIBLE.contains(&extension.as_str()))
    }

    /// Run the recipe's steps on the file at `path` in a fresh session; returns the output bytes
    /// and a report entry per step.
    fn process(&self, path: &Path) -> Result<(Arc<Vec<u8>>, Vec<Value>)> {
        // A fresh session per file bounds retained document state and never touches caller tabs.
        // It keeps the caller's JavaScript preference, set before any open runs open-time scripts.
        let mut session = Session::new();
        session.set_javascript(self.javascript);
        let mut input = Vec::new();
        std::fs::File::open(path).map_err(failed)?.take(MAX_INPUT + 1).read_to_end(&mut input).map_err(failed)?;
        if input.len() as u64 > MAX_INPUT {
            return Err(failed("input exceeds 512 MiB"));
        }
        let name = path.file_name().and_then(std::ffi::OsStr::to_str).ok_or_else(|| failed("input name is not UTF-8"))?;
        let mut bytes = Arc::new(input);
        let mut log = Vec::new();
        for step in &self.steps {
            let before = bytes.len();
            match *step {
                "convert" => bytes = session.convert_to_pdf(name, &bytes).map_err(|e| failed(format!("convert: {e}")))?.1,
                "ocr" => {
                    let recognizers = ocr::recognizers(&self.ocr).map_err(|e| failed(format!("ocr: {e}")))?;
                    let result = ocr::recognize_file(name, bytes, None, self.ocr.clone(), &recognizers, self.javascript, |_, _| true)
                        .map_err(|e| failed(format!("ocr: {e}")))?;
                    log.push(
                        json!({"step":"ocr","words":result.words(),"skipped_pages":result.pages.iter().filter(|p| p.skipped.is_some()).count()}),
                    );
                    bytes = result.bytes;
                    continue;
                }
                "optimize" => {
                    let id = session.open(name, None, bytes.clone(), None).map_err(|e| failed(format!("optimize: {e}")))?;
                    let settings = optimize::Settings { color: self.images, gray: self.images, mono: self.mono, ..Default::default() };
                    let (candidate, _, check) = session.optimized_candidate(id, &settings, &[]).map_err(|e| failed(format!("optimize: {e}")))?;
                    session.close(id);
                    // A copy that isn't smaller is dropped and the file goes on as it was; one that
                    // is smaller replaces it only if it reopens.
                    if candidate.len() < bytes.len() {
                        check.check(&candidate, CopyOf::Optimize).map_err(|e| failed(format!("optimize: {e}")))?;
                        bytes = candidate;
                    }
                }
                _ => return Err(failed("unknown batch step")),
            }
            log.push(json!({"step":step,"bytes_before":before,"bytes_after":bytes.len()}));
        }
        Ok((bytes, log))
    }
}

// Windows junctions are reparse points too; do not descend into them as ordinary folders.
fn linked(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Canonicalize the existing ancestor, including when the requested output does not exist yet.
fn absolute(path: &Path) -> Result<PathBuf> {
    absolute_with(path, Path::exists)
}

/// [`absolute`], asking `exists` whether a link resolves. One `symlink_metadata` decides each
/// step: asking `exists` first and the link second let a folder that another run created in
/// between pass for a broken link, so concurrent batches into one new `out_dir` failed (#6893).
fn absolute_with(path: &Path, exists: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    let mut ancestor = path;
    let mut tail = Vec::new();
    loop {
        match ancestor.symlink_metadata() {
            Ok(metadata) if !linked(&metadata) || exists(ancestor) => break,
            Ok(_) => return Err(failed("broken link in batch path")),
            Err(_) => {}
        }
        tail.push(ancestor.file_name().ok_or_else(|| failed("invalid batch path"))?);
        ancestor = ancestor.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    }
    let mut path = ancestor.canonicalize().map_err(failed)?;
    path.extend(tail.iter().rev());
    crate::lexical(&path).ok_or_else(|| failed("invalid batch path"))
}

struct Discovery {
    files: BTreeMap<PathBuf, PathBuf>,
    skipped: Vec<Value>,
    seen: HashSet<PathBuf>,
    visited: usize,
}

impl Discovery {
    fn walk(&mut self, path: &Path, relative: &Path, out: &Path, recursive: bool, depth: usize) -> Result<()> {
        self.visited += 1;
        if self.visited > MAX_ENTRIES || depth > MAX_DEPTH {
            return Err(failed("batch discovery exceeds 10000 entries or 64 folder levels"));
        }
        if depth > 0 && path.starts_with(out) {
            return Ok(());
        }
        let metadata = path.symlink_metadata().map_err(|e| failed(format!("{}: {e}", path.display())))?;
        if linked(&metadata) || (!metadata.is_file() && !metadata.is_dir()) {
            self.skipped.push(json!({"path":path.to_string_lossy(),"status":"skipped","reason":"link or special file"}));
        } else if (metadata.is_file() || depth == 0 || recursive) && self.seen.insert(path.to_path_buf()) {
            if metadata.is_file() {
                self.files.insert(path.to_path_buf(), relative.to_path_buf());
            } else if depth == 0 || recursive {
                // Bound the list before sorting it; never collect an unbounded folder listing.
                let mut entries = Vec::new();
                for entry in std::fs::read_dir(path).map_err(failed)? {
                    if entries.len() >= MAX_ENTRIES.saturating_sub(self.visited) {
                        return Err(failed("batch discovery exceeds 10000 entries"));
                    }
                    entries.push(entry.map_err(failed)?.path());
                }
                entries.sort();
                for child in entries {
                    let name = child.file_name().ok_or_else(|| failed("entry has no name"))?;
                    self.walk(&child, &relative.join(name), out, recursive, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}

enum HotFolderCandidate {
    Skip { reason: &'static str, output: PathBuf },
    Ready { target: PathBuf, stamp: FileStamp },
}

impl Automation {
    fn hot_folder_stamp(&self, path: &Path) -> Result<FileStamp> {
        let resolved = self.resolve(path.to_str().ok_or_else(|| failed("input path is not UTF-8"))?, false)?;
        if absolute(&resolved)? != path {
            return Err(failed("hot folder input changed after discovery"));
        }
        file_stamp(path)
    }

    fn resolve_hot_folder_output(&self, target: &Path) -> Result<PathBuf> {
        let resolved = self.resolve(target.to_str().ok_or_else(|| failed("output path is not UTF-8"))?, true)?;
        if absolute(&resolved)? != target {
            return Err(failed("hot folder output must not follow a link"));
        }
        Ok(resolved)
    }

    fn publish_hot_folder(&self, path: &Path, target: &Path, stamp: FileStamp, bytes: &[u8], on_stage: impl FnOnce()) -> Result<Option<PathBuf>> {
        let target = self.resolve_hot_folder_output(target)?;
        let dir = target.parent().ok_or_else(|| failed("output has no parent"))?;
        std::fs::create_dir_all(dir).map_err(failed)?;
        let temp = stage_output(dir, bytes)?;
        on_stage();
        let target = self.resolve_hot_folder_output(&target)?;
        if self.hot_folder_stamp(path)? != stamp {
            return Err(failed("hot folder input changed during staging; retry on the next pass"));
        }
        match temp.persist_noclobber(&target) {
            Ok(_) => Ok(Some(target)),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(failed(e.error)),
        }
    }

    fn hot_folder_candidate(&self, path: &Path, out: &Path, relative: &Path) -> Result<HotFolderCandidate> {
        let target = hot_folder_target(out, relative)?;
        let target = self.resolve_hot_folder_output(&target)?;
        match target.symlink_metadata() {
            Ok(meta) if !linked(&meta) && meta.is_file() => {
                return Ok(HotFolderCandidate::Skip { reason: "output already exists", output: target });
            }
            Ok(_) => return Err(failed("hot folder output is occupied by a link or non-file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(e)),
        }
        let stamp = self.hot_folder_stamp(path)?;
        if stamp.0.elapsed().map_or(true, |age| age < HOT_FOLDER_SETTLE) {
            return Ok(HotFolderCandidate::Skip { reason: "input is still settling", output: target });
        }
        Ok(HotFolderCandidate::Ready { target, stamp })
    }

    pub(crate) fn doc_batch(&self, args: &Args) -> Result<Value> {
        let mut recipe = Recipe::parse(self, args)?;
        let hot_folder = args.opt_bool("hot_folder")?.unwrap_or(false);
        if hot_folder {
            // Incoming documents are unattended. Do not execute their open-time scripts.
            recipe.javascript = false;
        }
        let recursive = args.opt_bool("recursive")?.unwrap_or(false);
        let stop = args.opt_bool("stop_on_error")?.unwrap_or(false);
        let dry_run = args.opt_bool("dry_run")?.unwrap_or(false);
        let paths = args.strs("paths")?;
        if paths.is_empty() || paths.len() > 1000 {
            return Err(Args::wrong("paths", "1 to 1000 files or folders"));
        }
        if hot_folder && paths.len() != 1 {
            return Err(Args::wrong("paths", "one input directory in hot-folder mode"));
        }
        let out = absolute(&self.resolve(args.str("out_dir")?, true)?)?;
        let mut roots = Vec::new();
        for path in paths {
            let resolved = self.resolve(path, false)?;
            let original = self.root.as_ref().map_or_else(|| PathBuf::from(path), |root| root.join(path));
            if linked(&original.symlink_metadata().map_err(failed)?) {
                return Err(failed("input roots must be regular files or folders, not links"));
            }
            let real = absolute(&resolved)?;
            if real.is_dir() && real.starts_with(&out) {
                return Err(failed("out_dir must not contain an input folder or equal it"));
            }
            if hot_folder && (!real.is_dir() || out.starts_with(&real)) {
                return Err(failed("hot-folder mode needs one input directory with a separate, non-overlapping out_dir"));
            }
            roots.push(real);
        }
        let mut discovery = Discovery { files: BTreeMap::new(), skipped: Vec::new(), seen: HashSet::new(), visited: 0 };
        for root in roots {
            let relative = if root.is_dir() { PathBuf::new() } else { PathBuf::from(root.file_name().ok_or_else(|| failed("input has no name"))?) };
            discovery.walk(&root, &relative, &out, recursive, 0)?;
        }
        let mut files = discovery.skipped;
        let (mut completed, mut failed_count) = (0, 0);
        let mut stopped = false;
        let mut planned_outputs: HashSet<PathBuf> = HashSet::new();
        for (path, relative) in discovery.files {
            if stopped || !recipe.accepts(&path) {
                files.push(json!({"path":path.to_string_lossy(),"status":"skipped","reason":if stopped {"stopped after error"} else {"unsupported input extension"}}));
                continue;
            }
            let hot_input = if hot_folder {
                let ready = self.hot_folder_candidate(&path, &out, &relative);
                match ready {
                    Ok(HotFolderCandidate::Skip { reason, output }) => {
                        files.push(json!({"path":path.to_string_lossy(),"status":"skipped","reason":reason,"output":output.to_string_lossy()}));
                        continue;
                    }
                    Ok(HotFolderCandidate::Ready { target, stamp }) => Some((target, stamp)),
                    Err(e) => {
                        failed_count += 1;
                        files.push(json!({"path":path.to_string_lossy(),"status":"error","error":e.to_string()}));
                        stopped = stop;
                        continue;
                    }
                }
            } else {
                None
            };
            if dry_run {
                if let Some((target, _)) = &hot_input {
                    files.push(json!({"path":path.to_string_lossy(),"status":"planned","output":target.to_string_lossy().replace('\\', "/"),"steps":recipe.steps}));
                    continue;
                }
                let planned: Result<PathBuf> = (|| {
                    let target = out.join(&relative).with_extension("pdf");
                    let target = self.resolve(target.to_str().ok_or_else(|| failed("output path is not UTF-8"))?, true)?;
                    if !target.starts_with(&out) {
                        return Err(failed("output path leaves out_dir"));
                    }
                    let dir = target.parent().ok_or_else(|| failed("output has no parent"))?;
                    let stem = target.file_stem().ok_or_else(|| failed("output has no stem"))?.to_string_lossy().into_owned();
                    for n in 1..=10_000 {
                        let candidate = if n == 1 { target.clone() } else { dir.join(format!("{stem} ({n}).pdf")) };
                        if candidate.symlink_metadata().is_ok() || planned_outputs.contains(&candidate) {
                            continue;
                        }
                        planned_outputs.insert(candidate.clone());
                        return Ok(candidate);
                    }
                    Err(failed("all 10000 output names are occupied"))
                })();
                match planned {
                    Ok(target) => files.push(json!({"path":path.to_string_lossy(),"status":"planned","output":target.to_string_lossy().replace('\\', "/"),"steps":recipe.steps})),
                    Err(e) => {
                        failed_count += 1;
                        files.push(json!({"path":path.to_string_lossy(),"status":"error","error":e.to_string()}));
                        stopped = stop;
                    }
                }
                continue;
            }
            // Recheck confinement and links before reading a discovered file.
            let result: Result<_> = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let current = self.resolve(path.to_str().ok_or_else(|| failed("input path is not UTF-8"))?, false)?;
                if linked(&path.symlink_metadata().map_err(failed)?) || absolute(&current)? != path {
                    return Err(failed("input path changed after discovery"));
                }
                if let Some((target, expected)) = &hot_input {
                    if file_stamp(&current)? != *expected {
                        return Err(failed("hot folder input changed before processing; retry on the next pass"));
                    }
                    let processed = recipe.process(&current);
                    if self.hot_folder_stamp(&path)? != *expected {
                        return Err(failed("hot folder input changed during processing; retry on the next pass"));
                    }
                    let (bytes, log) = processed?;
                    return match self.publish_hot_folder(&path, target, *expected, &bytes, || {})? {
                        Some(target) => Ok(Some((target, bytes.len(), log))),
                        None => Ok(None),
                    };
                }
                let (bytes, log) = recipe.process(&current)?;
                let target = out.join(relative).with_extension("pdf");
                let target = self.resolve(target.to_str().ok_or_else(|| failed("output path is not UTF-8"))?, true)?;
                if !target.starts_with(&out) {
                    return Err(failed("output path leaves out_dir"));
                }
                let output = publish(&target, &bytes)?;
                Ok(Some((output, bytes.len(), log)))
            }))
            .unwrap_or_else(|_| Err(failed("batch conversion panicked; no output was published")));
            match result {
                Ok(None) => {
                    let mut record = json!({"path":path.to_string_lossy(),"status":"skipped","reason":"output already exists"});
                    if let Some((target, _)) = &hot_input {
                        record["output"] = json!(target.to_string_lossy());
                    }
                    files.push(record);
                }
                Ok(Some((output, bytes, steps))) => {
                    completed += 1;
                    files.push(json!({"path":path.to_string_lossy(),"status":"ok","output":output.to_string_lossy(),"bytes":bytes,"steps":steps}));
                }
                Err(e) => {
                    failed_count += 1;
                    let mut record = json!({"path":path.to_string_lossy(),"status":"error","error":e.to_string()});
                    if let Some((target, _)) = &hot_input {
                        record["output"] = json!(target.to_string_lossy());
                    }
                    files.push(record);
                    stopped = stop;
                }
            }
        }
        let skipped = files.iter().filter(|file| file["status"] == "skipped").count();
        let escape = |text: &str| text.replace('\\', "\\\\").replace('\r', "\\r").replace('\n', "\\n");
        let mut lines = Vec::new();
        for f in &files {
            let (Some(path), Some(status)) = (f.get("path").and_then(|v| v.as_str()), f.get("status").and_then(|v| v.as_str())) else {
                continue;
            };
            let path = escape(path);
            match status {
                "error" => lines.push(format!("{path}: error: {}", escape(f.get("error").and_then(|v| v.as_str()).unwrap_or("")))),
                "skipped" => lines.push(format!("{path}: skipped: {}", escape(f.get("reason").and_then(|v| v.as_str()).unwrap_or("")))),
                "ok" => {
                    let output = escape(f.get("output").and_then(|v| v.as_str()).unwrap_or(""));
                    let steps = f.get("steps").map(|v| escape(&v.to_string())).unwrap_or_default();
                    lines.push(format!("{path}: ok: output: {output} steps: {steps}"));
                }
                "planned" => {
                    let output = escape(f.get("output").and_then(|v| v.as_str()).unwrap_or(""));
                    let steps = f.get("steps").map(|v| escape(&v.to_string())).unwrap_or_default();
                    lines.push(format!("{path}: planned: output: {output} steps: {steps}"));
                }
                _ => lines.push(path),
            }
        }
        lines.push(format!("completed: {completed}, failed: {failed_count}, skipped: {skipped}"));
        let log = lines.join("\n");
        Ok(json!({"dry_run":dry_run,"completed":completed,"failed":failed_count,"skipped":skipped,"stopped":stopped,"files":files,"log":log}))
    }
}

impl Automation {
    /// Resolve `path` through this instance's configured root confinement.
    ///
    /// This is the same resolver used for tool paths, so callers such as the CLI's `--log`
    /// handling cannot bypass `--root` by writing directly.
    pub fn resolve_path(&self, path: &str, write: bool) -> Result<PathBuf> {
        self.resolve(path, write)
    }
}

fn stage_output(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    temp.write_all(bytes).map_err(failed)?;
    temp.as_file().sync_all().map_err(failed)?;
    Ok(temp)
}

/// Publish atomically without replacing any existing name, even if another writer wins a race.
pub(crate) fn publish(target: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let dir = target.parent().ok_or_else(|| failed("output has no parent"))?;
    let stem = target.file_stem().ok_or_else(|| failed("output has no stem"))?.to_string_lossy();
    let candidates = std::iter::once(target.to_path_buf()).chain((2..=10_000).map(|n| dir.join(format!("{stem} ({n}).pdf"))));
    std::fs::create_dir_all(dir).map_err(failed)?;
    publish_first(dir, candidates, bytes)?.ok_or_else(|| failed("all 10000 output names are occupied"))
}

/// Writes `bytes` atomically to the first of `candidates` (each in `dir`, which exists) that is
/// free when it is written, never replacing an entry, one another writer makes in between
/// included: a taken name moves on to the next. `None` when every candidate is taken.
pub(crate) fn publish_first(dir: &Path, candidates: impl IntoIterator<Item = PathBuf>, bytes: &[u8]) -> Result<Option<PathBuf>> {
    persist_first(&tempfile::Builder::new(), dir, candidates, bytes)
}

/// [`publish_first`] with the builder that makes the staging file, which decides the permissions
/// the published file has.
fn persist_first(
    staging: &tempfile::Builder<'_, '_>,
    dir: &Path,
    candidates: impl IntoIterator<Item = PathBuf>,
    bytes: &[u8],
) -> Result<Option<PathBuf>> {
    let mut temp = staging.tempfile_in(dir).map_err(failed)?;
    temp.write_all(bytes).map_err(failed)?;
    temp.as_file().sync_all().map_err(failed)?;
    for candidate in candidates {
        match temp.persist_noclobber(&candidate) {
            Ok(_) => return Ok(Some(candidate)),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists || candidate.symlink_metadata().is_ok() => temp = e.file,
            Err(e) => return Err(failed(e.error)),
        }
    }
    Ok(None)
}

/// [`publish_first`] with the normal permissions of a new file. A link counts as a taken name,
/// one that leads nowhere included: it is never written through.
pub(crate) fn write_new_first(dir: &Path, candidates: impl IntoIterator<Item = PathBuf>, bytes: &[u8]) -> Result<Option<PathBuf>> {
    let staging = tempfile::Builder::new();
    // The mode `File::create` asks for, narrowed by the umask, instead of a staging file's 0600.
    #[cfg(unix)]
    let staging = {
        use std::os::unix::fs::PermissionsExt;
        let mut staging = staging;
        staging.permissions(PermissionsExt::from_mode(0o666));
        staging
    };
    persist_first(&staging, dir, candidates, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name another writer takes after it was found free, right before the write, is not
    /// replaced, and the new file has the normal permissions, not the private ones of a staging
    /// file (#9427).
    #[test]
    fn a_new_output_keeps_normal_permissions_and_never_replaces_a_name_taken_in_between() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("a.pdf"), dir.path().join("a (2).pdf"));
        let candidates = [first.clone(), second.clone()].into_iter().inspect(|p| {
            if *p == first {
                std::fs::write(p, b"theirs").unwrap();
            }
        });
        assert_eq!(write_new_first(dir.path(), candidates, b"mine").unwrap(), Some(second.clone()));
        assert_eq!(std::fs::read(&first).unwrap(), b"theirs");
        assert_eq!(std::fs::read(&second).unwrap(), b"mine");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let plain = dir.path().join("plain");
            std::fs::write(&plain, b"x").unwrap();
            // The same mode a plain `File::create` gives under this umask.
            assert_eq!(
                std::fs::metadata(&second).unwrap().permissions().mode() & 0o777,
                std::fs::metadata(&plain).unwrap().permissions().mode() & 0o777
            );
            // A link that leads nowhere keeps its name, and nothing is made where it points.
            let (link, away, next) = (dir.path().join("b.pdf"), dir.path().join("away.pdf"), dir.path().join("b (2).pdf"));
            std::os::unix::fs::symlink(&away, &link).unwrap();
            assert_eq!(write_new_first(dir.path(), [link, next.clone()], b"mine").unwrap(), Some(next));
            assert!(!away.exists());
        }
    }

    #[test]
    fn discovery_limits_fail_before_reading_another_entry() {
        let mut discovery = Discovery { files: BTreeMap::new(), skipped: Vec::new(), seen: HashSet::new(), visited: MAX_ENTRIES };
        assert!(discovery.walk(Path::new("absent"), Path::new(""), Path::new("output"), true, 0).unwrap_err().to_string().contains("10000"));
        discovery.visited = 0;
        assert!(discovery.walk(Path::new("absent"), Path::new(""), Path::new("output"), true, MAX_DEPTH + 1).unwrap_err().to_string().contains("64"));
    }

    /// A name another writer takes after it was found free, right before the write, is not
    /// replaced: the output goes to the next name (#9427).
    #[test]
    fn a_name_taken_in_between_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("a.pdf"), dir.path().join("a (2).pdf"));
        // The other writer makes `a.pdf` just as it is handed out.
        let candidates = [first.clone(), second.clone()].into_iter().inspect(|p| {
            if *p == first {
                std::fs::write(p, b"theirs").unwrap();
            }
        });
        assert_eq!(publish_first(dir.path(), candidates, b"mine").unwrap(), Some(second.clone()));
        assert_eq!(std::fs::read(&first).unwrap(), b"theirs");
        assert_eq!(std::fs::read(&second).unwrap(), b"mine");
    }

    #[test]
    fn doc_batch_dry_run_lists_outputs_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("input")).unwrap();
        let pdf = Session::new().create_from_text("Doc", "Hello").unwrap();
        std::fs::write(dir.path().join("input/a.pdf"), &*pdf).unwrap();
        let auto = Automation::new().with_root(dir.path()).unwrap();
        let report = auto.doc_batch(&Args(&json!({"paths":["input"],"steps":["optimize"],"out_dir":"out","dry_run":true}))).unwrap();
        assert_eq!(report["dry_run"], true, "{report}");
        assert_eq!(report["completed"], 0, "{report}");
        assert_eq!(report["failed"], 0, "{report}");
        assert_eq!(report["files"][0]["status"], "planned", "{report}");
        assert!(report["files"][0]["output"].as_str().unwrap().ends_with("out/a.pdf"), "{report}");
        assert!(!dir.path().join("out").exists());
    }

    /// #6893: `out` is created by another run just after this one was told it was missing.
    #[test]
    fn a_folder_another_run_just_created_is_not_a_broken_link() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let not_there_yet = |p: &Path| p != out && p.exists();
        let resolved = absolute_with(&out.join("page.pdf"), not_there_yet).unwrap();
        assert_eq!(resolved, dir.path().canonicalize().unwrap().join("out").join("page.pdf"));
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_still_a_broken_link() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(dir.path().join("missing"), dir.path().join("out")).unwrap();
        let err = absolute(&dir.path().join("out/page.pdf")).unwrap_err();
        assert!(err.to_string().contains("broken link"), "{err}");
    }

    #[test]
    fn batch_log_names_failed_file_step_and_reason() {
        let recipe = Recipe {
            steps: vec!["optimize"],
            images: optimize::ImageSettings::REDUCE,
            mono: optimize::MonoSettings::REDUCE,
            ocr: ocr::OcrSettings::default(),
            javascript: false,
        };

        let input_dir = tempfile::tempdir().expect("input dir");
        let out_dir = tempfile::tempdir().expect("out dir");
        let input = input_dir.path().join("broken.pdf");
        std::fs::write(&input, b"broken").expect("broken input");
        let input_str = input.to_str().expect("input path is UTF-8");
        let out_str = out_dir.path().to_str().expect("out path is UTF-8");

        let process_result = recipe.process(&input);
        let process_error = match process_result {
            Ok(_) => String::new(),
            Err(error) => error.to_string(),
        };
        assert!(process_error.contains("optimize"), "step error should name the failed step: {process_error}");

        let automation = Automation::new();
        let args_value = json!({"steps":["optimize"],"paths":[input_str],"out_dir":out_str});
        let args = Args(&args_value);
        let result = automation.doc_batch(&args).expect("batch should return a report even when a file fails");
        let Some(log) = result.get("log").and_then(|value| value.as_str()) else {
            panic!("batch result should carry a plain-text per-file log: {result}");
        };
        assert!(log.contains("broken.pdf"), "log should name the failed file: {log}");
        assert!(log.contains("optimize"), "log should name the failed step: {log}");
        assert!(log.contains(&process_error), "log should give the failure reason: {log}");
    }
    #[test]
    fn batch_log_reports_success_error_and_escaped_paths() {
        let pdf_bytes = Session::new().create_from_text("Original", "Original text").expect("pdf fixture").as_ref().clone();

        let input_dir = tempfile::tempdir().expect("input dir");
        let out_dir = tempfile::tempdir().expect("out dir");
        let good = input_dir.path().join("good.pdf");
        std::fs::write(&good, &pdf_bytes).expect("good input");
        let good_str = good.to_str().expect("input path is UTF-8");
        let out_str = out_dir.path().to_str().expect("out path is UTF-8");
        let automation = Automation::new();
        let args_value = json!({"steps":["optimize"],"paths":[good_str],"out_dir":out_str});
        let args = Args(&args_value);
        let result = automation.doc_batch(&args).expect("batch should succeed for a valid pdf");
        let Some(log) = result.get("log").and_then(|value| value.as_str()) else {
            panic!("batch result should carry a plain-text per-file log: {result}");
        };
        let published = out_dir.path().join("good.pdf").canonicalize().expect("published output");
        let published = published.to_str().expect("published path is UTF-8");
        let out_escaped = published.replace('\\', "\\\\").replace('\r', "\\r").replace('\n', "\\n");
        assert!(log.contains(&format!(": ok: output: {out_escaped} steps:")), "log should name the published output: {log}");
        assert!(log.contains("optimize"), "log should report the successful step result: {log}");
        assert!(log.contains("ok"), "log should mark the successful file: {log}");
        let lower = log.to_ascii_lowercase();
        assert!(lower.contains("completed"), "log should report final completed count: {log}");
        assert!(lower.contains("failed"), "log should report final failed count: {log}");
        assert!(lower.contains("skipped"), "log should report final skipped count: {log}");

        let broken = input_dir.path().join("broken.pdf");
        std::fs::write(&broken, b"broken").expect("broken input");
        let broken_str = broken.to_str().expect("input path is UTF-8");
        let args_value = json!({"steps":["optimize"],"paths":[broken_str],"out_dir":out_str});
        let args = Args(&args_value);
        let result = automation.doc_batch(&args).expect("batch should return a report even when a file fails");
        let Some(log) = result.get("log").and_then(|value| value.as_str()) else {
            panic!("batch result should carry a plain-text per-file log: {result}");
        };
        assert!(log.contains("error"), "log should explicitly mark the failed file as an error: {log}");

        // Newlines are valid in POSIX filenames but Windows rejects control
        // characters in filenames, so the escaped-path check only runs there.
        if cfg!(unix) {
            let escaped = input_dir.path().join("a\nb.pdf");
            std::fs::write(&escaped, b"broken").expect("escaped input");
            let escaped_str = escaped.to_str().expect("input path is UTF-8");
            // A literal backslash followed by n must not log the same as a newline.
            let literal = input_dir.path().join(r"a\nb.pdf");
            std::fs::write(&literal, b"broken").expect("literal backslash input");
            let literal_str = literal.to_str().expect("input path is UTF-8");
            let args_value = json!({"steps":["optimize"],"paths":[escaped_str, literal_str],"out_dir":out_str});
            let args = Args(&args_value);
            let result = automation.doc_batch(&args).expect("batch should return a report for a newline path");
            let Some(log) = result.get("log").and_then(|value| value.as_str()) else {
                panic!("batch result should carry a plain-text per-file log: {result}");
            };
            assert!(log.contains(r"a\nb.pdf: error"), "log should escape newlines in paths: {log}");
            assert!(log.contains(r"a\\nb.pdf: error"), "log should escape a literal backslash: {log}");
            assert!(!log.contains("a\nb.pdf"), "log should not contain a raw newline in a path: {log}");
        }
    }

    #[test]
    fn hot_folder_rejects_publication_when_input_changes_during_staging() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("in")).unwrap();
        let input = dir.path().join("in/scan.txt");
        std::fs::write(&input, "v1").unwrap();
        let auto = Automation::new().with_root(dir.path()).unwrap();
        let path = absolute(&input).unwrap();
        let out = absolute(&dir.path().join("out")).unwrap();
        let target = out.join("scan.txt.pdf");
        let stamp = auto.hot_folder_stamp(&path).unwrap();

        let err = auto
            .publish_hot_folder(&path, &target, stamp, b"stale pdf", || {
                std::fs::write(&path, "updated v2 content").unwrap();
            })
            .unwrap_err();
        assert!(err.to_string().contains("changed during staging"), "unexpected error: {err}");
        assert!(!target.exists(), "stale output must not be published");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "staging file must be removed on error");

        let updated_stamp = auto.hot_folder_stamp(&path).unwrap();
        let published = auto.publish_hot_folder(&path, &target, updated_stamp, b"fresh pdf", || {}).unwrap();
        assert_eq!(published, Some(target.clone()));
        assert_eq!(std::fs::read(&target).unwrap(), b"fresh pdf");
    }
}
