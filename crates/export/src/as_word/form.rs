//! Ruled forms: pages whose text is set on ruled rows, line after line, the way a form or a
//! worksheet sets its entries and their answer boxes. Word's paragraph flow keeps a ruled table it
//! can read as a table, but not a form's rows: their labels, leaders and boxes at fixed column
//! positions, each on its rule. Such a page keeps its layout as positioned text boxes.

use crate::layout::{Block, Page};
use crate::typo::RULE_THICK;

/// A row is on a rule when a horizontal rule lies within this many times its text size of the
/// row's box, above or below it. A rule under a line (a fill-in line, a cell's bottom border) sits
/// in its descent or the leading below it; a rule over a row sits in the leading above it. The
/// leading is the line pitch less the line's height, and a pitch past two em is no longer one
/// line after another, so the gap a rule fills is under one em at any size.
const ON_RULE: f64 = 1.0;

/// A rule is a row's underline when it lies within this many times the row's text size of the
/// row's bottom, up or down. The row's box reaches down to the face's descender, about a quarter
/// of an em under the baseline (ISO 32000 §9.8.1, `Descent`), and an underline is drawn just under
/// the baseline (a font's `UnderlinePosition` is about a tenth of an em under it), so it lies in
/// the box's lowest quarter em or a little under it; half an em each way holds it at any size.
const UNDERLINE: f64 = 0.5;

/// The most rows a page is measured on, and the most row and rule pairs compared; past them the
/// page keeps the default, flowing layout.
const MAX_ROWS: usize = 20_000;
const MAX_PAIRS: usize = 1_000_000;

/// A row of text: its box, its text size, how many characters it holds, and whether a table the
/// flow keeps as a table holds it.
struct Line {
    rect: [f64; 4],
    size: f64,
    chars: usize,
    tabled: bool,
}

/// Whether most of `page`'s text is set on ruled rows that no table the flow reads holds: a
/// ruled form, which only keeps its layout positioned. The share is of the page's characters, so
/// a heading or a footnote neither makes nor unmakes a form, and of rows, not blocks, so a boxed
/// paragraph (a rule over its first line and under its last) is not a form. A rule drawn under
/// a row's own text is its underline (a link, an emphasis), which marks the words, not a row, and
/// one across a row's text is its paragraph's border; a form's rules are beside its labels.
pub(super) fn ruled_form(page: &Page) -> bool {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    let horizontal: Vec<[f64; 4]> =
        page.rules.iter().filter(|r| finite(r) && r[3] - r[1] <= RULE_THICK && r[2] - r[0] > r[3] - r[1]).copied().collect();
    if horizontal.is_empty() {
        return false;
    }
    // A drawn grid, or a table the PDF's structure tags, is one Word sets as a table, borders and
    // all; a table the flow guesses from the text's alignment alone keeps no rows of a form.
    let (_, in_grid) = crate::lattice::tables(&page.blocks, &page.rules);
    let mut lines: Vec<Line> = Vec::new();
    for (i, b) in page.blocks.iter().enumerate() {
        let tabled = b.cell.is_some() || in_grid.get(i).copied().unwrap_or(false);
        for (rect, chars) in rows(b) {
            if lines.len() >= MAX_ROWS {
                return false;
            }
            lines.push(Line { rect, size: b.size, chars, tabled });
        }
    }
    let measured = |l: &&Line| l.size.is_finite() && l.size > 0.0 && finite(&l.rect);
    let Some(widest) = lines.iter().filter(measured).map(|l| l.size).reduce(f64::max) else { return false };
    // Rows by the height of their bottom, to find the ones near a rule.
    let mut by_bottom: Vec<&Line> = lines.iter().filter(measured).collect();
    by_bottom.sort_by(|a, b| a.rect[1].total_cmp(&b.rect[1]));
    let mut budget = MAX_PAIRS;
    // The rules that are no underline, by height: (height, left, right).
    let mut marks: Vec<(f64, f64, f64)> = Vec::new();
    for r in &horizontal {
        let y = (r[1] + r[3]) / 2.0;
        let from = by_bottom.partition_point(|l| l.rect[1] < y - UNDERLINE * widest);
        let mut underline = false;
        for l in by_bottom.iter().skip(from).take_while(|l| l.rect[1] <= y + UNDERLINE * widest) {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            let under = (y - l.rect[1]).abs() <= UNDERLINE * l.size;
            let overlap = r[2].min(l.rect[2]) - r[0].max(l.rect[0]);
            if under && overlap > (r[2] - r[0]) / 2.0 {
                underline = true;
                break;
            }
        }
        if !underline {
            marks.push((y, r[0], r[2]));
        }
    }
    marks.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut all, mut ruled) = (0usize, 0usize);
    for l in &lines {
        all = all.saturating_add(l.chars);
        if l.tabled || !measured(&l) {
            continue;
        }
        let reach = ON_RULE * l.size;
        let from = marks.partition_point(|m| m.0 < l.rect[1] - reach);
        let mut on = false;
        for m in marks.iter().skip(from).take_while(|m| m.0 <= l.rect[3] + reach) {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            // A rule across the row's text is its paragraph's border, which the flow draws (ECMA-376
            // §17.3.1.24, `pBdr`: a border runs the paragraph's width); a form's answer line or box
            // is beside the text, at its height.
            let overlap = m.2.min(l.rect[2]) - m.1.max(l.rect[0]);
            if overlap <= (l.rect[2] - l.rect[0]) / 2.0 {
                on = true;
                break;
            }
        }
        if on {
            ruled = ruled.saturating_add(l.chars);
        }
    }
    ruled.saturating_mul(2) > all
}

/// The rows `b` draws, each with its count of characters other than spaces: the block's own box
/// and text when its rows are not known, and its text shared evenly when their texts are not.
fn rows(b: &Block) -> Vec<([f64; 4], usize)> {
    let chars = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
    if b.row_boxes.is_empty() {
        return vec![(b.rect, chars(&b.text))];
    }
    if b.rows.len() == b.row_boxes.len() {
        return b.row_boxes.iter().zip(&b.rows).map(|(r, row)| (*r, chars(&row.text))).collect();
    }
    let each = chars(&b.text) / b.row_boxes.len();
    b.row_boxes.iter().map(|r| (*r, each)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str, rect: [f64; 4], size: f64) -> Block {
        Block { text: t.into(), rect, size, ..Block::default() }
    }

    /// A form of `n` entries at `size` pt, `pitch` em apart: per row a line number, its label with
    /// leaders, and `boxes` answer boxes at the right, each with its rule `gap` em under the row
    /// (the boxes are drawn only there, not under the label).
    fn form(n: usize, size: f64, pitch: f64, boxes: usize, gap: f64) -> Page {
        let mut page = Page { width: 612.0, height: 792.0, ..Page::default() };
        let box_w = 72.0;
        let right = 576.0;
        let label_end = right - box_w * boxes as f64 - size;
        for k in 0..n {
            let top = 740.0 - k as f64 * pitch * size;
            let row = |x0: f64, x1: f64| [x0, top - size, x1, top];
            page.blocks.push(text(&format!("{}", k + 1), row(36.0, 36.0 + size), size));
            page.blocks.push(text("Entry label for this line . . . . . . . .", row(36.0 + 2.0 * size, label_end), size));
            let y = top - size - gap * size;
            for b in 0..boxes {
                let x0 = right - box_w * (b + 1) as f64;
                page.rules.push([x0, y - 0.25, x0 + box_w - 4.0, y + 0.25]);
            }
        }
        page
    }

    /// A paragraph of `n` rows at `size` pt, `pitch` em apart, with its rows known.
    fn paragraph(top: f64, n: usize, size: f64, pitch: f64) -> Block {
        let rows: Vec<[f64; 4]> = (0..n).map(|k| [72.0, top - k as f64 * pitch * size - size, 540.0, top - k as f64 * pitch * size]).collect();
        let bottom = rows.last().map_or(top - size, |r| r[1]);
        Block {
            text: "Words of running text set in a paragraph. ".repeat(n),
            rect: [72.0, bottom, 540.0, top],
            size,
            rows: (0..n).map(|_| crate::layout::Row { text: "Words of running text set in a paragraph.".into(), wrap: None }).collect(),
            row_boxes: rows,
            ..Block::default()
        }
    }

    /// Rows on their rules are a form at any size, pitch and number of answer columns.
    #[test]
    fn rows_on_rules_are_a_form() {
        for size in [6.0, 8.0, 9.0, 12.0, 20.0] {
            for pitch in [1.15, 1.4, 1.9] {
                for boxes in [1, 2, 3] {
                    // At the row's descent, or in the leading under it.
                    for gap in [0.1, pitch - 1.0 - 0.05] {
                        assert!(ruled_form(&form(12, size, pitch, boxes, gap)), "{size} {pitch} {boxes} {gap}");
                    }
                }
            }
        }
        // Rows set far apart with rules between them, more than an em from each, are not on them.
        for size in [6.0, 9.0, 20.0] {
            assert!(!ruled_form(&form(12, size, 3.8, 1, 1.4)), "{size}");
        }
    }

    /// Boxed paragraphs (a rule over the first row and under the last) and running text with a
    /// rule well clear of it are not forms, at any size and pitch.
    #[test]
    fn boxed_or_clear_text_is_not_a_form() {
        for size in [6.0, 9.0, 12.0, 20.0] {
            for pitch in [1.15, 1.4, 1.9] {
                for n in [6, 12, 30] {
                    let p = paragraph(740.0, n, size, pitch);
                    let rules = vec![
                        [72.0, p.rect[3] + 0.3 * size, 540.0, p.rect[3] + 0.3 * size + 0.5],
                        [72.0, p.rect[1] - 0.3 * size, 540.0, p.rect[1] - 0.3 * size + 0.5],
                    ];
                    let boxed = Page { width: 612.0, height: 792.0, blocks: vec![p.clone()], rules, ..Page::default() };
                    assert!(!ruled_form(&boxed), "boxed {size} {pitch} {n}");
                    // A rule two em under the text, at any size, is not on its rows.
                    let clear = Page { rules: vec![[72.0, p.rect[1] - 2.0 * size, 540.0, p.rect[1] - 2.0 * size + 0.5]], ..boxed };
                    assert!(!ruled_form(&clear), "clear {size} {pitch} {n}");
                }
            }
        }
    }

    /// Running text whose every row has words underlined (links) is not a form: an underline
    /// marks the words over it, not a row. The same rules beside the text, where a form draws its
    /// answer lines, are.
    #[test]
    fn underlines_are_not_rows() {
        for size in [6.0, 9.0, 12.0, 20.0] {
            for pitch in [1.15, 1.4] {
                let p = paragraph(740.0, 20, size, pitch);
                let under = |r: &[f64; 4], x0: f64, low: f64| [x0, r[1] - low * size, x0 + 8.0 * size, r[1] - low * size + 0.5];
                // Drawn inside the row's descent, or a little under it.
                for low in [-0.1, 0.25] {
                    let rules: Vec<[f64; 4]> = p.row_boxes.iter().map(|r| under(r, 100.0, low)).collect();
                    let links = Page { width: 612.0, height: 792.0, blocks: vec![p.clone()], rules, ..Page::default() };
                    assert!(!ruled_form(&links), "underlined {size} {pitch} {low}");
                }
                let narrow = Block {
                    rect: [72.0, p.rect[1], 300.0, p.rect[3]],
                    row_boxes: p.row_boxes.iter().map(|r| [72.0, r[1], 300.0, r[3]]).collect(),
                    ..p
                };
                let rules: Vec<[f64; 4]> = narrow.row_boxes.iter().map(|r| under(r, 310.0, 0.1)).collect();
                let lines = Page { width: 612.0, height: 792.0, blocks: vec![narrow], rules, ..Page::default() };
                assert!(ruled_form(&lines), "answer lines {size} {pitch}");
            }
        }
    }

    /// Headings each with a rule across the column under them are paragraphs with borders, which
    /// the flow draws, not a form, at any size and number of headings.
    #[test]
    fn rules_across_the_text_are_borders() {
        for size in [8.0, 12.0, 24.0] {
            for n in [2, 5, 12] {
                let mut page = Page { width: 612.0, height: 792.0, ..Page::default() };
                for k in 0..n {
                    let top = 740.0 - k as f64 * 3.0 * size;
                    page.blocks.push(text("A heading", [72.0, top - size, 72.0 + 6.0 * size, top], size));
                    let y = top - size - 0.3 * size;
                    page.rules.push([72.0, y - 0.5, 540.0, y + 0.5]);
                }
                assert!(!ruled_form(&page), "{size} {n}");
            }
        }
    }

    /// A form with running text under it is a form only while most of the page's text is on its
    /// rows.
    #[test]
    fn the_share_of_text_on_rules_decides() {
        for size in [8.0, 10.0] {
            let mut page = form(10, size, 1.4, 1, 0.15);
            let ruled = ruled_form(&page);
            page.blocks.push(paragraph(300.0, 40, size, 1.2));
            assert!(ruled && !ruled_form(&page), "{size}");
        }
    }

    /// A grid the flow reads as a table is not a form: Word keeps it as a table.
    #[test]
    fn a_table_the_flow_reads_is_not_a_form() {
        for (size, cols) in [(9.0, 2usize), (11.0, 3), (14.0, 4)] {
            let mut page = Page { width: 612.0, height: 792.0, ..Page::default() };
            let (left, width, pitch) = (72.0, 120.0, 2.0 * size);
            let n = 8;
            for r in 0..n {
                let top = 700.0 - r as f64 * pitch;
                for c in 0..cols {
                    let x = left + c as f64 * width;
                    page.blocks.push(text("Cell text", [x + 3.0, top - 0.5 * size - size, x + 60.0, top - 0.5 * size], size));
                }
            }
            for r in 0..=n {
                let y = 700.0 - r as f64 * pitch;
                page.rules.push([left, y - 0.25, left + width * cols as f64, y + 0.25]);
            }
            for c in 0..=cols {
                let x = left + c as f64 * width;
                page.rules.push([x - 0.25, 700.0 - n as f64 * pitch, x + 0.25, 700.0]);
            }
            assert!(!ruled_form(&page), "{size} {cols}");
        }
    }

    /// Hostile rules and sizes neither panic nor make a form.
    #[test]
    fn hostile_pages_are_not_forms() {
        let mut page = form(4, 9.0, 1.4, 1, 0.15);
        for b in &mut page.blocks {
            b.size = f64::NAN;
        }
        assert!(!ruled_form(&page));
        let nan = Page { rules: vec![[f64::NAN, 0.0, f64::INFINITY, 1.0]], ..form(4, 9.0, 1.4, 1, 0.15) };
        let _ = ruled_form(&nan);
        let many = Page { blocks: (0..30_000).map(|k| text("x", [0.0, k as f64, 5.0, k as f64 + 5.0], 5.0)).collect(), ..form(1, 9.0, 1.4, 1, 0.15) };
        assert!(!ruled_form(&many));
    }
}
