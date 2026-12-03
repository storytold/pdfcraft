//! Text that runs on from one line to the next.
//!
//! The reading blocks keep style boundaries (#4158), so a sentence with a bold name or an italic
//! word in it reaches the exporter as several blocks, and `layout::paragraphs` joins only the ones
//! that run on along one line. A sentence that wraps onto the next line after
//! such a run came out as one paragraph per line. [`join_wrapped`] joins a paragraph whose last
//! line reaches the right edge of the page's text with the one that starts just below it at the
//! same left edge, in the same size: the text wrapped there. Headings, list items, a line that
//! ends a sentence and a line with paragraph space after it stay apart.
//!
//! A list item's bullet is often a block of its own: drawn in a symbol font, a tab stop before
//! the item's text. Table detection read such a list as a two-column table, bullets in one
//! column and the items in the other. [`bullet_items`] pairs each bullet with its text, so the
//! text runs on from its bullet and the bullets stay out of table detection.

use super::layout::{Block, EDGE_TOL, Page, Run, first_row, last_row, text_end};
use super::typo::{UPRIGHT, WORD_SPACE, first_word_width, one_line, same_line, would_fit_next_word};
use std::collections::HashSet;

/// Bullets that mark a list item wherever they stand, including the Symbol and Wingdings bullets
/// Word writes into its PDFs (U+F0B7, U+F0A7).
const BULLETS: [char; 11] = ['•', '◦', '▪', '‣', '⁃', '●', '○', '■', '□', '\u{F0B7}', '\u{F0A7}'];

/// The character a bullet shows. Word and LibreOffice write a symbol font's bullet as the
/// private-use code point the font keeps it at (U+F0B7, the bullet of Symbol and OpenSymbol;
/// U+F0A7, the square of Wingdings), which only that font draws: anywhere else it is a missing
/// glyph. These are the Unicode characters those fonts draw there.
pub(crate) fn bullet_char(c: char) -> char {
    match c {
        '\u{F0B7}' => '•',
        '\u{F0A7}' => '▪',
        c => c,
    }
}

/// A list item's label and where its text starts, when `runs` open with a bullet: the bullet (as
/// [`bullet_char`]), how many leading runs it takes, and how many bytes it takes from the start
/// of the next run's text (the bullet and the space after it, or the space a run after a
/// separate bullet starts with). A bullet drawn as a block of its own ([`is_bullet`]: a dash or
/// a middle dot too) is the first run; a bullet written in front of its text in one run (`• Item`)
/// counts only when it is one of [`BULLETS`] followed by a space.
pub(crate) fn list_label(runs: &[Run]) -> Option<(char, usize, usize)> {
    let first = runs.first()?;
    let rest = runs.get(1..).unwrap_or_default();
    if is_bullet(first.block) && rest.iter().any(|r| !r.text.trim().is_empty()) {
        let c = first.text.trim().chars().next()?;
        let lead = rest.first().map_or(0, |r| r.text.len() - r.text.trim_start().len());
        return Some((bullet_char(c), 1, lead));
    }
    let mut chars = first.text.char_indices();
    let (_, c) = chars.next()?;
    let (i, space) = chars.next()?;
    let text = first.text.get(i..)?;
    if !BULLETS.contains(&c) || !space.is_whitespace() || text.trim().is_empty() {
        return None;
    }
    Some((bullet_char(c), 0, first.text.len() - text.trim_start().len()))
}

/// How a numbered list item's label is written: `1.`, `1)` or `a)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Numbering {
    Dot,
    Paren,
    LetterParen,
}

/// The number a label like `12.`, `3)` or `c)` gives its item, and how it is written: one to
/// three digits (at least 1) and a dot or a closing parenthesis, or a lowercase letter and a
/// closing parenthesis (`a.` and capitals are left out: they are as often an initial).
pub(crate) fn number_of(label: &str) -> Option<(Numbering, u32)> {
    let digits = label.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        // ASCII digits are one byte each: the cut falls on a character boundary.
        let mut rest = label.get(digits..)?.chars();
        let (mark, end) = (rest.next()?, rest.next());
        let n: u32 = label.get(..digits)?.parse().ok().filter(|n| *n >= 1 && digits <= 3 && end.is_none())?;
        return match mark {
            '.' => Some((Numbering::Dot, n)),
            ')' => Some((Numbering::Paren, n)),
            _ => None,
        };
    }
    let mut chars = label.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(c @ 'a'..='z'), Some(')'), None) => Some((Numbering::LetterParen, u32::from(c) - u32::from('a') + 1)),
        _ => None,
    }
}

/// The label `n` is written as in a list numbered as `kind`, as [`number_of`] reads it and Word
/// shows it: `12.`, `3)` or `c)`. `None` for a letter past `z`, which [`number_of`] never reads.
pub(crate) fn label_text(kind: Numbering, n: u32) -> Option<String> {
    match kind {
        Numbering::Dot => Some(format!("{n}.")),
        Numbering::Paren => Some(format!("{n})")),
        Numbering::LetterParen => {
            let c = char::from_u32(u32::from('a').checked_add(n.checked_sub(1)?)?).filter(char::is_ascii_lowercase)?;
            Some(format!("{c})"))
        }
    }
}

/// A numbered list item's label and where its text starts, as [`list_label`] says for a bullet:
/// how it is numbered, its number, how many leading runs the label takes, and how many bytes it
/// takes from the start of the next run's text. The label is a run of its own, or opens the
/// first run followed by a space.
pub(crate) fn number_label(runs: &[Run]) -> Option<(Numbering, u32, usize, usize)> {
    let first = runs.first()?;
    let rest = runs.get(1..).unwrap_or_default();
    let text = first.text.trim_start();
    if let Some((kind, n)) = number_of(text.trim_end())
        && rest.iter().any(|r| !r.text.trim().is_empty())
    {
        let lead = rest.first().map_or(0, |r| r.text.len() - r.text.trim_start().len());
        return Some((kind, n, 1, lead));
    }
    let end = text.find(char::is_whitespace)?;
    let (kind, n) = number_of(text.get(..end)?)?;
    let after = text.get(end..)?;
    if after.trim().is_empty() {
        return None;
    }
    let skipped = first.text.len() - after.trim_start().len();
    Some((kind, n, 0, skipped))
}

/// Dashes and a middle dot: list markers at the start of a line, punctuation inside one.
const DASHES: [char; 4] = ['-', '\u{2013}', '\u{2014}', '·'];

/// How far (as a multiple of the font size) the space between two lines may be from none, and
/// they still follow each other within a paragraph: more is paragraph spacing.
const LINE_GAP: f64 = 0.5;

/// How close to the right edge of the page's text a full line ends: within this many times the
/// font size, or this fraction of the text's width, whichever is more (a ragged line ends short
/// of the edge by up to a long word).
const FULL_LINE: (f64, f64) = (3.0, 0.12);

/// How far (points) the first line of a paragraph may start from the left edge of the line above
/// it and still be at the same left edge.
const SAME_LEFT: f64 = 2.0;

/// How many paragraph pairs [`join_wrapped`] may compare on one page. Any earlier paragraph can
/// hold the line a paragraph wraps from: on a page of columns, the other columns' paragraphs that
/// start between the two lines come between them, as many as there are columns and lines. Past
/// the budget the paragraphs left stand on their own, so a hostile page of many stays quick.
const WRAP_BUDGET: usize = 4_000_000;

/// How far after its bullet (as a multiple of the bullet's size) a list item's text may start: a
/// tab stop away.
const BULLET_GAP: f64 = 3.0;

/// How many blocks [`bullet_items`] may look at on one page, so that a page of many bullets stays
/// quick; past it, the bullets left are not taken for bullets.
const BULLET_BUDGET: usize = 1_000_000;

/// Takes a step from `budget`: whether there was one left.
pub(crate) fn step(budget: &mut usize) -> bool {
    budget.checked_sub(1).map(|left| *budget = left).is_some()
}

/// Whether a block is a bullet drawn on its own: one bullet, dash or middle dot, no wider than one
/// and a half times its size.
pub(crate) fn is_bullet(b: &Block) -> bool {
    let mut chars = b.text.trim().chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return false };
    (BULLETS.contains(&c) || DASHES.contains(&c)) && b.rect[2] - b.rect[0] <= 1.5 * b.size
}

/// Marks that call out a note: a footnote's `*`, `**` or dagger set before its text.
const NOTE_MARKS: [char; 3] = ['*', '\u{2020}', '\u{2021}'];

/// Whether a block is a note's mark drawn on its own: one to three of [`NOTE_MARKS`], no wider than
/// one and a half times its size each.
pub(crate) fn is_note_mark(b: &Block) -> bool {
    let text = b.text.trim();
    let n = text.chars().count();
    (1..=3).contains(&n) && text.chars().all(|c| NOTE_MARKS.contains(&c)) && b.rect[2] - b.rect[0] <= 1.5 * b.size * n as f64
}

/// Whether no other block on `blocks[i]`'s line starts left of it. Each block looked at takes a
/// step from `budget`; when the budget runs out the answer is no.
fn opens_line(i: usize, blocks: &[Block], budget: &mut usize) -> bool {
    let Some(a) = blocks.get(i) else { return false };
    for (j, b) in blocks.iter().enumerate() {
        if !step(budget) {
            return false;
        }
        if j != i && b.rect[0] < a.rect[0] && same_line(a.rect, b.rect) {
            return false;
        }
    }
    true
}

/// The list items of a page whose bullet is a block of its own, as (bullet, text): the text is the
/// block that starts nearest after the bullet on its line, within [`BULLET_GAP`] times its size.
/// A dash or a middle dot is a bullet only when it opens its line; inside a line it is
/// punctuation, or a table cell's "none". A note's mark ([`is_note_mark`]) that opens its line
/// labels its note the same way. The items' texts of a list all start at one tab stop,
/// so the search looks through every block that starts there, within [`BULLET_BUDGET`].
pub(crate) fn bullet_items(blocks: &[Block]) -> Vec<(usize, usize)> {
    // Every block by where its first row starts, as the text is matched: a block whose later rows
    // reach back left of the bullet still starts its first row after it.
    let mut by_start: Vec<(f64, usize)> = blocks.iter().enumerate().map(|(i, b)| (first_row(b)[0], i)).collect();
    by_start.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut budget = BULLET_BUDGET;
    let mut out = Vec::new();
    for (ai, a) in blocks.iter().enumerate().filter(|(_, b)| is_bullet(b) || is_note_mark(b)) {
        // The text may start a point inside the bullet's box, as a run that continues another can.
        let k = by_start.partition_point(|(x, _)| *x < a.rect[2] - 1.0);
        let text = by_start
            .get(k..)
            .unwrap_or_default()
            .iter()
            .take_while(|(x, _)| *x <= a.rect[2] + BULLET_GAP * a.size)
            .take_while(|_| step(&mut budget))
            .filter(|(_, bi)| *bi != ai)
            .filter_map(|(_, bi)| blocks.get(*bi).map(|b| (*bi, b)))
            // The text's first row is on the bullet's line and starts nearest it: a block whose
            // box reaches back under the bullet from its later rows (the rest of the item after a
            // link or a note's mark) starts its first row further along the line.
            .filter(|(_, b)| {
                let first = first_row(b);
                same_line(a.rect, first)
                    && first[0] <= a.rect[2] + BULLET_GAP * a.size
                    && (a.rotation - b.rotation).abs() <= UPRIGHT
                    && !is_bullet(b)
                    && !is_note_mark(b)
            })
            .min_by(|(_, x), (_, y)| first_row(x)[0].total_cmp(&first_row(y)[0]))
            .map(|(bi, _)| bi);
        let Some(text) = text else { continue };
        // Inside a line, a dash is punctuation and a note's mark refers to a note.
        let inline_mark = is_note_mark(a) || a.text.trim().chars().next().is_some_and(|c| DASHES.contains(&c));
        if !inline_mark || opens_line(ai, blocks, &mut budget) {
            out.push((ai, text));
        }
    }
    out
}

/// Whether `text` is a list item's number or letter set on its own: one to three digits, one
/// letter, or a roman numeral of up to four letters in one case, and a full stop or a closing
/// parenthesis ("1.", "a.", "12)", "iv.", "XII)"). These are the labels a list's numbering
/// formats write (ECMA-376 §17.18.59, `decimal`, `lowerLetter`, `lowerRoman` and their capital
/// forms); an abbreviation ("etc.", "e.g.", "No.") is no label.
pub(crate) fn is_item_label(text: &str) -> bool {
    let t = text.trim();
    let Some(mark) = t.chars().last() else { return false };
    let Some(head) = t.strip_suffix(mark) else { return false };
    let digits = head.chars().all(|c| c.is_ascii_digit()) && (1..=3).contains(&head.len());
    let letter = head.chars().count() == 1 && head.chars().all(char::is_alphabetic);
    let roman = (1..=4).contains(&head.len())
        && (head.chars().all(|c| matches!(c, 'i' | 'v' | 'x' | 'l' | 'c')) || head.chars().all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C')));
    matches!(mark, '.' | ')') && (digits || letter || roman)
}

/// The numbered and lettered list items of a page whose text wraps onto further rows, as (label,
/// text): the label ("1.", "a.") is a block of one row, and the item's text starts after it on its
/// line, within [`BULLET_GAP`] times its size. The text is a block of several rows that either
/// wraps back under its label (its later rows start at the column's edge, so its box starts left of
/// its own first line and it reads as no run on from its label) or hangs at its first row's start
/// ([`hangs`]: a hanging indent, the label in the room it leaves, as a worksheet sets its lines).
/// An item of one row is in the same list when its label and its text stand where such an item's
/// do (the list's tab stops). At most [`BULLET_BUDGET`] blocks are looked at.
pub(crate) fn wrapped_label_items(blocks: &[Block]) -> Vec<(usize, usize)> {
    let mut budget = BULLET_BUDGET;
    let labels: Vec<usize> = blocks
        .iter()
        .enumerate()
        .take_while(|_| step(&mut budget))
        .filter(|(_, b)| b.row_boxes.len() <= 1 && b.rect[2] - b.rect[0] <= 3.0 * b.size && is_item_label(&b.text))
        .map(|(i, _)| i)
        .collect();
    if labels.is_empty() {
        return Vec::new();
    }
    // Every block, by where its first row starts.
    let mut by_start: Vec<(f64, usize)> = blocks.iter().enumerate().map(|(i, b)| (first_row(b)[0], i)).collect();
    by_start.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The text on label `a`'s line that starts nearest after it and passes `fits`.
    let mut text_of = |a: &Block, ai: usize, fits: &dyn Fn(&Block) -> bool| {
        let k = by_start.partition_point(|(x, _)| *x < a.rect[2] - 1.0);
        by_start
            .get(k..)
            .unwrap_or_default()
            .iter()
            .take_while(|(x, _)| *x <= a.rect[2] + BULLET_GAP * a.size)
            .take_while(|_| step(&mut budget))
            .filter_map(|(_, bi)| blocks.get(*bi).map(|b| (*bi, b)))
            .find(|(bi, b)| *bi != ai && same_line(a.rect, first_row(b)) && (a.rotation - b.rotation).abs() <= UPRIGHT && fits(b))
            .map(|(bi, _)| bi)
    };
    let mut out = Vec::new();
    let mut rest = Vec::new();
    for ai in labels {
        let Some(a) = blocks.get(ai) else { continue };
        match text_of(a, ai, &|b: &Block| b.row_boxes.len() > 1 && (b.rect[0] < a.rect[0] - 1.0 || hangs(b))) {
            Some(text) => out.push((ai, text)),
            None => rest.push(ai),
        }
    }
    // Where the items of several rows put their labels (by their left and right edges: a list sets
    // its numbers flush left or flush right at the label's tab, ECMA-376 §17.9.7 `lvlJc`) and their
    // texts. An item of one row found here sets its own label's edges, so "10." set flush right
    // under "9." is found from a "9." whose item has one row too.
    let edges = |ai: usize, ti: usize| Some((label_edges(blocks.get(ai)?), first_row(blocks.get(ti)?)[0]));
    let mut stops: Vec<([f64; 2], f64)> = out.iter().filter_map(|&(ai, ti)| edges(ai, ti)).take(MAX_LIST_STOPS).collect();
    while !rest.is_empty() && stops.len() < MAX_LIST_STOPS {
        let before = rest.len();
        rest.retain(|&ai| {
            let Some(a) = blocks.get(ai) else { return false };
            let [left, right] = label_edges(a);
            let mut tabs = stops.iter().filter(|(e, _)| (e[0] - left).abs() <= EDGE_TOL || (e[1] - right).abs() <= EDGE_TOL).map(|(_, tab)| *tab);
            let Some(text) = tabs.find_map(|tab| text_of(a, ai, &|b: &Block| b.row_boxes.len() <= 1 && (b.rect[0] - tab).abs() <= EDGE_TOL)) else {
                return true;
            };
            out.push((ai, text));
            stops.extend(edges(ai, text));
            false
        });
        if rest.len() == before {
            break;
        }
    }
    out
}

/// Whether the rows of `b`, a block of several, all start where its first does: a hanging indent,
/// as a list item's text hangs at its tab stop after its label.
fn hangs(b: &Block) -> bool {
    let start = first_row(b)[0];
    b.row_boxes.len() > 1 && b.row_boxes.iter().all(|r| (r[0] - start).abs() <= SAME_LEFT)
}

/// Where a list item's label `a` starts and ends on the page: its box's left edge, and where its
/// text ends ([`text_end`]).
fn label_edges(a: &Block) -> [f64; 2] {
    [a.rect[0], text_end(a)]
}

/// At most this many tab stops of a page's lists are kept for [`wrapped_label_items`].
const MAX_LIST_STOPS: usize = 64;

/// Whether `text` opens like a list item: a bullet, a dash or `*`; one to three digits followed
/// by `.` or `)`; or one letter followed by `)` ("a)", "а)"); then a space or nothing. "1.5 kg",
/// "i.e." and "2026. Year" are text.
pub(crate) fn list_item(text: &str) -> bool {
    let t = text.trim_start();
    let Some(first) = t.chars().next() else { return false };
    if BULLETS.contains(&first) || DASHES.contains(&first) || first == '*' {
        return true;
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    // ASCII digits are one byte each and `first` is one whole character, so both cuts fall on
    // character boundaries.
    let (rest, marks): (&str, &[char]) = if (1..=3).contains(&digits) {
        (t.get(digits..).unwrap_or_default(), &['.', ')'])
    } else if digits == 0 && first.is_alphabetic() {
        (t.get(first.len_utf8()..).unwrap_or_default(), &[')'])
    } else {
        return false;
    };
    let mut after = rest.chars();
    after.next().is_some_and(|c| marks.contains(&c)) && after.next().is_none_or(char::is_whitespace)
}

/// Whether a line's text ends a sentence (closing quotes and brackets aside). Text set without
/// paragraph spacing gives no other sign that a paragraph ends there, so such a line is left
/// apart from the next rather than joined to it wrongly.
pub(crate) fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .trim_end_matches(['"', '\'', '”', '’', '“', '»', ')', ']', '」', '』'])
        .ends_with(['.', '!', '?', ':', ';', '…', '。', '！', '？'])
}

/// Whether a line's text ends in a page reference: its last word is a number, a range of numbers
/// ("28-30") or a list of them ("8, 13"), as an index entry's locators are. A leader ([`leaders`])
/// set close up to the number ends the word before it, as a space does.
pub(crate) fn ends_in_reference(text: &str) -> bool {
    let word = text.trim_end().rsplit(char::is_whitespace).next().unwrap_or_default();
    let word = leaders(word).last().map_or(word, |l| word.get(l.span.end..).unwrap_or_default());
    word.chars().any(|c| c.is_ascii_digit()) && word.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '\u{2013}' | ','))
}

/// The characters a leader repeats: the period, the one-, two- and three-dot leaders (U+2024,
/// U+2025, U+2026) and the middle dot, the leaders a tab stop draws (ECMA-376 Part 1, `ST_TabTlc`:
/// dot and middle dot). A row of underscores or hyphens is a blank to fill in or a rule, not a
/// leader to an entry.
const LEADER_DOTS: [char; 5] = ['.', '\u{2024}', '\u{2025}', '\u{2026}', '\u{00B7}'];

/// The most dots an ellipsis has: three, or four where it follows a sentence's own period (The
/// Chicago Manual of Style, on ellipses), set close or with spaces between. More dots in a row
/// are a leader.
const MAX_ELLIPSIS: usize = 4;

/// How many spaces the gaps between one leader's dots may differ by. A leader repeats its dot at
/// a constant pitch (a tab leader, TeX's `\leaders`), so its gaps are alike; the text gives each
/// gap as whole spaces, rounded, and a space advances about as far as a dot does, so a gap may
/// come out one space, about one dot advance, wider or narrower than the others.
const LEADER_PITCH_SLACK: usize = 1;

/// A leader in a run's text: a row of one dot ([`LEADER_DOTS`]), close or spaced by spaces at a
/// constant pitch ([`LEADER_PITCH_SLACK`]), longer than an ellipsis ([`MAX_ELLIPSIS`]), which carries the eye from an entry to its
/// number (a table of contents, an index, a price list, a worksheet's line). `span` is the bytes of the run's text it takes, with the
/// spaces around it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Leader {
    pub(crate) dot: char,
    pub(crate) span: std::ops::Range<usize>,
}

/// The leaders in `text`, left to right.
pub(crate) fn leaders(text: &str) -> Vec<Leader> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let end_of = |k: usize| chars.get(k).map_or(text.len(), |&(at, _)| at);
    let mut out = Vec::new();
    let mut k = 0;
    while let Some(&(_, dot)) = chars.get(k) {
        if !LEADER_DOTS.contains(&dot) {
            k += 1;
            continue;
        }
        // The dots go on while the next character is the dot, or spaces and then the dot: a
        // leader's dots are set close or spaced, as widely as its pitch puts them, and that pitch
        // is constant: a gap wider or narrower than the others by more than the slack ends it.
        let (mut last, mut dots) = (k, 1);
        let mut gaps: Option<(usize, usize)> = None;
        loop {
            let spaces = chars.get(last + 1..).unwrap_or_default().iter().take_while(|&&(_, c)| c == ' ').count();
            if chars.get(last + 1 + spaces).map(|&(_, c)| c) != Some(dot) {
                break;
            }
            let (low, high) = gaps.map_or((spaces, spaces), |(low, high)| (low.min(spaces), high.max(spaces)));
            if high.abs_diff(low) > LEADER_PITCH_SLACK {
                break;
            }
            gaps = Some((low, high));
            last += 1 + spaces;
            dots += 1;
        }
        if dots > MAX_ELLIPSIS {
            let mut first = k;
            while first > 0 && chars.get(first - 1).is_some_and(|&(_, c)| c.is_whitespace()) {
                first -= 1;
            }
            let mut after = last + 1;
            while chars.get(after).is_some_and(|&(_, c)| c.is_whitespace()) {
                after += 1;
            }
            out.push(Leader { dot, span: end_of(first)..end_of(after) });
            k = after;
        } else {
            k = last + 1;
        }
    }
    out
}

/// How far apart (points) the dots are set of the leader `b` opens with ([`leaders`]): the width
/// of its row, shared out by its characters, that the leader's characters take, over its dots.
/// `None` when `b` is more than one row, opens with no leader, or is not measured.
pub(crate) fn opening_leader_pitch(b: &Block) -> Option<f64> {
    if b.row_boxes.len() > 1 {
        return None;
    }
    let l = leaders(&b.text).into_iter().next()?;
    if !b.text.get(..l.span.start)?.trim().is_empty() {
        return None;
    }
    let span = b.text.get(l.span.clone())?;
    let dots = span.chars().filter(|c| *c == l.dot).count();
    let chars = b.text.chars().count();
    let row = first_row(b);
    let width = row[2] - row[0];
    if dots == 0 || chars == 0 || !(width.is_finite() && width > 0.0) {
        return None;
    }
    Some(width * span.chars().count() as f64 / chars as f64 / dots as f64)
}

/// Whether a leader on `line` (its runs, left to right) leads to text after it: the line is an
/// entry, which ends where its number does by design, so it is no wrap.
pub(crate) fn leads_to_text(line: &[&Run]) -> bool {
    let mut led = false;
    for r in line {
        let mut at = 0;
        for l in leaders(&r.text) {
            if led && !r.text.get(at..l.span.start).unwrap_or_default().trim().is_empty() {
                return true;
            }
            led = true;
            at = l.span.end;
        }
        if led && !r.text.get(at..).unwrap_or_default().trim().is_empty() {
            return true;
        }
    }
    false
}

/// How wide (points) the first word of `run` is on the page, on its block's first row
/// ([`first_word_width`]); infinite when that row has no characters.
fn run_first_word(run: &Run) -> f64 {
    let line = run.block.text.lines().next().unwrap_or_default().trim();
    first_word_width(run.block.row_words.first().map(Vec::as_slice), &run.text, line, first_row(run.block)).unwrap_or(f64::INFINITY)
}

/// Whether `c` is of the writing that puts no space between words: Chinese and Japanese
/// characters, their punctuation and fullwidth forms. A line that wraps between two of them
/// joins without a word space.
fn unspaced(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{30FF}' // CJK punctuation, Hiragana, Katakana
            | '\u{31F0}'..='\u{31FF}' // Katakana extension
            | '\u{3400}'..='\u{4DBF}' // CJK extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK unified ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
            | '\u{FF01}'..='\u{FF9F}' // fullwidth forms, halfwidth Katakana
            | '\u{20000}'..='\u{3FFFF}' // CJK extension B onwards
    )
}

/// The longest word (characters) [`Words`] keeps, and the most words it keeps: a hostile page of
/// one endless word or of millions of words stays bounded.
const MAX_WORD: usize = 64;
const MAX_WORDS: usize = 1_000_000;

/// Whether `c` belongs to a word as [`Words`] reads them: a letter, a digit or a hyphen.
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-'
}

/// The words a document sets on its lines, in lower case, read from each row as the PDF draws it
/// (a block's rows, or the lines of its text): a word with hyphens in it ("auxílio-reclusão"),
/// and each of its parts. A word that ends its row in a hyphen is left out: it is a piece of a
/// word the row broke, or a word broken at its own hyphen, and only the rest of the document
/// tells which ([`soften_wrap_hyphen`]).
#[derive(Debug, Default)]
pub(crate) struct Words(HashSet<String>);

impl Words {
    /// The words of `pages`.
    pub(crate) fn of(pages: &[Page]) -> Words {
        let mut words = Words::default();
        for b in pages.iter().flat_map(|p| &p.blocks) {
            if b.rows.is_empty() {
                b.text.lines().for_each(|line| words.add_row(line));
            } else {
                b.rows.iter().for_each(|row| words.add_row(&row.text));
            }
        }
        words
    }

    fn add_row(&mut self, row: &str) {
        let row = row.trim_end();
        let mut tokens = row.split(|c: char| !word_char(c)).filter(|t| !t.is_empty()).peekable();
        while let Some(token) = tokens.next() {
            if tokens.peek().is_none() && row.ends_with('-') {
                break;
            }
            let token = token.trim_matches('-');
            if token.is_empty() || token.chars().count() > MAX_WORD {
                continue;
            }
            let parts = token.split('-').filter(|p| !p.is_empty() && token.contains('-'));
            for word in std::iter::once(token).chain(parts) {
                if self.0.len() >= MAX_WORDS {
                    return;
                }
                self.0.insert(word.to_lowercase());
            }
        }
    }

    fn has(&self, word: &str) -> bool {
        self.0.contains(&word.to_lowercase())
    }

    /// Whether the piece `head` ends with (what precedes a hyphen that ends a row, back to the
    /// word's start) and the start of `next` (the row after) are one word broken to fit the line:
    /// the document sets the two joined as a word elsewhere ("interpreter" for "in-" and
    /// "terpreter"), and never with the hyphen between them inside a row ("auxílio-reclusão").
    fn broken(&self, head: &str, next: &str) -> bool {
        let start = head.char_indices().rev().take_while(|(_, c)| word_char(*c)).last().map_or(head.len(), |(i, _)| i);
        let head = head.get(start..).unwrap_or_default().trim_start_matches('-');
        let end = next.char_indices().find(|(_, c)| !word_char(*c)).map_or(next.len(), |(i, _)| i);
        let tail = next.get(..end).unwrap_or_default().trim_end_matches('-');
        !head.is_empty() && !tail.is_empty() && self.has(&format!("{head}{tail}")) && !self.has(&format!("{head}-{tail}"))
    }
}

/// At a wrap after `out`, before the row `next`: a hyphen that ends `out` between letters and is
/// followed by a lower-case letter becomes a soft hyphen (U+00AD), which shows only where the
/// word breaks again, when `words` say it broke a word to fit the line ([`Words::broken`]): the
/// document sets the word whole elsewhere ("in-terpreter", "interpreter"). As a soft hyphen the
/// word reads whole wherever it reflows. Any other hyphen stays: one the document also sets
/// inside a row ("auxílio-reclusão"), one before anything but a lower-case letter
/// ("Trace-Monkey", "pages 10-12"), and one nothing tells about: a soft hyphen would drop it from
/// the text wherever the word doesn't break there, while a hyphen kept shows at most where the
/// word was no compound. The PDF's own soft hyphen (U+00AD) is no hyphen here and stays soft. In
/// a monospace font (`font`, the PDF font `out` ends in) a hyphen stays: code is set without
/// hyphenation, and a wrap after a hyphen there is the identifier's own ("bitops-bitwise-and").
pub(crate) fn soften_wrap_hyphen(out: &mut String, next: &str, font: &str, words: &Words) {
    if monospace(font) {
        return;
    }
    let mut tail = out.chars().rev();
    let (Some('-'), Some(before)) = (tail.next(), tail.next()) else { return };
    let head = out.get(..out.len().saturating_sub(1)).unwrap_or_default();
    if before.is_alphabetic() && next.chars().next().is_some_and(char::is_lowercase) && words.broken(head, next) {
        out.pop();
        out.push('\u{00AD}');
    }
}

/// The families of monospace fonts, by the start of the family's name in lower case without
/// spaces, and words a monospace family's name holds.
const MONOSPACE_STARTS: [&str; 7] = ["courier", "nimbusmon", "liberationmono", "cousine", "cmtt", "lmmono", "lucidaconsole"];
const MONOSPACE_WORDS: [&str; 3] = ["mono", "typewriter", "consol"];

/// Whether the PDF font `base_font` is a monospace (typewriter) face, by its family's name.
pub(crate) fn monospace(base_font: &str) -> bool {
    let Some(family) = super::clip::font_family(base_font).into_iter().next() else { return false };
    let key = super::clip::family_key(&family);
    MONOSPACE_STARTS.iter().any(|s| key.starts_with(s)) || MONOSPACE_WORDS.iter().any(|w| key.contains(w) && !key.contains("monotype"))
}

/// `paras` (a page's paragraphs, in any order) top to bottom, with each paragraph that wraps onto
/// the next line joined to it. `level` is a paragraph's heading level (0 for body text).
pub(crate) fn join_wrapped<'a>(mut paras: Vec<Vec<Run<'a>>>, level: impl Fn(&[Run<'a>]) -> u8, words: &Words) -> Vec<Vec<Run<'a>>> {
    // The left and right edges of the page's text: where a full line starts and ends.
    let (left, right) = paras
        .iter()
        .flatten()
        .map(|r| r.block.rect)
        .filter(|r| r[0].is_finite() && r[2].is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, r), x| (l.min(x[0]), r.max(x[2])));
    if right <= left {
        return paras;
    }
    // Top to bottom, then left to right, by each paragraph's first run.
    paras.sort_by(|a, b| {
        let top_left = |p: &[Run]| p.first().map_or([0.0; 2], |r| [r.block.rect[3], r.block.rect[0]]);
        let (a, b) = (top_left(a), top_left(b));
        b[0].total_cmp(&a[0]).then(a[1].total_cmp(&b[1]))
    });
    // Each paragraph with its heading level. A joined paragraph is body text: only body text joins.
    // On a page of columns, a paragraph that starts on another column's line can come between a
    // line and the line it wraps onto, so the paragraphs just before are all looked at.
    let mut out: Vec<(Vec<Run<'a>>, u8)> = Vec::with_capacity(paras.len());
    let mut budget = WRAP_BUDGET;
    for para in paras {
        let lvl = level(&para);
        let into =
            out.iter_mut().rev().take_while(|_| lvl == 0 && step(&mut budget)).find(|(prev, l)| *l == 0 && wraps_into(prev, &para, [left, right]));
        match into {
            Some((prev, _)) => {
                // The line break was a word space, unless the line ends in a hyphen; the hyphen
                // stays, as it may belong to the word ("well-known"). Chinese and Japanese text
                // wraps between characters, with no space.
                let unspaced_break = |end: &str| {
                    end.chars().next_back().is_some_and(unspaced) && para.first().and_then(|r| r.text.chars().next()).is_some_and(unspaced)
                };
                let next = para.first().map(|r| r.text.as_str()).unwrap_or_default();
                let on_purpose = broken_on_purpose(prev, &para);
                if let Some(end) = prev.last_mut() {
                    soften_wrap_hyphen(&mut end.text, next, &end.block.font, words);
                    // A break on purpose stays one after a run that ends in a space too.
                    if on_purpose {
                        if !end.text.ends_with('\n') {
                            end.text.push('\n');
                        }
                    } else if !end.text.ends_with(char::is_whitespace) && !end.text.ends_with(['-', '\u{00AD}']) && !unspaced_break(&end.text) {
                        end.text.push(' ');
                    }
                }
                prev.extend(para);
            }
            _ => out.push((para, lvl)),
        }
    }
    out.into_iter().map(|(para, _)| para).collect()
}

/// Whether the line `prev` ends on was broken on purpose before `next`, the paragraph whose first
/// line runs on from it: the whole line (every run on it: words and superscript marks are often
/// parts of their own) leaves room for a word space and `next`'s first word in the measure the two
/// set their lines in, the widest of them ([`would_fit_next_word`]). Text that runs on breaks only
/// where the next word doesn't fit. A line set from the measure's left edge ends at its last
/// glyph; any other (centred, or set right) takes its width from the left edge, as Word sets it
/// in the measure. A line that ends in a hyphen, or reaches the measure's right edge, ran on.
fn broken_on_purpose(prev: &[Run], next: &[Run]) -> bool {
    let (Some(last), Some(first)) = (prev.last(), next.first()) else { return false };
    let rows = |r: &Run| if r.block.row_boxes.is_empty() { vec![r.block.rect] } else { r.block.row_boxes.clone() };
    let [left, right] = prev
        .iter()
        .chain(next)
        .flat_map(rows)
        .filter(|r| r[0].is_finite() && r[2].is_finite())
        .fold([f64::INFINITY, f64::NEG_INFINITY], |[l, r], x| [l.min(x[0]), r.max(x[2])]);
    let end = last_row(last.block);
    let on_line: Vec<[f64; 4]> = prev.iter().rev().map(|r| last_row(r.block)).take_while(|r| same_line(*r, end)).collect();
    let line_left = on_line.iter().map(|r| r[0]).fold(f64::INFINITY, f64::min);
    let line_right = on_line.iter().map(|r| r[2]).fold(f64::NEG_INFINITY, f64::max);
    let space = WORD_SPACE * first.block.size.max(1.0);
    let hyphen = last.text.trim_end().ends_with(['-', '\u{00AD}']);
    if hyphen || !(line_left.is_finite() && line_right.is_finite() && left.is_finite() && right.is_finite()) || line_right >= right - space {
        return false;
    }
    let line_end = if line_left <= left + space { line_right } else { left + (line_right - line_left) };
    would_fit_next_word(line_end + space, right, run_first_word(first))
}

/// Whether the body text paragraph `prev` ends in a full line whose text runs on in `next`, the
/// body text paragraph just below it. `[left, right]` are the edges of the page's text.
fn wraps_into(prev: &[Run], next: &[Run], [left, right]: [f64; 2]) -> bool {
    let (Some(last), Some(first)) = (prev.last(), next.first()) else { return false };
    let (a, b) = (last.block, first.block);
    // The line `prev` ends on and the one `next` starts on: their last and first rows.
    let (end, start) = (last_row(a), first_row(b));
    let size = a.size;
    let alike = size.is_finite() && size > 0.0 && (a.size - b.size).abs() <= 0.5 && a.rotation.abs() <= UPRIGHT && b.rotation.abs() <= UPRIGHT;
    // A label set as a block of its own ("a.", [`wrapped_label_items`]) opens an item too.
    let label = next.len() > 1 && is_item_label(&first.text);
    if !alike || !one_line(end[3] - end[1], size) || list_item(&first.text) || label || ends_sentence(&last.text) {
        return false;
    }
    // The last line: the runs at the end of `prev` that share the last run's line.
    let on_last_line: Vec<&Run> = prev.iter().rev().take_while(|r| same_line(last_row(r.block), end)).collect();
    // A line whose leader leads to its number ends there by design, however full it is.
    if leads_to_text(&on_last_line.iter().rev().copied().collect::<Vec<_>>()) {
        return false;
    }
    let line_right = on_last_line.iter().map(|r| last_row(r.block)[2]).fold(f64::NEG_INFINITY, f64::max);
    // A list item's label (a bullet, a dash, "2.") hangs left of its text: on the item's first
    // line, the line starts where the text after the label does, and the item's lines wrap there.
    let label = prev.first().filter(|r| prev.len() > 1 && (is_bullet(r.block) || is_note_mark(r.block) || is_item_label(&r.text)));
    let line_left =
        on_last_line.iter().filter(|r| !label.is_some_and(|l| std::ptr::eq(l, **r))).map(|r| last_row(r.block)[0]).fold(f64::INFINITY, f64::min);
    let full = line_right >= right - (FULL_LINE.0 * size).max(FULL_LINE.1 * (right - left));
    // A line ends where it does because the next word would not fit. A line that ends in page
    // references (an index entry, "Pensions and annuities 28-30") before a line that opens with a
    // capitalised word short enough to have fitted after it ended there by choice: the next line
    // is a new entry.
    if ends_in_reference(&last.text)
        && first.text.trim_start().starts_with(char::is_uppercase)
        && would_fit_next_word(line_right, right, run_first_word(first))
    {
        return false;
    }
    // The next line starts under the last one, or at the text's left edge: the last line may be
    // a paragraph's indented first.
    let same_left = (start[0] - line_left).abs() <= SAME_LEFT || ((start[0] - left).abs() <= SAME_LEFT && line_left >= start[0]);
    // An entry's turnover line (its leader leads to its number) is indented under the entry's
    // first: tables of contents and indexes indent an entry's runover lines.
    let first_line: Vec<&Run> = next.iter().take_while(|r| same_line(first_row(r.block), start)).collect();
    let turnover = start[0] >= line_left - SAME_LEFT && leads_to_text(&first_line);
    // In the same column, not the one before: the next line starts left of where the last one
    // ends, and its runs reach under it, or it starts less than that line's width left of it (a
    // short last line).
    let next_right = next.iter().take_while(|r| same_line(first_row(r.block), start)).map(|r| first_row(r.block)[2]).fold(start[2], f64::max);
    let under = start[0] < line_right && (next_right > line_left || line_left - start[0] <= line_right - line_left);
    // Just below: no paragraph space between the two lines.
    let gap = end[1] - start[3];
    full && (same_left || turnover) && under && (-LINE_GAP * size..=LINE_GAP * size).contains(&gap)
}
