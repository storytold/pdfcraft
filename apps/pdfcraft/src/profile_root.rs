//! App-owned nightly profile specification passed to `craft_nightly`.

use std::path::PathBuf;

use craft_nightly::AppProfileSpec;

/// The app id of the nightly Flatpak bundle (`packaging/linux/flatpak-bundle.sh`).
pub const NIGHTLY_FLATPAK_ID: &str = "ai.storyteller.pdfcraft.nightly";

/// The app id eframe derives stable's storage folder from.
const STABLE_APP_ID: &str = "ai.storyteller.pdfcraft";

/// The subfolder autosave and recovery write inside a nightly profile.
pub const AUTOSAVE: &str = "autosave";

const STABLE_DIR_NAMES: [&str; 3] = ["pdfcraft", "PdfCraft", "PrintCraft"];
const FORBIDDEN_ENV_VARS: [&str; 1] = ["PDFCRAFT_CONFIG_DIR"];
const PORTABLE_MARKERS: [&str; 3] = ["portable.txt", "PdfCraft.portable", "PdfCraftData"];
const PROFILE_FOLDERS: [&str; 5] = [AUTOSAVE, "logs", "single-instance", "dictionary", "Digital IDs"];

/// Builds PDFCraft's [`AppProfileSpec`] for `craft_nightly` validation.
pub fn spec() -> AppProfileSpec {
    AppProfileSpec {
        app_id: "pdfcraft",
        display_name: "PdfCraft",
        stable_dir_names: &STABLE_DIR_NAMES,
        stable_package_id: STABLE_APP_ID,
        nightly_package_id: NIGHTLY_FLATPAK_ID,
        profile_root_env: None,
        forbidden_env_vars: &FORBIDDEN_ENV_VARS,
        portable_markers: &PORTABLE_MARKERS,
        folder_only_entries: &PROFILE_FOLDERS,
        extra_forbidden_roots: extra_forbidden_roots(),
    }
}

fn extra_forbidden_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    #[cfg(target_os = "windows")]
    {
        for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = non_empty_abs_env(key) {
                roots.push(base.join("ArtCraft").join("PdfCraft"));
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        roots.extend(["/usr/bin/pdfcraft", "/usr/local/bin/pdfcraft", "/opt/pdfcraft"].map(PathBuf::from));
        if let Some(home) = non_empty_abs_env("HOME") {
            roots.push(home.join(".var/app/ai.storyteller.pdfcraft"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        roots.push(PathBuf::from("/Applications/PdfCraft.app"));
        if let Some(home) = non_empty_abs_env("HOME") {
            let library = home.join("Library");
            roots.push(library.join("Preferences/ai.storyteller.pdfcraft.plist"));
            roots.push(library.join("Saved Application State/ai.storyteller.pdfcraft.savedState"));
            roots.push(home.join("Applications/PdfCraft.app"));
        }
    }

    roots
}

fn non_empty_abs_env(key: &str) -> Option<PathBuf> {
    let value = std::env::var_os(key)?;
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use craft_nightly::{ProfileError, nightly_flatpak_id, validate_and_prepare_root};

    use super::{FORBIDDEN_ENV_VARS, NIGHTLY_FLATPAK_ID, PORTABLE_MARKERS, PROFILE_FOLDERS, STABLE_DIR_NAMES, spec};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pdfcraft-profile-root-{label}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let canonical = std::fs::canonicalize(&dir).unwrap();
            Self(canonical)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn spec_preserves_pdfcraft_isolation_contract() {
        let spec = spec();
        assert_eq!(spec.app_id, "pdfcraft");
        assert_eq!(spec.display_name, "PdfCraft");
        assert_eq!(spec.stable_dir_names, &STABLE_DIR_NAMES);
        assert_eq!(spec.stable_package_id, "ai.storyteller.pdfcraft");
        assert_eq!(spec.nightly_package_id, NIGHTLY_FLATPAK_ID);
        assert_eq!(nightly_flatpak_id(spec.app_id), NIGHTLY_FLATPAK_ID);
        assert_eq!(spec.profile_root_env, None);
        assert_eq!(spec.forbidden_env_vars, &FORBIDDEN_ENV_VARS);
        assert_eq!(spec.portable_markers, &PORTABLE_MARKERS);
        assert_eq!(spec.folder_only_entries, &PROFILE_FOLDERS);
    }

    #[test]
    fn failed_profile_preparation_does_not_start_with_stable() {
        let dir = TempDir::new("file-root");
        let root = dir.0.join("not-a-directory");
        std::fs::write(&root, b"an ordinary file").unwrap();
        let argv = craft_nightly::launch_arguments(&root, &[]);
        let result = crate::launch_profile::prepare(craft_nightly::BuildFlavor::NightlyV1, argv);
        assert!(matches!(result, Err(ProfileError::NotADirectory(_))));
        assert_eq!(std::fs::read(&root).unwrap(), b"an ordinary file");
    }

    #[test]
    fn nightly_profile_reopens_after_saving_settings_and_session_state() {
        let dir = TempDir::new("reopen");
        let private = dir.0.join("nightly-reopen");
        let spec = spec();
        assert_eq!(validate_and_prepare_root(&private, &spec).unwrap(), private);
        for name in ["app.ron", "config.toml", "nightly-session.lock", "nightly-session.json"] {
            std::fs::write(private.join(name), b"saved profile data").unwrap();
        }
        for name in PROFILE_FOLDERS {
            std::fs::create_dir(private.join(name)).unwrap();
        }
        assert_eq!(validate_and_prepare_root(&private, &spec).unwrap(), private);
        assert_eq!(std::fs::read(private.join("app.ron")).unwrap(), b"saved profile data");
        for name in PROFILE_FOLDERS {
            let path = private.join(name);
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, b"not a directory").unwrap();
            assert!(
                matches!(validate_and_prepare_root(&private, &spec), Err(ProfileError::ExpectedDirectoryEntry(_))),
                "{name} must stay a directory"
            );
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
    }

    #[test]
    fn extra_forbidden_root_overlap_is_refused() {
        let dir = TempDir::new("overlap");
        let forbidden = dir.0.join("stable-install");
        std::fs::create_dir_all(&forbidden).unwrap();
        let mut spec = spec();
        spec.extra_forbidden_roots.push(forbidden.clone());
        assert!(matches!(validate_and_prepare_root(&forbidden, &spec), Err(ProfileError::ForbiddenRootOverlap { .. })));
        assert!(matches!(validate_and_prepare_root(&forbidden.join("child"), &spec), Err(ProfileError::ForbiddenRootOverlap { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_entry_inside_the_profile_is_refused_before_writes() {
        let dir = TempDir::new("dangling");
        let outside = dir.0.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let private = dir.0.join("nightly-dangling");
        std::fs::create_dir(&private).unwrap();
        std::os::unix::fs::symlink(outside.join("missing"), private.join("logs")).unwrap();
        assert!(matches!(validate_and_prepare_root(&private, &spec()), Err(ProfileError::SymlinkEntry(_))));
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn hardlinked_profile_file_is_refused() {
        let dir = TempDir::new("hardlink");
        let private = dir.0.join("nightly-hardlink");
        let spec = spec();
        assert_eq!(validate_and_prepare_root(&private, &spec).unwrap(), private);
        let external = dir.0.join("external.ron");
        std::fs::write(&external, b"shared").unwrap();
        std::fs::hard_link(&external, private.join("app.ron")).unwrap();
        assert!(matches!(validate_and_prepare_root(&private, &spec), Err(ProfileError::HardlinkedEntry { .. })));
    }
}
