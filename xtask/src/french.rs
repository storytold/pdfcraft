//! `cargo xtask french`: the French table of the CPU front end.
//!
//! The interface writes its sentences in English at the call site (`tr("Open…")`,
//! `fill("Add a {name}", …)`). Their French comes from two places:
//!
//! * the craft-i18n catalogue (`<CRAFT_I18N_DIR or target/craft-i18n>/locales/fr/*.tsv`), which
//!   already translates the sentences the other front end shows;
//! * `crates/ui-cpui/fr-extra.tsv`, this front end's own sentences, in the same three columns
//!   (context, English, French).
//!
//! The generated table goes to `crates/ui-cpui/src/text/fr.rs`. `--check` writes nothing and
//! fails while a sentence used by the interface has no French, or the table is out of date.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::gates::root;

/// Where the generated table lives.
const TABLE: &str = "crates/ui-cpui/src/text/fr.rs";
/// This front end's own sentences.
const EXTRA: &str = "crates/ui-cpui/fr-extra.tsv";
/// The sources whose sentences the table holds.
const SOURCE_DIR: &str = "crates/ui-cpui/src";
/// Files whose labels the interface passes to `tr` from a value rather than at the call site:
/// the engine's tool catalogue, whose groups, sections and tools fill the tools pane.
const LABEL_FILES: [&str; 1] = ["crates/engine/src/catalog.rs"];

pub fn run(args: &[String]) -> anyhow::Result<()> {
    let root = root();
    let check = args.iter().any(|arg| arg == "--check");
    let wanted = sentences(&root.join(SOURCE_DIR))?;
    let catalogue = catalogue(&root)?;
    let extra = extra(&root.join(EXTRA))?;

    let mut missing = Vec::new();
    let mut table = BTreeMap::new();
    for english in &wanted {
        if let Some(french) = extra.get(english).or_else(|| catalogue.get(english)) {
            table.insert(english.clone(), french.clone());
        } else {
            missing.push(english.clone());
        }
    }

    for english in &missing {
        println!("no French: {english}");
    }

    let rendered = render(&table, width(&root));
    let path = root.join(TABLE);
    let current = fs::read_to_string(&path).unwrap_or_default();
    if rendered != current {
        if check {
            println!("{TABLE} is out of date: run `cargo xtask french`");
            return Err(anyhow::anyhow!("{TABLE} is out of date"));
        }
        fs::write(&path, &rendered)?;
        println!("french: wrote {TABLE} ({} sentences, {} from the catalogue)", table.len(), table.len() - extra.len().min(table.len()));
    }
    if !missing.is_empty() {
        return Err(anyhow::anyhow!(
            "{} sentence(s) without French: add them to {EXTRA} ({})",
            missing.len(),
            missing.iter().take(3).cloned().collect::<Vec<_>>().join(" / ")
        ));
    }
    println!("french: {} sentence(s), all translated", table.len());
    Ok(())
}

/// Every English sentence the interface passes to `tr` or `fill`, read from the crate's sources.
fn sentences(dir: &Path) -> anyhow::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|kind| kind != "rs") {
            continue;
        }
        let text = fs::read_to_string(&path)?;
        // The tests and the module's own documentation use sentences of their own.
        let text = text.split("#[cfg(test)]").next().unwrap_or(&text).to_string();
        found.extend(literals(&text));
        found.extend(tables(&text));
    }
    for path in LABEL_FILES {
        let text = fs::read_to_string(root().join(path))?;
        found.extend(labels(&text));
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// The literals a source passes to `tr("…")` or `fill("…", …)`.
fn literals(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for call in ["tr(\"", "fill(\""] {
        let mut rest = source;
        while let Some(start) = rest.find(call) {
            rest = &rest[start + call.len()..];
            if let Some(literal) = literal(rest) {
                out.push(literal.0);
                rest = &rest[literal.1..];
            }
        }
    }
    out
}

/// The sentences a `const` table holds. The interface translates a table where it shows it
/// (`FACES.map(|(face, name)| … tr(name))`), so the sentence is not next to the `tr` call and only
/// the table itself carries it.
fn tables(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (start, _) in source.match_indices("const ") {
        let rest = &source[start + "const ".len()..];
        let Some(name) = rest.split(':').next().map(str::trim) else { continue };
        if name.ends_with("_KEY") || name.contains(char::is_whitespace) {
            continue;
        }
        let Some((declaration, initializer)) = rest.split_once('=') else { continue };
        // Only a table of text: a key or a number a dialog takes is not a sentence.
        if !declaration.contains("&str") {
            continue;
        }
        let Some(end) = initializer.find("];") else { continue };
        let labels = literals_in(&initializer[..end]);
        // A key, a command name or a file extension reads the same in every language, and a table
        // often holds one beside its labels: only the labels are kept.
        out.extend(labels.into_iter().filter(|label| is_label(label)));
    }
    out
}

/// Whether `text` is a label a person reads. A key, a command id or an extension is all lowercase
/// and has no space in it.
fn is_label(text: &str) -> bool {
    text.chars().any(char::is_uppercase) || text.contains(' ')
}

/// The labels and titles a catalogue declares: `label: "Open"`, `title: "All tools"`, and the
/// name a tool entry starts with, `item("Edit text & images", …)`.
fn labels(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for field in ["label: \"", "title: \"", "item(\"", "menu_item(\""] {
        let mut rest = source;
        while let Some(start) = rest.find(field) {
            rest = &rest[start + field.len()..];
            let Some((literal, taken)) = literal(rest) else { continue };
            if !literal.is_empty() && is_label(&literal) {
                out.push(literal);
            }
            rest = &rest[taken..];
        }
    }
    out
}

/// Every string literal in `text`, in the order it appears.
fn literals_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];
        let Some((literal, taken)) = literal(rest) else { continue };
        if !literal.is_empty() {
            out.push(literal);
        }
        rest = &rest[taken..];
    }
    out
}

/// The literal at the start of `text`, and how many bytes it takes, as Rust reads it.
fn literal(text: &str) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut index = 0;
    while index < text.len() {
        match text[index..].chars().next()? {
            '"' => return Some((out, index + 1)),
            '\\' => {
                let escape = text[index + 1..].chars().next()?;
                index += 1 + escape.len_utf8();
                match escape {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '0' => out.push('\0'),
                    // A code point written \u{2014}: the braces hold its number in hex.
                    'u' => {
                        let rest = &text[index..];
                        let open = rest.find('{')?;
                        let close = rest.find('}')?;
                        let code = u32::from_str_radix(&rest[open + 1..close], 16).ok()?;
                        out.push(char::from_u32(code)?);
                        index += close + 1;
                    }
                    other => out.push(other),
                }
            }
            other => {
                out.push(other);
                index += other.len_utf8();
            }
        }
    }
    None
}

/// The craft-i18n French catalogue, wherever the checkout is.
fn catalogue(root: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let dir = std::env::var_os("CRAFT_I18N_DIR").map_or_else(|| root.join("target").join("craft-i18n"), PathBuf::from);
    let locales = dir.join("locales").join("fr");
    if !locales.is_dir() {
        anyhow::bail!("no French catalogue at {}; set CRAFT_I18N_DIR to a craft-i18n checkout", locales.display());
    }
    let mut out = BTreeMap::new();
    let mut files: Vec<PathBuf> = fs::read_dir(&locales)?.filter_map(|entry| Some(entry.ok()?.path())).collect();
    files.sort();
    for file in files {
        if file.extension().is_none_or(|kind| kind != "tsv") {
            continue;
        }
        for (english, french) in rows(&fs::read_to_string(&file)?) {
            out.insert(english, french);
        }
    }
    Ok(out)
}

/// This front end's own sentences.
fn extra(path: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    Ok(rows(&fs::read_to_string(path)?).into_iter().collect())
}

/// The (English, French) pairs of a three-column TSV, skipping the comments and the blanks.
fn rows(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let columns: Vec<&str> = line.split('\t').collect();
        if columns.len() < 3 || columns[1].is_empty() || columns[2].is_empty() {
            continue;
        }
        out.push((unescape(columns[1]), unescape(columns[2])));
    }
    out
}

/// The escapes the catalogue allows inside a column.
fn unescape(text: &str) -> String {
    text.replace("\\t", "\t").replace("\\n", "\n").replace("\\\\", "\\")
}

/// The line length `rustfmt.toml` asks for, so a generated line is one rustfmt keeps.
fn width(root: &Path) -> usize {
    let Ok(text) = fs::read_to_string(root.join("rustfmt.toml")) else { return 100 };
    text.lines().find_map(|line| line.trim().strip_prefix("max_width =")).and_then(|value| value.trim().parse().ok()).unwrap_or(100)
}

/// The Rust source of the table, sorted by the English sentence.
fn render(table: &BTreeMap<String, String>, width: usize) -> String {
    let mut out = String::from(
        "//! The French the interface shows. Generated by `cargo xtask french`; do not edit.\n\
         //!\n\
         //! One line per sentence: the English written at the call site, then its French.\n\n\
         pub(crate) const TABLE: &[(&str, &str)] = &[\n",
    );
    for (english, french) in table {
        let (english, french) = (rust(english), rust(french));
        let one_line = format!("    ({english}, {french}),");
        // `rustfmt.toml` sets `max_width`, and the table is part of `cargo fmt --check`: a line past
        // the limit is written the way rustfmt writes it, so generating and formatting agree.
        if one_line.chars().count() <= width {
            out.push_str(&one_line);
        } else {
            out.push_str(&format!("    (\n        {english},\n        {french},\n    ),"));
        }
        out.push('\n');
    }
    out.push_str("];\n");
    out
}

/// A Rust string literal for `text`, escapes and all.
fn rust(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_names_its_sentence() {
        let source = "ui.button(tr(\"Open…\")); let text = fill(\"Add a {}\", &[&name]);";
        assert_eq!(literals(source), vec!["Open…".to_string(), "Add a {}".to_string()]);
    }

    #[test]
    fn a_label_table_is_read_and_its_keys_are_left_alone() {
        let source = "const BOXES: [&str; 2] = [\"Left header\", \"Right footer\"];\n\
                      const SCOPES_KEY: &str = \"marks.scopes\";\n\
                      const PICTURES: &[&str] = &[\"pdf\", \"png\"];\n\
                      const WEIGHTS: [(f64, &str); 1] = [(0.5, \"1 pt\")];";
        let mut found = tables(source);
        found.sort();
        assert_eq!(found, vec!["1 pt".to_string(), "Left header".to_string(), "Right footer".to_string()]);
    }

    #[test]
    fn escapes_are_read_as_rust_reads_them() {
        assert_eq!(literal("a\\\"b\", rest").map(|pair| pair.0), Some("a\"b".to_string()));
        assert_eq!(literal("\\u{2014} fin\", x").map(|pair| pair.0), Some("\u{2014} fin".to_string()));
    }

    #[test]
    fn a_sentence_wider_than_the_limit_is_written_the_way_rustfmt_writes_it() {
        let mut table = BTreeMap::new();
        table.insert("Open".to_string(), "Ouvrir".to_string());
        table.insert("A sentence long enough to pass the limit".to_string(), "Une phrase assez longue pour dépasser la limite".to_string());
        let short = render(&table, 40);
        let wide = render(&table, 150);
        // Past the limit: the sentence and its French go on their own lines, as rustfmt breaks them.
        assert!(short.contains(
            "    (\n        \"A sentence long enough to pass the limit\",\n        \"Une phrase assez longue pour dépasser la limite\",\n    ),\n"
        ));
        assert!(!wide.contains("\n        \"A sentence"), "one line under the limit: {wide}");
        // A sentence that fits stays on one line whatever the limit does to its neighbour.
        assert!(short.contains("    (\"Open\", \"Ouvrir\"),\n"));
        assert!(wide.contains("    (\"Open\", \"Ouvrir\"),\n"));
    }
}
