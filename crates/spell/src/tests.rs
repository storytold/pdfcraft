use super::*;

fn english() -> Dictionary {
    Dictionary::from_word_list("# test list\nthe\ncat\nsat\non\nmat\ndon't\nParis\niPhone\nNASA\n\nplease\ncheck\nthis\n")
}

#[test]
fn a_misspelled_word_is_found_with_its_character_range_and_a_suggestion() {
    let found = english().check("The cat sta on the mat");
    assert!(found.complete);
    assert_eq!(found.misspellings, vec![Misspelling { word: "sta".into(), start: 8, end: 11 }]);
    assert_eq!(english().suggest("sta"), vec!["sat".to_string()]);
}

#[test]
fn suggestions_draw_on_a_shared_budget() {
    let d = english();
    let mut budget = 10;
    assert_eq!(d.suggest_within("caat", &mut budget), None);
    assert_eq!(budget, 0);
    let mut budget = MAX_CANDIDATES_PER_WORD;
    assert_eq!(d.suggest_within("caat", &mut budget), Some(vec!["cat".to_string()]));
    assert!(budget > 0 && budget < MAX_CANDIDATES_PER_WORD);
}

#[test]
fn a_large_alphabet_bounds_the_suggestions_for_a_long_word() {
    let letters: Vec<char> = (0..20_000).filter_map(|k| char::from_u32(0x4e00 + k)).collect();
    let list: String = letters.chunks(2).map(|pair| format!("{}\n", pair.iter().collect::<String>())).collect();
    let d = Dictionary::from_word_list(&list);
    let short: String = [letters[0], letters[0]].iter().collect();
    assert!(!d.suggest(&short).is_empty());
    let long: String = std::iter::repeat_n(letters[0], MAX_WORD_CHARS).collect();
    assert!(d.suggest(&long).is_empty());
}

#[test]
fn ranges_count_characters_not_bytes() {
    let found = english().check("Ünï the caat");
    assert!(found.complete);
    assert_eq!(found.misspellings.iter().map(|m| (m.word.as_str(), m.start, m.end)).collect::<Vec<_>>(), vec![("Ünï", 0, 3), ("caat", 8, 12)]);
}

#[test]
fn case_follows_how_a_word_is_listed() {
    let d = english();
    assert!(d.knows("cat") && d.knows("Cat") && d.knows("CAT"));
    assert!(d.knows("Paris") && d.knows("PARIS") && !d.knows("paris"));
    assert!(d.knows("iPhone") && !d.knows("Iphone") && !d.knows("iphone"));
    assert!(d.knows("NASA") && !d.knows("Nasa"));
}

#[test]
fn apostrophes_join_letters_and_quotes_do_not() {
    let d = english();
    assert!(d.check("don\u{2019}t 'cat' the").misspellings.is_empty());
    assert_eq!(d.check("dont").misspellings.len(), 1);
}

#[test]
fn text_that_is_not_prose_is_left_alone() {
    let d = english();
    assert!(d.check("the https://example.org/zzz on zzq@example.org, item7 b2b www.zzz.org x").misspellings.is_empty());
}

#[test]
fn a_web_address_in_brackets_or_quotes_is_left_alone() {
    let d = english();
    for text in ["(www.zzz.org)", "\"www.zzz.org\"", "\u{201c}www.zzz.org\u{201d}", "[WWW.ZZZ.ORG]"] {
        assert!(d.check(text).misspellings.is_empty(), "{text}");
    }
    // Prose that merely contains "www." later in a piece is still checked.
    assert_eq!(d.check("zzwww.").misspellings.len(), 1);
}

#[test]
fn cased_entries_sharing_a_lower_case_form_suggest_the_same_word_in_any_order() {
    let mut forward = Dictionary::new();
    let mut backward = Dictionary::new();
    for word in ["iPhone", "IPhone"] {
        assert!(forward.add_word(word));
    }
    for word in ["IPhone", "iPhone"] {
        assert!(backward.add_word(word));
    }
    assert_eq!(forward.suggest("iphon"), backward.suggest("iphon"));
    assert_eq!(forward.suggest("iphon").len(), 1);
}

#[test]
fn a_user_word_makes_a_word_right() {
    let mut d = english();
    assert_eq!(d.check("check Zorblax").misspellings.len(), 1);
    assert!(d.add_word("Zorblax"));
    assert!(d.check("check Zorblax").misspellings.is_empty());
    assert!(!d.add_word("two words") && !d.add_word("") && !d.add_word("abc1") && !d.add_word(&"a".repeat(MAX_WORD_CHARS + 1)));
}

#[test]
fn an_empty_dictionary_claims_nothing() {
    assert!(Dictionary::new().check("anything at all").misspellings.is_empty());
}

#[test]
fn suggestions_keep_the_case_and_are_bounded() {
    let d = english();
    assert_eq!(d.suggest("Caat"), vec!["Cat".to_string()]);
    assert_eq!(d.suggest("THEE"), vec!["THE".to_string()]);
    assert!(d.suggest(&"x".repeat(MAX_WORD_CHARS + 1)).is_empty());
    assert!(d.suggest("").is_empty());
}

#[test]
fn hostile_text_does_not_panic() {
    let d = english();
    let text = "\u{0}\u{feff}'''\u{2019}a\u{2019}\u{2019}b é\u{301}\u{301} 𝔘𝔫𝔦 ".repeat(1000);
    let _ = d.check(&text);
    let _ = d.check(&"x".repeat(100_000));
}

#[test]
fn mixed_case_dictionary_words_are_suggested() {
    let d = english();
    assert_eq!(d.suggest("iPhon"), vec!["iPhone".to_string()]);
    assert_eq!(d.suggest("IPHON"), vec!["iPhone".to_string()]);
    assert_eq!(d.suggest("iphon"), vec!["iPhone".to_string()]);
    let mut mcdonald = Dictionary::new();
    assert!(mcdonald.add_word("McDonald"));
    assert_eq!(mcdonald.suggest("McDonld"), vec!["McDonald".to_string()]);
    assert_eq!(mcdonald.suggest("MCDONLD"), vec!["McDonald".to_string()]);
    assert_eq!(mcdonald.suggest("mcdonld"), vec!["McDonald".to_string()]);
}

#[test]
fn all_caps_typos_of_capitalised_words_are_suggested_in_capitals() {
    // A capitalised dictionary entry is also right in capitals (`knows`), so suggestions for an
    // all-caps typo follow the typed case when that shaped form is known.
    let mut paris = Dictionary::new();
    assert!(paris.add_word("Paris"));
    assert!(paris.knows("PARIS"));
    assert_eq!(paris.suggest("PARI"), vec!["PARIS".to_string()]);
    assert_eq!(paris.suggest("Pari"), vec!["Paris".to_string()]);
    // Lower-case typed form is not known for a capitalised entry: keep the stored spelling.
    assert_eq!(paris.suggest("pari"), vec!["Paris".to_string()]);

    let mut cat = Dictionary::new();
    assert!(cat.add_word("Cat"));
    assert!(cat.knows("CAT"));
    assert_eq!(cat.suggest("CAAT"), vec!["CAT".to_string()]);
    assert_eq!(cat.suggest("Caat"), vec!["Cat".to_string()]);
}

#[test]
fn lower_case_dictionary_suggestions_keep_typed_case_shaping() {
    let mut d = Dictionary::new();
    assert!(d.add_word("cat"));
    assert!(d.add_word("the"));
    assert_eq!(d.suggest("Caat"), vec!["Cat".to_string()]);
    assert_eq!(d.suggest("THEE"), vec!["THE".to_string()]);
    assert_eq!(d.suggest("CAAT"), vec!["CAT".to_string()]);
}

#[test]
fn text_past_the_character_budget_is_left_unchecked() {
    let d = english();
    // A long run of periods, then a misspelling past MAX_TEXT_CHARS: the misspelling is not reported.
    let text = format!("{}zz", ".".repeat(MAX_TEXT_CHARS));
    let found = d.check(&text);
    assert!(found.misspellings.is_empty(), "{:?}", found.misspellings);
    assert!(!found.complete);
    // A word that starts inside the budget and would cross it is also left out.
    let text = format!("{}hello", " ".repeat(MAX_TEXT_CHARS - 2));
    let found = d.check(&text);
    assert!(found.misspellings.iter().all(|m| m.end <= MAX_TEXT_CHARS), "{:?}", found.misspellings);
    assert!(!found.complete);
    // And a misspelling wholly inside the budget is still found, with complete false when more follows.
    let text = format!("caat{}", " ".repeat(MAX_TEXT_CHARS));
    let found = d.check(&text);
    assert_eq!(found.misspellings[0].word, "caat");
    assert!(!found.complete);
    // A single whitespace-free piece longer than the budget: only the budgeted prefix is examined,
    // words that would cross the limit are omitted, and complete is false.
    let text = format!("{}zz", "a".repeat(MAX_TEXT_CHARS));
    let found = d.check(&text);
    assert!(found.misspellings.iter().all(|m| m.end <= MAX_TEXT_CHARS), "{:?}", found.misspellings);
    assert!(!found.complete);
    // Past the look-ahead window inside one unbroken piece, a later misspelling stays unchecked.
    let text = format!("{}{}", "a".repeat(MAX_TEXT_CHARS + MAX_WORD_CHARS + 1), "zz");
    let found = d.check(&text);
    assert!(found.misspellings.is_empty(), "{:?}", found.misspellings);
    assert!(!found.complete);
}

#[test]
fn another_case_of_the_word_is_suggested() {
    let d = english();
    assert!(d.suggest("cAt").contains(&"cat".to_string()));
    assert!(d.suggest("paris").contains(&"Paris".to_string()));
    assert!(!d.suggest("Cat").contains(&"Cat".to_string()));
}

#[test]
fn combining_marks_stay_inside_words() {
    // "नमस्ते": the virama (U+094D) is a combining mark, not a letter.
    let word = "\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947}";
    let mut d = Dictionary::new();
    assert!(d.add_word(word));
    assert!(d.add_word("the"));
    let found = d.check(&format!("the {word} xx{word}"));
    assert_eq!(found.misspellings.iter().map(|m| (m.word.as_str(), m.start, m.end)).collect::<Vec<_>>(), vec![(&*format!("xx{word}"), 11, 19)]);
}

#[test]
fn capitals_that_lowercase_to_another_spelling_are_known() {
    let mut d = Dictionary::new();
    assert!(d.add_word("straße") && d.add_word("Weiß") && d.add_word("iPhone"));
    assert!(d.knows("STRASSE") && d.knows("Straße") && d.knows("WEISS"));
    assert!(!d.knows("IPHONE") && !d.knows("strasse"));
    assert_eq!(d.suggest("STRASE"), vec!["STRASSE".to_string()]);
}

#[test]
fn a_modifier_apostrophe_joins_letters_only_between_them() {
    let d = english();
    assert!(d.check("\u{02bc}cat\u{02bc} don\u{02bc}t").misspellings.is_empty());
}

#[test]
fn digits_of_any_script_mark_text_that_is_not_prose() {
    let d = english();
    assert!(d.check("item\u{0662} item7").misspellings.is_empty());
    assert_eq!(d.check("item").misspellings.len(), 1);
}

#[test]
fn suggestions_are_alphabetical_across_cases_and_not_repeated() {
    let d = Dictionary::from_word_list("bat\nCat\n");
    assert_eq!(d.suggest("aat"), vec!["bat".to_string(), "Cat".to_string()]);
    let d = Dictionary::from_word_list("straße\nstrasse\n");
    assert_eq!(d.suggest("STRASE"), vec!["STRASSE".to_string()]);
}

#[test]
fn composed_and_decomposed_accents_are_the_same_word() {
    let composed = Dictionary::from_word_list("caf\u{e9}\n");
    assert!(composed.check("cafe\u{301} caf\u{e9}").misspellings.is_empty());
    let decomposed = Dictionary::from_word_list("cafe\u{301}\n");
    assert!(decomposed.check("caf\u{e9} cafe\u{301}").misspellings.is_empty());
    let found = composed.check("caf\u{e9} cafe\u{301}e");
    assert_eq!(found.misspellings.iter().map(|m| m.word.as_str()).collect::<Vec<_>>(), vec!["cafe\u{301}e"]);
}

#[test]
fn a_single_letter_with_a_mark_is_left_alone() {
    let d = english();
    assert!(d.check("x\u{301} the").misspellings.is_empty());
    assert_eq!(d.check("x\u{301}y").misspellings.len(), 1);
}

#[test]
fn a_capital_that_lowercases_to_a_mark_is_right_in_capitals() {
    let d = Dictionary::from_word_list("\u{130}stanbul\n");
    assert!(d.knows("\u{130}STANBUL"));
    assert!(d.knows("\u{130}stanbul"));
    assert!(!d.knows("istanbul"));
}

#[test]
fn capitals_that_spell_a_word_differently_are_suggested() {
    let d = Dictionary::from_word_list("stra\u{df}e\n");
    assert_eq!(d.suggest("STRASSX"), vec!["STRASSE".to_string()]);
    assert!(!d.suggest("strassx").contains(&"strasse".to_string()));
}

#[test]
fn an_address_crossing_the_character_budget_is_still_not_prose() {
    let d = english();
    // The "@" lies past the budget, inside the look-ahead: the piece is an address, not "qqq".
    let text = format!("{}qqq@example.org", " ".repeat(MAX_TEXT_CHARS - 3));
    let found = d.check(&text);
    assert!(found.misspellings.is_empty(), "{:?}", found.misspellings);
    assert!(!found.complete);
    // Past the look-ahead too: what the piece is can't be told, so none of it is reported.
    let text = format!("{}qqq.{}@example.org", " ".repeat(MAX_TEXT_CHARS - 3), "x".repeat(MAX_WORD_CHARS));
    let found = d.check(&text);
    assert!(found.misspellings.is_empty(), "{:?}", found.misspellings);
    assert!(!found.complete);
}

#[test]
fn letters_of_capitals_that_spell_a_word_differently_are_suggested() {
    let d = Dictionary::from_word_list("wei\u{df}\n");
    assert_eq!(d.suggest("WEISX"), vec!["WEISS".to_string()]);
    assert!(!d.knows("weiss"));
}

#[test]
fn a_final_sigma_is_settled_after_each_edit() {
    let d = Dictionary::from_word_list("\u{3ba}\u{3cc}\u{3c3}\u{3bc}\u{3bf}\u{3c2}\n");
    // "ΚΌΣΜΟΣΧ" less its "Χ" is "ΚΌΣΜΟΣ", one edit away from the listed "κόσμος".
    assert!(d.suggest("\u{39a}\u{38c}\u{3a3}\u{39c}\u{39f}\u{3a3}\u{3a7}").contains(&"\u{39a}\u{38c}\u{3a3}\u{39c}\u{39f}\u{3a3}".to_string()));
}

#[test]
fn suggestions_sort_by_how_they_are_returned() {
    let d = Dictionary::from_word_list("stra\u{df}e\nstrate\n");
    assert_eq!(d.suggest("STRABE"), vec!["STRASSE".to_string(), "STRATE".to_string()]);
}

#[test]
fn a_capital_with_a_separate_mark_matches_its_composed_lower_case() {
    // "ǰ" has a composed form only in lower case: capitalised, it stays "J" + U+030C.
    let d = Dictionary::from_word_list("\u{1f0}ava\n");
    assert!(d.check("J\u{30c}ava \u{1f0}ava").misspellings.is_empty());
}

#[test]
fn a_titlecase_initial_is_capitalised() {
    let d = Dictionary::from_word_list("\u{1c6}ungla\n");
    assert!(d.knows("\u{1c5}ungla"));
    assert!(!d.knows("\u{1c5}Ungla"));
}
