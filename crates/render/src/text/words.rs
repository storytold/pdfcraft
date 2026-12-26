//! Words inside a run of glyphs set without word gaps, by Unicode word segmentation (UAX #29) with the dictionaries
//! ICU4X provides for scripts written without spaces (Chinese, Japanese, Thai, Lao, Khmer, Burmese): a double click
//! takes one word of such a run, and a word without the punctuation set against it.

use std::sync::LazyLock;

use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::{WordSegmenter, WordSegmenterBorrowed};

use super::PageText;

static SEGMENTER: LazyLock<WordSegmenterBorrowed<'static>> = LazyLock::new(|| WordSegmenter::new_dictionary(WordBreakInvariantOptions::default()));

/// The first and last glyph of the word holding glyph `at` within the run `first..=last` (reading order, no word gap
/// inside), widened to whole glyphs: a ligature glyph holds letters of one word.
pub(super) fn word_in_run(text: &PageText, first: usize, last: usize, at: usize) -> (usize, usize) {
    let Some(glyphs) = text.glyphs.get(first..=last).filter(|_| (first..=last).contains(&at)) else { return (first, last) };
    let mut joined = String::new();
    let starts: Vec<usize> = glyphs
        .iter()
        .map(|g| {
            let start = joined.len();
            joined.push_str(&g.text);
            start
        })
        .collect();
    let target = starts[at - first];
    let mut boundaries = SEGMENTER.segment_str(&joined);
    let mut start = boundaries.next().unwrap_or(0);
    let mut word = (0, joined.len());
    for end in boundaries {
        if target < end {
            word = (start, end);
            break;
        }
        start = end;
    }
    // The glyphs whose text starts in the word, and the glyph the word starts inside.
    let from = starts.partition_point(|&b| b <= word.0).saturating_sub(1);
    let to = starts.partition_point(|&b| b < word.1).saturating_sub(1).max(from);
    (first + from, first + to)
}
