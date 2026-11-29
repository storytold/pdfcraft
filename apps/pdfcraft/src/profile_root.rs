//! App-owned nightly profile fences; no stable fallback, migration or process environment changes.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

const PORTABLE_DATA_DIR: &str = "PdfCraftData";
const PORTABLE_MARKERS: [&str; 2] = ["portable.txt", "PdfCraft.portable"];

/// The app id of the nightly Flatpak bundle (`packaging/linux/flatpak-bundle.sh`): the one Flatpak
/// instance whose sandbox is this channel's own.
pub const NIGHTLY_FLATPAK_ID: &str = "ai.storyteller.pdfcraft.nightly";

/// The app id eframe derives stable's storage folder from.
const EFRAME_APP_ID: &str = "ai.storyteller.pdfcraft";

/// The subfolder autosave and recovery write inside a nightly profile.
pub const AUTOSAVE: &str = "autosave";

const PROFILE_FOLDERS: [&str; 5] = [AUTOSAVE, "logs", "single-instance", "dictionary", "Digital IDs"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Windows,
    Linux,
    Mac,
}

impl Platform {
    fn current() -> Result<Self, String> {
        match std::env::consts::OS {
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            "macos" => Ok(Self::Mac),
            _ => Err("nightly-v1 is not defined for this operating system".into()),
        }
    }

    fn ignores_case(self) -> bool {
        self != Self::Linux
    }
}

fn absolute(path: PathBuf, label: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("{label} must be absolute and contain no parent traversal"));
    }
    Ok(path)
}

fn required_base(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Result<PathBuf, String> {
    let value = env(key).filter(|v| !v.is_empty()).ok_or_else(|| format!("cannot establish the stable {key} boundary"))?;
    absolute(PathBuf::from(value), key)
}

fn xdg_base(env: &impl Fn(&str) -> Option<OsString>, key: &str, fallback: &str) -> Result<PathBuf, String> {
    match env(key).filter(|v| !v.is_empty()) {
        Some(value) => absolute(PathBuf::from(value), key),
        None => Ok(required_base(env, "HOME")?.join(fallback)),
    }
}

/// Resolve existing ancestors before creating anything. A dangling link or inaccessible ancestor
/// is not a missing directory that may be replaced or followed later.
fn canonical_future(path: &Path) -> Result<PathBuf, String> {
    let mut parent = path;
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(parent) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(parent.file_name().ok_or("the profile root has no existing ancestor")?.to_os_string());
                parent = parent.parent().ok_or("the profile root has no existing ancestor")?;
            }
            Err(error) => return Err(format!("cannot inspect the profile boundary: {error}")),
        }
    }
    let mut resolved = std::fs::canonicalize(parent).map_err(|e| format!("cannot resolve the profile boundary: {e}"))?;
    for part in missing.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn overlaps(a: &Path, b: &Path, platform: Platform) -> bool {
    let parts = |p: &Path| {
        p.components()
            .map(|c| {
                let value = c.as_os_str();
                match (platform.ignores_case(), value.to_str()) {
                    (true, Some(text)) => OsString::from(text.to_lowercase()),
                    _ => value.to_os_string(),
                }
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (parts(a), parts(b));
    a.starts_with(&b) || b.starts_with(&a)
}

fn installation_boundary(platform: Platform, exe: &Path) -> Result<PathBuf, String> {
    let parent = exe.parent().ok_or("cannot establish the installation boundary")?;
    if platform == Platform::Mac
        && let Some(bundle) = exe.ancestors().find(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("app")))
    {
        return Ok(bundle.to_path_buf());
    }
    Ok(parent.to_path_buf())
}

/// Every stable PdfCraft data root of this platform, plus the install folders and the running
/// install ([`installation_boundary`]).
fn forbidden_roots(platform: Platform, env: &impl Fn(&str) -> Option<OsString>, exe: &Path) -> Result<Vec<PathBuf>, String> {
    let mut roots = match platform {
        Platform::Windows => {
            let mut roots = Vec::new();
            for key in ["APPDATA", "LOCALAPPDATA"] {
                let base = required_base(env, key)?;
                roots.push(base.join("PdfCraft"));
                roots.push(base.join("PrintCraft"));
            }
            roots.push(required_base(env, "APPDATA")?.join(EFRAME_APP_ID));
            for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(base) = env(key).filter(|v| !v.is_empty()) {
                    roots.push(absolute(PathBuf::from(base), key)?.join("ArtCraft").join("PdfCraft"));
                }
            }
            roots
        }
        Platform::Linux => {
            let mut roots =
                [("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"), ("XDG_CACHE_HOME", ".cache"), ("XDG_STATE_HOME", ".local/state")]
                    .into_iter()
                    .map(|(key, fallback)| xdg_base(env, key, fallback).map(|p| p.join("pdfcraft")))
                    .collect::<Result<Vec<_>, _>>()?;
            let data = xdg_base(env, "XDG_DATA_HOME", ".local/share")?;
            roots.push(data.join("PdfCraft"));
            roots.push(data.join("PrintCraft"));
            roots.push(data.join(EFRAME_APP_ID));
            roots.extend(["/usr/bin/pdfcraft", "/usr/local/bin/pdfcraft", "/opt/pdfcraft"].map(PathBuf::from));
            roots.push(required_base(env, "HOME")?.join(".var/app/ai.storyteller.pdfcraft"));
            roots
        }
        Platform::Mac => {
            let home = required_base(env, "HOME")?;
            let library = home.join("Library");
            vec![
                library.join("Application Support/PdfCraft"),
                library.join("Application Support/PrintCraft"),
                library.join("Caches/PdfCraft"),
                library.join("Caches/ai.storyteller.pdfcraft"),
                library.join("Application Support").join(EFRAME_APP_ID),
                library.join("Preferences/PdfCraft"),
                library.join("Preferences/ai.storyteller.pdfcraft.plist"),
                library.join("Saved Application State/ai.storyteller.pdfcraft.savedState"),
                home.join("Applications/PdfCraft.app"),
                PathBuf::from("/Applications/PdfCraft.app"),
            ]
        }
    };
    roots.push(installation_boundary(platform, exe)?);
    roots.into_iter().map(|p| canonical_future(&p)).collect()
}

fn private_subdirectory(root: &Path, name: impl AsRef<Path>, label: &str) -> Result<PathBuf, String> {
    let chosen = canonical_future(&absolute(root.to_path_buf(), "the nightly profile root")?)?;
    let child = canonical_future(&chosen.join(name))?;
    if child == chosen || !child.starts_with(&chosen) {
        return Err(format!("the nightly {label} must stay inside its selected profile"));
    }
    match std::fs::symlink_metadata(&child) {
        Ok(metadata) if !metadata.file_type().is_dir() => {
            return Err(format!("the nightly {label} must be a directory, not a file or an alias"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect the nightly {label}: {error}")),
    }
    Ok(child)
}

/// Every existing entry directly in the profile (logs, settings and so on) must resolve inside it,
/// so a link there cannot point Nightly's writes at another app's data.
fn entries_stay_inside(root: &Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("cannot inspect the nightly profile: {error}")),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot inspect the nightly profile: {e}"))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path).map_err(|e| format!("cannot inspect the nightly profile: {e}"))?;
        // Settings and session state are ordinary files, not directories. Keep the existing
        // directory-boundary check for folders (including the known folder-only entries).
        let folder_only = PROFILE_FOLDERS.iter().any(|name| entry.file_name().eq_ignore_ascii_case(name));
        if metadata.is_file() && !folder_only {
            private_regular_file(&path, &metadata)?;
        } else {
            private_subdirectory(root, entry.file_name(), "profile entry")?;
        }
    }
    Ok(())
}

/// Persisted files must have their own ordinary file identity, not an alias to other data.
fn private_regular_file(path: &Path, metadata: &std::fs::Metadata) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.nlink() != 1 {
            return Err("the nightly profile file must not be shared".into());
        }
    }
    #[cfg(windows)]
    {
        use winsafe::{HFILE, co};
        let (file, _) = HFILE::CreateFile(
            path.to_str().ok_or("the nightly profile file path is not textual")?,
            co::GENERIC::default(),
            Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
            None,
            co::DISPOSITION::OPEN_EXISTING,
            co::FILE_ATTRIBUTE::NORMAL,
            Some(co::FILE_FLAG::OPEN_REPARSE_POINT),
            None,
            None,
        )
        .map_err(|e| e.to_string())?;
        let info = file.GetFileInformationByHandle().map_err(|e| e.to_string())?;
        if info.dwFileAttributes.has(co::FILE_ATTRIBUTE::REPARSE_POINT | co::FILE_ATTRIBUTE::DIRECTORY) {
            return Err("the nightly profile file must not be an alias or directory".into());
        }
        if info.nNumberOfLinks != 1 {
            return Err("the nightly profile file must not be shared".into());
        }
    }
    let _ = (path, metadata);
    Ok(())
}

/// Recognise the shared portable data namespace in both the supplied and resolved path.
fn is_portable_layout(path: &Path, platform: Platform) -> bool {
    let matches_portable_dir = |component: &std::ffi::OsStr| {
        if platform.ignores_case() { component.eq_ignore_ascii_case(PORTABLE_DATA_DIR) } else { component == PORTABLE_DATA_DIR }
    };
    if path.components().any(|component| matches_portable_dir(component.as_os_str())) {
        return true;
    }
    path.ancestors().any(|dir| PORTABLE_MARKERS.iter().any(|marker| std::fs::symlink_metadata(dir.join(marker)).is_ok()))
}

/// Exclusive writability probe inside the validated profile directory.
pub fn probe_writable(dir: &Path) -> std::io::Result<()> {
    for attempt in 0..32_u32 {
        let probe = dir.join(format!(".pdfcraft-nightly-probe-{}-{attempt}.tmp", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(file) => {
                drop(file);
                let _ = std::fs::remove_file(&probe);
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other("could not create a unique probe file in the nightly profile"))
}

/// Validate and prepare the private nightly profile root before any startup side effects.
pub fn validate(
    root: &Path,
    env: impl Fn(&str) -> Option<OsString>,
    exe: Option<&Path>,
    writable: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<PathBuf, String> {
    validate_for(Platform::current()?, root, env, exe, writable)
}

fn validate_for(
    platform: Platform,
    root: &Path,
    env: impl Fn(&str) -> Option<OsString>,
    exe: Option<&Path>,
    writable: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<PathBuf, String> {
    absolute(root.to_path_buf(), "the nightly profile root")?;
    let chosen = canonical_future(root)?;
    if let Some(configured) = env("PDFCRAFT_CONFIG_DIR").filter(|v| !v.is_empty()) {
        let configured = canonical_future(&absolute(PathBuf::from(configured), "PDFCRAFT_CONFIG_DIR")?)?;
        if !configured.starts_with(&chosen) {
            return Err("nightly-v1 cannot be combined with PDFCRAFT_CONFIG_DIR outside its own profile".into());
        }
    }
    if platform != Platform::Windows
        && let Some(id) = env("FLATPAK_ID").filter(|v| !v.is_empty())
        && id.to_string_lossy() != NIGHTLY_FLATPAK_ID
    {
        return Err("nightly-v1 cannot inherit another Flatpak app's instance; launch through the native Launcher".into());
    }
    if is_portable_layout(root, platform) || is_portable_layout(&chosen, platform) {
        return Err("the nightly root must not use a portable PdfCraft installation or its PdfCraftData settings folder".into());
    }
    let exe = absolute(exe.ok_or("cannot establish the installation boundary")?.to_path_buf(), "the executable")?;
    let forbidden = forbidden_roots(platform, &env, &exe)?;
    if forbidden.iter().any(|stable| overlaps(&chosen, stable, platform)) {
        return Err("the nightly root must not overlap stable data or an installation".into());
    }
    entries_stay_inside(&chosen)?;
    private_subdirectory(&chosen, AUTOSAVE, "recovery folder")?;
    let mut create = std::fs::DirBuilder::new();
    create.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        create.mode(0o700);
    }
    create.create(&chosen).map_err(|e| format!("cannot create the nightly profile: {e}"))?;
    let confirmed = std::fs::canonicalize(&chosen).map_err(|e| format!("cannot resolve the created nightly profile: {e}"))?;
    if confirmed != chosen || forbidden.iter().any(|stable| overlaps(&confirmed, stable, platform)) {
        return Err("the nightly profile changed while it was being validated".into());
    }
    private_subdirectory(&confirmed, AUTOSAVE, "recovery folder")?;
    entries_stay_inside(&confirmed)?;
    writable(&confirmed).map_err(|e| format!("the nightly profile is not writable: {e}"))?;
    Ok(confirmed)
}

#[cfg(test)]
mod tests {
    use super::{NIGHTLY_FLATPAK_ID, PROFILE_FOLDERS, Platform, probe_writable, validate_for};
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        env: BTreeMap<String, OsString>,
        exe: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pdfcraft-profile-root-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let root = std::fs::canonicalize(&dir).unwrap();
            let home = root.join("home");
            let appdata = root.join("roaming");
            let local = root.join("local");
            let install = root.join("install");
            for d in [&home, &appdata, &local, &install] {
                std::fs::create_dir_all(d).unwrap();
            }
            let mut env = BTreeMap::new();
            env.insert("HOME".into(), home.into_os_string());
            env.insert("APPDATA".into(), appdata.into_os_string());
            env.insert("LOCALAPPDATA".into(), local.into_os_string());
            let exe = install.join(if cfg!(windows) { "pdfcraft.exe" } else { "pdfcraft" });
            Self { root, env, exe }
        }

        fn home(&self) -> PathBuf {
            PathBuf::from(self.env.get("HOME").unwrap())
        }

        fn get(&self, key: &str) -> Option<OsString> {
            self.env.get(key).cloned()
        }

        fn check(&self, platform: Platform, candidate: &Path) -> Result<PathBuf, String> {
            validate_for(platform, candidate, |key| self.get(key), Some(&self.exe), probe_writable)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn nightly_profile_reopens_after_saving_settings_and_session_state() {
        let fixture = Fixture::new();
        for platform in [Platform::Mac, Platform::Linux, Platform::Windows] {
            let private = fixture.root.join(format!("nightly-reopen-{platform:?}"));
            assert_eq!(fixture.check(platform, &private).unwrap(), private);
            for name in ["app.ron", "config.toml", "nightly-session.lock", "nightly-session.json"] {
                std::fs::write(private.join(name), b"saved profile data").unwrap();
            }
            for name in PROFILE_FOLDERS {
                std::fs::create_dir(private.join(name)).unwrap();
            }
            assert_eq!(fixture.check(platform, &private).unwrap(), private);
            assert_eq!(std::fs::read(private.join("app.ron")).unwrap(), b"saved profile data");
            for name in PROFILE_FOLDERS {
                let path = private.join(name);
                std::fs::remove_dir(&path).unwrap();
                std::fs::write(&path, b"not a directory").unwrap();
                assert!(fixture.check(platform, &private).is_err(), "{name} must stay a directory");
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
            }
        }
    }

    #[test]
    fn stable_roots_and_portable_layouts_are_refused() {
        let fixture = Fixture::new();
        let stable_linux = fixture.home().join(".config/pdfcraft");
        assert!(fixture.check(Platform::Linux, &stable_linux).unwrap_err().contains("overlap"));
        let stable_win = PathBuf::from(fixture.env.get("APPDATA").unwrap()).join("PdfCraft");
        assert!(fixture.check(Platform::Windows, &stable_win).unwrap_err().contains("overlap"));
        assert!(fixture.check(Platform::Windows, &stable_win.with_file_name("pdfcraft")).is_err());
        let portable = fixture.root.join("portable/PdfCraftData");
        assert!(fixture.check(Platform::Linux, &portable).unwrap_err().contains("portable"));
        let valid = fixture.root.join("local/ArtCraftLauncher/nightly/profiles/pdfcraft");
        assert_eq!(fixture.check(Platform::Windows, &valid).unwrap(), valid);
    }

    #[test]
    fn config_dir_and_flatpak_are_refused_unless_owned() {
        let mut fixture = Fixture::new();
        let private = fixture.root.join("nightly-config");
        fixture.env.insert("PDFCRAFT_CONFIG_DIR".into(), fixture.root.join("custom").into_os_string());
        assert!(fixture.check(Platform::Linux, &private).unwrap_err().contains("PDFCRAFT_CONFIG_DIR"));
        fixture.env.insert("PDFCRAFT_CONFIG_DIR".into(), private.clone().into_os_string());
        assert_eq!(fixture.check(Platform::Linux, &private).unwrap(), private);
        fixture.env.remove("PDFCRAFT_CONFIG_DIR");
        fixture.env.insert("FLATPAK_ID".into(), "ai.storyteller.pdfcraft".into());
        assert!(fixture.check(Platform::Linux, &private).unwrap_err().contains("Flatpak"));
        fixture.env.insert("FLATPAK_ID".into(), NIGHTLY_FLATPAK_ID.into());
        let fp = fixture.home().join(".var/app/ai.storyteller.pdfcraft.nightly/data/pdfcraft-nightly");
        assert_eq!(fixture.check(Platform::Linux, &fp).unwrap(), fp);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_entry_inside_the_profile_is_refused_before_writes() {
        let fixture = Fixture::new();
        let outside = fixture.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let private = fixture.root.join("nightly-dangling");
        std::fs::create_dir(&private).unwrap();
        std::os::unix::fs::symlink(outside.join("missing"), private.join("logs")).unwrap();
        assert!(fixture.check(Platform::Linux, &private).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn mac_fences_bundle_and_library_and_validate_checks_writability() {
        let mut fixture = Fixture::new();
        let bundle = fixture.root.join("Apps/PdfCraft Nightly.app");
        let exe = bundle.join("Contents/MacOS/PdfCraft");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fixture.exe = exe;
        assert!(fixture.check(Platform::Mac, &bundle.join("Contents/Resources/profile")).unwrap_err().contains("overlap"));
        let mac_stable = fixture.home().join("Library/Application Support/PdfCraft");
        assert!(fixture.check(Platform::Mac, &mac_stable).unwrap_err().contains("overlap"));
        let valid = fixture.root.join("mac-private-profile");
        assert_eq!(fixture.check(Platform::Mac, &valid).unwrap(), valid);
        let unwritable = fixture.root.join("unwritable-profile");
        let err = validate_for(Platform::Linux, &unwritable, |key| fixture.get(key), Some(&fixture.exe), |_| Err(std::io::Error::other("read-only")))
            .unwrap_err();
        assert!(err.contains("not writable"));
        let via_validate = super::validate(&fixture.root.join("current-os-profile"), |key| fixture.get(key), Some(&fixture.exe), probe_writable);
        assert!(via_validate.is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn hardlinked_profile_file_is_refused() {
        let fixture = Fixture::new();
        let private = fixture.root.join("nightly-hardlink");
        assert_eq!(fixture.check(Platform::Linux, &private).unwrap(), private);
        let external = fixture.root.join("external.ron");
        std::fs::write(&external, b"shared").unwrap();
        std::fs::hard_link(&external, private.join("app.ron")).unwrap();
        assert!(fixture.check(Platform::Linux, &private).unwrap_err().contains("shared"));
    }
}
