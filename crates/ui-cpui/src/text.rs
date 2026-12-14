//! The interface's own words, in French.
//!
//! Every sentence the interface shows is written in English at its call site — `tr("Open…")`,
//! `fill("Add a {name}", &[&name])` — and French lives in [`fr`], which `cargo xtask french`
//! generates: from the craft-i18n catalogue for the sentences it already translates, and from
//! `crates/ui-cpui/fr-extra.tsv` for this front end's own. A sentence with no French yet shows in
//! English, and `cargo xtask french --check` lists it.

mod fr;

use std::fmt::{self, Write as _};

/// The French for `english`, or `english` itself while its translation is missing.
pub(crate) fn tr(english: &'static str) -> &'static str {
    match fr::TABLE.binary_search_by(|(source, _)| (*source).cmp(english)) {
        Ok(index) => fr::TABLE[index].1,
        Err(_) => english,
    }
}

/// The French for `english` with its `{}` placeholders filled from `values`, in order. A sentence
/// with fewer placeholders than values drops the rest, as `format!` ignores unused arguments.
pub(crate) fn fill(english: &'static str, values: &[&dyn fmt::Display]) -> String {
    let template = tr(english);
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    for value in values {
        let Some((before, after)) = rest.split_once("{}") else { break };
        out.push_str(before);
        // Writing into a String cannot fail.
        let _ = write!(out, "{value}");
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The French for a sentence that is only known at run time, such as an engine message; the
/// sentence itself when it has no translation.
pub(crate) fn found(text: &str) -> &str {
    match fr::TABLE.binary_search_by(|(source, _)| (*source).cmp(text)) {
        Ok(index) => fr::TABLE[index].1,
        Err(_) => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_and_has_no_twice_the_same_sentence() {
        for pair in fr::TABLE.windows(2) {
            assert!(pair[0].0 < pair[1].0, "{:?} comes before {:?}", pair[0].0, pair[1].0);
        }
    }

    #[test]
    fn a_known_sentence_takes_the_place_of_its_placeholders() {
        let filled = fill("Attached {} to page {}", &[&"contrat.pdf", &3]);
        assert!(filled.contains("contrat.pdf") && filled.contains('3'), "{filled}");
        assert!(!filled.contains("{}"), "{filled}");
    }

    #[test]
    fn an_unknown_sentence_keeps_the_words_it_was_given() {
        assert_eq!(tr("A sentence this front end never translates"), "A sentence this front end never translates");
    }
}
