//! A source scan for reads of a PDF value that skip its references (#7791).
//!
//! Any value may be given by reference (ISO 32000-2 §7.3.10), and the renderer reads every key
//! through it. `Dict::name`, `Dict::int` and `Dict::reference`, and `Dict::get` read with `as_name`
//! and the like or matched against an `Object` variant, see only a value written in place, so a
//! crate that reads with them can disagree with the screen. `pdfcraft_cos::read` reads through
//! references. A crate's test lists the direct reads it still has, each with why, and fails on a new
//! one and on a listed one that is gone ([`problems`]).
//!
//! This is a text scan: an alias, a macro or a read split over statements passes it. It is a
//! tripwire for reviewers, not a proof.

use std::path::{Path, PathBuf};

/// A direct read allowed in a crate: (file under `src/`, function, key, why). The why names what a
/// value given by reference does there.
pub type Allowed = (&'static str, &'static str, &'static str, &'static str);

/// One direct read found in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectRead {
    /// The file, under `src/`, with `/` between parts.
    pub file: String,
    /// The top-level function or `impl` method it is in.
    pub function: Option<String>,
    /// Its line, from 1.
    pub line: usize,
    /// The key it reads.
    pub key: String,
    /// What reads it: `Dict::name`, `get … as_name`, `get … matched` and the like.
    pub form: String,
}

/// The `Object` readers that see only a value written in place.
const AS_READS: [&str; 6] = ["as_name", "as_int", "as_f64", "as_array", "as_dict", "as_ref"];

/// What, in a closure or function given to `map` or `and_then`, reads through references.
const RESOLVING: [&str; 6] = ["resolve", "follow", "dict(", "held", "_of(", "get("];

/// Each direct read in the non-test source under `src`: test files (`tests.rs`, `tests_*.rs`,
/// `*_tests.rs`, a `tests/` directory, and files declared under `#[cfg(test)]`) and test items
/// (`#[cfg(test)]` modules and functions) are left out.
pub fn direct_reads(src: &Path) -> std::io::Result<Vec<DirectRead>> {
    let mut files = Vec::new();
    let mut dirs = vec![src.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if is_test_path(&path) {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    let mut test_modules = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path)?.replace("\r\n", "\n");
        test_modules.extend(test_module_files(&path, &source));
        sources.push((path, source));
    }
    sources.sort();
    let mut found = Vec::new();
    for (path, source) in sources {
        if test_modules.iter().any(|t| path == *t || path.starts_with(t.with_extension(""))) {
            continue;
        }
        let file = path.strip_prefix(src).unwrap_or(&path).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        found.extend(direct_reads_in(&file, &source));
    }
    Ok(found)
}

fn is_test_path(path: &Path) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    stem == "tests" || stem.starts_with("tests_") || stem.ends_with("_tests")
}

/// The files of the modules `source` (at `path`) declares under `#[cfg(test)]` as `mod name;`.
fn test_module_files(path: &Path, source: &str) -> Vec<PathBuf> {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let dir = match path.file_name().and_then(|n| n.to_str()) {
        Some("lib.rs" | "main.rs" | "mod.rs") => parent,
        _ => parent.join(path.file_stem().unwrap_or_default()),
    };
    let mut found = Vec::new();
    let mut lines = source.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line != "#[cfg(test)]" {
            continue;
        }
        let Some(item) = lines.by_ref().find(|l| !l.starts_with("#[")) else { break };
        if let Some(name) = declared_module(item).and_then(|rest| rest.strip_suffix(';')) {
            found.push(dir.join(format!("{name}.rs")));
            found.push(dir.join(name).join("mod.rs"));
        }
    }
    found
}

/// What follows `mod ` in an item line, past `pub` and `pub(…)`.
fn declared_module(item: &str) -> Option<&str> {
    let mut rest = item;
    if let Some(scoped) = rest.strip_prefix("pub(") {
        rest = scoped.split_once(") ").map_or(rest, |(_, after)| after);
    }
    rest = rest.strip_prefix("pub ").unwrap_or(rest);
    rest.strip_prefix("mod ")
}

/// The function a `fn` line declares, laid out as rustfmt does.
fn declares(line: &str) -> Option<&str> {
    let mut rest = line;
    loop {
        let before = rest;
        if let Some(scoped) = rest.strip_prefix("pub(") {
            rest = scoped.split_once(") ").map_or(rest, |(_, after)| after);
        }
        for prefix in ["pub ", "const ", "async ", "unsafe "] {
            rest = rest.strip_prefix(prefix).unwrap_or(rest);
        }
        if rest == before {
            break;
        }
    }
    let rest = rest.strip_prefix("fn ")?;
    rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).map(|end| &rest[..end])
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The lines of code in `source`, numbered from 1, each with the top-level function or `impl`
/// method it is in. Test items and comment lines are left out, and a line rustfmt continued (`.` or
/// `?` first) is read with the one it continues, under that one's number.
fn code_lines(source: &str) -> Vec<(usize, Option<String>, String)> {
    let mut kept: Vec<(usize, Option<String>, String)> = Vec::new();
    let mut function: Option<String> = None;
    let mut lines = source.lines().enumerate().map(|(n, line)| (n + 1, line));
    while let Some((n, line)) = lines.next() {
        let trimmed = line.trim();
        if trimmed == "#[cfg(test)]" {
            let at = indent(line);
            let Some((_, item)) = lines.by_ref().find(|(_, l)| !l.trim_start().starts_with("#[")) else { break };
            if !item.trim_end().ends_with(';') {
                let close = format!("{}}}", " ".repeat(at));
                lines.by_ref().find(|(_, l)| l.trim_end() == close);
            }
            continue;
        }
        if indent(line) == 0 && trimmed.starts_with('}') {
            function = None;
        } else if indent(line) <= 4
            && let Some(name) = declares(trimmed)
        {
            function = Some(name.to_owned());
        }
        if trimmed.starts_with("//") || trimmed.is_empty() {
            continue;
        }
        match kept.last_mut() {
            Some((_, _, text)) if trimmed.starts_with('.') || trimmed.starts_with('?') => text.push_str(trimmed),
            _ => kept.push((n, function.clone(), trimmed.to_owned())),
        }
    }
    kept
}

/// The text from just after an opening parenthesis to its match, or to the end.
fn call_argument(text: &str) -> &str {
    let mut depth = 0usize;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return &text[..i],
            ')' => depth -= 1,
            _ => {}
        }
    }
    text
}

/// The direct reads on one line of code, as (key, form).
fn reads_in(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for method in ["name", "int", "reference"] {
        let pattern = format!(".{method}(b\"");
        for (at, _) in text.match_indices(&pattern) {
            let rest = &text[at + pattern.len()..];
            if let Some((key, _)) = rest.split_once('"') {
                found.push((key.to_owned(), format!("Dict::{method}")));
            }
        }
    }
    for (at, _) in text.match_indices(".get(b\"") {
        let rest = &text[at + 7..];
        let Some((key, after)) = rest.split_once("\")") else { continue };
        let before = &text[..at];
        let after = after.strip_prefix('?').unwrap_or(after);
        let read = AS_READS.iter().find(|r| after.starts_with(&format!(".{r}("))).map(|r| format!("get … {r}")).or_else(|| {
            let argument = ["map(", "and_then(", "filter_map(", "is_some_and(", "map_or("]
                .iter()
                .find_map(|m| after.strip_prefix('.').and_then(|a| a.strip_prefix(m)))
                .map(call_argument)?;
            if RESOLVING.iter().any(|r| argument.contains(r)) {
                return None;
            }
            AS_READS.iter().find(|r| argument.contains(*r)).map(|r| format!("get … {r}"))
        });
        let matched = (before.rfind("Some(Object::").is_some_and(|v| before[v..].contains(" = ")))
            || (after.starts_with(", Some(Object::") && before.contains("matches!("))
            || (before.trim_end().rsplit(' ').any(|w| w == "match") && after.trim_start().starts_with('{'));
        if let Some(read) = read {
            found.push((key.to_owned(), read));
        } else if matched {
            found.push((key.to_owned(), "get … matched".to_owned()));
        }
    }
    found
}

/// Each direct read in `source`, the file `file`, its test items left out.
pub fn direct_reads_in(file: &str, source: &str) -> Vec<DirectRead> {
    let mut found = Vec::new();
    for (line, function, text) in code_lines(source) {
        for (key, form) in reads_in(&text) {
            found.push(DirectRead { file: file.to_owned(), function: function.clone(), line, key, form });
        }
    }
    found
}

/// Each read `found` that `allowed` doesn't list, and each entry of `allowed` that matches no read
/// any more. `list` names the list, for the message.
pub fn problems(found: &[DirectRead], allowed: &[Allowed], list: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let mut needed = vec![false; allowed.len()];
    for read in found {
        let listed =
            allowed.iter().position(|(file, function, key, _)| *file == read.file && read.function.as_deref() == Some(*function) && *key == read.key);
        match listed {
            Some(k) => {
                if let Some(n) = needed.get_mut(k) {
                    *n = true;
                }
            }
            None => problems.push(format!(
                "src/{}:{}: `{}` reads /{} in fn {} without following references, so a value given by reference \
                 (ISO 32000-2 §7.3.10) reads as absent where the renderer draws it. Read it with \
                 `pdfcraft_cos::read::Read` (`name_of`, `int_of`, `dict_of`, …). Safe as it is? Add (file, function, key, why) \
                 to {list}, the why saying what a value given by reference does there.",
                read.file,
                read.line,
                read.form,
                read.key,
                read.function.as_deref().unwrap_or("(none)"),
            )),
        }
    }
    for ((file, function, key, _), needed) in allowed.iter().zip(needed) {
        if !needed {
            problems.push(format!("src/{file}: fn {function} no longer reads /{key} directly: remove it from {list}."));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::{direct_reads_in, problems};

    const SOURCE: &str = r#"
fn reads(doc: &Document, d: &Dict) {
    let a = d.name(b"Subtype");
    let b = d.get(b"Width").and_then(Object::as_int);
    let c = d
        .get(b"Matrix")
        .and_then(|m| m.as_array());
    if let Some(Object::Name(n)) = d.get(b"Type") {}
    let e = doc.resolve(d.get(b"BBox")?).as_array();
    let f = d.get(b"Rect").map(|v| doc.resolve(v)).and_then(|v| v.as_array().cloned());
    // d.name(b"Comment")
}

#[cfg(test)]
mod tests {
    fn t(d: &Dict) {
        d.name(b"InTest");
    }
}

fn after(d: &Dict) {
    let g = d.int(b"Count");
}
"#;

    #[test]
    fn the_scan_finds_reads_in_place_and_passes_reads_through_references() {
        let found = direct_reads_in("x.rs", SOURCE);
        let keys: Vec<(&str, Option<&str>)> = found.iter().map(|r| (r.key.as_str(), r.function.as_deref())).collect();
        assert_eq!(
            keys,
            [("Subtype", Some("reads")), ("Width", Some("reads")), ("Matrix", Some("reads")), ("Type", Some("reads")), ("Count", Some("after"))]
        );
        // Listed reads pass; a listed read that is gone is reported.
        let allowed = [
            ("x.rs", "reads", "Subtype", ""),
            ("x.rs", "reads", "Width", ""),
            ("x.rs", "reads", "Matrix", ""),
            ("x.rs", "reads", "Type", ""),
            ("x.rs", "after", "Count", ""),
            ("x.rs", "gone", "Rect", ""),
        ];
        let problems = problems(&found, &allowed, "LIST");
        assert_eq!(problems.len(), 1);
        assert!(problems.iter().all(|p| p.contains("fn gone")));
    }
}
