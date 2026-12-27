//! Language sets: one language code, or several joined by `+` (`en+fr`) to read a page that mixes
//! them. Every engine that reads a set reads all of its languages at once.

/// The most languages one reading may combine.
pub const MAX_LANGUAGES: usize = 8;

/// The longest one code may be, in bytes.
const MAX_CODE: usize = 16;

/// The separator between the codes of a set.
pub const SEPARATOR: char = '+';

/// Whether `language` names more than one code (it holds [`SEPARATOR`]).
#[must_use]
pub fn is_set(language: &str) -> bool {
    language.contains(SEPARATOR)
}

/// The codes of `language`, in order: each trimmed and lower-cased, made of ASCII letters,
/// digits, `_` and `-`, at most 16 bytes; a repeated code is kept once.
///
/// # Errors
///
/// A message naming the first code that is empty or malformed, or saying the set holds more
/// than [`MAX_LANGUAGES`] languages.
pub fn parse_set(language: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for part in language.split(SEPARATOR) {
        let code = part.trim().to_ascii_lowercase();
        let well_formed = !code.is_empty() && code.len() <= MAX_CODE && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !well_formed {
            let shown: String = part.chars().take(MAX_CODE).collect();
            return Err(format!("language code {shown:?}: expected codes joined by '+', e.g. en or en+fr"));
        }
        if out.contains(&code) {
            continue;
        }
        if out.len() >= MAX_LANGUAGES {
            return Err(format!("at most {MAX_LANGUAGES} languages can be read at once"));
        }
        out.push(code);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_splits_trims_lowercases_and_keeps_each_code_once() {
        assert_eq!(parse_set("en").unwrap(), ["en"]);
        assert_eq!(parse_set(" EN + fr+en+chi_sim ").unwrap(), ["en", "fr", "chi_sim"]);
        assert!(is_set("en+fr") && !is_set("en"));
    }

    #[test]
    fn a_malformed_or_oversized_set_is_refused() {
        for bad in ["", "en+", "+fr", "en++fr", "en+f r", "en;fr", "en+../x", "aaaaaaaaaaaaaaaaa"] {
            assert!(parse_set(bad).is_err(), "{bad:?}");
        }
        let nine = ["a", "b", "c", "d", "e", "f", "g", "h", "i"].join("+");
        assert!(parse_set(&nine).unwrap_err().contains("at most 8"));
        assert_eq!(parse_set(&(nine.replace("+i", "+a"))).unwrap().len(), 8, "a repeat does not count twice");
    }
}
