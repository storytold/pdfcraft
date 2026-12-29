//! `spell_check_comments`: the words in comment text that a word list does not know.
use crate::{Args, Automation, Result, failed};
use pdfcraft_spell::Dictionary;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

const DEFAULT_LIMIT: usize = 1000;
const MAX_USER_WORDS: usize = 10_000;
/// Candidate spellings tried for suggestions in one call, over all returned words: enough for
/// thousands of words with a Latin alphabet; past it words get none.
const SUGGESTION_BUDGET: usize = 2_000_000;
/// Largest word list read: room for [`pdfcraft_spell::MAX_WORDS`] words of ordinary length, so a
/// larger file is refused before it is read rather than held and scanned in the request loop.
const MAX_DICTIONARY_BYTES: u64 = 128 * 1024 * 1024;

/// Read a resolved word list of at most [`MAX_DICTIONARY_BYTES`]. Only a regular file is opened:
/// opening a pipe waits until something writes to it. Its size (from the file system) is checked
/// first, and the read stops one byte past the cap, so a list that grows meanwhile is never
/// buffered beyond it.
fn read_word_list(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let io = |e: std::io::Error| failed(format!("{}: {e}", path.display()));
    let too_large = || failed(format!("the dictionary is larger than {} MiB", MAX_DICTIONARY_BYTES >> 20));
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() {
        return Err(failed(format!("{}: not a regular file", path.display())));
    }
    if meta.len() > MAX_DICTIONARY_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).map_err(io)?.take(MAX_DICTIONARY_BYTES + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > MAX_DICTIONARY_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

impl Automation {
    pub(crate) fn spell_check_comments(&self, a: &Args) -> Result<Value> {
        // The document and page are checked before the word list is read, which costs far more.
        let all = self.comments(a)?;
        let only = match a.opt_int("page")? {
            Some(_) => Some(self.page(a)?),
            None => None,
        };
        let path = self.resolve(a.str("dictionary")?, false)?;
        // The list's text is dropped once read, so it is not held beside the dictionary.
        let mut dictionary = {
            let bytes = read_word_list(&path)?;
            let text = String::from_utf8(bytes).map_err(|_| failed("the dictionary is not UTF-8 text: give a word list with one word per line"))?;
            Dictionary::from_word_list(&text)
        };
        if dictionary.is_empty() {
            return Err(failed("the dictionary holds no words: give a word list with one word per line"));
        }
        let user_words = match a.get("words") {
            Some(_) => a.strs("words")?,
            None => Vec::new(),
        };
        if user_words.len() > MAX_USER_WORDS {
            return Err(Args::wrong("words", "at most 10000 words"));
        }
        let rejected: Vec<&str> = user_words.iter().copied().filter(|w| !dictionary.add_word(w)).collect();
        let limit = a.opt_int("limit")?.map_or(DEFAULT_LIMIT, |l| l.clamp(1, 10_000) as usize);

        let mut results = Vec::new();
        let mut checked = 0usize;
        let mut total = 0usize;
        let mut complete = true;
        let mut budget = SUGGESTION_BUDGET;
        let mut suggested: HashMap<String, Option<Vec<String>>> = HashMap::new();
        // Comments and replies as comment_list lists them, a reply with its comment's page: review
        // states, group members and replies to no listed comment are neither.
        for comment in crate::comments::listed_comments(&all, only) {
            let Some(text) = comment.contents.as_deref().filter(|t| !t.trim().is_empty()) else { continue };
            checked += 1;
            let outcome = dictionary.check(text);
            if !outcome.complete {
                complete = false;
            }
            for m in outcome.misspellings {
                total += 1;
                if results.len() < limit {
                    // Only words that are returned get suggestions, each word once.
                    let suggestions = suggested.entry(m.word.clone()).or_insert_with(|| dictionary.suggest_within(&m.word, &mut budget));
                    results.push(json!({
                        "page": comment.page + 1, "index": comment.index + 1, "id": comment.name,
                        "word": m.word, "start": m.start, "end": m.end, "suggestions": suggestions.as_deref().unwrap_or_default(),
                    }));
                }
            }
        }
        Ok(json!({
            "checked": checked, "count": total, "misspellings": results, "truncated": total > results.len(),
            "complete": complete, "suggestions_complete": suggested.values().all(Option::is_some),
            "dictionary_words": dictionary.len(), "dictionary_truncated": dictionary.truncated(), "rejected_words": rejected,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_list_is_read_unless_it_is_past_the_cap_or_not_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.txt");
        std::fs::File::create(&big).unwrap().set_len(MAX_DICTIONARY_BYTES + 1).unwrap();
        let err = read_word_list(&big).unwrap_err().to_string();
        assert!(err.contains("larger than 128 MiB"), "{err}");
        let small = dir.path().join("small.txt");
        std::fs::write(&small, "word\n").unwrap();
        assert_eq!(read_word_list(&small).unwrap(), b"word\n");
        let mut others = vec![dir.path().to_path_buf()];
        #[cfg(unix)]
        {
            let pipe = dir.path().join("pipe.txt");
            if std::process::Command::new("mkfifo").arg(&pipe).status().is_ok_and(|s| s.success()) {
                others.push(pipe);
            }
        }
        for path in others {
            let err = read_word_list(&path).unwrap_err().to_string();
            assert!(err.contains("not a regular file"), "{err}");
        }
    }
}
