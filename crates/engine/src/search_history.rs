//! Recent searches for one open document or view. Never serialized or saved with the PDF.

/// A small, most-recent-first list of phrases, retaining the exact text for case-sensitive searches.
#[derive(Default)]
pub struct SearchHistory {
    queries: Vec<String>,
}

impl SearchHistory {
    /// Record a search the reader acted on. Ignore empty or very long input instead of
    /// retaining document-sized selections or offering a truncated phrase that searches differently.
    pub fn remember(&mut self, query: &str) {
        if query.chars().take(201).count() > 200 || query.trim().is_empty() {
            return;
        }
        self.queries.retain(|q| q != query);
        self.queries.insert(0, query.to_owned());
        self.queries.truncate(10);
    }

    pub fn queries(&self) -> &[String] {
        &self.queries
    }

    pub fn clear(&mut self) {
        self.queries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_keeps_exact_phrases_and_evicts_the_oldest() {
        let mut history = SearchHistory::default();
        for n in 0..12 {
            history.remember(&format!("page {n}"));
        }
        history.remember("page 2");
        history.remember("Page 2");
        history.remember(" ");
        history.remember(&"界".repeat(201));
        assert_eq!(&history.queries()[..3], ["Page 2", "page 2", "page 11"]);
        assert_eq!(history.queries().last().unwrap(), "page 4");
        assert_eq!(history.queries().len(), 10);
    }
}
