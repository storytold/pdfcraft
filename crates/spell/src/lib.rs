//! Spell checking of plain text against a word list.
//!
//! A [`Dictionary`] is a set of words read from a plain word list (one word per line, `#` starts a
//! comment line). PdfCraft ships no dictionary: the list comes from the caller, so any language
//! works and no word list's licence is taken on here. A user dictionary is more words added with
//! [`Dictionary::add_word`].
//!
//! Matching is case-aware the way people expect: a word listed in lower case is also right
//! capitalised or in capitals, a word listed with capitals of its own ("iPhone", "Paris") is right
//! only as written, except that a listed capitalised word is also right in capitals.
//! Text that is not prose is left alone: anything with a digit in it, web and e-mail addresses,
//! and single letters.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Most words a dictionary holds; further words are refused and [`Dictionary::truncated`] says so.
pub const MAX_WORDS: usize = 2_000_000;
/// Longest word, in characters, that is stored, checked or given suggestions.
pub const MAX_WORD_CHARS: usize = 64;
/// Most suggestions returned for one word.
pub const MAX_SUGGESTIONS: usize = 5;
/// Most characters of one text that are checked; the rest is left unchecked.
pub const MAX_TEXT_CHARS: usize = 1_000_000;
/// Most candidate spellings [`Dictionary::suggest`] tries for one word. Each letter of a large
/// alphabet (a CJK word list) adds about two candidates per character of the word, so this caps
/// the work one word can cost.
pub const MAX_CANDIDATES_PER_WORD: usize = 200_000;

/// A misspelled word and where it is, in characters (not bytes) from the start of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Misspelling {
    pub word: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Dictionary {
    /// Words listed in lower case.
    lower: BTreeSet<String>,
    /// Words listed with a capital, as written.
    cased: BTreeSet<String>,
    /// Each cased word's lower-case form, to the first such word in sort order: lets a suggestion
    /// find a cased entry without scanning them all.
    cased_by_lower: BTreeMap<String, String>,
    /// Capitals of lower-case and capitalised words that lowercasing does not turn back into the
    /// word ("STRASSE" for "straße"), so they are still right in capitals.
    irregular_capitals: BTreeSet<String>,
    /// Every letter the words use, lower-cased: what suggestions insert and substitute.
    alphabet: BTreeSet<char>,
    truncated: bool,
}

impl Dictionary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a word list: one word per line, blank lines and lines starting with `#` ignored.
    /// Lines that are not a single word (spaces, digits) are skipped.
    pub fn from_word_list(text: &str) -> Self {
        let mut dictionary = Self::new();
        for line in text.lines() {
            let word = line.trim().trim_start_matches('\u{feff}');
            if !word.is_empty() && !word.starts_with('#') {
                dictionary.add_word(word);
                // Full: every later word would be refused, so the rest is not read.
                if dictionary.truncated {
                    break;
                }
            }
        }
        dictionary
    }

    /// Add one word (also a user's own). `false` when it is empty, too long, holds anything but
    /// letters and apostrophes, or the dictionary is full.
    pub fn add_word(&mut self, word: &str) -> bool {
        let word = normalise(word.trim());
        let count = word.chars().count();
        if count == 0 || count > MAX_WORD_CHARS || !word.chars().all(is_word_char) || !word.chars().any(char::is_alphabetic) {
            return false;
        }
        if self.len() >= MAX_WORDS {
            self.truncated = true;
            return false;
        }
        let lower = lowercase(&word);
        let capitals = normalise(&word.to_uppercase());
        // The letters of its capitals too: "WEISX" can become "WEISS" (for "weiß") only with "s".
        self.alphabet.extend(lower.chars().chain(lowercase(&capitals).chars()));
        if (word == lower || is_capitalised(&word)) && lowercase(&capitals) != lower {
            self.irregular_capitals.insert(capitals);
        }
        if word == lower {
            self.lower.insert(word);
        } else {
            self.cased_by_lower
                .entry(lower)
                .and_modify(|first| {
                    if word < *first {
                        first.clone_from(&word);
                    }
                })
                .or_insert_with(|| word.clone());
            self.cased.insert(word);
        }
        true
    }

    pub fn len(&self) -> usize {
        self.lower.len() + self.cased.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Words were refused because the dictionary reached [`MAX_WORDS`].
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Is this one word spelled right? (A word, not a sentence: see [`Dictionary::check`].)
    pub fn knows(&self, word: &str) -> bool {
        let word = normalise(word);
        let lower = lowercase(&word);
        if word == lower {
            return self.lower.contains(&word);
        }
        if self.cased.contains(&word) {
            return true;
        }
        if has_capital_initial(&word) {
            return self.lower.contains(&lower);
        }
        if is_all_capitals(&word) {
            return self.lower.contains(&lower) || self.cased.contains(&normalise(&capitalise(&lower))) || self.irregular_capitals.contains(&word);
        }
        false
    }

    /// Every misspelled word in `text`, in order. Suggestions are not part of it: they cost far
    /// more than the lookup, so a caller asks [`Dictionary::suggest_within`] only for the words it
    /// reports.
    ///
    /// `complete` is false when characters past [`MAX_TEXT_CHARS`] were not examined.
    pub fn check(&self, text: &str) -> CheckResult {
        let (words, complete) = words_of(text);
        let mut misspellings = Vec::new();
        // An empty dictionary would flag everything: nothing is known, so nothing is claimed.
        if !self.is_empty() {
            for (start, end, word) in words {
                if !self.knows(&word) {
                    misspellings.push(Misspelling { word, start, end });
                }
            }
        }
        CheckResult { misspellings, complete }
    }

    /// Words one edit away from `word` (a letter dropped, added, changed or two swapped), in the
    /// case of `word`: alphabetical, as there is no frequency data to rank by. Empty when the word
    /// needs more than [`MAX_CANDIDATES_PER_WORD`] tries.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut budget = MAX_CANDIDATES_PER_WORD;
        self.suggest_within(word, &mut budget).unwrap_or_default()
    }

    /// [`Dictionary::suggest`] drawing each candidate it tries from `budget`, so several words can
    /// share one bound. `None` when the budget ran out before every candidate was tried: a partial
    /// list would not be the first words alphabetically, so none is given.
    pub fn suggest_within(&self, word: &str, budget: &mut usize) -> Option<Vec<String>> {
        let word = normalise(word);
        let chars: Vec<char> = lowercase(&word).chars().collect();
        // A capital sigma lowercases to σ or, ending a word, ς: an edit can move the end, so each
        // candidate's sigmas are lowercased again ("ΚΌΣΜΟΣΧ" less "Χ" is "κόσμος").
        let capital_sigma = word.contains('Σ');
        if chars.is_empty() || chars.len() > MAX_WORD_CHARS {
            return Some(Vec::new());
        }
        let mut found = BTreeMap::new();
        let mut candidate = String::new();
        let mut consider = |parts: &[&[char]], found: &mut BTreeMap<String, String>| {
            let Some(left) = budget.checked_sub(1) else { return false };
            *budget = left;
            candidate.clear();
            candidate.extend(parts.iter().flat_map(|part| part.iter()));
            if capital_sigma {
                candidate = lowercase(&candidate.replace(['σ', 'ς'], "Σ"));
            }
            if let Some(suggestion) = self.suggestion_for(&candidate, &word)
                // The word itself is no suggestion, but another case of it is ("cAt" → "cat").
                && suggestion != word
            {
                found.insert(candidate.clone(), suggestion);
            }
            true
        };
        for i in 0..=chars.len() {
            let (head, tail) = chars.split_at(i);
            if let Some((_, rest)) = tail.split_first() {
                if !consider(&[head, rest], &mut found) {
                    return None;
                }
                if let [a, b, after @ ..] = tail
                    && a != b
                    && !consider(&[head, &[*b, *a], after], &mut found)
                {
                    return None;
                }
                for letter in &self.alphabet {
                    if !consider(&[head, &[*letter], rest], &mut found) {
                        return None;
                    }
                }
            }
            for letter in &self.alphabet {
                if !consider(&[head, &[*letter], tail], &mut found) {
                    return None;
                }
            }
        }
        // Alphabetical by what is returned, whatever its case: "straße" comes out as "STRASSE",
        // which sorts before "STRATE". Two entries can come out the same ("straße" and "strasse").
        let mut suggestions: Vec<(String, String)> = found.into_values().map(|s| (lowercase(&s), s)).collect();
        suggestions.sort_unstable();
        suggestions.dedup();
        Some(suggestions.into_iter().map(|(_, s)| s).take(MAX_SUGGESTIONS).collect())
    }

    /// The dictionary word a lower-case `candidate` stands for, in the case `word` is typed in.
    fn suggestion_for(&self, candidate: &str, word: &str) -> Option<String> {
        let shape = || {
            normalise(&if is_all_capitals(word) {
                candidate.to_uppercase()
            } else if is_capitalised(word) {
                capitalise(candidate)
            } else {
                candidate.to_string()
            })
        };
        if self.lower.contains(candidate) {
            let shaped = shape();
            return self.knows(&shaped).then_some(shaped);
        }
        // Cased entries ("Paris", "iPhone"): shape like lower-case ones when that form is known
        // (so "PARI" → "PARIS"), otherwise keep the stored spelling ("iPhone").
        if let Some(stored) = self.cased_by_lower.get(candidate) {
            let shaped = shape();
            return Some(if self.knows(&shaped) { shaped } else { stored.clone() });
        }
        // Capitals that spell a word differently ("STRASSE" for "straße") are right only in
        // capitals, so only a word typed in capitals can be one of them.
        if !self.irregular_capitals.is_empty() && is_all_capitals(word) {
            let capitals = normalise(&candidate.to_uppercase());
            return self.irregular_capitals.contains(&capitals).then_some(capitals);
        }
        None
    }
}

/// Misspellings found in a text, and whether the whole text was examined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    pub misspellings: Vec<Misspelling>,
    /// False when characters past [`MAX_TEXT_CHARS`] were skipped.
    pub complete: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphabetic() || c == '\'' || is_combining_mark(c)
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}' | '\u{2018}' | '\u{02bc}')
}

/// A letter that is not an apostrophe: U+02BC is alphabetic, yet joins letters only between them.
fn is_letter(c: char) -> bool {
    c.is_alphabetic() && !is_apostrophe(c)
}

/// Typographic apostrophes are the plain one, and accents are composed (NFC), so "é" typed as
/// e + U+0301 is the same word as a precomposed "é".
fn normalise(word: &str) -> String {
    word.nfc().map(|c| if matches!(c, '\u{2019}' | '\u{2018}' | '\u{02bc}') { '\'' } else { c }).collect()
}

/// Lower case, composed again: "J" + U+030C lowercases to "j" + U+030C, which is "ǰ" in NFC.
fn lowercase(word: &str) -> String {
    word.to_lowercase().nfc().collect()
}

fn is_all_capitals(word: &str) -> bool {
    word.chars().filter(|c| c.is_alphabetic()).count() > 1 && word == word.to_uppercase()
}

fn is_capitalised(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(char::is_uppercase) && chars.as_str() == lowercase(chars.as_str())
}

/// Capitalised, also with a titlecase initial ("ǅungla"), which `char::is_uppercase` does not
/// count. Only lookups use it: suggestions keep [`is_capitalised`], so they are not shaped as "Ǆ".
fn has_capital_initial(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(|first| !first.to_lowercase().eq([first])) && chars.as_str() == lowercase(chars.as_str())
}

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The words to check in `text` with their character range. Whitespace-separated pieces that are
/// not prose (a digit, `@`, `://`, `www.`) are skipped whole; elsewhere a word is a run of
/// letters, with apostrophes only between letters ("don't", not "'quoted'").
///
/// Stops after [`MAX_TEXT_CHARS`] characters. Each piece is consumed only up to the remaining
/// budget, plus [`MAX_WORD_CHARS`] of look-ahead (so a word that starts inside the budget and
/// would cross it is detected and left out), plus one character to see that the piece continues.
/// The non-prose test sees the whole piece read, look-ahead included, so an e-mail address that
/// crosses the limit is still one; a piece still running after the look-ahead could be one too,
/// so none of its words are taken. Words that end inside the budget keep their ranges. The second
/// return value is false when any character past the limit was not examined.
fn words_of(text: &str) -> (Vec<(usize, usize, String)>, bool) {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut complete = true;
    let mut rest = text;
    while !rest.is_empty() {
        if offset >= MAX_TEXT_CHARS {
            complete = false;
            break;
        }
        let remaining = MAX_TEXT_CHARS - offset;
        let scan_limit = remaining.saturating_add(MAX_WORD_CHARS);
        // A piece runs up to and including its whitespace. It is read here, not by splitting, so
        // only the budgeted prefix plus look-ahead is ever scanned: one further character detects
        // that a space-free piece continues, without reading the rest of the run.
        let mut piece_chars = Vec::new();
        let mut piece_bytes = 0usize;
        let mut ended = false;
        for c in rest.chars().take(scan_limit) {
            piece_chars.push(c);
            piece_bytes += c.len_utf8();
            if c.is_whitespace() {
                ended = true;
                break;
            }
        }
        rest = rest.get(piece_bytes..).unwrap_or_default();
        let piece_continues = !ended && !rest.is_empty();
        if piece_continues || piece_chars.len() > remaining {
            complete = false;
        }
        if piece_continues {
            // The rest of this piece (and later pieces) lie past what we examine.
            break;
        }
        let scan: String = piece_chars.iter().collect();
        let trimmed = scan.trim_end();
        let lower = lowercase(trimmed);
        let prose = !trimmed.chars().any(|c| c.is_numeric() || c == '@') && !lower.contains("://") && !starts_like_a_web_address(&lower);
        if prose {
            collect_words(&scan, offset, MAX_TEXT_CHARS, &mut out);
        }
        offset = offset.saturating_add(piece_chars.len());
    }
    (out, complete)
}

/// `www.` at the start of a piece, also after opening punctuation: `(www.example.org)`, `"www.…"`.
fn starts_like_a_web_address(lower: &str) -> bool {
    lower.trim_start_matches(|c: char| !c.is_alphanumeric()).starts_with("www.")
}

fn collect_words(piece: &str, base: usize, limit: usize, out: &mut Vec<(usize, usize, String)>) {
    let chars: Vec<char> = piece.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let abs = base + i;
        if abs >= limit {
            break;
        }
        if !chars.get(i).is_some_and(|&c| is_letter(c)) {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        while let Some(&c) = chars.get(end) {
            let inner_apostrophe = is_apostrophe(c) && chars.get(end + 1).is_some_and(|&n| is_letter(n));
            // Marks belong to the letter before them (Devanagari's virama is not alphabetic).
            if is_letter(c) || is_combining_mark(c) || inner_apostrophe {
                end += 1;
            } else {
                break;
            }
        }
        let length = end - start;
        let abs_start = base + start;
        let abs_end = base + end;
        // A single letter with its marks ("x\u{301}") is still a single letter.
        let letters = chars.get(start..end).map_or(0, |word| word.iter().filter(|&&c| is_letter(c)).count());
        if letters > 1
            && length <= MAX_WORD_CHARS
            && abs_end <= limit
            && let Some(word) = chars.get(start..end)
        {
            out.push((abs_start, abs_end, word.iter().collect()));
        }
        i = end.max(i + 1);
    }
}

#[cfg(test)]
mod tests;
