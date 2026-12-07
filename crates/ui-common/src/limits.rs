//! Caps shared by the theme and preset readers.

use std::io::Read;
use std::path::Path;

use crate::Problems;

/// Longest theme or preset name, in characters.
pub const NAME_MAX: usize = 64;

/// Deepest bracket nesting a theme or preset may have. Both formats need two (`[colors]`,
/// `[settings]`). The TOML parser has its own limit (80 levels in toml 1.2); this stricter one
/// refuses a file of nested brackets with a clear message before it is parsed. Dotted keys
/// (`a.b.c`) aren't brackets and aren't counted here: the parser's limit holds them.
const MAX_NESTING: usize = 8;

/// A display name: 1 to [`NAME_MAX`] characters, no control characters and no bidirectional
/// overrides or isolates, which could make a name show as something it isn't.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("must not be empty".into());
    }
    let count = name.chars().count();
    if count > NAME_MAX {
        return Err(format!("is {count} characters long; the most is {NAME_MAX}"));
    }
    if let Some(c) = name.chars().find(|c| c.is_control() || is_bidi_control(*c)) {
        return Err(format!("contains the control character U+{:04X}; names are plain text on one line", u32::from(c)));
    }
    Ok(())
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Read a regular file of at most `max` bytes. Anything else (a folder, a device, a pipe, a larger
/// file) is refused without reading more than `max + 1` bytes.
pub fn read_capped(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    file.take(limit).read_to_end(&mut bytes).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() > max {
        return Err(format!("{} is larger than {} KiB, the most a theme or preset file may be", path.display(), max / 1024));
    }
    Ok(bytes)
}

/// The text of a file of at most `max` bytes, checked for size, UTF-8 and bracket nesting before
/// any TOML parser sees it.
pub(crate) fn checked_text(bytes: &[u8], max: usize) -> Result<&str, Problems> {
    if bytes.len() > max {
        return Err(Problems::one("", format!("the file is {} bytes; the most is {max}", bytes.len())));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| Problems::one("", format!("the file is not UTF-8 text ({e})")))?;
    let depth = nesting(text);
    if depth > MAX_NESTING {
        return Err(Problems::one("", format!("brackets are nested {depth} deep; the most is {MAX_NESTING}")));
    }
    Ok(text)
}

/// The deepest `[`/`{` nesting outside strings and comments. It over-counts rather than
/// under-counts on malformed input, which only makes the cap stricter.
fn nesting(text: &str) -> usize {
    #[derive(PartialEq)]
    enum In {
        Code,
        Comment,
        Basic,
        Literal,
        MultiBasic,
        MultiLiteral,
    }
    let bytes = text.as_bytes();
    let (mut state, mut depth, mut deepest, mut i) = (In::Code, 0usize, 0usize, 0usize);
    let starts = |i: usize, pat: &[u8]| bytes.get(i..i + pat.len()) == Some(pat);
    while let Some(&b) = bytes.get(i) {
        match state {
            In::Code => match b {
                b'#' => state = In::Comment,
                b'"' if starts(i, b"\"\"\"") => {
                    state = In::MultiBasic;
                    i += 2;
                }
                b'\'' if starts(i, b"'''") => {
                    state = In::MultiLiteral;
                    i += 2;
                }
                b'"' => state = In::Basic,
                b'\'' => state = In::Literal,
                b'[' | b'{' => {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            },
            In::Comment if b == b'\n' => state = In::Code,
            In::Basic | In::MultiBasic if b == b'\\' => i += 1,
            In::Basic if b == b'"' || b == b'\n' => state = In::Code,
            In::Literal if b == b'\'' || b == b'\n' => state = In::Code,
            In::MultiBasic if starts(i, b"\"\"\"") => {
                state = In::Code;
                i += 2;
            }
            In::MultiLiteral if starts(i, b"'''") => {
                state = In::Code;
                i += 2;
            }
            _ => {}
        }
        i += 1;
    }
    deepest
}

/// A TOML parser's message, kept short: it can quote a line of the file.
pub(crate) fn short(message: impl std::fmt::Display) -> String {
    let message = message.to_string();
    let mut out: String = message.chars().take(400).collect();
    if out.len() < message.len() {
        out.push('…');
    }
    out
}

/// A value from a file, quoted for an error message, at most 40 characters.
pub(crate) fn quote(value: &toml::Value) -> String {
    let text = match value {
        toml::Value::String(s) => format!("{s:?}"),
        other => other.to_string(),
    };
    let mut out: String = text.chars().take(40).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

/// The TOML type of a value, for messages.
pub(crate) fn type_name(value: &toml::Value) -> &'static str {
    match value {
        toml::Value::String(_) => "text",
        toml::Value::Integer(_) => "a whole number",
        toml::Value::Float(_) => "a decimal number",
        toml::Value::Boolean(_) => "true/false",
        toml::Value::Datetime(_) => "a date",
        toml::Value::Array(_) => "a list",
        toml::Value::Table(_) => "a table",
    }
}

/// A TOML string for `text`, quoted and escaped.
pub(crate) fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_ignores_brackets_in_strings_and_comments() {
        assert_eq!(nesting("a = \"[[[[\" # [[[[\n[colors]\n"), 1);
        assert_eq!(nesting("a = '''\n[[[[\n'''\nb = [[1]]"), 2);
        assert_eq!(nesting("a = \"\\\"[[[\""), 0);
        assert_eq!(nesting(&"[".repeat(10_000)), 10_000);
    }

    #[test]
    fn names_are_one_plain_line() {
        assert!(check_name("Night owl").is_ok());
        assert!(check_name("夜").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name("   ").is_err());
        assert!(check_name(&"x".repeat(NAME_MAX)).is_ok());
        assert!(check_name(&"x".repeat(NAME_MAX + 1)).is_err());
        assert!(check_name("a\nb").is_err());
        assert!(check_name("evil\u{202E}txt").is_err());
        assert!(check_name("evil\u{2067}txt").is_err());
    }

    #[test]
    fn read_capped_refuses_folders_and_large_files() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ui-common-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_capped(&dir, 10).unwrap_err().contains("not a regular file"));
        let file = dir.join("big.toml");
        std::fs::write(&file, vec![b'a'; 11]).unwrap();
        assert!(read_capped(&file, 10).unwrap_err().contains("larger than"));
        assert_eq!(read_capped(&file, 11).unwrap().len(), 11);
        assert!(read_capped(&dir.join("missing.toml"), 10).unwrap_err().contains("cannot read"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
