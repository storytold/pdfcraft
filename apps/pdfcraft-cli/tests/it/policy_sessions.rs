//! The CLI's own code builds engine sessions and automation hosts only in `src/sessions.rs`,
//! which applies the administrator's JavaScript policy (#5054).
//!
//! `Session::new()` starts with no lock, so a command that built its own would run a form's
//! scripts on a machine whose administrator turned them off. A test process can't set a real
//! policy without changing the machine (the registry, a managed preference or
//! `/etc/pdfcraft/policy.json`), so this checks the source instead of the behaviour: no file but
//! `sessions.rs` may name a constructor. It can't see a session built some other way: an inferred
//! `Default::default()`, a `use ... as` rename or type alias, a `#[derive(Default)]` struct that
//! holds one, or an engine helper that opens a document itself.

use std::path::Path;

/// `Session::new` also matches it passed as a function, as in `unwrap_or_else(Session::new)`.
const CONSTRUCTORS: &[&str] = &["Session::new", "Session::default", "Automation::new", "Automation::default"];

/// Every line under `dir` that names a constructor, as (path from `src/`, line number, whether
/// it is code rather than a comment), and every file read.
fn sessions_built(dir: &Path, prefix: &str, built: &mut Vec<(String, usize, bool)>, read: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = format!("{prefix}{}", path.file_name().unwrap().to_string_lossy());
        if path.is_dir() {
            sessions_built(&path, &format!("{name}/"), built, read);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            for (i, line) in source.lines().enumerate() {
                if CONSTRUCTORS.iter().any(|c| line.contains(c)) {
                    built.push((name.clone(), i + 1, !line.trim_start().starts_with("//")));
                }
            }
            read.push(name);
        }
    }
}

#[test]
fn sessions_are_built_only_where_the_policy_is_applied() {
    let (mut built, mut read) = (Vec::new(), Vec::new());
    sessions_built(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), "", &mut built, &mut read);
    let stray: Vec<_> = built.iter().filter(|(file, ..)| file != "sessions.rs").collect();
    assert!(stray.is_empty(), "these build a session that may miss the administrator's policy; build it in src/sessions.rs: {stray:?}");
    // The scan can see a constructor in code, and it read the commands: a renamed type or a
    // moved folder makes this fail instead of the check above passing with nothing found.
    assert!(built.iter().any(|(file, _, code)| file == "sessions.rs" && *code), "no constructor found in sessions.rs: {built:?}");
    assert!(["commands.rs", "run.rs", "main.rs"].iter().all(|f| read.iter().any(|r| r == f)), "{read:?}");
}
