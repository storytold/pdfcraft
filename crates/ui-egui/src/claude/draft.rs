//! The pictures pasted into a question. Each stands in the text as a marker, `[Image 1]`, where it was pasted; the text is
//! all there is to edit, and a picture is part of the question while its whole marker is in it.

use std::ops::Range;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A picture pasted into a question.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    /// The number in its marker, counted from 1 in each question.
    pub n: usize,
    pub png: PathBuf,
}

/// What stands for picture `n` in the text. Claude reads it too, so it is the same in every language.
pub fn marker(n: usize) -> String {
    format!("[Image {n}]")
}

/// The pictures pasted while a question is written.
#[derive(Clone, Debug, Default)]
pub struct Pasted {
    /// All of them, also those whose marker was deleted: undoing that brings the marker back, and the picture with it.
    pub all: Vec<Picture>,
    /// The marker to put at the caret in the next pass.
    pub(super) insert: Option<String>,
    /// A picture that was pasted in this pass and is not saved yet.
    pub(super) arrived: Option<std::sync::Arc<egui::ColorImage>>,
}

impl Pasted {
    /// The pictures that are in `text`.
    pub fn in_text(&self, text: &str) -> Vec<Picture> {
        self.all.iter().filter(|p| text.contains(&marker(p.n))).cloned().collect()
    }

    /// The number of the next picture: one that no other had while this question was written.
    pub(super) fn next(&self) -> usize {
        self.all.iter().map(|p| p.n).max().unwrap_or(0) + 1
    }
}

/// Where the markers of `pictures` are in `text`, in order.
pub(super) fn markers<'a>(text: &str, pictures: &'a [Picture]) -> Vec<(Range<usize>, &'a Picture)> {
    let mut found: Vec<(Range<usize>, &Picture)> = pictures
        .iter()
        .flat_map(|p| {
            let marker = marker(p.n);
            text.match_indices(&marker).map(|(at, _)| (at..at + marker.len(), p)).collect::<Vec<_>>()
        })
        .collect();
    found.sort_by_key(|(range, _)| range.start);
    found
}

/// A stretch of a question.
#[derive(Clone, Debug, PartialEq)]
pub enum Part<'a> {
    Text(String),
    Picture(&'a Picture),
}

/// A sent question as it is shown: its text and pictures in order. Punctuation that closes a sentence right after a
/// picture goes with the text before it, as it would stand alone under the picture.
pub fn parts<'a>(text: &str, pictures: &'a [Picture]) -> Vec<Part<'a>> {
    let mut out = Vec::new();
    let mut done = 0;
    let add = |text: &str, out: &mut Vec<Part<'a>>| {
        let mut text = text;
        if let [.., Part::Text(before), Part::Picture(_)] = &mut out[..] {
            let rest = text.trim_start_matches(['.', ',', '?', '!', ':', ';', ')', '…']);
            if rest.len() < text.len() && rest.chars().next().is_none_or(char::is_whitespace) {
                before.push_str(&text[..text.len() - rest.len()]);
                text = rest;
            }
        }
        if !text.trim().is_empty() {
            out.push(Part::Text(text.trim().to_owned()));
        }
    };
    for (range, picture) in markers(text, pictures) {
        add(&text[done..range.start], &mut out);
        out.push(Part::Picture(picture));
        done = range.end;
    }
    add(&text[done..], &mut out);
    out
}

/// Takes the rest of a marker that lost one character (Backspace or Delete beside it) out of `text`, which was `before`.
/// Returns where the caret goes then.
pub(super) fn take_broken(before: &str, text: &mut String, pictures: &[Picture]) -> Option<usize> {
    if text.len() + 1 != before.len() {
        return None;
    }
    let at = before.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count();
    let (range, _) = markers(before, pictures).into_iter().find(|(range, _)| range.contains(&at))?;
    text.replace_range(range.start..range.end - 1, "");
    Some(range.start)
}

/// Takes the markers of picture `n` out of `text`, each with a space beside it.
pub(super) fn take_picture(text: &mut String, n: usize) {
    let marker = marker(n);
    for with in [format!(" {marker}"), format!("{marker} "), marker] {
        *text = text.replace(&with, "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Vec<Picture> {
        vec![Picture { n: 1, png: "/a.png".into() }, Picture { n: 2, png: "/b.png".into() }]
    }

    fn shown(text: &str) -> Vec<String> {
        parts(text, &two())
            .into_iter()
            .map(|p| {
                if let Part::Picture(p) = p {
                    format!("<{}>", p.n)
                } else if let Part::Text(t) = p {
                    t
                } else {
                    String::new()
                }
            })
            .collect()
    }

    #[test]
    fn pictures_are_shown_where_they_were_pasted() {
        assert_eq!(shown("é [Image 2] and [Image 1] differ"), ["é", "<2>", "and", "<1>", "differ"]);
        assert_eq!(shown("[Image 3] is only text"), ["[Image 3] is only text"]);
    }

    #[test]
    fn closing_punctuation_does_not_stand_alone_under_a_picture() {
        assert_eq!(shown("what is [Image 1]?"), ["what is?", "<1>"]);
        assert_eq!(shown("[Image 1]? Why"), ["<1>", "? Why"], "there is no text before it to go with");
        assert_eq!(shown("see [Image 1].5"), ["see", "<1>", ".5"], "part of a word stays with it");
    }

    #[test]
    fn a_marker_goes_whole_when_a_key_deletes_one_of_its_characters() {
        let before = "see [Image 1] now";
        for at in 4..13 {
            let mut text = before.to_owned();
            text.remove(at);
            assert_eq!(take_broken(before, &mut text, &two()), Some(4));
            assert_eq!(text, "see  now");
        }
        for at in [3, 13] {
            let mut text = before.to_owned();
            text.remove(at);
            assert_eq!(take_broken(before, &mut text, &two()), None, "a space beside it is a space");
            assert!(text.contains("[Image 1]"));
        }
    }

    #[test]
    fn a_number_is_not_used_twice_in_a_question() {
        let pasted = Pasted { all: two(), ..Default::default() };
        assert_eq!(pasted.in_text("only [Image 1]").len(), 1);
        assert_eq!(pasted.next(), 3);
    }
}
