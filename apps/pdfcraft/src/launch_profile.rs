//! Nightly-v1 bootstrap backed by `craft_nightly`. Selected before logging, updates, fonts or
//! saved state. Stable launches retain their original arguments and directory policy.

use std::ffi::OsString;

use craft_nightly::{BuildFlavor, Launch, Profile, ProfileError, StartupOptions};

use crate::profile_root;

/// Returns the active process profile, defaulting to [`Profile::Stable`] before initialization.
pub fn current() -> &'static Profile {
    craft_nightly::current().unwrap_or(&Profile::Stable)
}

/// Parses startup arguments for `flavor`, validates and prepares the isolated profile root for
/// nightly builds (self-isolating into [`craft_nightly::canonical_profile_root`] on direct
/// launch), and installs the process-wide profile.
pub fn prepare(flavor: BuildFlavor, args: impl IntoIterator<Item = OsString>) -> Result<Launch, ProfileError> {
    let spec = profile_root::spec();
    craft_nightly::prepare_launch(flavor, &spec, args, &StartupOptions::new())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    use craft_nightly::launch_arguments;
    use craft_nightly::{BuildFlavor, NIGHTLY_V1_CONTRACT, Profile, ProfileError, StartupOptions, canonical_profile_root, parse_startup};

    use crate::profile_root;

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    struct TempProfileDir(PathBuf);

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    impl TempProfileDir {
        fn new(label: &str) -> Self {
            #[cfg(unix)]
            let base = std::fs::canonicalize(std::path::Path::new("/tmp")).unwrap_or_else(|_| PathBuf::from("/tmp"));
            #[cfg(windows)]
            let base = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
            let dir = base.join(format!("pc-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    impl Drop for TempProfileDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn absolute() -> &'static str {
        if cfg!(windows) { r"C:\NightlyData\profiles\pdfcraft" } else { "/nightly-data/profiles/pdfcraft" }
    }

    fn nightly() -> Vec<OsString> {
        args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--"])
    }

    /// What [`super::prepare`] returns for `argv`, without installing the profile process-wide.
    /// `cargo test` runs every unit test of the binary in one process, and an installed nightly
    /// profile would make the stable icon, app id and title tests that run after it see nightly.
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    fn prepare_without_installing(argv: Vec<OsString>) -> Result<craft_nightly::Launch, ProfileError> {
        let spec = profile_root::spec();
        let mut launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new())?;
        if let Profile::NightlyV1(root) = &launch.profile {
            launch.profile = Profile::NightlyV1(craft_nightly::validate_and_prepare_root(root, &spec)?);
        }
        Ok(launch)
    }

    #[test]
    fn stable_arguments_and_directory_policy_are_unchanged() {
        let spec = profile_root::spec();
        for argv in [args(&[]), args(&["--new-window", "a.pdf"]), args(&["--", "--launch-profile", "file.pdf"])] {
            let launch = parse_startup(BuildFlavor::Stable, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert_eq!(launch.profile, Profile::Stable);
            assert_eq!(launch.passthrough_args, argv);
            assert!(launch.leading_flags.is_empty());
            assert!(!launch.has_launcher_separator());
        }
    }

    #[test]
    fn stable_build_refuses_nightly_launch_flags() {
        let spec = profile_root::spec();
        let err = parse_startup(BuildFlavor::Stable, &spec, nightly(), &StartupOptions::new()).unwrap_err();
        assert!(matches!(err, ProfileError::NightlyFlagsInStableBuild));
    }

    #[test]
    fn direct_nightly_launch_self_isolates_into_canonical_profile_root() {
        let spec = profile_root::spec();
        let expected_root = canonical_profile_root("pdfcraft").unwrap();
        for argv in [args(&[]), args(&["document.pdf"]), args(&["--two-paged", "document.pdf"])] {
            let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert_eq!(launch.profile, Profile::NightlyV1(expected_root.clone()));
            assert_eq!(launch.passthrough_args, argv);
        }
    }

    #[test]
    fn explicit_launcher_arguments_override_root_and_preserve_file_names() {
        let spec = profile_root::spec();
        let mut argv = nightly();
        argv.extend(args(&["--profile-root", "document with spaces.pdf"]));
        let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(PathBuf::from(absolute())));
        assert_eq!(launch.passthrough_args, args(&["--profile-root", "document with spaces.pdf"]));
    }

    #[test]
    fn malformed_nightly_launch_flags_are_refused() {
        let spec = profile_root::spec();
        for argv in [
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT]),
            args(&["--profile-root", absolute()]),
            args(&["--launch-profile", "future-v2", "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", "", "--"]),
            args(&["--new-window", "--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--"]),
        ] {
            assert!(parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).is_err());
        }
    }

    #[test]
    fn nightly_version_queries_are_recognized_for_direct_and_launcher_invocations() {
        let spec = profile_root::spec();
        for argv in [
            args(&["--version"]),
            args(&["-V"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--version"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "-V"]),
            args(&["--profile-root", absolute(), "--launch-profile", NIGHTLY_V1_CONTRACT, "--version"]),
        ] {
            let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert!(launch.is_version_query(), "{argv:?}");
        }
        // After the launcher's `--`, an argument is a file name, also one spelled like the flag.
        for name in ["--version", "-V"] {
            let argv = args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--", name]);
            let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert!(!launch.is_version_query(), "{argv:?}");
            assert_eq!(launch.passthrough_args, args(&[name]));
        }
        for argv in [args(&[]), args(&["--help"]), args(&["--version", "--version"])] {
            let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert!(!launch.is_version_query(), "{argv:?}");
        }
    }

    // A successful prepare permanently installs the nightly profile for this process. Keep it
    // out of the test process that also exercises the stable title, icon and launch identity.
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    fn run_socket_test_in_child(name: &str) -> bool {
        const CHILD: &str = "PDFCRAFT_TEST_NIGHTLY_SOCKET";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            return false;
        }
        let status =
            std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name, "--nocapture"]).env(CHILD, name).status().unwrap();
        assert!(status.success(), "isolated nightly profile test exited with {status}");
        true
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_nightly_profile_accepts_existing_single_instance_socket() {
        use std::os::unix::net::UnixListener;

        if run_socket_test_in_child("launch_profile::tests::linux_nightly_profile_accepts_existing_single_instance_socket") {
            return;
        }
        let tmp = TempProfileDir::new("si");
        let profile = tmp.0.join("p");
        let single_instance = profile.join("single-instance");
        std::fs::create_dir_all(&single_instance).unwrap();
        let expected_root = std::fs::canonicalize(&profile).unwrap();

        let sock_path = single_instance.join("instance.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        // Live listener socket already present inside <profile>/single-instance/.
        let live_launch = prepare_without_installing(launch_arguments(&profile, &args(&["doc.pdf"]))).unwrap();
        assert_eq!(live_launch.profile, Profile::NightlyV1(expected_root.clone()));
        assert_eq!(live_launch.passthrough_args, args(&["doc.pdf"]));

        // Leftover/stale socket remaining after the previous instance exits.
        drop(listener);
        assert!(std::fs::symlink_metadata(&sock_path).is_ok(), "stale socket remains on disk");
        let stale_launch = prepare_without_installing(launch_arguments(&profile, &args(&["after-exit.pdf"]))).unwrap();
        assert_eq!(stale_launch.profile, Profile::NightlyV1(expected_root));
        assert_eq!(stale_launch.passthrough_args, args(&["after-exit.pdf"]));
    }

    #[cfg(windows)]
    #[test]
    fn windows_nightly_profile_accepts_existing_single_instance_socket() {
        if run_socket_test_in_child("launch_profile::tests::windows_nightly_profile_accepts_existing_single_instance_socket") {
            return;
        }
        let tmp = TempProfileDir::new("si");
        let profile = tmp.0.join("p");
        let single_instance = profile.join("single-instance");
        std::fs::create_dir_all(&single_instance).unwrap();
        let expected_root = std::fs::canonicalize(&profile).unwrap();

        let sock_path = single_instance.join("instance-s1.sock");
        let listener = uds_windows::UnixListener::bind(&sock_path).unwrap();

        // Live AF_UNIX listener socket already present inside <profile>\single-instance\.
        let live_launch = prepare_without_installing(launch_arguments(&profile, &args(&["doc.pdf"]))).unwrap();
        assert_eq!(live_launch.profile, Profile::NightlyV1(expected_root.clone()));
        assert_eq!(live_launch.passthrough_args, args(&["doc.pdf"]));

        // Leftover/stale socket remaining after the previous instance exits.
        drop(listener);
        assert!(std::fs::symlink_metadata(&sock_path).is_ok(), "stale socket remains on disk");
        let stale_launch = prepare_without_installing(launch_arguments(&profile, &args(&["after-exit.pdf"]))).unwrap();
        assert_eq!(stale_launch.profile, Profile::NightlyV1(expected_root));
        assert_eq!(stale_launch.passthrough_args, args(&["after-exit.pdf"]));
    }
}
