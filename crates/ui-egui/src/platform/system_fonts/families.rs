//! The font families installed on this machine, for Preferences ▸ Appearance ▸ Interface font.
//!
//! [`scan`] walks the system's font folders ([`system_dirs`]) and lists every family that can
//! really serve as the interface font: its file parses, it has outlines egui can draw (TrueType
//! `glyf`, or `CFF`/`CFF2` in OpenType), it maps the basic Latin letters, the digits and common
//! punctuation, and it is not a symbol, dingbat, icon or colour-emoji font. It reads each file's
//! table directory and its `name`, `OS/2`, `cmap`, `head` and `post` tables only: no glyph data.
//! [`load`] then reads the files of the family's regular, medium and semibold faces, which is all
//! that is held in memory for it.
//!
//! The fonts belong to the user. They are read at runtime to draw PiDF's own interface only, never
//! embedded, copied, shipped or written into a PDF (AGENTS.md §1.4), and `PIDF_SYSTEM_FONTS=0`
//! (which `cargo xtask screenshots` sets) turns the list off. The list stays on this machine: it
//! isn't saved, logged or sent anywhere; only the family the user picks is saved, by name.
//!
//! Every file is untrusted input: sizes, counts, depth and time are bounded ([`Limits`]), tables
//! are read by offset with their lengths checked against the file, and a file that doesn't parse
//! is left out.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use skrifa::MetadataProvider as _;
use skrifa::raw::TableProvider as _;

/// What one scan may cost.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Font files looked at, at most.
    pub max_files: usize,
    /// After this long the scan stops with what it found ([`Scan::incomplete`]).
    pub budget: Duration,
    /// Larger files are left out: a font file is untrusted input.
    pub max_bytes: u64,
    /// Faces read from one collection (`.ttc`, `.otc`).
    pub max_faces: u32,
    /// Folders below a font folder, at most.
    pub max_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_files: 20_000, budget: Duration::from_secs(2), max_bytes: super::MAX_BYTES, max_faces: super::MAX_FACES, max_depth: 16 }
    }
}

/// One face of an installed family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    pub path: PathBuf,
    /// The face's index in a collection; 0 in a single-face file.
    pub index: u32,
    /// `OS/2` weight class of the default instance (400 regular, 700 bold).
    pub weight: u16,
    pub italic: bool,
}

/// An installed family: its name as the font gives it (the typographic family when there is one)
/// and its faces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Family {
    pub name: String,
    pub faces: Vec<Face>,
}

/// What [`scan`] found.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    /// Sorted by name, case ignored; each family once.
    pub families: Vec<Family>,
    /// A limit was reached: the list may be missing families.
    pub incomplete: bool,
    /// Font files looked at.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the tests"))]
    pub files: usize,
    /// The name of the thread the scan ran on (it must never be the window's).
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the tests"))]
    pub thread: Option<String>,
}

impl Scan {
    /// The family called `name`, case ignored.
    pub fn family(&self, name: &str) -> Option<&Family> {
        let name = name.to_lowercase();
        self.families.iter().find(|f| f.name.to_lowercase() == name)
    }
}

/// File extensions of the formats egui draws: TrueType and OpenType (TrueType or CFF outlines),
/// single faces and collections. WOFF, Type 1, bitmap and PCF fonts are not offered.
const EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// The characters an interface font must have: the Latin letters, the digits and the punctuation
/// PiDF's English text uses.
const PROBE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 .,:;!?'\"()[]-/&%+…";

/// Tables read from each face: names, character map, weight and style. No glyph data.
const TABLES: [[u8; 4]; 5] = [*b"OS/2", *b"cmap", *b"head", *b"name", *b"post"];
/// The largest of each table read: CJK fonts have big `cmap`s, everything else is small.
const MAX_CMAP: u32 = 16 << 20;
const MAX_NAME: u32 = 1 << 20;
const MAX_OTHER: u32 = 64 << 10;
/// More tables than any real font has.
const MAX_TABLES: u16 = 256;
/// The longest family name offered.
const MAX_NAME_CHARS: usize = 128;

/// The folders `scan` looks in on this system: fontconfig's on Linux and the BSDs, Apple's on
/// macOS, Windows' own and the user's on Windows. Empty on the web and with `PIDF_SYSTEM_FONTS=0`.
pub fn system_dirs() -> Vec<PathBuf> {
    if super::switched_off() || cfg!(target_arch = "wasm32") {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    return macos_dirs(std::env::var_os("HOME").as_deref().map(Path::new));
    #[cfg(windows)]
    return windows_dirs(
        std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    );
    #[cfg(all(unix, not(target_os = "macos"), not(target_arch = "wasm32")))]
    return unix_dirs(super::fontconfig::font_dirs(&super::fontconfig::config_path()), std::env::var_os("HOME").as_deref().map(Path::new));
    #[allow(unreachable_code, reason = "every target above returns; the web has no font folders")]
    Vec::new()
}

/// macOS: Apple's folders, the shared one and the user's.
#[cfg_attr(not(any(target_os = "macos", test)), expect(dead_code, reason = "macOS only; tested everywhere"))]
pub fn macos_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        ["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts"].iter().map(PathBuf::from).collect();
    dirs.extend(home.map(|h| h.join("Library").join("Fonts")));
    dirs
}

/// Windows: `%WINDIR%\Fonts` (or `C:\Windows\Fonts`) and the fonts installed for this user alone.
#[cfg_attr(not(any(windows, test)), expect(dead_code, reason = "Windows only; tested everywhere"))]
pub fn windows_dirs(windir: Option<&std::ffi::OsStr>, local_app_data: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut dirs = vec![windir.map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts")];
    dirs.extend(local_app_data.map(|l| PathBuf::from(l).join("Microsoft").join("Windows").join("Fonts")));
    dirs
}

/// Linux and the BSDs: the folders fontconfig is configured with, or the usual ones when its
/// configuration names none.
#[cfg_attr(not(any(all(unix, not(target_os = "macos")), test)), expect(dead_code, reason = "Linux and the BSDs only; tested everywhere"))]
pub fn unix_dirs(configured: Vec<PathBuf>, home: Option<&Path>) -> Vec<PathBuf> {
    if !configured.is_empty() {
        return configured;
    }
    let mut dirs: Vec<PathBuf> = ["/usr/share/fonts", "/usr/local/share/fonts"].iter().map(PathBuf::from).collect();
    if let Some(home) = home {
        dirs.push(home.join(".local").join("share").join("fonts"));
        dirs.push(home.join(".fonts"));
    }
    dirs
}

/// The installed families in `dirs`, within `limits`. Never panics on what it reads.
pub fn scan(dirs: &[PathBuf], limits: &Limits) -> Scan {
    let start = Instant::now();
    let deadline = start + limits.budget;
    let mut incomplete = false;
    let files = font_files(dirs, limits, deadline, &mut incomplete);
    let mut families: BTreeMap<String, Family> = BTreeMap::new();
    for path in &files {
        if Instant::now() >= deadline {
            incomplete = true;
            break;
        }
        for (name, face) in read_faces(path, limits) {
            let family = families.entry(name.to_lowercase()).or_insert_with(|| Family { name: name.clone(), faces: Vec::new() });
            if !family.faces.contains(&face) {
                family.faces.push(face);
            }
        }
    }
    Scan { families: families.into_values().collect(), incomplete, files: files.len(), thread: std::thread::current().name().map(str::to_owned) }
}

/// The font files under `dirs`: each folder once (a link that loops back is seen through), no
/// link that leads outside the font folders, at most `limits.max_depth` folders down, at most
/// `limits.max_files` files, until `deadline`.
fn font_files(dirs: &[PathBuf], limits: &Limits, deadline: Instant, incomplete: &mut bool) -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = dirs.iter().filter_map(|d| d.canonicalize().ok()).collect();
    let inside = |p: &Path| roots.iter().any(|r| p.starts_with(r));
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut pending: Vec<(PathBuf, usize)> = roots.iter().rev().map(|r| (r.clone(), 0)).collect();
    let mut files = Vec::new();
    while let Some((dir, depth)) = pending.pop() {
        if Instant::now() >= deadline {
            *incomplete = true;
            break;
        }
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        entries.sort();
        let mut below = Vec::new();
        for path in entries {
            // Links are followed only to what lies inside a font folder.
            let Ok(real) = path.canonicalize() else { continue };
            if !inside(&real) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&real) else { continue };
            if meta.is_dir() {
                if depth < limits.max_depth && !seen.contains(&real) {
                    below.push((real, depth + 1));
                }
            } else if meta.is_file() && has_font_extension(&real) {
                if files.len() >= limits.max_files {
                    *incomplete = true;
                    return files;
                }
                if !files.contains(&real) {
                    files.push(real);
                }
            }
        }
        // Depth first, in name order.
        pending.extend(below.into_iter().rev());
    }
    files
}

fn has_font_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The usable faces in the file at `path`, with their family names.
fn read_faces(path: &Path, limits: &Limits) -> Vec<(String, Face)> {
    let Ok(mut file) = File::open(path) else { return Vec::new() };
    let Ok(len) = file.metadata().map(|m| m.len()) else { return Vec::new() };
    if len > limits.max_bytes {
        return Vec::new();
    }
    let Some(head) = read_range(&mut file, len, 0, 12) else { return Vec::new() };
    let offsets: Vec<(u32, u64)> = if head.get(..4) == Some(b"ttcf") {
        let count = be32(&head, 8).unwrap_or(0).min(limits.max_faces);
        let Some(table) = read_range(&mut file, len, 12, count.saturating_mul(4)) else { return Vec::new() };
        (0..count).filter_map(|i| be32(&table, i as usize * 4).map(|o| (i, u64::from(o)))).collect()
    } else {
        vec![(0, 0)]
    };
    offsets
        .into_iter()
        .filter_map(|(index, offset)| {
            face_at(&mut file, len, offset).map(|(name, weight, italic)| (name, Face { path: path.to_owned(), index, weight, italic }))
        })
        .collect()
}

/// The face whose table directory starts at `offset`: its family name, weight and whether it is
/// italic, if it can serve as the interface font.
fn face_at(file: &mut File, len: u64, offset: u64) -> Option<(String, u16, bool)> {
    let header = read_range(file, len, offset, 12)?;
    let version = be32(&header, 0)?;
    // TrueType (1.0 or 'true') or OpenType with CFF ('OTTO').
    if ![0x0001_0000, u32::from_be_bytes(*b"true"), u32::from_be_bytes(*b"OTTO")].contains(&version) {
        return None;
    }
    let count = be16(&header, 4)?;
    if count == 0 || count > MAX_TABLES {
        return None;
    }
    let records = read_range(file, len, offset.checked_add(12)?, u32::from(count) * 16)?;
    let mut tags = Vec::with_capacity(usize::from(count));
    let mut wanted: Vec<([u8; 4], u32, u32)> = Vec::new();
    for i in 0..usize::from(count) {
        let record = records.get(i * 16..i * 16 + 16)?;
        let tag: [u8; 4] = record.get(..4)?.try_into().ok()?;
        let (at, size) = (be32(record, 8)?, be32(record, 12)?);
        tags.push(tag);
        if TABLES.contains(&tag) {
            wanted.push((tag, at, size));
        }
    }
    // Outlines egui draws; without them (bitmap or colour-bitmap-only faces) the face is left out.
    if !tags.iter().any(|t| [*b"glyf", *b"CFF ", *b"CFF2"].contains(t)) {
        return None;
    }
    let mut tables = Vec::with_capacity(wanted.len());
    for (tag, at, size) in wanted {
        let cap = match &tag {
            b"cmap" => MAX_CMAP,
            b"name" => MAX_NAME,
            _ => MAX_OTHER,
        };
        if size > cap {
            return None;
        }
        tables.push((tag, read_range(file, len, u64::from(at), size)?));
    }
    if !tables.iter().any(|(t, _)| t == b"cmap") || !tables.iter().any(|(t, _)| t == b"name") {
        return None;
    }
    let data = sfnt(version, &mut tables);
    let font = skrifa::FontRef::new(&data).ok()?;
    if symbol_font(&font) {
        return None;
    }
    let charmap = font.charmap();
    if !PROBE.chars().all(|c| charmap.map(c).is_some()) {
        return None;
    }
    let name = family_name(&font)?;
    let attributes = font.attributes();
    let weight = attributes.weight.value().round().clamp(1.0, 1000.0) as u16;
    Some((name, weight, attributes.style != skrifa::attribute::Style::Normal))
}

/// Symbol, dingbat and pictorial fonts: `OS/2` says so with the symbol character set or a
/// pictorial Panose family. (Icon and emoji fonts fail the Latin probe.)
fn symbol_font(font: &skrifa::FontRef<'_>) -> bool {
    let Ok(os2) = font.os2() else { return false };
    let symbol_charset = os2.ul_code_page_range_1().is_some_and(|r| r & (1 << 31) != 0);
    let pictorial = os2.panose_10().first() == Some(&5);
    symbol_charset || pictorial
}

/// The family's name: the typographic family (name ID 16) when there is one, the family (ID 1)
/// otherwise; in English where the font has it. Names Apple keeps for its own use (a leading dot),
/// empty, overlong or with control characters are left out.
fn family_name(font: &skrifa::FontRef<'_>) -> Option<String> {
    use skrifa::string::StringId;
    let name = [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME]
        .into_iter()
        .find_map(|id| font.localized_strings(id).english_or_first().map(|s| s.to_string()))?;
    let name = name.trim().to_owned();
    let ok = !name.is_empty() && !name.starts_with('.') && name.chars().count() <= MAX_NAME_CHARS && !name.chars().any(char::is_control);
    ok.then_some(name)
}

/// A font file holding only `tables`, sorted by tag as readers expect, so skrifa can read them.
fn sfnt(version: u32, tables: &mut [([u8; 4], Vec<u8>)]) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let count = tables.len();
    let mut out = Vec::new();
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&(count as u16).to_be_bytes());
    // searchRange, entrySelector and rangeShift, for readers that use them: the largest power of
    // two at most `count`, its log, and the rest.
    let n = (count as u16).max(1);
    let selector = 15 - n.leading_zeros() as u16;
    let range = (1u16 << selector).saturating_mul(16);
    out.extend_from_slice(&range.to_be_bytes());
    out.extend_from_slice(&selector.to_be_bytes());
    out.extend_from_slice(&n.saturating_mul(16).saturating_sub(range).to_be_bytes());
    let mut at = 12 + 16 * count;
    let mut placed = Vec::with_capacity(count);
    for (tag, data) in tables.iter() {
        placed.push((*tag, at, data.len()));
        at += data.len().next_multiple_of(4);
    }
    for (tag, offset, len) in &placed {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(*offset as u32).to_be_bytes());
        out.extend_from_slice(&(*len as u32).to_be_bytes());
    }
    for (_, data) in tables.iter() {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

/// `size` bytes at `offset` in a file of `len` bytes; `None` when they aren't all there.
fn read_range(file: &mut File, len: u64, offset: u64, size: u32) -> Option<Vec<u8>> {
    let end = offset.checked_add(u64::from(size))?;
    if end > len {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0; usize::try_from(size).ok()?];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

impl Family {
    /// The faces for the interface's regular, medium and semibold text: the upright 400 (or the
    /// upright weight nearest it), 500 (else the regular) and 600 (else 700, else the regular).
    /// Italic faces only when the family has no upright one.
    pub fn ui_faces(&self) -> Option<[&Face; 3]> {
        let upright: Vec<&Face> = self.faces.iter().filter(|f| !f.italic).collect();
        let faces = if upright.is_empty() { self.faces.iter().collect() } else { upright };
        let exact = |w: u16| faces.iter().find(|f| f.weight == w).copied();
        let regular = exact(400).or_else(|| faces.iter().min_by_key(|f| (f.weight.abs_diff(400), f.weight)).copied())?;
        let medium = exact(500).unwrap_or(regular);
        let semibold = exact(600).or_else(|| exact(700)).unwrap_or(regular);
        Some([regular, medium, semibold])
    }
}

/// Read and check the files of `faces` for egui: each file at most once, so at most three are
/// held, each within `max_bytes`, and each face parsed and probed for the interface's characters
/// before egui sees its bytes.
pub fn load(faces: [&Face; 3], max_bytes: u64) -> Result<[Arc<egui::FontData>; 3], String> {
    let mut loaded: Vec<(&Face, Arc<egui::FontData>)> = Vec::new();
    let mut out = Vec::with_capacity(3);
    for face in faces {
        if let Some((_, data)) = loaded.iter().find(|(f, _)| f.path == face.path && f.index == face.index) {
            out.push(data.clone());
            continue;
        }
        let data = Arc::new(read_face(face, max_bytes)?);
        loaded.push((face, data.clone()));
        out.push(data);
    }
    out.try_into().map_err(|_| "three faces".to_owned())
}

fn read_face(face: &Face, max_bytes: u64) -> Result<egui::FontData, String> {
    let file = face.path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let len = std::fs::metadata(&face.path).map_err(|e| format!("{file}: {e}"))?.len();
    if len > max_bytes {
        return Err(format!("{file}: larger than {} MiB", max_bytes >> 20));
    }
    let bytes = std::fs::read(&face.path).map_err(|e| format!("{file}: {e}"))?;
    let font = skrifa::FontRef::from_index(&bytes, face.index).map_err(|e| format!("{file}: {e}"))?;
    let charmap = font.charmap();
    if !PROBE.chars().all(|c| charmap.map(c).is_some()) {
        return Err(format!("{file}: missing basic Latin characters"));
    }
    let mut data = egui::FontData::from_owned(bytes);
    data.index = face.index;
    Ok(data)
}

#[cfg(test)]
mod tests;
