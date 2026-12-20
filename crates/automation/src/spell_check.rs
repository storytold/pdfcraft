//! `spell_check_comments`: the words in comment text that a word list does not know.
use crate::{Args, Automation, Result, failed};
use pdfcraft_spell::Dictionary;
use serde_json::{Value, json};
use std::collections::HashMap;

const DEFAULT_LIMIT: usize = 1000;
const MAX_USER_WORDS: usize = 10_000;
/// Candidate spellings tried for suggestions in one call, over all returned words: enough for
/// thousands of words with a Latin alphabet; past it words get none.
const SUGGESTION_BUDGET: usize = 2_000_000;

impl Automation {
    pub(crate) fn spell_check_comments(&self, a: &Args) -> Result<Value> {
        let path = self.resolve(a.str("dictionary")?, false)?;
        // The list's text is dropped once read, so it is not held beside the dictionary.
        let mut dictionary = {
            let bytes = crate::read_input(&path)?;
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
        let only = match a.opt_int("page")? {
            Some(_) => Some(self.page(a)?),
            None => None,
        };
        let limit = a.opt_int("limit")?.map_or(DEFAULT_LIMIT, |l| l.clamp(1, 10_000) as usize);

        let mut results = Vec::new();
        let mut checked = 0usize;
        let mut total = 0usize;
        let mut complete = true;
        let mut budget = SUGGESTION_BUDGET;
        let mut suggested: HashMap<String, Option<Vec<String>>> = HashMap::new();
        // Comments and replies as comment_list threads them: review states and group members are
        // neither, so their text is not checked.
        for comment in self.comments(a)?.iter().filter(|c| c.state.is_none() && !c.is_group_member() && only.is_none_or(|p| c.page == p)) {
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
