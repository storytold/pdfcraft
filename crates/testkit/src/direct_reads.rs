//! A source scan for reads of a PDF value that skip its references (#7791).
//!
//! Any value may be given by reference (ISO 32000-2 §7.3.10), and the renderer reads every key
//! through it. `Dict::name`, `Dict::int` and `Dict::reference`, and `Dict::get` read with `as_name`
//! and the like or matched against an `Object` variant, see only a value written in place, so a
//! crate that reads with them can disagree with the screen. `pdfcraft_cos::read` reads through
//! references. A crate's test lists the direct reads it still has, each with why, and fails on a new
//! one and on a listed one that is gone ([`problems`]).
//!
//! This is a text scan, a tripwire for reviewers and not a proof. These pass it:
//!
//! - an alias, a macro of the crate's own, or a read split over statements;
//! - a key that isn't a literal: a resource looked up by its name (`xobjects.get(&name)`);
//! - one step through a reference with `Document::get`, then a type check:
//!   `let Object::Stream(s) = &*doc.get(r)` reads one reference where the renderer follows a chain.
//!   This is the shape of #7791's own reproduction (`interp.rs` `xobject`, and `prune.rs`,
//!   `type3.rs` the same way);
//! - a method given a type (`.and_then::<&Dict, _>(Object::as_dict)`): the chain is read no
//!   further than `::<`;
//! - a closure over several lines, as rustfmt lays out a block or a `match` body
//!   (`.and_then(|s| {` with `s.as_name()` on the next line);
//! - matched forms other than `Some(Object::…) = d.get(..)`, `matches!(d.get(..), Some(Object::…))`
//!   and `match d.get(..) {`: `Some(&Object::…) = d.get(..)`, `match d.get(..).cloned() {`, a
//!   tuple `match (d.get(..), …)`, `matches!(d.get(..).cloned(), …)` and
//!   `== Some(&Object::…)`.
//!
//! An exception names a (file, function, key), not a line, so a new read of a listed key in a
//! listed function passes too.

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

/// The calls that read a value through its references. A closure or function given to a method
/// after the read resolves the value when it calls one of these, as a whole name (`as_dict(` is no
/// call of `dict`), before any reader in [`AS_READS`].
const RESOLVING: [&str; 8] = ["resolve", "resolve_strict", "resolve_chain", "follow", "followed", "target", "with_held", "dict"];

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
    // Only code counts, as in [`code_lines`]: a comment after the attribute hides nothing, and an
    // attribute in a comment is none.
    let mut text = Text::default();
    let mut lines = source.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let mut braces = Braces { text, ..Braces::default() };
        let code = braces.count(line);
        text = braces.text;
        if code.trim() != "#[cfg(test)]" {
            continue;
        }
        // The item is the first line of code past the attributes; it declares a file when its code
        // ends in `;`.
        let mut braces = Braces { text, ..Braces::default() };
        let mut item = None;
        for l in lines.by_ref() {
            let code = braces.count(l);
            if braces.code && !code.trim().starts_with("#[") {
                item = Some(code);
                break;
            }
        }
        text = braces.text;
        let Some(item) = item else { break };
        let name = declared_module(item.trim()).map(|rest| rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or_default());
        if let Some(name) = name.filter(|name| braces.delimited && !name.is_empty()) {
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

/// An item line past `pub`, `pub(…)`, `const`, `async` and `unsafe`.
fn past_qualifiers(line: &str) -> &str {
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
            return rest;
        }
    }
}

/// The function a `fn` line declares, laid out as rustfmt does.
fn declares(line: &str) -> Option<&str> {
    let rest = past_qualifiers(line).strip_prefix("fn ")?;
    rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).map(|end| &rest[..end])
}

/// Whether an item line declares a function, type or `impl`, whose header rustfmt may lay out over
/// lines that end in `,`: a `where` clause's bounds and long generics. Such a `,` doesn't end it.
fn has_header(line: &str) -> bool {
    let keyword = past_qualifiers(line).split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or_default();
    matches!(keyword, "fn" | "impl" | "struct" | "enum" | "union" | "trait" | "type")
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The lines of code in `source`, numbered from 1, each with the top-level function or `impl`
/// method it is in. Test items and comments are left out, and a line rustfmt continued (`.` or `?`
/// first) is read with the one it continues, under that one's number.
fn code_lines(source: &str) -> Vec<(usize, Option<String>, String)> {
    let mut kept: Vec<(usize, Option<String>, String)> = Vec::new();
    let mut function: Option<String> = None;
    // What the lines read so far leave open. The skip of a test item reads on from it and hands it
    // back, so a comment that opens on the line that ends the item stays a comment.
    let mut text = Text::default();
    let mut lines = source.lines().enumerate().map(|(n, line)| (n + 1, line)).peekable();
    while let Some((n, line)) = lines.next() {
        let mut braces = Braces { text, ..Braces::default() };
        let code = braces.count(line);
        text = braces.text;
        let trimmed = code.trim();
        if trimmed == "#[cfg(test)]" {
            // The test item, and only it: up to a line whose code ends in `;` or `,` (a statement, a
            // field, a variant, an arm) before any brace opens, or to the line that closes every
            // brace it opened. In the header of a function, type or `impl` ([`has_header`]) only
            // `;` ends it. A `}` that would close more than the item opened belongs to the code
            // around it, and is left to it. Only code counts ([`Braces`]): a comment never ends an
            // item, and a line with only a comment never does.
            let mut braces = Braces { text, ..Braces::default() };
            let mut header = None;
            while let Some(&(_, l)) = lines.peek() {
                let l = l.trim();
                let mut next = braces.clone();
                let code = next.count(l);
                if next.closes_outside {
                    break;
                }
                lines.next();
                if !braces.opened && l.starts_with("#[") {
                    braces.text = next.text;
                    continue;
                }
                braces = next;
                let code = code.trim();
                if braces.code && header.is_none() {
                    header = Some(has_header(code));
                }
                let delimited = braces.delimited && !(header == Some(true) && code.ends_with(','));
                if braces.closed() || (!braces.opened && delimited) {
                    break;
                }
            }
            text = braces.text;
            continue;
        }
        if indent(&code) == 0 && trimmed.starts_with('}') {
            function = None;
        } else if indent(&code) <= 4
            && let Some(name) = declares(trimmed)
        {
            function = Some(name.to_owned());
        }
        if trimmed.is_empty() {
            continue;
        }
        match kept.last_mut() {
            Some((_, _, text)) if trimmed.starts_with('.') || trimmed.starts_with('?') => text.push_str(trimmed),
            _ => kept.push((n, function.clone(), trimmed.to_owned())),
        }
    }
    kept
}

/// What earlier lines leave open: a string or block comments. The scan of the code around test
/// items and the skip of each item read on from the same one.
#[derive(Clone, Copy, Default)]
struct Text {
    /// In a string: whether it is raw, and how many `#` close it.
    string: Option<(bool, usize)>,
    /// How many block comments are open (they nest).
    comment: usize,
}

/// The braces an item opens and closes, and how each line's code ends, read line by line: line and
/// block comments (they nest), strings, raw strings and character literals left out. This is the
/// one place that knows what in a line is code.
#[derive(Clone, Default)]
struct Braces {
    depth: usize,
    /// Whether a brace has opened.
    opened: bool,
    /// Parentheses and brackets open, for a `;` or `,` that ends the item only outside them.
    nested: usize,
    /// The string or comments open where the next line starts.
    text: Text,
    /// Whether a `}` closed more than the item opened.
    closes_outside: bool,
    /// Whether the line counted last has code, not only comments and space.
    code: bool,
    /// Whether the code of the line counted last ends in a `;` or `,` outside parentheses and
    /// brackets.
    delimited: bool,
}

impl Braces {
    /// Reads `line` on from what earlier lines left open, and gives it back with its comments as
    /// spaces.
    fn count(&mut self, line: &str) -> String {
        self.code = false;
        self.delimited = false;
        // Where the comments in the line are, and where the one open now began.
        let mut comments = Vec::new();
        let mut began = (self.text.comment > 0).then_some(0);
        let mut chars = line.char_indices().peekable();
        let is = |want: char| move |&(_, c): &(usize, char)| c == want;
        while let Some((at, c)) = chars.next() {
            if self.text.comment > 0 {
                match c {
                    '*' if chars.next_if(is('/')).is_some() => {
                        self.text.comment -= 1;
                        if self.text.comment == 0 {
                            comments.push(began.take().unwrap_or(at)..at + 2);
                        }
                    }
                    '/' if chars.next_if(is('*')).is_some() => self.text.comment += 1,
                    _ => {}
                }
                continue;
            }
            if let Some((raw, hashes)) = self.text.string {
                match c {
                    '\\' if !raw => {
                        chars.next();
                    }
                    '"' => {
                        let mut closing = 0;
                        while closing < hashes && chars.next_if(is('#')).is_some() {
                            closing += 1;
                        }
                        if closing == hashes {
                            self.text.string = None;
                        }
                    }
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => self.text.string = Some((false, 0)),
                'r' if chars.peek().is_some_and(|&(_, n)| matches!(n, '"' | '#')) => {
                    let mut hashes = 0;
                    while chars.next_if(is('#')).is_some() {
                        hashes += 1;
                    }
                    if chars.next_if(is('"')).is_some() {
                        self.text.string = Some((true, hashes));
                    }
                }
                // `'{'` and `'\''`; a lifetime has no closing quote.
                '\'' => {
                    let mut ahead = chars.clone();
                    let literal = match ahead.next() {
                        Some((_, '\\')) => {
                            ahead.next();
                            ahead.any(|(_, q)| q == '\'')
                        }
                        Some(_) => ahead.next().is_some_and(|(_, q)| q == '\''),
                        None => false,
                    };
                    if literal {
                        chars = ahead;
                    }
                }
                '/' if chars.peek().is_some_and(|&(_, n)| n == '/') => {
                    comments.push(at..line.len());
                    break;
                }
                '/' if chars.next_if(is('*')).is_some() => {
                    self.text.comment += 1;
                    began = Some(at);
                    continue;
                }
                '{' => {
                    self.depth += 1;
                    self.opened = true;
                }
                '}' if self.depth == 0 => self.closes_outside = true,
                '}' => self.depth -= 1,
                '(' | '[' => self.nested += 1,
                ')' | ']' => self.nested = self.nested.saturating_sub(1),
                _ => {}
            }
            if !c.is_whitespace() {
                self.code = true;
                self.delimited = matches!(c, ';' | ',') && self.nested == 0;
            }
        }
        if let Some(began) = began {
            comments.push(began..line.len());
        }
        let mut code = String::with_capacity(line.len());
        let mut from = 0;
        for comment in comments {
            code.push_str(&line[from..comment.start]);
            code.extend(line[comment.clone()].chars().map(|_| ' '));
            from = comment.end;
        }
        code.push_str(&line[from..]);
        code
    }

    /// Whether every brace opened has closed, outside any string, parenthesis or bracket. A block
    /// comment still open after it is no part of the item: it stays open in [`Text`] for the lines
    /// after.
    fn closed(&self) -> bool {
        self.opened && self.depth == 0 && self.text.string.is_none() && self.nested == 0
    }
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

/// Where `text` first names one of `names` as a whole name (no letter, digit or `_` either side),
/// followed by `(` when `call`, and which.
fn first_name<'n>(text: &str, names: &[&'n str], call: bool) -> Option<(usize, &'n str)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    names
        .iter()
        .filter_map(|name| {
            let at = text.match_indices(name).map(|(at, _)| at).find(|&at| {
                let rest = &text[at + name.len()..];
                !text[..at].ends_with(word) && if call { rest.starts_with('(') } else { !rest.starts_with(word) }
            })?;
            Some((at, *name))
        })
        .min()
}

/// The reader in [`AS_READS`] that the method chain `after` a read uses on the value in place, if
/// one does before a call in [`RESOLVING`]: as a method (`.as_name()`), or in what a method is given
/// (`.and_then(Object::as_int)`, `.map(|v| v.as_dict())`). Methods given neither (`.cloned()`,
/// `.unwrap_or(&Object::Null)`, `.map(|v| { seen += 1; v })`) are read past.
fn read_in_chain(after: &str) -> Option<&'static str> {
    let mut rest = after;
    loop {
        let call = rest.strip_prefix('?').unwrap_or(rest).strip_prefix('.')?;
        let (method, open) = call.split_at(call.find(|c: char| !(c.is_alphanumeric() || c == '_'))?);
        let inner = open.strip_prefix('(')?;
        if let Some(read) = AS_READS.iter().find(|r| **r == method) {
            return Some(read);
        }
        let argument = call_argument(inner);
        let read = first_name(argument, &AS_READS, false);
        let resolving = first_name(argument, &RESOLVING, true);
        match (read, resolving) {
            (Some((_, read)), None) => return Some(read),
            (Some((at, read)), Some((resolved_at, _))) if at < resolved_at => return Some(read),
            (_, Some(_)) => return None,
            (None, None) => {}
        }
        rest = inner.get(argument.len() + 1..)?;
    }
}

/// What follows a closure whose whole body is this read, `(|d| d.get(b"P"))`: the chain the value
/// returns into, which reads it as the read's own chain would
/// (`.and_then(|d| d.get(b"P")).and_then(Object::as_ref)`).
fn past_closure<'t>(before: &str, after: &'t str) -> Option<&'t str> {
    let rest = after.strip_prefix(')')?;
    let receiver = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    let parameters = receiver.strip_suffix(' ')?.strip_suffix('|')?;
    let open = parameters.rfind('|')?;
    parameters[..open].ends_with('(').then_some(rest)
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
        let read = read_in_chain(past_closure(before, after).unwrap_or(after)).map(|r| format!("get … {r}"));
        let after = after.strip_prefix('?').unwrap_or(after);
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
    use super::{direct_reads_in, problems, test_module_files};
    use std::path::Path;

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

    /// The keys `source` reads in place, as the scan finds them.
    fn keys(source: &str) -> Vec<String> {
        direct_reads_in("x.rs", source).into_iter().map(|r| r.key).collect()
    }

    #[test]
    fn a_closure_that_reads_in_place_is_found_whatever_it_calls_after() {
        // Each closure reads the value in place first; `as_dict(`, `.get(0)` and `index_of(` are no
        // calls that resolve it.
        let found = keys(
            r#"
fn f(doc: &Document, d: &Dict) {
    let a = d.get(b"Resources").and_then(|r| r.as_dict());
    let b = d.get(b"Decode").and_then(|v| v.as_array()?.get(0));
    let c = d.get(b"Widths").and_then(|v| v.as_array().map(|a| index_of(a)));
    let e = d.get(b"Kids").and_then(|v| v.as_array().map(|a| doc.resolve(&a[0])));
    let g = d.get(b"Font").and_then(|f| doc.resolve(f).as_dict().cloned());
}
"#,
        );
        for key in ["Resources", "Decode", "Widths", "Kids"] {
            assert!(found.iter().any(|k| k == key), "{key} not found in {found:?}");
        }
        assert!(!found.iter().any(|k| k == "Font"), "a value resolved before it is read is no direct read: {found:?}");
    }

    #[test]
    fn a_read_after_a_method_that_does_not_resolve_is_found() {
        let found = keys(
            r#"
fn f(doc: &Document, d: &Dict) {
    let a = d.get(b"Count").map(|v| { seen += 1; v }).and_then(Object::as_int);
    let b = d.get(b"Subtype").cloned().and_then(|o| o.as_name().map(<[u8]>::to_vec));
    let c = d.get(b"Type").unwrap_or(&Object::Null).as_name();
    let e = d.get(b"Rect").cloned().map(|v| doc.resolve(&v)).and_then(|v| v.as_array().cloned());
}
"#,
        );
        for key in ["Count", "Subtype", "Type"] {
            assert!(found.iter().any(|k| k == key), "{key} not found in {found:?}");
        }
        assert!(!found.iter().any(|k| k == "Rect"), "a chain that resolves the value is no direct read: {found:?}");
    }

    #[test]
    fn a_test_item_leaves_out_only_itself() {
        // A one-line item, one whose `}` ends on its own line, and a test-only statement spread over
        // lines, each before production code that reads in place.
        let found = keys(
            r#"
#[cfg(test)]
fn one_line() -> u32 { 1 }

fn first(d: &Dict) {
    let a = d.name(b"First");
}

#[cfg(test)]
fn helper() {}
fn second(d: &Dict) {
    let a = d.name(b"Second");
}

fn third(d: &Dict) {
    #[cfg(test)]
    PASSES.with(|n| {
        n.set(d.name(b"InTest"));
    });
    let a = d.name(b"Third");
}

#[cfg(test)]
mod tests {
    fn t(d: &Dict) {
        let s = "}";
        let c = '}';
        d.name(b"InTestModule");
    }
}

fn fourth(d: &Dict) {
    let a = d.name(b"Fourth");
}
"#,
        );
        assert_eq!(found, ["First", "Second", "Third", "Fourth"]);
    }

    #[test]
    fn a_test_field_variant_or_arm_leaves_out_only_itself() {
        // Items that end in `,` or at the `}` around them, and a block comment with a brace, each
        // before production code that reads in place.
        let found = keys(
            r#"
struct S {
    #[cfg(test)]
    count: u32,
    other: u32,
}

impl S {
    fn first(d: &Dict) {
        let a = d.name(b"First");
    }
}

enum E {
    #[cfg(test)]
    Probe,
    Real,
}

fn second(d: &Dict) {
    let a = d.name(b"Second");
}

fn third(d: &Dict, v: u8) {
    match v {
        #[cfg(test)]
        0 => d.name(b"InTest"),
        _ => d.name(b"Third"),
    }
}

struct T {
    #[cfg(test)]
    last: u32
}

fn fourth(d: &Dict) {
    let a = d.name(b"Fourth");
}

#[cfg(test)]
fn commented() {
    /* { */
}

fn fifth(d: &Dict) {
    let a = d.name(b"Fifth");
}

#[cfg(test)]
fn helper() { /* { /* nested */ */ }

fn sixth(d: &Dict) {
    let a = d.name(b"Sixth");
}
"#,
        );
        assert_eq!(found, ["First", "Second", "Third", "Fourth", "Fifth", "Sixth"]);
    }

    #[test]
    fn only_code_ends_a_test_item() {
        // Each test item has a comment that ends in, or holds, what would end it as code, or none of
        // it where code would; the production read after it is found, and the test read is not.
        let cases = [
            (
                "a test arm with a trailing comment",
                r#"
fn f(d: &Dict, x: u8) {
    match x {
        #[cfg(test)]
        0 => d.name(b"TestOnly"), // test arm
        _ => d.name(b"Production"),
    }
}
"#,
            ),
            (
                "a trailing comment with `,` and `}`",
                r#"
fn f(d: &Dict, x: u8) {
    match x {
        #[cfg(test)]
        0 => d.name(b"TestOnly"), // probes, until }
        _ => d.name(b"Production"),
    }
}
"#,
            ),
            (
                "a trailing nested block comment",
                r#"
fn f(d: &Dict, x: u8) {
    match x {
        #[cfg(test)]
        0 => d.name(b"TestOnly"), /* a /* nested */ } */
        _ => d.name(b"Production"),
    }
}
"#,
            ),
            (
                "a comment-only line ending in `,` before the item",
                r#"
fn f(d: &Dict, x: u8) {
    match x {
        #[cfg(test)]
        // The probe arm, only in tests,
        0 => d.name(b"TestOnly"),
        _ => d.name(b"Production"),
    }
}
"#,
            ),
            (
                "a test field with a trailing comment",
                r#"
fn f(d: &Dict) -> S {
    S {
        #[cfg(test)]
        probes: 0, // counted in tests
        kind: d.name(b"Production"),
    }
}
"#,
            ),
        ];
        let wrong: Vec<(&str, Vec<String>)> =
            cases.iter().map(|(case, source)| (*case, keys(source))).filter(|(_, found)| found != &["Production"]).collect();
        assert!(wrong.is_empty(), "the production read alone should be found: {wrong:?}");
    }

    #[test]
    fn a_comment_that_opens_where_a_test_item_ends_stays_a_comment() {
        // A block comment opens on the line that ends a test item, at its `;` or its `}`: what the
        // comment holds is no read, and code after it closes, on its closing line, is.
        let cases: [(&str, &str, &[&str]); 3] = [
            (
                "after a `;`",
                r#"
fn f(d: &Dict) {
    #[cfg(test)]
    let probe = 1; /* start
    d.name(b"CommentOnly");
    */
}
"#,
                &[],
            ),
            (
                "after a `}`",
                r#"
#[cfg(test)]
fn helper() {} /* start
fn g(d: &Dict) {
    d.name(b"CommentOnly");
}
*/
"#,
                &[],
            ),
            (
                "with code after it closes",
                r#"
fn f(d: &Dict) {
    #[cfg(test)]
    let probe = 1; /* start
    d.name(b"CommentOnly");
    */ let a = d.name(b"Production");
}
"#,
                &["Production"],
            ),
        ];
        let wrong: Vec<(&str, Vec<String>)> = cases
            .iter()
            .map(|(case, source, expected)| (*case, keys(source), expected))
            .filter(|(_, found, expected)| found != *expected)
            .map(|(case, found, _)| (case, found))
            .collect();
        assert!(wrong.is_empty(), "comment text is no read, and code after it is: {wrong:?}");
    }

    #[test]
    fn a_test_module_file_is_found_past_comments() {
        let source = "#[cfg(test)]\nmod tests; // unit tests\n\n#[cfg(test)]\n// More tests, in their own file.\nmod more_tests;\n";
        let found = test_module_files(Path::new("src/lib.rs"), source);
        for name in ["tests", "more_tests"] {
            assert!(found.contains(&Path::new("src").join(format!("{name}.rs"))), "{name} not found in {found:?}");
        }
    }

    #[test]
    fn a_test_module_file_is_found_from_code_alone() {
        // A comment after the attribute hides no declaration, and an attribute inside a comment
        // makes none: `real` is declared, after the comment, as production code.
        let source = "#[cfg(test)] // probes\nmod probe;\n\n/*\n#[cfg(test)]\nmod real;\n*/\nmod real;\n";
        let found = test_module_files(Path::new("src/lib.rs"), source);
        assert!(found.contains(&Path::new("src").join("probe.rs")), "probe not found in {found:?}");
        assert!(!found.contains(&Path::new("src").join("real.rs")), "a commented-out attribute counted: {found:?}");
    }

    #[test]
    fn a_test_item_with_a_where_clause_or_generics_over_lines_leaves_out_all_of_itself() {
        // rustfmt puts a `where` clause's bounds and long generics on lines of their own, each
        // ending in `,`; the item goes on to its body. A declaration with no body still ends at `;`.
        let found = keys(
            r#"
#[cfg(test)]
fn helper<T>(d: &Dict) -> T
where
    T: Clone,
{
    d.name(b"InTest");
}

fn first(d: &Dict) {
    let a = d.name(b"First");
}

#[cfg(test)]
pub(crate) fn generic<
    T: Clone,
>(d: &Dict) {
    d.name(b"InTest");
}

fn second(d: &Dict) {
    let a = d.name(b"Second");
}

trait Probe {
    #[cfg(test)]
    fn probe<T>(&self)
    where
        T: Clone;
    fn third(&self, d: &Dict) {
        let a = d.name(b"Third");
    }
}
"#,
        );
        assert_eq!(found, ["First", "Second", "Third"]);
    }

    #[test]
    fn a_read_returned_from_a_closure_is_read_with_the_chain_after_it() {
        let found = keys(
            r#"
fn f(doc: &Document, r: ObjRef) {
    let a = doc.get(r).as_dict().and_then(|d| d.get(b"P")).and_then(Object::as_ref);
    let b = doc.get(r).as_dict().and_then(|d| d.get(b"Pg")).map(|v| doc.resolve(v));
}
"#,
        );
        assert!(found.iter().any(|k| k == "P"), "a closure's read, read in place after it, is found: {found:?}");
        assert!(!found.iter().any(|k| k == "Pg"), "a closure's read resolved after it is no direct read: {found:?}");
    }
}
