//! Original synthetic PDFs for #9144 row labels: same-baseline placement must not depend on
//! content-stream order or the value's font size. No external document or font file is used.
use std::sync::Arc;

use lopdf::{Document, Object, Stream, dictionary};

use super::{TextGlyph, layout};
use crate::{PageRenderer, RenderConfig};

fn extract(runs: &[(&str, f32, f32, f32)]) -> String {
    extract_in("Helvetica", runs)
}

/// The text of a page drawing `runs`, each `(text, x, baseline, size)`, in the standard font `base_font`.
fn extract_in(base_font: &str, runs: &[(&str, f32, f32, f32)]) -> String {
    let mut document = Document::with_version("1.7");
    let font = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => base_font });
    let operators: String = runs.iter().map(|(text, x, y, size)| format!("BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")).collect();
    let content = document.add_object(Stream::new(dictionary! {}, operators.into_bytes()));
    let pages = document.new_object_id();
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } }, "Contents" => content
    });
    document.objects.insert(pages, dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }.into());
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default());
    assert_eq!(renderer.page_count(), 1);
    let text = renderer.filtered_text(0, Default::default()).unwrap().plain_text();
    let mut actual: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut expected: Vec<char> = runs.iter().flat_map(|(text, _, _, _)| text.chars()).filter(|c| !c.is_whitespace()).collect();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "all synthetic source characters survive");
    text
}

fn label_runs(value_first: bool, value_size: f32, value_y: f32) -> Vec<(&'static str, f32, f32, f32)> {
    let label = ("1", 40.0, 300.0, 10.0);
    let value = ("Sentence value of the row.", 100.0, value_y, value_size);
    let continuation = ("Quoted continuation.", 40.0, 288.0, 10.0);
    if value_first { vec![value, label, continuation] } else { vec![label, value, continuation] }
}

#[test]
fn same_baseline_row_keeps_its_label_across_draw_order_and_value_size() {
    let mut failures = Vec::new();
    for value_first in [false, true] {
        for value_size in [8.0, 10.0, 14.0, 18.0] {
            let text = extract(&label_runs(value_first, value_size, 300.0));
            let lines: Vec<&str> = text.lines().collect();
            let row = lines.iter().position(|line| line.split_whitespace().next() == Some("1") && line.contains("Sentence value of the row."));
            let continuation = lines.iter().position(|line| line.contains("Quoted continuation."));
            let kept = row.zip(continuation).is_some_and(|(row, continuation)| row < continuation);
            if !kept {
                failures.push(format!("value_first={value_first}, value_size={value_size}"));
            }
        }
    }
    assert!(failures.is_empty(), "same-baseline row separated: {}", failures.join("; "));
}

#[test]
fn nearby_text_on_a_different_baseline_is_not_the_labels_value() {
    for value_first in [false, true] {
        let text = extract(&label_runs(value_first, 14.0, 294.0));
        assert!(
            !text.lines().any(|line| line.split_whitespace().next() == Some("1") && line.contains("Sentence value of the row.")),
            "distinct baselines stay distinct: {text}"
        );
    }
}

#[test]
fn prose_columns_keep_their_lines_together_when_right_column_is_drawn_first() {
    let left = [("Left column paragraph one.", 40.0, 300.0, 10.0), ("Left column paragraph two.", 40.0, 288.0, 10.0)];
    let right = [("Right column paragraph one.", 240.0, 300.0, 10.0), ("Right column paragraph two.", 240.0, 288.0, 10.0)];
    for right_first in [false, true] {
        let runs: Vec<_> = if right_first { right.into_iter().chain(left).collect() } else { left.into_iter().chain(right).collect() };
        let text = extract(&runs);
        let lines: Vec<&str> = text.lines().collect();
        let positions: Vec<usize> = [left[0].0, left[1].0, right[0].0, right[1].0]
            .iter()
            .map(|name| lines.iter().position(|line| line == name).expect("each prose line survives separately"))
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "columns stay intact, right_first={right_first}: {text}");
    }
}

/// Entries in side-by-side columns, each `(x of its first line, x of its second line, first baseline, first line,
/// second line)`, the second line `pitch` under the first or empty for a one-line entry; drawn entry by entry, or line
/// by line across.
fn entry_runs(entries: &[(f32, f32, f32, String, String)], pitch: f32, across: bool) -> Vec<(&str, f32, f32, f32)> {
    let mut runs: Vec<_> = entries
        .iter()
        .flat_map(|(x1, x2, y, one, two)| [(one.as_str(), *x1, *y, 10.0), (two.as_str(), *x2, y - pitch, 10.0)])
        .filter(|run| !run.0.is_empty())
        .collect();
    if across {
        runs.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.total_cmp(&b.1)));
    }
    runs
}

/// A narrow first line with the next column's entry on its baseline is the top of its own column, not a row label: the
/// line under it stays in its column, so the entry reads down before the entry beside it. Three columns of two short
/// tokens; a grid of names, the longer second line centred under the first and set tightly under it; phone numbers,
/// three to a row, the number centred under its area code; and a two-line name beside a one-line name with the next
/// name along set a little lower, as entries of a grid row can be, so that the first two share a line on their own.
#[test]
fn a_column_entry_reads_down_before_the_entry_beside_it() {
    let entry = |x1: f32, x2: f32, y: f32, one: &str, two: &str| (x1, x2, y, one.to_owned(), two.to_owned());
    let tokens = vec![entry(10.0, 10.0, 300.0, "L1", "L2"), entry(80.0, 80.0, 300.0, "M1", "M2"), entry(150.0, 150.0, 300.0, "R1", "R2")];
    let names = (0..3)
        .flat_map(|row| {
            (0..3).map(move |column| {
                let (x, cell) = (40.0 + 105.0 * column as f32, format!("{}{}", ["A", "B", "C"][column], row + 1));
                (x, x - 14.0, 300.0 - 40.0 * row as f32, format!("Given {cell}"), format!("Familyname {cell}"))
            })
        })
        .collect();
    let phones = vec![
        entry(48.0, 39.0, 300.0, "(201)", "555-0101"),
        entry(128.0, 119.0, 300.0, "(202)", "555-0102"),
        entry(208.0, 199.0, 300.0, "(203)", "555-0103"),
    ];
    let staggered = vec![
        entry(40.0, 26.0, 300.0, "Given A1", "Familyname A1"),
        entry(145.0, 145.0, 300.0, "Single B1", ""),
        entry(250.0, 236.0, 297.0, "Given C1", "Familyname C1"),
    ];
    let mut failures = Vec::new();
    for (layout, pitch, entries) in [("tokens", 14.0, tokens), ("names", 9.0, names), ("phones", 12.0, phones), ("staggered", 9.0, staggered)] {
        for across in [false, true] {
            let text = extract(&entry_runs(&entries, pitch, across));
            if !reads_entry_by_entry(&text, &entries) {
                failures.push(format!("{layout}, drawn across: {across}\n{text}"));
            }
        }
    }
    assert!(failures.is_empty(), "an entry's lines came apart:\n{}", failures.join("\n"));
}

/// Whether every entry of two lines in `entries` comes out as its first line, alone on its line, followed by its second.
fn reads_entry_by_entry(text: &str, entries: &[(f32, f32, f32, String, String)]) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    entries
        .iter()
        .filter(|(.., two)| !two.is_empty())
        .all(|(_, _, _, one, two)| lines.iter().position(|l| l == one).is_some_and(|i| lines.get(i + 1) == Some(&two.as_str())))
}

/// Whether each `(first, second)` comes out as its first line, alone on its line, followed by its second.
fn reads_down(text: &str, entries: &[(&str, &str)]) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    entries.iter().all(|(one, two)| lines.iter().position(|l| l == one).is_some_and(|i| lines.get(i + 1) == Some(two)))
}

/// `runs` as drawn, or line by line across the page: the top baseline first, left to right.
fn in_order<'a>(runs: &[(&'a str, f32, f32, f32)], across: bool) -> Vec<(&'a str, f32, f32, f32)> {
    let mut runs = runs.to_vec();
    if across {
        runs.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.total_cmp(&b.1)));
    }
    runs
}

/// The width of `text` in Courier at `size`, where every glyph is six tenths of the size wide.
fn courier_width(text: &str, size: f32) -> f32 {
    0.6 * size * text.chars().count() as f32
}

/// An entry's first line is a label only when it is a list marker with a line of text beside it, so entries side by side
/// read down whatever the shape of their lines. Courier, each lower line reaching 5 pt under the entry beside it:
/// a lower line half a point further off the middle of a short first line than half its width, under `Jo` or under the
/// number `7`, beside a name too short to be a line of text; a centred lower line drawn with leading spaces; a
/// flush-left entry beside a flush-right one whose second line sits 2.5 pt lower, or which is set larger; a letter
/// without a stop or bracket, and an area code of three digits in brackets, beside a line of text.
#[test]
fn entries_side_by_side_read_down_unless_a_list_marker_has_a_line_of_text_beside_it() {
    let w = |text: &str| courier_width(text, 10.0);
    let name = "Featherstonehaugh-Lund";
    let off_centre = |one: &'static str| {
        let x2 = 100.0 + w(one) / 2.0 + 0.5 - w(name) / 2.0;
        vec![(one, 100.0 - w(one) / 2.0, 300.0, 10.0), (name, x2, 289.0, 10.0), ("Maximilian", x2 + w(name) - 5.0, 300.0, 10.0)]
    };
    let spaced = "    Featherstonehaugh-Lund";
    let blanks_x = 100.0 - w(name) / 2.0 - w("    ");
    let blanks =
        vec![("Jo", 100.0 - w("Jo") / 2.0, 300.0, 10.0), (spaced, blanks_x, 289.0, 10.0), ("Maximilian", blanks_x + w(spaced) - 5.0, 300.0, 10.0)];
    let right_x = 40.0 + w("Unit 12 Harbourside Road") - 5.0;
    let flush = |size: f32, second: f32| {
        let edge = right_x + courier_width("Level 2 East Wing", size);
        vec![
            ("Unit 4 North", 40.0, 300.0, 10.0),
            ("Unit 12 Harbourside Road", 40.0, 289.0, 10.0),
            ("Level 2 East Wing", right_x, 300.0, size),
            ("Bay 7", edge - courier_width("Bay 7", size), second, size),
        ]
    };
    let area = vec![("(203)", 85.0, 300.0, 10.0), ("639-3160", 76.0, 289.0, 10.0), ("Customer service and general enquiries", 150.0, 300.0, 10.0)];
    let letter = vec![("A", 40.0, 300.0, 10.0), ("Second line", 40.0, 289.0, 10.0), ("A wide one-line neighbour", 80.0, 300.0, 10.0)];
    let layouts = [
        ("off the middle of Jo", off_centre("Jo"), ("Jo", name)),
        ("off the middle of 7", off_centre("7"), ("7", name)),
        ("leading spaces", blanks, ("Jo", name)),
        ("flush right, 2.5 pt lower", flush(10.0, 289.0 - 2.5), ("Unit 4 North", "Unit 12 Harbourside Road")),
        ("flush right, set larger", flush(12.0, 300.0 - 14.4), ("Unit 4 North", "Unit 12 Harbourside Road")),
        ("area code", area, ("(203)", "639-3160")),
        ("bare letter", letter, ("A", "Second line")),
    ];
    let mut failures = Vec::new();
    for (layout, runs, entry) in layouts {
        for across in [false, true] {
            let text = extract_in("Courier", &in_order(&runs, across));
            if !reads_down(&text, &[entry]) {
                failures.push(format!("{layout}, drawn across: {across}\n{text}"));
            }
        }
    }
    assert!(failures.is_empty(), "an entry's lines came apart:\n{}", failures.join("\n"));
}

/// The issue's page as its report describes it: 11 pt type on 12.6 pt lines, a heading close above each clause, Word's
/// empty paragraphs drawn as a space at the margin or left out, the clause's marker at the margin with its instruction
/// after a tab, and the quoted text at the instruction's indent. Three clauses in a row; numbers, dotted numbers, letters
/// in brackets, roman numerals and dashes. Each marker comes out on the line of its instruction, before the quoted text.
#[test]
fn an_instruction_stays_on_the_line_of_its_marker_under_a_close_heading() {
    let instructions =
        ["A new paragraph is added after paragraph 2:", "Rule 4 is replaced by the following:", "The heading of paragraph 2 is replaced:"];
    let quotes = [
        "Every contracting government undertakes to use",
        "Every contracting government shall take the",
        "In particular, the governments undertake to",
    ];
    let mut failures = Vec::new();
    for (markers, tab) in [
        (["1", "2", "3"], 113.5),
        (["2.1", "2.2", "2.3"], 130.0),
        (["(a)", "(b)", "(c)"], 130.0),
        (["iv.", "v.", "vi."], 130.0),
        (["-", "-", "-"], 113.5),
    ] {
        for blanks in [true, false] {
            let (mut runs, mut y) = (Vec::new(), 380.0);
            let mut next = |runs: &mut Vec<(&'static str, f32, f32, f32)>, text: &'static str, x: f32, step: bool| {
                runs.push((text, x, y, 11.0));
                if step {
                    y -= 12.6;
                }
            };
            for i in 0..3 {
                next(&mut runs, ["Rule 5", "Rule 4", "Rule 3"][i], 70.9, true);
                next(&mut runs, ["Provision of radiocommunication services", "Notices to mariners", "Maritime safety"][i], 70.9, true);
                if blanks {
                    next(&mut runs, " ", 70.9, true);
                }
                next(&mut runs, markers[i], 70.9, false);
                next(&mut runs, instructions[i], tab, true);
                if blanks {
                    next(&mut runs, " ", 70.9, true);
                }
                next(&mut runs, quotes[i], tab, true);
                next(&mut runs, "of the region, as set out in the rule above.", tab, true);
            }
            let text = extract(&runs);
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            for i in 0..3 {
                let row = lines.iter().position(|l| l.starts_with(markers[i]) && l.contains(instructions[i]));
                let quote = lines.iter().position(|l| l.contains(quotes[i]));
                if row.zip(quote).is_none_or(|(row, quote)| row >= quote) {
                    failures.push(format!("{} with empty paragraphs: {blanks}, clause {}\n{text}", markers[i], i + 1));
                }
            }
        }
    }
    assert!(failures.is_empty(), "an instruction left its marker's line:\n{}", failures.join("\n"));
}

/// A clause whose sentence wraps onto one short line back at the margin, under its number: the number comes out on its
/// sentence's line and the short line after it, clause by clause.
#[test]
fn a_short_last_line_under_its_number_comes_after_its_sentence() {
    let mut runs = Vec::new();
    let sentences =
        ["Clause one has a value sentence that wraps", "Clause two has a value sentence that wraps", "Clause three has a value sentence that wraps"];
    for (i, sentence) in sentences.iter().enumerate() {
        let y = 300.0 - 30.0 * i as f32;
        runs.extend([(["1", "2", "3"][i], 40.0, y, 10.0), (*sentence, 100.0, y, 10.0), ("here.", 40.0, y - 12.0, 10.0)]);
    }
    let text = extract(&runs);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let in_turn = sentences.iter().enumerate().all(|(i, sentence)| {
        let row = format!("{} {sentence}", i + 1);
        lines.iter().position(|l| *l == row).is_some_and(|k| lines.get(k + 1) == Some(&"here."))
    });
    assert!(in_turn, "a clause came apart:\n{text}");
}

/// The clauses above set solid, 10 pt type on 10 pt lines: two lines apart, each number stacks with the next one as the
/// block rule stacks lines, so the clauses are items of one list. Each short last line under its number is still read
/// after its own sentence and before the next number. Two and three clauses, drawn clause by clause and with the
/// sentences first.
#[test]
fn a_short_last_line_under_its_number_comes_before_the_next_number_when_set_solid() {
    let sentences =
        ["Clause one has a value sentence that wraps", "Clause two has a value sentence that wraps", "Clause three has a value sentence that wraps"];
    let mut failures = Vec::new();
    for count in [2, 3] {
        for sentences_first in [false, true] {
            let clause = |i: usize| {
                let y = 300.0 - 20.0 * i as f32;
                [(["1", "2", "3"][i], 40.0, y, 10.0), (sentences[i], 100.0, y, 10.0), ("here.", 40.0, y - 10.0, 10.0)]
            };
            let runs: Vec<_> = if sentences_first {
                (0..count).map(|i| clause(i)[1]).chain((0..count).flat_map(|i| [clause(i)[0], clause(i)[2]])).collect()
            } else {
                (0..count).flat_map(clause).collect()
            };
            let text = extract(&runs);
            let rows: Vec<String> = sentences.iter().take(count).enumerate().map(|(i, sentence)| format!("{} {sentence}", i + 1)).collect();
            let want: Vec<&str> = rows.iter().flat_map(|row| [row.as_str(), "here."]).collect();
            if !reads_in_turn(&text, &want) {
                failures.push(format!("{count} clauses, sentences first: {sentences_first}\n{text}"));
            }
        }
    }
    assert!(failures.is_empty(), "a clause's last line left it:\n{}", failures.join("\n"));
}

/// Lists set solid, so that the line under an item's marker comes between two items of one list: after a row of short
/// cells, the line under its code; a clause whose last line is two short lines, before a clause with one; and a clause
/// under a heading set close above it. Each such line is read after its own item's row and before the next item, and
/// never with the line above the item. Each drawn line by line and column by column; the schedule's cells are more than
/// three heights apart, so drawn line by line they stay segments of their own, and one name runs into its finish.
#[test]
fn a_line_under_a_list_item_set_solid_stays_with_its_item() {
    let sentence = |text: &'static str, y: f32| (text, 100.0, y, 10.0);
    let schedule = (
        "Courier",
        vec![
            ("1.01", 130.0, 312.0, 10.0),
            ("Bedroom 1", 190.0, 312.0, 10.0),
            ("Carpet", 305.0, 312.0, 10.0),
            ("(en)", 130.0, 302.0, 10.0),
            ("1.02", 130.0, 292.0, 10.0),
            ("Wardrobe and linen", 190.0, 292.0, 10.0),
            ("Carpet", 305.0, 292.0, 10.0),
            ("1.03", 130.0, 282.0, 10.0),
            ("Hallway", 190.0, 282.0, 10.0),
            ("Carpet", 305.0, 282.0, 10.0),
        ],
        vec!["1.01 Bedroom 1 Carpet", "(en)", "1.02 Wardrobe and linen Carpet", "1.03 Hallway Carpet"],
    );
    let two_lines = (
        "Helvetica",
        vec![
            ("1", 40.0, 300.0, 10.0),
            sentence("Clause one has a value sentence that wraps", 300.0),
            ("here and", 40.0, 290.0, 10.0),
            ("there.", 40.0, 280.0, 10.0),
            ("2", 40.0, 270.0, 10.0),
            sentence("Clause two has a value sentence that wraps", 270.0),
            ("here.", 40.0, 260.0, 10.0),
            ("3", 40.0, 250.0, 10.0),
            sentence("Clause three has a value sentence that wraps", 250.0),
        ],
        vec![
            "1 Clause one has a value sentence that wraps",
            "here and",
            "there.",
            "2 Clause two has a value sentence that wraps",
            "here.",
            "3 Clause three has a value sentence that wraps",
        ],
    );
    let heading = (
        "Helvetica",
        vec![
            ("Notes to the rules", 40.0, 310.0, 10.0),
            ("1", 40.0, 300.0, 10.0),
            sentence("Clause one has a value sentence that wraps", 300.0),
            ("here.", 40.0, 290.0, 10.0),
        ],
        vec!["Notes to the rules", "1 Clause one has a value sentence that wraps", "here."],
    );
    let mut failures = Vec::new();
    for (layout, (font, runs, want)) in [("cells", schedule), ("two short lines", two_lines), ("heading", heading)] {
        for by_column in [false, true] {
            let text = extract_in(font, &column_by_column(&runs, by_column));
            if !reads_in_turn(&text, &want) {
                failures.push(format!("{layout}, drawn column by column: {by_column}\n{text}"));
            }
        }
    }
    assert!(failures.is_empty(), "a line left its list item:\n{}", failures.join("\n"));
}

/// `runs` as drawn, or column by column: the left-most first, each from its top line down.
fn column_by_column<'a>(runs: &[(&'a str, f32, f32, f32)], by_column: bool) -> Vec<(&'a str, f32, f32, f32)> {
    let mut runs = runs.to_vec();
    if by_column {
        runs.sort_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)));
    }
    runs
}

/// A list item set solid under a block whose short last line stands clear of the item's marker, between the marker and
/// its text, over the text's right end or centred. The line under the marker reaches the block above only across the
/// item's row, so it is read after the item, not with the block before it. Each drawn line by line and with the item's
/// text first.
#[test]
fn a_line_under_a_list_item_set_solid_stays_with_it_past_a_short_last_line_above() {
    // Each run drawn as glyphs 5 pt wide and 10 pt high from `x`, its top at `top`.
    let draw = |text: &str, x: f32, top: f32| -> Vec<TextGlyph> {
        text.chars().enumerate().map(|(i, c)| super::g(&c.to_string(), x + 5.0 * i as f32, top, x + 5.0 * (i + 1) as f32)).collect()
    };
    let (above, row) = ("The rules below apply to all claims.", "Each claim is read alone");
    let mut failures = Vec::new();
    for last_x in [70.0, 190.0, 122.5] {
        for text_first in [false, true] {
            let mut runs =
                vec![draw(above, 40.0, 80.0), draw("it.", last_x, 90.0), draw("1", 40.0, 100.0), draw(row, 100.0, 100.0), draw("here.", 40.0, 110.0)];
            if text_first {
                let text = runs.remove(3);
                runs.insert(0, text);
            }
            let text = layout(runs.concat()).plain_text();
            if !reads_in_turn(&text, &[above, "it.", &format!("1 {row}"), "here."]) {
                failures.push(format!("last line at x {last_x}, text first: {text_first}\n{text}"));
            }
        }
    }
    assert!(failures.is_empty(), "a line left its list item:\n{}", failures.join("\n"));
}

/// A list with its numerals set flush right, so that a narrow numeral starts right of a wide one. An item's short last
/// line, back at the left edge of the widest numeral, can stand clear of its own numeral and of the next one; it is still
/// read after its own item and before the next. The boxes of a review comment, where `b` starts half a line lower than
/// `(ix)`, with and without an item after them; and clauses (v) to (x) close under a heading, then two dashes that end
/// where the numerals do, with their last lines back at the dash, set solid and at ordinary line spacing, drawn line by
/// line and column by column.
#[test]
fn a_short_last_line_clear_of_a_flush_right_numeral_stays_with_its_item() {
    // Each run drawn as glyphs 10 pt high that share `x0..x1` evenly, its top at `top`.
    let draw = |(text, x0, x1, top): (&str, f32, f32, f32)| -> Vec<TextGlyph> {
        let at = |i: usize| x0 + (x1 - x0) * i as f32 / text.len() as f32;
        text.chars().enumerate().map(|(i, c)| super::g(&c.to_string(), at(i), top, at(i + 1))).collect()
    };
    let boxes = [
        ("(viii)", 40.0, 65.0, 100.0),
        ("Clause eight", 100.0, 250.0, 100.0),
        ("a", 40.0, 45.0, 110.0),
        ("(ix)", 50.0, 65.0, 120.0),
        ("Clause nine", 100.0, 250.0, 120.0),
        ("b", 40.0, 45.0, 125.0),
        ("(x)", 55.0, 65.0, 140.0),
        ("Clause ten", 100.0, 250.0, 140.0),
    ];
    let want = ["(viii) Clause eight", "a", "(ix) Clause nine", "b", "(x) Clause ten"];
    let mut failures = Vec::new();
    for (runs, lines) in [(6, 4), (8, 5)] {
        let text = layout(boxes.into_iter().take(runs).flat_map(draw).collect()).plain_text();
        if !reads_in_turn(&text, &want[..lines]) {
            failures.push(format!("{runs} boxes of the review comment\n{text}"));
        }
    }
    let (heading, sentence) = ("The clauses below apply to all claims", "This clause has a value sentence");
    let numbered = [("(v)", "so"), ("(vi)", "to"), ("(vii)", "us"), ("(viii)", "by"), ("(ix)", "it"), ("(x)", "me")];
    let clauses = numbered.map(|(numeral, last)| (numeral, last, 52.0)).into_iter().chain([("-", "and so on", 82.0), ("-", "to the end", 82.0)]);
    for (pitch, by_column) in [(10.0, false), (10.0, true), (12.0, false), (12.0, true)] {
        let mut runs = vec![(heading, 52.0, 350.0, 10.0)];
        let mut want = vec![heading.to_owned()];
        for (i, (marker, last, last_x)) in clauses.clone().enumerate() {
            let y = 350.0 - pitch * (2 * i + 1) as f32;
            runs.extend([(marker, 88.0 - courier_width(marker, 10.0), y, 10.0), (sentence, 130.0, y, 10.0), (last, last_x, y - pitch, 10.0)]);
            want.extend([format!("{marker} {sentence}"), last.to_owned()]);
        }
        let want: Vec<&str> = want.iter().map(String::as_str).collect();
        let text = extract_in("Courier", &column_by_column(&runs, by_column));
        if !reads_in_turn(&text, &want) {
            failures.push(format!("clauses on lines {pitch} pt apart, drawn column by column: {by_column}\n{text}"));
        }
    }
    assert!(failures.is_empty(), "a clause's last line left it:\n{}", failures.join("\n"));
}

/// Lists at ordinary line spacing beside a column of text set half a line lower: clauses with their numerals flush right,
/// so that the widest numeral is the left-most, one of them drawn in one run with its numeral, so a line like any other;
/// and rules with wrapped sub-items, where the next rule's line follows a sub-item's text and reaches back under its
/// marker. Each list is read item by item, a marker with its own text, and then the column. Drawn line by line and column
/// by column.
#[test]
fn a_list_beside_a_column_of_text_is_read_item_by_item() {
    // The lines of each list from the top: a marker or none, where it starts, and the text with where that starts.
    let mut clauses: Vec<_> = ["(v)", "(vi)", "(vii)", "(viii)", "(ix)", "(x)"]
        .into_iter()
        .flat_map(|n| [(n, 76.0 - courier_width(n, 10.0), "This clause sets out a rule", 110.0), ("", 0.0, "that runs on to this line.", 110.0)])
        .collect();
    clauses.splice(2..4, [("", 0.0, "(vi) Left out", 52.0), ("", 0.0, "of this copy.", 52.0)]);
    let rules = vec![
        ("", 0.0, "1. The first rule holds", 40.0),
        ("(a)", 60.0, "where a case is like this", 110.0),
        ("", 0.0, "one or the next", 110.0),
        ("(b)", 60.0, "where a case is like that", 110.0),
        ("", 0.0, "one or the last", 110.0),
        ("", 0.0, "2. The second rule holds", 40.0),
        ("(a)", 60.0, "where no case is like this", 110.0),
        ("", 0.0, "or like that", 110.0),
    ];
    let column = ["Text", "in a", "narrow", "column", "beside", "the", "list,", "half a", "line", "lower,", "to its", "end."];
    let mut failures = Vec::new();
    for (list, lines) in [("clauses", clauses), ("rules", rules)] {
        let mut runs: Vec<(&str, f32, f32, f32)> = Vec::new();
        for (i, (&(marker, marker_x, text, x), beside)) in lines.iter().zip(column).enumerate() {
            let y = 350.0 - 12.0 * i as f32;
            runs.extend([(marker, marker_x, y, 10.0), (text, x, y, 10.0), (beside, 330.0, y - 5.0, 10.0)]);
        }
        runs.retain(|run| !run.0.is_empty());
        let rows: Vec<String> = lines.iter().map(|(marker, _, text, _)| format!("{marker} {text}").trim_start().to_owned()).collect();
        let want: Vec<&str> = rows.iter().map(String::as_str).chain(column.into_iter().take(rows.len())).collect();
        for by_column in [false, true] {
            let text = extract_in("Courier", &column_by_column(&runs, by_column));
            if !reads_in_turn(&text, &want) {
                failures.push(format!("{list}, drawn column by column: {by_column}\n{text}"));
            }
        }
    }
    assert!(failures.is_empty(), "a list came apart beside a column:\n{}", failures.join("\n"));
}

/// Three short cells on a line are a table row, not a label and its value: the top lines of three phone entries stay
/// apart even when the numbers under the last two nearly touch and run together into one line under both.
#[test]
fn short_cells_in_a_row_of_three_are_not_a_label_and_its_value() {
    let runs = [
        ("(201)", 48.0, 300.0, 10.0),
        ("555-0101", 39.0, 288.0, 10.0),
        ("(202)", 118.0, 300.0, 10.0),
        ("555-0102", 109.0, 288.0, 10.0),
        ("(203)", 164.0, 300.0, 10.0),
        ("555-0103", 155.0, 288.0, 10.0),
    ];
    let text = extract(&runs);
    let tops = ["(201)", "(202)", "(203)"];
    assert!(!text.lines().any(|line| tops.iter().filter(|top| line.contains(*top)).count() > 1), "two entries' top lines share a line:\n{text}");
}

/// Lines of text 12 pt apart from the baseline `top` down, at `x`, 10 pt.
fn stacked<'a>(texts: &[&'a str], x: f32, top: f32) -> Vec<(&'a str, f32, f32, f32)> {
    texts.iter().enumerate().map(|(i, text)| (*text, x, top - 12.0 * i as f32, 10.0)).collect()
}

/// Whether `want` comes out as consecutive lines of `text`, in order, each alone on its line.
fn reads_in_turn(text: &str, want: &[&str]) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines.windows(want.len()).any(|window| window == want)
}

/// A number in brackets ending a left-column line, a displayed equation's number set on the baseline of a right-column
/// line, is not a list marker: a marker opens its line, so the right column's line is not its text and the right column
/// stays whole. Left column drawn first, and right column first.
#[test]
fn an_equation_number_ending_a_left_column_line_leaves_the_right_column_whole() {
    let above = [
        "The flow in the porous layer is set",
        "by the pressure field alone, so the",
        "model needs only the permeability",
        "of each cell, given as a field:",
    ];
    let below = [
        "where a and b are fitted to the",
        "measured rates of every test well",
        "and kept fixed for the rest of the",
        "runs reported in this section.",
    ];
    let right = [
        "but only a parameter that allows",
        "the model to vary between cells,",
        "and finite differences on the mesh",
        "are certainly possible as well.",
        "We used the finite element form",
        "since it keeps the boundary exact",
        "and the solver converges quickly",
        "on every mesh we tried in the end.",
        "The results are given in the next",
        "table for each of the four wells",
        "with the fitted values of a and b.",
    ];
    let mut left = stacked(&above, 20.0, 300.0);
    left.extend([("y = a x + b", 80.0, 240.0, 10.0), ("(3)", 176.0, 240.0, 10.0)]);
    left.extend(stacked(&below, 20.0, 216.0));
    let right_runs = stacked(&right, 212.0, 300.0);
    for right_first in [false, true] {
        let runs: Vec<_> =
            if right_first { right_runs.iter().chain(&left).copied().collect() } else { left.iter().chain(&right_runs).copied().collect() };
        let text = extract(&runs);
        assert!(reads_in_turn(&text, &right), "the right column came apart, right_first={right_first}:\n{text}");
    }
}

/// A right-to-left page in two columns whose left column is a list, its bullets at the column's right edge on the
/// baselines of the right column's lines: a bullet there ends its line, as each item's words come before it, so it takes
/// no line of the right column, which stays whole.
#[test]
fn a_right_to_left_list_beside_a_column_leaves_the_column_whole() {
    // Each run drawn as glyphs 5 pt wide from `x`, its characters in the order they stand on the page, left to right.
    let draw = |v: &mut Vec<TextGlyph>, visual: &str, x: f32, top: f32| {
        for (i, c) in visual.chars().enumerate() {
            let x0 = x + 5.0 * i as f32;
            v.push(super::g(&c.to_string(), x0, top, x0 + 5.0));
        }
    };
    let right =
        ["אבג דהו זחט יכל מנס עפצ קרשת אבג", "דהו זחט יכל מנס עפצ קרש תאב גדה", "וזח טיכ למנ סעפ צקר שתא בגד הוז", "חטי כלמ נסע פצק רשת אבג דהו זחט"];
    let items = ["גדה וזח טיכ למנ סעפ", "צקר שתא בגד הוז חטי", "כלמ נסע פצק רשת אבג"];
    let mut v = Vec::new();
    for (i, line) in right.iter().enumerate() {
        draw(&mut v, &line.chars().rev().collect::<String>(), 230.0, 100.0 + 12.0 * i as f32);
    }
    for (i, item) in items.iter().enumerate() {
        let top = 100.0 + 24.0 * i as f32;
        let visual: String = item.chars().rev().collect();
        draw(&mut v, &visual, 150.0 - 5.0 * visual.chars().count() as f32, top);
        draw(&mut v, "•", 186.0, top);
    }
    let text = layout(v).plain_text();
    assert!(reads_in_turn(&text, &right), "the right column came apart:\n{text}");
}

/// A list of long and short items: the short item's marker starts its item like the others, so its text, too short to
/// be a line of text, does not run on from the item above. Markers drawn first, and item by item.
#[test]
fn a_short_item_reads_with_its_own_marker_in_a_list_of_long_and_short_items() {
    let items =
        [("1.", "Keep the seals clean and free of salt at all times"), ("2.", "Log it"), ("3.", "Report a leak to the master at once, day or night")];
    let markers: Vec<_> = items.iter().enumerate().map(|(i, (m, _))| (*m, 40.0, 300.0 - 14.0 * i as f32, 10.0)).collect();
    let texts: Vec<_> = items.iter().enumerate().map(|(i, (_, t))| (*t, 80.0, 300.0 - 14.0 * i as f32, 10.0)).collect();
    let want: Vec<String> = items.iter().map(|(m, t)| format!("{m} {t}")).collect();
    let want: Vec<&str> = want.iter().map(String::as_str).collect();
    for markers_first in [true, false] {
        let runs: Vec<_> = if markers_first {
            markers.iter().chain(&texts).copied().collect()
        } else {
            markers.iter().zip(&texts).flat_map(|(m, t)| [*m, *t]).collect()
        };
        let text = extract(&runs);
        assert!(reads_in_turn(&text, &want), "an item left its marker, markers_first={markers_first}:\n{text}");
    }
}

/// A room schedule as a drawing sheet sets one: room codes, names and floor finishes in three columns, drawn column by
/// column, with notes beside it on the left (some on the rows' baselines) and on the right. A long name runs into its
/// finish and makes one line wide enough to be a list item's text; the other rows are short cells. The codes are list
/// markers in one column, so every row is an item of the same list: each reads as one line with its own name and finish,
/// the rows follow one another under the header, and the notes beside them read whole.
#[test]
fn a_schedule_reads_row_by_row_when_only_some_rows_are_a_line_wide() {
    let rows = [
        ("1.01", "Bedroom 1", "Carpet"),
        ("1.02", "Wardrobe 2", "Carpet"),
        ("1.03", "Bedroom 2", "Carpet"),
        ("1.04", "Wardrobe 3", "Carpet"),
        ("1.05", "Bedroom 3", "Carpet"),
        ("1.06", "Bathroom", "Vinyl 2"),
        ("1.07", "Hall", "Carpet"),
    ];
    let notes = [
        ("NOTES", 336.0),
        ("Code: see plan", 324.0),
        ("WB: cladding", 303.0),
        ("Bracing:", 279.0),
        ("ply bracing is", 264.0),
        ("to cover whole", 252.0),
        ("walls as drawn", 240.0),
        ("on each side.", 228.0),
    ];
    let right = ["These drawings", "are prepared", "for approval", "only; see the", "certificate."];
    let mut runs: Vec<_> = notes.iter().map(|(text, y)| (*text, 10.0, *y, 10.0)).collect();
    runs.extend([("ID", 130.0, 324.0, 10.0), ("Room", 150.0, 324.0, 10.0)]);
    runs.extend(rows.iter().enumerate().map(|(i, row)| (row.0, 130.0, 312.0 - 12.0 * i as f32, 10.0)));
    runs.extend(rows.iter().enumerate().map(|(i, row)| (row.1, 175.0, 312.0 - 12.0 * i as f32, 10.0)));
    runs.push(("Finish", 245.0, 324.0, 10.0));
    runs.extend(rows.iter().enumerate().map(|(i, row)| (row.2, 245.0, 312.0 - 12.0 * i as f32, 10.0)));
    runs.extend(stacked(&right, 310.0, 318.0));
    runs.extend([("For scope see", 310.0, 259.0, 10.0), ("sheet two.", 310.0, 247.0, 10.0)]);
    let text = extract_in("Courier", &runs);
    let schedule: Vec<String> =
        std::iter::once("ID Room Finish".to_owned()).chain(rows.iter().map(|(code, name, finish)| format!("{code} {name} {finish}"))).collect();
    let schedule: Vec<&str> = schedule.iter().map(String::as_str).collect();
    let notes: Vec<&str> = notes.iter().map(|(text, _)| *text).collect();
    assert!(reads_in_turn(&text, &schedule), "the schedule's rows came apart:\n{text}");
    assert!(reads_in_turn(&text, &notes), "the notes beside the schedule came apart:\n{text}");
}
