use crate::{Status, Worker};
use std::{
    ffi::OsString,
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(target_os = "macos")]
const DEFINITION: &str = "/Library/LaunchDaemons/ai.storyteller.pdfcraft.hot-folder.plist";
#[cfg(not(target_os = "macos"))]
const DEFINITION: &str = "/etc/systemd/system/pdfcraft-hot-folder.service";

fn command(program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program).args(args).output().map_err(|e| format!("Could not run {program}: {e}"))
}
fn checked(program: &str, args: &[&str]) -> Result<(), String> {
    let output = command(program, args)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("{program} failed. Administrator permission may be required: {}", String::from_utf8_lossy(&output.stderr).trim()))
    }
}

fn account_uid(account: &str) -> Result<u32, String> {
    crate::definitions::account(account)?;
    let output = command("/usr/bin/id", &["-u", account])?;
    let uid = String::from_utf8_lossy(&output.stdout).trim().parse::<u32>().map_err(|_| "The service account does not exist")?;
    if !output.status.success() || uid == 0 {
        return Err("The service must run under an existing non-root account".into());
    }
    Ok(uid)
}

fn contents(executable: &Path, config: &Path, account: &str) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        crate::definitions::launchd(crate::path_text(executable)?, crate::path_text(config)?, account)
    }
    #[cfg(not(target_os = "macos"))]
    {
        crate::definitions::systemd(crate::path_text(executable)?, crate::path_text(config)?, account)
    }
}

fn read_definition() -> Result<Option<String>, String> {
    match std::fs::symlink_metadata(DEFINITION) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
        Ok(meta) => {
            if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.len() > 16384 {
                return Err("The service definition must be a root-owned file, not writable by other accounts".into());
            }
            std::fs::read_to_string(DEFINITION).map(Some).map_err(|e| e.to_string())
        }
    }
}

fn registered_account(text: &str) -> Result<&str, String> {
    #[cfg(target_os = "macos")]
    let value = text.split_once("<key>UserName</key><string>").and_then(|(_, tail)| tail.split_once("</string>")).map(|(value, _)| value);
    #[cfg(not(target_os = "macos"))]
    let value = text.lines().find_map(|line| line.strip_prefix("User="));
    value.ok_or_else(|| "The installed service definition is not managed by PdfCraft".into())
}

pub fn status(executable: &Path, config: &Path) -> Result<Status, String> {
    let Some(text) = read_definition()? else {
        return Ok(Status::absent());
    };
    let account = registered_account(&text)?;
    let executable = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    if text != contents(&executable, config, account)? {
        return Err("The installed service uses a different executable or task file, or has been edited externally".into());
    }
    #[cfg(target_os = "macos")]
    let (enabled, running) = {
        let disabled = command("/bin/launchctl", &["print-disabled", "system"])?;
        if !disabled.status.success() {
            return Err("Could not read launchd startup state".into());
        }
        let enabled = crate::definitions::launchd_enabled(&String::from_utf8_lossy(&disabled.stdout))?;
        let state = command("/bin/launchctl", &["print", &format!("system/{}", crate::UNIX_LABEL)])?;
        (enabled, state.status.success() && crate::definitions::launchd_running(&String::from_utf8_lossy(&state.stdout)))
    };
    #[cfg(not(target_os = "macos"))]
    let (enabled, running) = {
        let enabled = command("/usr/bin/systemctl", &["is-enabled", "pdfcraft-hot-folder.service"])?;
        let running = command("/usr/bin/systemctl", &["is-active", "pdfcraft-hot-folder.service"])?;
        (enabled.status.success(), running.status.success())
    };
    Ok(Status { installed: true, enabled, running, account: account.into() })
}

pub fn set_enabled(enabled: bool, _: &Path, _: &Path) -> Result<(), String> {
    change_startup(enabled)
}
fn change_startup(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        checked("/bin/launchctl", &[if enabled { "enable" } else { "disable" }, &format!("system/{}", crate::UNIX_LABEL)])
    }
    #[cfg(not(target_os = "macos"))]
    {
        checked("/usr/bin/systemctl", &[if enabled { "enable" } else { "disable" }, "pdfcraft-hot-folder.service"])
    }
}
pub fn start() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let loaded = command("/bin/launchctl", &["print", &format!("system/{}", crate::UNIX_LABEL)])?;
        if loaded.status.success() {
            if crate::definitions::launchd_running(&String::from_utf8_lossy(&loaded.stdout)) {
                return Ok(());
            }
            checked("/bin/launchctl", &["kickstart", &format!("system/{}", crate::UNIX_LABEL)])
        } else {
            checked("/bin/launchctl", &["bootstrap", "system", DEFINITION])
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        checked("/usr/bin/systemctl", &["start", "pdfcraft-hot-folder.service"])
    }
}
pub fn stop() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if !command("/bin/launchctl", &["print", &format!("system/{}", crate::UNIX_LABEL)])?.status.success() {
            return Ok(());
        }
        checked("/bin/launchctl", &["bootout", &format!("system/{}", crate::UNIX_LABEL)])
    }
    #[cfg(not(target_os = "macos"))]
    {
        checked("/usr/bin/systemctl", &["stop", "pdfcraft-hot-folder.service"])
    }
}

enum PathStep {
    Parent,
    Normal(OsString),
}

fn push_path_steps(path: &Path, remaining: &mut Vec<PathStep>) {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            Component::ParentDir => parts.push(PathStep::Parent),
            Component::Normal(name) => parts.push(PathStep::Normal(name.to_os_string())),
        }
    }
    remaining.extend(parts.into_iter().rev());
}

fn verify_task_parent_dir(path: &Path, meta: &std::fs::Metadata, uid: u32) -> Result<(), String> {
    if !crate::definitions::task_parent_safe(meta.uid(), meta.gid(), meta.mode(), uid, cfg!(target_os = "macos")) {
        return Err(format!(
            "Store the task file in directories owned by root or the service account without group/other write access (unless sticky): {}",
            path.display()
        ));
    }
    Ok(())
}

fn verify_task_parent_dirs(config: &Path, uid: u32) -> Result<PathBuf, String> {
    const MAX_SYMLINK_HOPS: usize = 40;
    let parent = config.parent().ok_or("The task file has no parent directory")?;
    if !parent.is_absolute() {
        return Err("The task file parent directory must be absolute".into());
    }
    let mut current = PathBuf::from("/");
    let root_meta = std::fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
    verify_task_parent_dir(&current, &root_meta, uid)?;

    let mut remaining = Vec::new();
    push_path_steps(parent, &mut remaining);

    let mut hops = 0usize;
    while let Some(step) = remaining.pop() {
        let name = match step {
            PathStep::Parent => {
                current.pop();
                continue;
            }
            PathStep::Normal(name) => name,
        };
        let next = current.join(name);
        let sym = std::fs::symlink_metadata(&next).map_err(|e| e.to_string())?;
        if sym.file_type().is_symlink() {
            if sym.uid() != 0 && sym.uid() != uid {
                return Err(format!(
                    "Store the task file in directories owned by root or the service account without untrusted symlinks: {}",
                    next.display()
                ));
            }
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
                return Err(format!("Too many symlinks while validating task directory: {}", parent.display()));
            }
            let target = std::fs::read_link(&next).map_err(|e| e.to_string())?;
            if target.is_absolute() {
                current = PathBuf::from("/");
            }
            push_path_steps(&target, &mut remaining);
        } else if sym.is_dir() {
            verify_task_parent_dir(&next, &sym, uid)?;
            current = next;
        } else {
            return Err(format!("Task file parent path component is not a directory: {}", next.display()));
        }
    }
    Ok(current)
}

pub fn install(executable: &Path, config: &Path, account: &str) -> Result<(), String> {
    let uid = account_uid(account)?;
    // System startup must never execute a binary replaceable by a less-privileged user.
    let executable = std::fs::canonicalize(executable).map_err(|e| e.to_string())?;
    for ancestor in executable.ancestors() {
        let meta = std::fs::metadata(ancestor).map_err(|e| e.to_string())?;
        let trusted_admin_group = cfg!(target_os = "macos") && meta.gid() == 80;
        if meta.uid() != 0 || meta.mode() & 0o002 != 0 || (meta.mode() & 0o020 != 0 && !trusted_admin_group) {
            return Err(format!(
                "Install the executable in a root-owned directory without group/other write access before registering its service: {}",
                ancestor.display()
            ));
        }
    }
    let config_meta = std::fs::symlink_metadata(config).map_err(|e| format!("Create the task file for the service account first: {e}"))?;
    if !config_meta.is_file() || config_meta.uid() != uid || config_meta.mode() & 0o077 != 0 {
        return Err("The task file must be owned by the selected service account with owner-only permissions (chmod 600)".into());
    }
    let canonical_parent = verify_task_parent_dirs(config, uid)?;
    #[cfg(not(target_os = "macos"))]
    if crate::definitions::systemd_path_hidden_by_private_tmp(&canonical_parent) {
        return Err("Store the task file outside /tmp and /var/tmp because the systemd service uses PrivateTmp=true".into());
    }
    #[cfg(target_os = "macos")]
    let _ = canonical_parent;
    let text = contents(&executable, config, account)?;
    if let Some(previous) = read_definition()? {
        if previous != text {
            return Err("A different Hot Folder system service is already installed; remove it before changing its account or paths".into());
        }
    } else {
        let parent = Path::new(DEFINITION).parent().ok_or("The service directory is unavailable")?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("Administrator permission is required to install the service: {e}"))?;
        temporary.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        temporary.as_file().set_permissions(std::fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
        temporary.as_file().sync_all().map_err(|e| e.to_string())?;
        temporary.persist_noclobber(DEFINITION).map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "macos"))]
    checked("/usr/bin/systemctl", &["daemon-reload"])?;
    change_startup(true)?;
    start()
}

pub fn uninstall() -> Result<(), String> {
    change_startup(false)?;
    // It is safe to remove only our fixed definition, never the user's tasks or inputs.
    stop()?;
    std::fs::remove_file(DEFINITION).map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "macos"))]
    checked("/usr/bin/systemctl", &["daemon-reload"])?;
    Ok(())
}

pub fn run(config: &Path, worker: Worker) -> Result<(), String> {
    let identity = command("/usr/bin/id", &["-u"])?;
    let uid = String::from_utf8_lossy(&identity.stdout).trim().parse::<u32>().map_err(|_| "Could not determine the service account")?;
    if !identity.status.success() || uid == 0 {
        return Err("The Hot Folder worker must run under a non-root account; use the installed system service".into());
    }
    let stopping = Arc::new(AtomicBool::new(false));
    let signal = stopping.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;
    worker(config, &stopping)
}

#[cfg(test)]
mod tests {
    use super::verify_task_parent_dirs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn task_parent_dir_check_rejects_non_sticky_world_writable_parents() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let parent = dir.path().join("config");
        std::fs::create_dir(&parent).map_err(|e| e.to_string())?;
        let task = parent.join("tasks.json");
        std::fs::write(&task, "{}").map_err(|e| e.to_string())?;
        let uid = std::fs::metadata(&parent).map_err(|e| e.to_string())?.uid();

        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        verify_task_parent_dirs(&task, uid)?;

        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).map_err(|e| e.to_string())?;
        if verify_task_parent_dirs(&task, uid).is_ok() {
            return Err("non-sticky world-writable parent directory must be rejected".into());
        }

        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o770)).map_err(|e| e.to_string())?;
        if verify_task_parent_dirs(&task, uid).is_ok() {
            return Err("non-sticky group-writable parent directory must be rejected".into());
        }

        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o1777)).map_err(|e| e.to_string())?;
        verify_task_parent_dirs(&task, uid)?;
        Ok(())
    }

    #[test]
    fn task_parent_dir_check_rejects_writable_parent_of_trusted_symlink() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let target = dir.path().join("protected");
        std::fs::create_dir(&target).map_err(|e| e.to_string())?;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        std::fs::write(target.join("tasks.json"), "{}").map_err(|e| e.to_string())?;

        let holder = dir.path().join("holder");
        std::fs::create_dir(&holder).map_err(|e| e.to_string())?;
        let link = holder.join("link");
        std::os::unix::fs::symlink(&target, &link).map_err(|e| e.to_string())?;
        let task_via_link = link.join("tasks.json");
        let uid = std::fs::metadata(&target).map_err(|e| e.to_string())?.uid();

        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        let resolved = verify_task_parent_dirs(&task_via_link, uid)?;
        let expected = std::fs::canonicalize(&target).map_err(|e| e.to_string())?;
        if resolved != expected {
            return Err(format!("expected canonical target {}, got {}", expected.display(), resolved.display()));
        }

        // Making the symlink's parent world-writable (non-sticky) lets another account
        // replace `link`, even though `link` itself and `target` are properly owned.
        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o777)).map_err(|e| e.to_string())?;
        if verify_task_parent_dirs(&task_via_link, uid).is_ok() {
            return Err("writable parent directory controlling a trusted symlink must be rejected".into());
        }
        Ok(())
    }
}
