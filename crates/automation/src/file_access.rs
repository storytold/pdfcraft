//! The folders automation may read and write.
//!
//! `pdfcraft-cli mcp --automation-read-root <dir> --automation-write-root <dir>` confines the
//! files an agent's tools reach, with the names and wording VectorCraft uses. [`AutomationRoots`]
//! holds the two folders. Every path a tool reads is checked with [`Access::Read`] and every path
//! it writes with [`Access::Write`], in `Automation::resolve`, which all of them go through:
//!
//! - The path is made absolute against the working directory, then followed the way the file
//!   system reads it, one name at a time from the top, its links followed. A name is looked up
//!   only while the folder it is in is the root, inside it, or one of the root's own parent
//!   folders: a path that leaves those is refused before anything beyond is touched (looking up
//!   `/net/<host>` mounts it), and every such refusal reads the same, so it can't tell what exists
//!   out there. Inside the root, a name that doesn't exist yet ends the walk and the rest is taken
//!   as plain names (`..` below a missing folder is refused, and so is a link that leads nowhere).
//! - A path on another network share or in a device namespace (`\\host\share`, `\\.\pipe\x`)
//!   than the root's is refused by name, before anything is resolved: resolving it would contact
//!   the host.
//! - The result must lie inside the root, compared by whole canonical components (`/work2` isn't
//!   inside `/work`), with the drive letter compared without regard to case on Windows.
//! - Read and write access are separate: a root given alone grants only its own kind of access.
//!
//! Without roots nothing is checked. On Linux a tool opens the file it reads from the root down
//! (`Automation::open_confined`), so a link put inside the root after the check can't lead it out.
//! This doesn't cover writes, the folders searched for fonts, colour profiles and batch inputs,
//! checks of whether a file exists and how large it is, the open window's files, or macOS and
//! Windows: there a process that can change the folders after the check can still win that race. The
//! roots keep an agent to the files it was given; they don't guard against other programs on the
//! computer.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Read access or write access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// The folders automation may read and write; a root left out grants no access of its kind.
#[derive(Debug)]
pub struct AutomationRoots {
    read: Option<Root>,
    write: Option<Root>,
}

#[derive(Debug)]
struct Root {
    /// The folder made absolute, links followed: what paths are compared with.
    resolved: PathBuf,
    /// The same without Windows' `\\?\` prefix, for people.
    shown: PathBuf,
}

impl Root {
    /// The folder at `path`, which must exist.
    fn open(path: &Path, access: Access) -> Result<Self, String> {
        let kind = match access {
            Access::Read => "read",
            Access::Write => "write",
        };
        let resolved = std::fs::canonicalize(path)
            .and_then(|p| if p.is_dir() { Ok(p) } else { Err(std::io::ErrorKind::NotADirectory.into()) })
            .map_err(|e| format!("cannot open the automation {kind} root `{}`: {e}", path.display()))?;
        Ok(Self { shown: plain(resolved.clone()), resolved })
    }
}

impl AutomationRoots {
    /// The roots `read` and `write`, which must be existing folders; `None` when neither is given
    /// (nothing is confined then).
    pub fn new(read: Option<&Path>, write: Option<&Path>) -> Result<Option<Arc<Self>>, String> {
        if read.is_none() && write.is_none() {
            return Ok(None);
        }
        let read = read.map(|p| Root::open(p, Access::Read)).transpose()?;
        let write = write.map(|p| Root::open(p, Access::Write)).transpose()?;
        Ok(Some(Arc::new(Self { read, write })))
    }

    /// The read root, absolute with its links followed.
    pub fn read_root(&self) -> Option<&Path> {
        self.read.as_ref().map(|r| r.shown.as_path())
    }

    /// The write root, absolute with its links followed.
    pub fn write_root(&self) -> Option<&Path> {
        self.write.as_ref().map(|r| r.shown.as_path())
    }

    /// May the file or folder at `path` be read (or written)? `Err` says why not.
    pub fn check(&self, path: &str, access: Access) -> Result<(), String> {
        self.check_path(path, Path::new(path), access)
    }

    /// [`check`](Self::check) for a path that was already put together from `shown` (the way the
    /// caller wrote it, which is what refusals quote).
    pub fn check_path(&self, shown: &str, target: &Path, access: Access) -> Result<(), String> {
        let root = match access {
            Access::Read => self.read.as_ref(),
            Access::Write => self.write.as_ref(),
        };
        let Some(Root { resolved: folder, shown: root_shown }) = root else {
            return match access {
                Access::Read => Err(format!("automation filesystem access is not granted: read authority is absent: {shown}")),
                Access::Write => Err(format!("automation filesystem access is not granted: write authority is absent: {shown}")),
            };
        };
        match follow(shown, &absolute(shown, target)?, folder) {
            Toward::Inside => return Ok(()),
            Toward::Refused(why) => return Err(why),
            Toward::Outside => {}
        }
        let root = root_shown.display();
        match access {
            Access::Read => Err(format!("automation path rejected: outside the read root {root}: {shown}")),
            Access::Write => Err(format!("automation path rejected: outside the write root {root}: {shown}")),
        }
    }
}

/// `path` without Windows' `\\?\` prefix (which `canonicalize` adds), for people to read.
fn plain(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// `path` made absolute against the working directory, by name: nothing on disk is read.
fn absolute(shown: &str, path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("automation path rejected: path is empty".into());
    }
    // Checked as given: making `…\NUL` absolute gives the device path `\\.\NUL` on Windows.
    if cfg!(windows) && path.components().any(|c| matches!(c, Component::Normal(n) if is_device_name(&n.to_string_lossy()))) {
        return Err(format!("automation path rejected: reserved device names are not allowed: {shown}"));
    }
    std::path::absolute(path).map_err(|e| format!("automation path rejected: cannot resolve {shown}: {e}"))
}

/// Where a followed path ends up.
pub(crate) enum Toward {
    /// Inside the root, with its links followed (a missing tail taken as names).
    Inside,
    /// Anywhere else. Said the same way whatever is out there.
    Outside,
    /// Inside the root, but it can't be followed, and why.
    Refused(String),
}

/// Follow the absolute `path` the way the file system reads it, one name at a time from the top,
/// looking a name up only while the folder it is in is `root`, inside it, or one of `root`'s own
/// parent folders (all with their links followed already, so `..` means what it means to the file
/// system).
pub(crate) fn follow(shown: &str, path: &Path, root: &Path) -> Toward {
    follow_with(shown, path, root, |p| std::fs::canonicalize(p))
}

/// How many times [`follow`] looks up a name that keeps turning up between its looks.
const LOOKS: u32 = 3;

/// [`follow`], resolving each name with `canonicalize` (a test stands in for the file system).
fn follow_with(shown: &str, path: &Path, root: &Path, canonicalize: impl Fn(&Path) -> std::io::Result<PathBuf>) -> Toward {
    // Another network share or a device is refused by name, as `--root` refuses it: even looking
    // it up would contact the host (#4003).
    if foreign_share(path, root) {
        return Toward::Outside;
    }
    let near = |at: &Path| inside(at, root) || inside(root, at);
    let mut parts = path.components().peekable();
    let top: PathBuf = std::iter::from_fn(|| parts.next_if(|c| matches!(c, Component::Prefix(_) | Component::RootDir))).collect();
    let mut at = match std::fs::canonicalize(&top) {
        Ok(at) if near(&at) => at,
        _ => return Toward::Outside,
    };
    while let Some(part) = parts.next() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            Component::ParentDir => {
                at.pop();
                continue;
            }
            Component::Prefix(_) | Component::RootDir => return Toward::Outside,
        };
        let next = at.join(name);
        let mut looks = 0;
        let found = loop {
            looks += 1;
            match canonicalize(&next) {
                Ok(found) => break found,
                // Not even there yet: only inside the root does it matter why.
                Err(_) if !inside(&at, root) => return Toward::Outside,
                Err(e) => match std::fs::symlink_metadata(&next) {
                    Ok(m) if m.file_type().is_symlink() => {
                        return Toward::Refused(format!("automation path rejected: a link that leads nowhere: {shown}"));
                    }
                    // Missing a moment ago and there now, not a link: another run made it in between
                    // (concurrent batches into one new folder, #10167). Look it up again; what that
                    // finds is held to the root like any other name.
                    Ok(_) if e.kind() == std::io::ErrorKind::NotFound && looks < LOOKS => {}
                    // There, yet its real path can't be had (no permission): nothing to compare.
                    Ok(_) => return Toward::Refused(format!("automation path rejected: cannot resolve {shown}: {e}")),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if parts.any(|part| !matches!(part, Component::Normal(_) | Component::CurDir)) {
                            return Toward::Refused(format!("automation path rejected: parent traversal below a folder that doesn't exist: {shown}"));
                        }
                        return Toward::Inside;
                    }
                    Err(e) => return Toward::Refused(format!("automation path rejected: cannot resolve {shown}: {e}")),
                },
            }
        };
        if !near(&found) {
            return Toward::Outside;
        }
        at = found;
    }
    if inside(&at, root) { Toward::Inside } else { Toward::Outside }
}

/// Is `path` (resolved) `root` or inside it, component by component (the drive letter without
/// regard to case on Windows)?
fn inside(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    root.components().all(|r| path.next().is_some_and(|p| same_component(p, r)))
}

fn same_component(a: Component, b: Component) -> bool {
    use std::path::Prefix;
    if a == b {
        return true;
    }
    match (a, b) {
        (Component::Prefix(a), Component::Prefix(b)) => match (a.kind(), b.kind()) {
            (Prefix::Disk(a) | Prefix::VerbatimDisk(a), Prefix::Disk(b) | Prefix::VerbatimDisk(b)) => a.eq_ignore_ascii_case(&b),
            _ => false,
        },
        _ => false,
    }
}

/// Whether `path` names another network share or device namespace than `root` (Windows
/// `\\host\share`, `\\?\UNC\…`, `\\.\…`, `\\?\…`). Those are refused by name: even checking
/// that one exists would contact the host. Drive letters are left to the normal check.
pub(crate) fn foreign_share(path: &Path, root: &Path) -> bool {
    use std::path::Prefix;
    fn share(p: &Path) -> Option<String> {
        let Some(Component::Prefix(prefix)) = p.components().next() else { return None };
        let (kind, a, b) = match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => return None,
            Prefix::UNC(host, share) | Prefix::VerbatimUNC(host, share) => ("unc", host, share),
            Prefix::DeviceNS(name) => ("device", name, std::ffi::OsStr::new("")),
            Prefix::Verbatim(name) => ("verbatim", name, std::ffi::OsStr::new("")),
        };
        Some(format!("{kind}\\{}\\{}", a.to_string_lossy(), b.to_string_lossy()).to_lowercase())
    }
    share(path).is_some_and(|s| share(root).as_ref() != Some(&s))
}

/// A Windows device name (`CON`, `NUL`, `COM1`… also with an extension), which names no file.
fn is_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component).trim_end_matches(' ').to_ascii_uppercase();
    let numbered = |prefix: &str| stem.strip_prefix(prefix).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder holding `in` (read root), `out` (write root) and `outside`.
    fn folders(name: &str) -> (PathBuf, Arc<AutomationRoots>) {
        let base = std::env::temp_dir().join(format!("pc-file-access-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["in/sub", "out", "outside", "in2"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(base.join("in/a.pdf"), "x").unwrap();
        std::fs::write(base.join("outside/secret.pdf"), "x").unwrap();
        let roots = AutomationRoots::new(Some(&base.join("in")), Some(&base.join("out"))).unwrap().unwrap();
        (base, roots)
    }

    fn s(p: PathBuf) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn paths_inside_the_roots_pass_and_others_dont() {
        let (base, roots) = folders("inside");
        assert_eq!(roots.check(&s(base.join("in/a.pdf")), Access::Read), Ok(()));
        assert_eq!(roots.check(&s(base.join("in")), Access::Read), Ok(()), "the root itself");
        assert_eq!(roots.check(&s(base.join("in/sub/new.pdf")), Access::Read), Ok(()), "missing files are checked by their folder");
        assert_eq!(roots.check(&s(base.join("out/new/deeper/x.png")), Access::Write), Ok(()), "and by their nearest folder");
        let e = roots.check(&s(base.join("outside/secret.pdf")), Access::Read).unwrap_err();
        assert!(e.starts_with("automation path rejected: outside the read root"), "{e}");
        // Read and write access are separate.
        let e = roots.check(&s(base.join("in/a.pdf")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "{e}");
        assert!(roots.check(&s(base.join("out/x.png")), Access::Read).unwrap_err().contains("outside the read root"));
        let _ = std::fs::remove_dir_all(base);
    }

    /// #4003: another share or a device namespace is refused by name, with the same words as any
    /// other path outside the root, before anything is resolved (which would contact the host).
    #[cfg(windows)]
    #[test]
    fn other_shares_and_devices_are_refused_before_they_are_resolved() {
        let (base, roots) = folders("shares");
        for p in [
            r"\\.\pipe\pdfcraft-4003.pdf",
            r"\\?\GLOBALROOT\Device\Null",
            r"\\pdfcraft-no-such-host.invalid\share\a.pdf",
            "//pdfcraft-no-such-host.invalid/share/a.pdf",
            r"\\?\UNC\pdfcraft-no-such-host.invalid\share\a.pdf",
        ] {
            let e = roots.check(p, Access::Read).unwrap_err();
            assert!(e.starts_with("automation path rejected: outside the read root"), "{p}: {e}");
            let e = roots.check(p, Access::Write).unwrap_err();
            assert!(e.starts_with("automation path rejected: outside the write root"), "{p}: {e}");
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_sibling_with_the_same_prefix_is_outside() {
        let (base, roots) = folders("prefix");
        std::fs::write(base.join("in2/b.pdf"), "x").unwrap();
        assert!(roots.check(&s(base.join("in2/b.pdf")), Access::Read).is_err(), "in2 is not inside in");
        assert!(roots.check(&format!("{}2/c.pdf", s(base.join("in"))), Access::Read).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn parent_traversal_is_resolved_or_refused() {
        let (base, roots) = folders("dotdot");
        let sep = std::path::MAIN_SEPARATOR;
        let up = format!("{}{sep}..{sep}outside{sep}secret.pdf", s(base.join("in")));
        assert!(roots.check(&up, Access::Read).unwrap_err().contains("outside the read root"), "`..` out of the root");
        let back = format!("{}{sep}..{sep}a.pdf", s(base.join("in/sub")));
        assert_eq!(roots.check(&back, Access::Read), Ok(()), "`..` that stays inside");
        let missing = format!("{}{sep}nope{sep}..{sep}..{sep}outside{sep}x.pdf", s(base.join("out")));
        let e = roots.check(&missing, Access::Write).unwrap_err();
        // Windows resolves `..` by name first (so does opening the file there): then it's outside.
        assert!(e.contains("parent traversal below a folder that doesn't exist") || e.contains("outside the write root"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// Outside the root, the refusal comes before anything out there is looked up, so it can't
    /// tell whether a folder out there exists.
    #[test]
    fn paths_out_of_the_root_are_refused_alike_without_looking() {
        let (base, roots) = folders("follow");
        let sep = std::path::MAIN_SEPARATOR;
        let root = s(base.join("in"));
        let refusal = |p: &str| roots.check(p, Access::Read).unwrap_err().replace(p, "<path>");
        // Through a folder outside that exists, and through one that doesn't.
        let there = format!("{root}{sep}..{sep}outside{sep}..{sep}x.pdf");
        let missing = format!("{root}{sep}..{sep}nowhere{sep}..{sep}x.pdf");
        assert_eq!(refusal(&there), refusal(&missing));
        assert!(refusal(&missing).starts_with("automation path rejected: outside the read root"), "{}", refusal(&missing));
        // Out through a missing folder and back in. (Windows folds `..` by name when it makes a path
        // absolute, as it does when it opens one: that path is `in\a.pdf` there.)
        #[cfg(not(windows))]
        assert!(refusal(&format!("{root}/../nowhere/../in/a.pdf")).contains("outside the read root"));
        // A `\\?\` path is taken as written, `..` and all, so there the walk itself refuses it.
        #[cfg(windows)]
        {
            let verbatim = |rest: &str| format!(r"\\?\{root}\{rest}");
            assert_eq!(refusal(&verbatim(r"..\outside\..\x.pdf")), refusal(&verbatim(r"..\nowhere\..\x.pdf")));
            assert!(
                refusal(&verbatim(r"..\nowhere\x.pdf")).starts_with("automation path rejected: outside the read root"),
                "{}",
                refusal(&verbatim(r"..\nowhere\x.pdf"))
            );
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// The root can be named as it was given or as it resolves (`/var/…` and `/private/var/…` on
    /// macOS, where the temporary folder is reached through a link).
    #[test]
    fn a_root_may_be_named_as_given_or_as_resolved() {
        let (base, roots) = folders("given");
        let resolved = std::fs::canonicalize(base.join("in")).unwrap();
        assert_eq!(roots.check(&s(base.join("in/a.pdf")), Access::Read), Ok(()));
        assert_eq!(roots.check(&s(resolved.join("a.pdf")), Access::Read), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// A link beside the root, in one of its parent folders, is followed: to the root it leads in,
    /// anywhere else it leads out.
    #[cfg(unix)]
    #[test]
    fn links_beside_the_root_are_followed() {
        let (base, roots) = folders("beside");
        std::os::unix::fs::symlink(base.join("in"), base.join("to-in")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), base.join("to-outside")).unwrap();
        assert_eq!(roots.check(&s(base.join("to-in/a.pdf")), Access::Read), Ok(()));
        assert_eq!(roots.check(&s(base.join("to-in/sub/new.pdf")), Access::Read), Ok(()));
        assert!(roots.check(&s(base.join("to-outside/secret.pdf")), Access::Read).unwrap_err().contains("outside the read root"));
        let _ = std::fs::remove_dir_all(base);
    }

    /// Follows `out/new/page.pdf` toward the write root, where `out/new` exists but `lookup` stands
    /// in for resolving it (another run creates a folder between the two looks at it, #10167).
    fn follow_new(name: &str, lookup: impl Fn(&Path, &Path) -> std::io::Result<PathBuf>) -> Toward {
        let (base, _) = folders(name);
        std::fs::create_dir(base.join("out/new")).unwrap();
        let root = std::fs::canonicalize(base.join("out")).unwrap();
        let path = base.join("out/new/page.pdf");
        let toward = follow_with(&s(path.clone()), &path, &root, |p| if p.ends_with("new") { lookup(p, &base) } else { std::fs::canonicalize(p) });
        let _ = std::fs::remove_dir_all(base);
        toward
    }

    #[test]
    fn a_folder_another_run_just_created_is_followed() {
        let missed = std::cell::Cell::new(false);
        let late = |p: &Path, _: &Path| if missed.replace(true) { std::fs::canonicalize(p) } else { Err(std::io::ErrorKind::NotFound.into()) };
        assert!(matches!(follow_new("late", late), Toward::Inside), "a folder made between the two looks is inside");
    }

    #[test]
    fn a_folder_looked_up_again_is_still_held_to_the_root() {
        let missed = std::cell::Cell::new(false);
        let away = |_: &Path, base: &Path| {
            if missed.replace(true) { std::fs::canonicalize(base.join("outside")) } else { Err(std::io::ErrorKind::NotFound.into()) }
        };
        assert!(matches!(follow_new("away", away), Toward::Outside), "the second look leads outside the root");
    }

    #[test]
    fn a_folder_that_never_resolves_is_still_refused() {
        for kind in [std::io::ErrorKind::NotFound, std::io::ErrorKind::PermissionDenied] {
            let toward = follow_new("never", |_, _| Err(kind.into()));
            assert!(matches!(toward, Toward::Refused(ref why) if why.contains("cannot resolve")), "{kind:?}");
        }
    }

    #[test]
    fn relative_paths_resolve_against_the_working_directory() {
        let (base, roots) = folders("relative");
        // The tests' working directory is the crate's folder: not inside the roots.
        assert!(roots.check("a.pdf", Access::Read).unwrap_err().contains("outside the read root"));
        assert!(roots.check("", Access::Read).unwrap_err().contains("path is empty"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_missing_root_is_an_error_and_none_is_no_confinement() {
        let (base, _) = folders("missing");
        let e = AutomationRoots::new(Some(&base.join("nope")), None).unwrap_err();
        assert!(e.starts_with("cannot open the automation read root"), "{e}");
        let e = AutomationRoots::new(None, Some(&base.join("in/a.pdf"))).unwrap_err();
        assert!(
            e.starts_with("cannot open the automation write root")
                && e.ends_with(&std::io::Error::from(std::io::ErrorKind::NotADirectory).to_string()),
            "{e}"
        );
        assert!(AutomationRoots::new(Some(Path::new("")), None).unwrap_err().starts_with("cannot open the automation read root ``"));
        assert!(AutomationRoots::new(None, None).unwrap().is_none());
        // One root alone grants only its own access.
        let read_only = AutomationRoots::new(Some(&base.join("in")), None).unwrap().unwrap();
        let e = read_only.check(&s(base.join("in/x.pdf")), Access::Write).unwrap_err();
        assert!(e.contains("write authority is absent"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn links_are_followed_before_comparing() {
        let (base, roots) = folders("links");
        #[cfg(unix)]
        let made = |target: &Path, link: &Path| std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        let made = |target: &Path, link: &Path| {
            let made =
                if target.is_dir() { std::os::windows::fs::symlink_dir(target, link) } else { std::os::windows::fs::symlink_file(target, link) };
            made.is_ok()
        };
        #[cfg(not(any(unix, windows)))]
        let made = |_: &Path, _: &Path| false;
        // Windows needs Developer Mode or elevation to make links: nothing to test without them.
        if !made(&base.join("outside/secret.pdf"), &base.join("in/leak.pdf")) {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        assert!(roots.check(&s(base.join("in/leak.pdf")), Access::Read).unwrap_err().contains("outside the read root"), "a file link out");
        assert!(made(&base.join("outside"), &base.join("out/away")));
        let e = roots.check(&s(base.join("out/away/new.png")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "a folder link out: {e}");
        assert!(made(&base.join("outside/gone.pdf"), &base.join("out/dangling.png")));
        let e = roots.check(&s(base.join("out/dangling.png")), Access::Write).unwrap_err();
        assert!(e.contains("a link that leads nowhere"), "writing would create the file outside: {e}");
        // A link to a folder inside the root stays inside.
        assert!(made(&base.join("in/sub"), &base.join("in/alias")));
        assert_eq!(roots.check(&s(base.join("in/alias/x.pdf")), Access::Read), Ok(()));
        // A root given through a link is the folder it leads to.
        assert!(made(&base.join("in"), &base.join("in-link")));
        let linked = AutomationRoots::new(Some(&base.join("in-link")), None).unwrap().unwrap();
        assert_eq!(linked.check(&s(base.join("in/a.pdf")), Access::Read), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(windows)]
    #[test]
    fn windows_ignores_case_and_refuses_devices() {
        let (base, roots) = folders("case");
        let upper = s(base.join("IN/A.PDF"));
        assert_eq!(roots.check(&upper, Access::Read), Ok(()), "{upper}");
        assert_eq!(roots.check(&s(base.join("In/Sub/New.pdf")), Access::Read), Ok(()));
        let e = roots.check(&s(base.join("out/NUL")), Access::Write).unwrap_err();
        assert!(e.contains("reserved device names"), "{e}");
        assert!(roots.check(&s(base.join("out/com1.txt")), Access::Write).is_err());
        assert_eq!(roots.check(&s(base.join("out/console.txt")), Access::Write), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// #4003: canonical path components are compared as the file system gave them, with only the
    /// Windows drive letter matched ASCII case-insensitively, so a sibling whose name `to_lowercase`
    /// folds onto the root's (`K` U+212A → `k`) or a differently-cased canonical component is not
    /// taken as inside the root.
    #[test]
    fn canonical_components_are_compared_exactly() {
        let (base, _) = folders("canonical-exact");
        std::fs::create_dir_all(base.join("ink")).unwrap();
        let kelvin = base.join("in\u{212A}");
        std::fs::create_dir_all(&kelvin).unwrap();
        std::fs::write(kelvin.join("secret.pdf"), "x").unwrap();
        // U+212A folds to K. A case-insensitive volume stores both names as one directory, so
        // `check` would be asked to reject a path inside its own root. The component comparison
        // itself does not need that volume.
        let distinct = base.join("ink").canonicalize().ok() != kelvin.canonicalize().ok();
        if distinct {
            let roots = AutomationRoots::new(Some(&base.join("ink")), None).unwrap().unwrap();
            let e = roots.check(&s(kelvin.join("secret.pdf")), Access::Read).unwrap_err();
            assert!(e.starts_with("automation path rejected: outside the read root"), "{e}");
        }
        assert!(!inside(Path::new("/work/in\u{212A}/secret.pdf"), Path::new("/work/ink")));
        assert!(!inside(Path::new(r"\\?\C:\work\IN\a.pdf"), Path::new(r"\\?\C:\work\in")));
        #[cfg(windows)]
        {
            assert!(inside(Path::new(r"\\?\c:\work\in\a.pdf"), Path::new(r"\\?\C:\work\in")));
            assert!(inside(Path::new(r"c:\work\in\a.pdf"), Path::new(r"\\?\C:\work\in")));
            assert!(!inside(Path::new(r"\\?\D:\work\in\a.pdf"), Path::new(r"\\?\C:\work\in")));
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// Every file a tool reads or writes goes through `Automation::resolve`, which holds it to the
    /// roots. A function that reaches for the file system without resolving a path first would
    /// bypass them, so each use of `std::fs` or `File::open` must come after a `resolve` call in
    /// the same function (or be one of the helpers that only ever get a resolved path). Files are
    /// read through `open_input`: opened by path anywhere else, a resolved path leads through any
    /// link swapped in since (#1114).
    #[test]
    fn tools_do_not_touch_the_file_system_without_resolving_the_path() {
        // Helpers that are only called with a resolved path. `doc_batch` (batch.rs) resolves its
        // inputs and out_dir, walks only inside them (skipping links) and resolves every
        // discovered file again before `process` reads it or `publish` writes it. `doc_bates_multi`
        // resolves its paths before checking output collisions and using the probe helpers.
        const RESOLVED_BY_CALLER: &[&str] = &[
            "open_input",
            "open_confined",
            "open_real",
            "open_below",
            "write_atomic",
            "read_input",
            "read_input_bytes",
            "read_model",
            "read_review_sidecar",
            "process",
            "linked",
            "walk",
            "publish",
            "check_unique_outputs",
            "probe_files_for_resolved_outputs",
        ];
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut files = vec![];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|n| !n.to_string_lossy().starts_with("tests")) {
                        dirs.push(path);
                    }
                } else {
                    files.push(path);
                }
            }
        }
        let mut offenders = vec![];
        for path in files {
            if path.extension().is_none_or(|e| e != "rs")
                || path.file_name().is_some_and(|n| n == "file_access.rs" || n.to_string_lossy().starts_with("tests"))
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Inline test modules (which build their own fixtures) come last in each file. A
            // `#[cfg(test)]` on a `use` line or a `mod tests;` declaration doesn't start one.
            let code = text
                .match_indices("\n#[cfg(test)]\nmod ")
                .find(|(at, m)| text[at + m.len()..].lines().next().is_some_and(|l| l.trim_end().ends_with('{')))
                .map_or(text.as_str(), |(at, _)| &text[..at]);
            let lines: Vec<&str> = code.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                let trimmed = line.trim_start();
                // A `use` line only names a helper; the call is checked where it is made.
                if trimmed.starts_with("//")
                    || trimmed.starts_with("use ")
                    || (trimmed.starts_with("pub") && trimmed.contains(" use "))
                    || !(trimmed.contains("std::fs")
                        || trimmed.contains("fs::read")
                        || trimmed.contains("File::open")
                        || trimmed.contains("File::create")
                        || trimmed.contains("OpenOptions")
                        || trimmed.contains("read_input")
                        || trimmed.contains("open_input")
                        || trimmed.contains("open_confined"))
                {
                    continue;
                }
                let start = (0..=n).rev().find(|&i| lines[i].trim_start().contains("fn ") && lines[i].trim_start().ends_with('{')).unwrap_or(0);
                let name = lines[start].split("fn ").nth(1).and_then(|r| r.split(['(', '<']).next()).unwrap_or("");
                let unresolved = !RESOLVED_BY_CALLER.contains(&name) && !lines[start..=n].iter().any(|l| l.contains("resolve"));
                let by_path = ["File::open", "fs::read(", "fs::read_to_string("].iter().any(|read| trimmed.contains(read));
                if unresolved || (by_path && name != "open_input") {
                    offenders.push(format!("{}:{}: in `{name}`: {}", path.display(), n + 1, trimmed));
                }
            }
        }
        assert!(offenders.is_empty(), "resolve the path with `self.resolve` first, then read the file with `self.open_input`: {offenders:#?}");
    }
}
