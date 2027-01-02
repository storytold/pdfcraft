//! Issue #740: column select, as in Acrobat. Alt-drag (Option-drag on macOS) with the Select tool,
//! or a plain drag with Edit ▸ Column select, selects only the text inside the rectangle drawn.

use crate::support::AppHarness as _;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;

/// One 300×200 page with a three-row table, "Name Qty / Apple 12 / Pear 7". Its columns sit far
/// enough apart that reading order takes one column, then the other: glyphs 0–3 "Name", 4–8
/// "Apple", 9–12 "Pear", 13–15 "Qty", 16–17 "12", 18 "7".
fn table() -> Vec<u8> {
    let content =
        "BT /F1 14 Tf 20 150 Td (Name) Tj 130 0 Td (Qty) Tj -130 -24 Td (Apple) Tj 130 0 Td (12) Tj -130 -24 Td (Pear) Tj 130 0 Td (7) Tj ET";
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj
4 0 obj << /Length {} >> stream
{content}
endstream endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    )
    .into_bytes()
}

fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    harness_on(crate::support::RecordingClipboard::default(), setup)
}

/// `harness` on the injected `clipboard`, whose recorded writes a test reads.
fn harness_on(clipboard: crate::support::RecordingClipboard, setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::app_with_clipboard(clipboard);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "table.pdf", None, table()).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app.set_option(&egui::Context::default(), "author", "Tester").unwrap();
            setup(&mut app);
            app
        }
    });
    // Wait for the text layer itself (#1277): under load the first render takes longer than a
    // fixed second, and nothing may be pending yet before the text layer is asked for.
    crate::support::wait_until(&mut h, "the page's text layer", |app| app.views[0].glyph_screen_pos(0, 0).is_some() && !app.render_pending());
    h
}

fn glyph(h: &Harness<'static, PdfCraftApp>, g: usize) -> Pos2 {
    h.state().views[0].glyph_screen_pos(0, g).expect("glyph on screen")
}

fn text(h: &Harness<'static, PdfCraftApp>) -> Option<String> {
    h.state().views[0].selected_text()
}

/// Press at `from`, move to `to` and release there, with `modifiers` held throughout.
fn drag(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, to: Pos2, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.hover_at(from);
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers });
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(from + (to - from) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers });
    h.run_steps(1);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
}

/// Below-right of the top two rows: past the "y" of "Qty" (the wider cell), level with "12".
fn below_right_of_row_two(h: &Harness<'static, PdfCraftApp>) -> Pos2 {
    egui::pos2(glyph(h, 15).x.max(glyph(h, 17).x) + 12.0, glyph(h, 17).y + 8.0)
}

/// From above-left of "Name" to below-right of "12": the top two rows of both columns.
fn top_two_rows(h: &Harness<'static, PdfCraftApp>) -> (Pos2, Pos2) {
    (glyph(h, 0) - vec2(12.0, 12.0), below_right_of_row_two(h))
}

#[test]
fn alt_drag_selects_only_the_text_inside_the_rectangle() {
    let mut h = harness(|_| {});
    let (from, to) = top_two_rows(&h);
    // A plain drag selects the rows it covers. Reading order, column by column, would take "Pear"
    // from the row below on its way from "Name" to "12".
    drag(&mut h, from, to, Modifiers::NONE);
    assert_eq!(text(&h).as_deref(), Some("Name\tQty\nApple\t12"));
    h.run_steps(60);
    // Alt (Option on macOS) at the start of the drag: only the rectangle, row by row.
    drag(&mut h, from, to, Modifiers::ALT);
    assert_eq!(text(&h).as_deref(), Some("Name\tQty\nApple\t12"));
    // One column of numbers, which is what the issue asked for.
    h.run_steps(60);
    let (from, to) = (glyph(&h, 13) - vec2(8.0, 12.0), egui::pos2(glyph(&h, 15).x + 12.0, glyph(&h, 18).y + 12.0));
    drag(&mut h, from, to, Modifiers::ALT);
    assert_eq!(text(&h).as_deref(), Some("Qty\n12\n7"));
}

#[test]
fn the_column_select_tool_needs_no_modifier() {
    let mut h = harness(|app| assert!(app.execute(&egui::Context::default(), "edit.column_select")));
    assert_eq!(h.state().quick_tool, pdfcraft_ui_egui::QuickTool::ColumnSelect);
    let (from, to) = top_two_rows(&h);
    drag(&mut h, from, to, Modifiers::NONE);
    assert_eq!(text(&h).as_deref(), Some("Name\tQty\nApple\t12"));
    // A rectangle around no text selects nothing.
    h.run_steps(60);
    let below = glyph(&h, 12) + vec2(0.0, 60.0);
    drag(&mut h, below, below + vec2(60.0, 30.0), Modifiers::NONE);
    assert_eq!(text(&h), None);
}

/// ⇧-click extends a reading-order selection; a column selection has no anchor glyph, so a
/// ⇧-click clears it like a plain click.
#[test]
fn shift_click_clears_a_column_selection() {
    let mut h = harness(|_| {});
    let (from, to) = top_two_rows(&h);
    drag(&mut h, from, to, Modifiers::ALT);
    assert!(text(&h).is_some());
    h.run_steps(60);
    let at = glyph(&h, 10);
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    h.hover_at(at);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT });
    }
    h.run_steps(1);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
    assert_eq!(text(&h), None);
}

/// Alt-drag with the highlighter marks only the cells inside the rectangle: one quad per piece
/// of a line. The drag starts on text, since off text the highlighter draws an area highlight.
#[test]
fn alt_drag_with_the_highlighter_marks_only_the_column() {
    let mut h = harness(|app| assert!(app.execute(&egui::Context::default(), "comment.highlight")));
    // Just above-left of the centre of "N", still on the glyph.
    let (from, to) = (glyph(&h, 0) - vec2(2.0, 2.0), below_right_of_row_two(&h));
    drag(&mut h, from, to, Modifiers::ALT);
    h.run_steps(3);
    let app = h.state();
    let doc = app.session.get(app.views[0].id).unwrap();
    let marks: Vec<(&str, usize)> = doc.info.annotations.iter().map(|a| (a.subtype.as_str(), a.quads.len())).collect();
    assert_eq!(marks, [("Highlight", 4)], "Name, Qty, Apple and 12, each its own quad");
}

/// A column's rows and tab-separated cells are not paragraphs, so Copy puts the plain text on
/// the clipboard and no HTML, even where the clipboard would take it.
#[test]
fn a_column_selection_copies_plain_text_only() {
    let clipboard = crate::support::RecordingClipboard::default();
    let mut h = harness_on(clipboard.clone(), |_| {});
    let (from, to) = top_two_rows(&h);
    drag(&mut h, from, to, Modifiers::ALT);
    assert!(h.execute("edit.copy"));
    h.step();
    let html = clipboard.writes().iter().flatten().any(|flavor| flavor.mime == "text/html");
    assert!(!html, "no HTML for a column selection");
    assert_eq!(clipboard.copied().as_deref(), Some("Name\tQty\nApple\t12"), "the plain text goes out the usual way");
}

/// A plain drag along one row of a table that reads column by column selects that row, as
/// Preview does, not the rest of the first column and the top of the second between its ends.
/// The highlighter marks the same cells.
#[test]
fn a_plain_drag_along_one_table_row_selects_only_that_row() {
    let mut h = harness(|_| {});
    // From just left of "Apple" to past "12", level with both.
    let (from, to) = (glyph(&h, 4) - vec2(4.0, 0.0), glyph(&h, 17) + vec2(12.0, 0.0));
    for (a, b) in [(from, to), (to, from)] {
        h.key_press(egui::Key::Escape);
        h.run_steps(60);
        drag(&mut h, a, b, Modifiers::NONE);
        assert_eq!(text(&h).as_deref(), Some("Apple\t12"));
    }

    let mut h = harness(|app| assert!(app.execute(&egui::Context::default(), "comment.highlight")));
    // The highlighter starts on text: the centre of "A".
    let (from, to) = (glyph(&h, 4), glyph(&h, 17) + vec2(12.0, 0.0));
    drag(&mut h, from, to, Modifiers::NONE);
    h.run_steps(3);
    let app = h.state();
    let doc = app.session.get(app.views[0].id).unwrap();
    let marks: Vec<(&str, usize)> = doc.info.annotations.iter().map(|a| (a.subtype.as_str(), a.quads.len())).collect();
    assert_eq!(marks, [("Highlight", 2)], "Apple and 12, each its own quad");
}

/// A drag down from "Name" that ends in the gap between the columns, level with "Pear", crosses
/// into the rows: the nearest glyph is still in the first column, but the pointer is not.
#[test]
fn a_drag_ending_between_the_columns_selects_the_rows() {
    let mut h = harness(|_| {});
    let (from, pear) = (glyph(&h, 0) - vec2(4.0, 0.0), glyph(&h, 12));
    // A little right of "Pear", well short of "7".
    let gap = pear + vec2((glyph(&h, 18).x - pear.x) / 4.0, 0.0);
    drag(&mut h, from, gap, Modifiers::NONE);
    assert_eq!(text(&h).as_deref(), Some("Name\tQty\nApple\t12\nPear"));
    // Over the first column, the drag stays in it.
    h.key_press(egui::Key::Escape);
    h.run_steps(60);
    drag(&mut h, from, pear, Modifiers::NONE);
    assert_eq!(text(&h).as_deref(), Some("Name\nApple\nPear"));
}

/// Two article columns, the right one a line shorter: its last glyph, the end of reading order,
/// sits above the left column's last line.
fn uneven_columns() -> Vec<u8> {
    let content = "BT /F1 14 Tf \
        1 0 0 1 20 250 Tm (Left first line.) Tj 1 0 0 1 220 250 Tm (Right first line.) Tj \
        1 0 0 1 20 225 Tm (Left other line.) Tj 1 0 0 1 220 225 Tm (Right final line.) Tj \
        1 0 0 1 20 200 Tm (Left final line.) Tj ET";
    format!(
        "%PDF-1.7\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n\
4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Courier >> endobj\n\
trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    )
    .into_bytes()
}

/// Select all takes the page's text in reading order, whole: it has no pointer, so the rows a
/// drag would take don't apply, though its last glyph is not the lowest.
#[test]
fn select_all_keeps_every_line_of_uneven_columns() {
    let mut h = uneven_harness();
    assert!(h.state_mut().views[0].select_all());
    h.run_steps(1);
    assert_eq!(text(&h).as_deref(), Some(UNEVEN_PAGE_TEXT));
}

/// Four clicks select the page, and a pointer that moves on a little after the fourth press
/// keeps it whole: the page unit has no rows to take.
#[test]
fn four_clicks_then_a_short_drag_keep_the_whole_page() {
    let mut h = uneven_harness();
    let at = glyph(&h, 2);
    for _ in 0..3 {
        for pressed in [true, false] {
            h.hover_at(at);
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(1);
        }
    }
    drag(&mut h, at, at + vec2(30.0, 8.0), Modifiers::NONE);
    assert_eq!(text(&h).as_deref(), Some(UNEVEN_PAGE_TEXT));
}

fn uneven_harness() -> Harness<'static, PdfCraftApp> {
    opened("uneven.pdf", uneven_columns())
}

/// A harness with the one-page PDF `bytes` open, its text layer ready.
fn opened(name: &'static str, bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), name, None, bytes).expect("opens");
            app
        }
    });
    crate::support::wait_until(&mut h, "the page's text layer", |app| app.views[0].glyph_screen_pos(0, 0).is_some() && !app.render_pending());
    h
}

const UNEVEN_PAGE_TEXT: &str = "Left first line.\nLeft other line.\nLeft final line.\nRight first line.\nRight final line.";

/// A drag after a double-click extends by whole words, and over a table it takes the rows as a
/// plain drag does: from "Name" down to "12", not reading order's detour through "Pear".
#[test]
fn a_double_click_drag_over_table_rows_selects_the_rows() {
    let mut h = harness(|_| {});
    let (name, two) = (glyph(&h, 1), glyph(&h, 17));
    for pressed in [true, false] {
        h.hover_at(name);
        h.event(Event::PointerButton { pos: name, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    drag(&mut h, name, two, Modifiers::NONE);
    assert_eq!(text(&h).as_deref(), Some("Name\tQty\nApple\t12"));
}

fn shift_click(h: &mut Harness<'static, PdfCraftApp>, pos: Pos2, frames_before_release: usize) {
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    h.hover_at(pos);
    h.run_steps(1);
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::SHIFT });
    if frames_before_release > 0 {
        h.run_steps(frames_before_release);
    }
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::SHIFT });
    h.run_steps(1);
}

/// An invoice's seal beside its QR code, the code drawn with a font as on a Mexican CFDI: eight
/// rows of twelve 6 pt Courier glyphs stacked flush (6 pt apart), and five 8 pt lines 5 pt to their
/// right, every other one on a code row's baseline. The seal reads first: glyphs 0–12 "one two
/// three", 13–25 "four five six", 26–36 "seven eight", 37–44 "nine ten", 45–57 "eleven twelve".
fn barcode_beside_seal() -> Vec<u8> {
    let rows: String = BARCODE_ROWS.iter().map(|row| format!("({row}) Tj T* ")).collect();
    let seal: String = SEAL.iter().map(|line| format!("({line}) Tj T* ")).collect();
    let content = format!("BT /F1 6 Tf 6 TL 20 250 Td {rows}ET BT /F1 8 Tf 9 TL 68.2 250 Td {seal}ET");
    format!(
        "%PDF-1.7\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n\
4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Courier >> endobj\n\
trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    )
    .into_bytes()
}

const BARCODE_ROWS: [&str; 8] =
    ["ABCDEFGHIJKL", "FGHIJKLMNOPQ", "KLMNOPQRSTUV", "PQRSTUVWXYZA", "UVWXYZABCDEF", "ZABCDEFGHIJK", "EFGHIJKLMNOP", "JKLMNOPQRSTU"];
const SEAL: [&str; 5] = ["one two three", "four five six", "seven eight", "nine ten", "eleven twelve"];

/// A drag down the seal beside a QR code drawn with a font selects the seal's lines, in order,
/// and none of the code, whichever way it goes; the code's rows would otherwise join the seal's
/// lines level with them.
#[test]
fn a_drag_down_text_beside_a_barcode_selects_only_the_text() {
    let mut h = opened("cfdi.pdf", barcode_beside_seal());
    // From just left of "one" to past the end of "nine ten".
    let (from, to) = (glyph(&h, 0) - vec2(4.0, 0.0), glyph(&h, 44) + vec2(12.0, 0.0));
    for (a, b) in [(from, to), (to, from)] {
        h.key_press(egui::Key::Escape);
        h.run_steps(60);
        drag(&mut h, a, b, Modifiers::NONE);
        assert_eq!(text(&h).as_deref(), Some("one two three\nfour five six\nseven eight\nnine ten"));
    }
    // Select all: the seal, then the code.
    assert!(h.state_mut().views[0].select_all());
    h.run_steps(1);
    assert_eq!(text(&h), Some([SEAL.join("\n"), BARCODE_ROWS.join("\n")].join("\n")));
}

/// A drag after a double-click on "Qty", left and down into "Apple", takes both words whole, as
/// rows: reading order has "Apple" first, but the rows start at the upper word. So does the drag
/// the other way, from "Apple" up into "Qty", and along one row, from "Name" into "Qty" and back.
#[test]
fn a_double_click_drag_back_across_the_columns_keeps_whole_words() {
    for (from, to, copied) in [(14, 6, "Qty\nApple"), (6, 14, "Qty\nApple"), (1, 14, "Name\tQty"), (14, 1, "Name\tQty")] {
        let mut h = harness(|_| {});
        let (from, to) = (glyph(&h, from), glyph(&h, to));
        for pressed in [true, false] {
            h.hover_at(from);
            h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(1);
        }
        drag(&mut h, from, to, Modifiers::NONE);
        assert_eq!(text(&h).as_deref(), Some(copied));
    }
}

/// First glyph of each line in reading order, left column then right.
fn line_starts(left: &[&str], right: &[&str]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut glyphs = 0;
    for line in left.iter().chain(right) {
        starts.push(glyphs);
        glyphs += line.len();
    }
    starts
}

fn glyph_rect(h: &Harness<'static, PdfCraftApp>, g: usize) -> egui::Rect {
    h.state().views[0].glyph_screen_rect(0, g).expect("glyph on screen")
}

/// Two columns of running text 9 pt apart, closer than a line is high, as a word processor's
/// two-column layout sets them (#2387): five lines of 10 pt Courier each, 6 pt a glyph, the left
/// column's fourth line a short one.
fn narrow_columns() -> Vec<u8> {
    courier_columns(&NARROW_LEFT, &NARROW_RIGHT, 179, "")
}

fn courier_columns(left: &[&str], right: &[&str], right_x: u32, more: &str) -> Vec<u8> {
    let column = |x: u32, lines: &[&str]| {
        let lines: String = lines.iter().map(|line| format!("({line}) Tj T* ")).collect();
        format!("BT /F1 10 Tf 12 TL {x} 250 Td {lines}ET ")
    };
    courier_page(&format!("{}{}{more}", column(20, left), column(right_x, right)))
}

fn courier_page(content: &str) -> Vec<u8> {
    text_page(content, "Courier")
}

fn text_page(content: &str, font: &str) -> Vec<u8> {
    format!(
        "%PDF-1.7\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n\
4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /{font} >> endobj\n\
trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    )
    .into_bytes()
}

/// Interleaved 5/6 pt credits with a 9.4 pt gutter, after KenM76's #9325 report.
#[test]
fn a_drag_down_small_credits_keeps_only_its_column() {
    let mut stream = String::new();
    for row in 0..20 {
        // The wider prose uses its own leading and ends before the flush-right credits.
        let baseline = 264 - 11 * row;
        stream.push_str(&format!("BT /F1 9 Tf 16 {baseline} Td (A prose line {row:02}) Tj ET "));
        let y = 256.0 - 7.2 * row as f32 - 16.0 * (row / 10) as f32;
        if row % 10 == 0 {
            stream.push_str(&format!("BT /F1 7 Tf 156 {} Td (SECTION HEAD) Tj ET ", y + 10.0));
        }
        let left = format!("Left Name {row:02}{}", "x".repeat(row % 5));
        let x = 181.2 - 3.6 * left.len() as f32 - 15.0;
        stream.push_str(&format!(
            "BT /F1 5 Tf {x} {y} Td (Role ) Tj /F1 6 Tf ({left}) Tj ET \
             BT /F1 5 Tf 190.6 {y} Td (Role ) Tj /F1 6 Tf (Right Name {row:02}) Tj ET "
        ));
    }
    let mut h = opened("credits.pdf", courier_page(&stream));
    for (x, own, other) in [(150.0, "Left", "Right"), (210.0, "Right", "Left")] {
        let rect = h.state().views[0].page_screen_rect(0).unwrap();
        let at = |y| rect.min + vec2(rect.width() * x / 400.0, rect.height() * y / 300.0);
        drag(&mut h, at(41.5), at(194.3), Modifiers::NONE);
        let copied = text(&h).unwrap();
        assert!(copied.matches(own).count() >= 18 && !copied.contains(other) && !copied.contains("prose"), "{copied}");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
    }
}

/// Right-aligned Helvetica credits with a 9.4 pt gutter (#2387).
#[test]
fn proportional_credits_keep_their_own_labels_and_names() {
    let mut stream = String::new();
    let mut expected = [Vec::new(), Vec::new()];
    for row in 0..20 {
        let y = 256.0 - 7.2 * row as f32 - 16.0 * (row / 10) as f32;
        if row % 10 == 0 {
            stream.push_str(&format!("BT /F1 7 Tf 166 {} Td (SECTION HEAD) Tj ET ", y + 10.));
        }
        for (col, side) in ["Left", "Right"].into_iter().enumerate() {
            let long = row % 3 == col;
            let (label, suffix) = if long { (" / LONGER AREA NAME", "A") } else { ("", "") };
            expected[col].push(format!("{} ROLE {row:02}{label} {side} Name {row:02}{suffix}", side.to_uppercase()));
            // Both label/name pairs end at 181.2 pt on the left.
            let x = if side == "Right" {
                190.6
            } else if long {
                49.485
            } else {
                109.612
            };
            stream.push_str(&format!(
                "BT /F1 5 Tf {x} {y} Td ({} ROLE {row:02}{label} ) Tj /F1 6 Tf ({side} Name {row:02}{suffix}) Tj ET ",
                side.to_uppercase()
            ));
        }
    }
    let mut h = opened("roles.pdf", text_page(&stream, "Helvetica"));
    for (col, (first, last)) in [(51., 179.), (192., 328.)].into_iter().enumerate() {
        let rect = h.state().views[0].page_screen_rect(0).unwrap();
        let at = |x, y| rect.min + vec2(rect.width() * x / 400., rect.height() * y / 300.);
        let (a, b) = (at(first, 42.), at(last, 194.));
        for (from, to) in [(a, b), (b, a)] {
            drag(&mut h, from, to, Modifiers::NONE);
            assert_eq!(text(&h).unwrap(), expected[col].join("\n"));
            h.key_press(egui::Key::Escape);
            h.run_steps(4);
        }
    }
}

#[test]
fn a_short_centred_line_beside_a_blank_stays_in_its_own_column() {
    let mut stream = String::new();
    let mut expected = [Vec::new(), Vec::new(), Vec::new()];
    for row in 1..=15 {
        for (col, name) in ["One", "Two", "Tri"].into_iter().enumerate() {
            if col == 0 && row == 7 {
                continue;
            }
            let n = expected[col].len() + 1;
            let suffix = if col == 1 && row == 7 { "" } else { " gamma" };
            let line = format!("{name} {n:02} narrow alpha beta{suffix}");
            // 30 characters at 3.6 pt, with a 9 pt gutter.
            let x = 10. + 117. * col as f32 + 1.8 * (30 - line.len()) as f32;
            let y = 260. - 7.2 * row as f32;
            stream.push_str(&format!("BT /F1 6 Tf {x} {y} Td ({line}) Tj ET "));
            expected[col].push(line);
        }
    }
    let mut h = opened("centred.pdf", courier_page(&stream));
    for (col, lines) in expected.iter().enumerate() {
        let rect = h.state().views[0].page_screen_rect(0).unwrap();
        let at = |x, y| rect.min + vec2(rect.width() * (117. * col as f32 + x) / 400., rect.height() * y / 300.);
        drag(&mut h, at(11.8, 45.4), at(116.2, 146.2), Modifiers::NONE);
        assert_eq!(text(&h).unwrap(), lines.join("\n"));
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
    }
}

const NARROW_LEFT: [&str; 5] =
    ["The left column of a page", "set in two columns whose", "lines sit level with each", "other one.", "narrower than a text line"];
const NARROW_RIGHT: [&str; 5] =
    ["while the right column of", "the page starts close by,", "nine points further along", "and reads after the whole", "left column has been read"];

/// A drag down the left of two columns set 9 pt apart stays in its column until the pointer has
/// crossed the gutter: in the half of the gutter nearer the right column, and in the white after
/// a line that falls short of the gutter. The nearest glyph is the right column's there, and
/// reading order would run on to it through the rest of the left column. Over the right
/// column's text the drag does go there.
#[test]
fn a_drag_stays_in_its_column_until_the_pointer_crosses_a_narrow_gutter() {
    let mut h = opened("columns.pdf", narrow_columns());
    let starts = line_starts(&NARROW_LEFT, &NARROW_RIGHT);
    let from = glyph(&h, 0) - vec2(4.0, 0.0);
    // The gutter, from the end of the left column's first line to the start of the right one's.
    let (g0, g1) = (glyph_rect(&h, starts[1] - 1).right(), glyph_rect(&h, starts[5]).left());
    // Level with a row: a sixth of the gutter before the right column's line, and in the white
    // after the short fourth line, the gutter's width before the gutter.
    for (row, x) in [(2, g1 - (g1 - g0) / 6.0), (3, g1 - (g1 - g0) / 6.0), (3, g0 - (g1 - g0))] {
        h.key_press(egui::Key::Escape);
        h.run_steps(60);
        let level = glyph_rect(&h, starts[5 + row]).center().y;
        drag(&mut h, from, egui::pos2(x, level), Modifiers::NONE);
        assert_eq!(text(&h), Some(NARROW_LEFT[..=row].join("\n")), "beside line {} at {x}", row + 1);
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(60);
    let over = glyph(&h, starts[7]);
    drag(&mut h, from, over, Modifiers::NONE);
    assert_eq!(text(&h), Some([NARROW_LEFT.join("\n"), NARROW_RIGHT[..2].join("\n"), "n".into()].join("\n")), "over the right column");
}

#[test]
fn crossing_and_returning_to_the_anchor_column_reverses_the_live_selection() {
    let mut h = opened("columns.pdf", narrow_columns());
    let starts = line_starts(&NARROW_LEFT, &NARROW_RIGHT);
    let from = glyph(&h, 0);
    let left = glyph(&h, starts[3] - 1);
    let right = glyph(&h, starts[NARROW_LEFT.len() + 2]);
    let gap = egui::pos2((left.x + right.x) * 0.5, left.y);
    let left_text = NARROW_LEFT[..3].join("\n");
    let crossed = [NARROW_LEFT.join("\n"), NARROW_RIGHT[..2].join("\n"), "n".into()].join("\n");
    h.hover_at(from);
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for (point, expected) in [(gap, &left_text), (right, &crossed), (gap, &crossed), (left, &left_text)] {
        h.hover_at(point);
        h.run_steps(1);
        assert_eq!(text(&h).as_ref(), Some(expected));
    }
    h.event(Event::PointerButton { pos: left, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    assert_eq!(text(&h).as_ref(), Some(&left_text));
}

/// The stamp of [`stamped_columns`].
const STAMP: &str = "Resubmit.";

/// [`narrow_columns`] with a stamp set up the gutter, as a preprint or "resubmitted" stamp is set
/// up the side of a paper's text: 12 pt Courier running up the page from below the columns' last
/// lines to above their first, over the gutter and the edge of each column.
fn stamped_columns() -> Vec<u8> {
    courier_columns(&NARROW_LEFT, &NARROW_RIGHT, 179, &format!("BT /F1 12 Tf 0 1 -1 0 180 196 Tm ({STAMP}) Tj ET "))
}

/// A drag down a column of a page with a stamp set up its gutter ends beside the pointer: between
/// two lines, where the stamp alone is level with the pointer, and over the stamp in the gutter,
/// where the pointer has not left the column. The stamp does not take the drag back to where it
/// is read.
#[test]
fn a_drag_is_not_taken_by_a_stamp_set_up_the_gutter() {
    let mut h = opened("stamped.pdf", stamped_columns());
    // The first glyph of each of the left column's lines, wherever the stamp is read.
    assert!(h.state_mut().views[0].select_all());
    h.run_steps(1);
    let page = text(&h).expect("the page's text");
    assert!(page.lines().any(|line| line == STAMP), "the stamp is a line of its own: {page:?}");
    let start = |line: &str| page.lines().take_while(|l| *l != line).map(str::len).sum::<usize>();
    let starts = NARROW_LEFT.map(start);
    // From the start of the second line.
    let from = glyph(&h, starts[1]) - vec2(4.0, 0.0);
    // Under the eleventh glyph of the third line, in the white between it and the fourth.
    let above = glyph_rect(&h, starts[2] + 10);
    let between = egui::pos2(above.center().x, above.bottom() + (glyph_rect(&h, starts[3]).top() - above.bottom()) / 4.0);
    // In the middle of the gutter, over the stamp, level with the third line: from that line's end
    // to the right column's start.
    let (g0, g1) = (glyph_rect(&h, starts[2] + NARROW_LEFT[2].len() - 1).right(), glyph_rect(&h, start(NARROW_RIGHT[0])).left());
    let gutter = egui::pos2((g0 + g1) / 2.0, above.center().y);
    for (to, selected, place) in
        [(between, [NARROW_LEFT[1], &NARROW_LEFT[2][..=10]], "between two lines"), (gutter, [NARROW_LEFT[1], NARROW_LEFT[2]], "over the stamp")]
    {
        h.key_press(egui::Key::Escape);
        h.run_steps(60);
        drag(&mut h, from, to, Modifiers::NONE);
        assert_eq!(text(&h), Some(selected.join("\n")), "{place}");
    }
}

/// Two columns 9 pt apart, the left one set ragged right, as text set flush left is: its second
/// and third lines are short, and beside them the two columns look like the cells of a table's
/// rows. Its longest line ends at x 188, and the right column starts at 197.
fn ragged_columns() -> Vec<u8> {
    courier_columns(&RAGGED_LEFT, &RAGGED_RIGHT, 197, "")
}

const RAGGED_LEFT: [&str; 5] = ["A left column set flush left", "two short", "lines next", "and then longer ones again", "the column, as text does"];
const RAGGED_RIGHT: [&str; 5] =
    ["and the right one is set", "close beside it and all", "of its lines run as far", "as the column is wide so", "they end at the same place"];

/// A drag down the ragged left column that ends in the gutter takes no text of the right column,
/// as rows or otherwise, until the pointer crosses the gutter.
#[test]
fn a_drag_in_the_gutter_beside_a_ragged_column_takes_no_rows_across_it() {
    let mut h = opened("ragged.pdf", ragged_columns());
    let starts = line_starts(&RAGGED_LEFT, &RAGGED_RIGHT);
    // The gutter, from the end of the left column's longest line to the right column's start.
    let (g0, g1) = (glyph_rect(&h, starts[1] - 1).right(), glyph_rect(&h, starts[5]).left());
    // From the start of the second line, down to the third.
    let from = glyph(&h, starts[1]) - vec2(4.0, 0.0);
    let level = glyph_rect(&h, starts[7]).center().y;
    drag(&mut h, from, egui::pos2(g1 - (g1 - g0) / 6.0, level), Modifiers::NONE);
    assert_eq!(text(&h), Some(RAGGED_LEFT[1..3].join("\n")));
}

/// Two columns of running text 20 pt apart, eight lines each. The right column's second to
/// fourth lines are a list set in from its edge, the last of them short: beside them no line
/// starts right after the gutter, and the two columns look like the cells of a table's rows.
fn columns_beside_short_lines() -> Vec<u8> {
    courier_columns(&BESIDE_LEFT, &BESIDE_RIGHT, 190, "")
}

const BESIDE_LEFT: [&str; 8] = [
    "The left column of a page",
    "set in two columns whose",
    "lines sit level with each",
    "other and whose gutter is",
    "twenty points wide, as in",
    "many journals, runs on to",
    "eight lines of text, each",
    "as wide as its column is.",
];
const BESIDE_RIGHT: [&str; 8] = [
    "while the right column of",
    "   a list in it is set in",
    "   from the edge, on three",
    "   lines.",
    "The page goes on with its",
    "running text after those,",
    "all of it as wide as that",
    "of the left column and as",
];

/// A drag down the left column that ends in the gutter, where the end of its own line is the
/// nearest text, is beside its column still: it takes no rows across the gutter, though the
/// list level with it in the right column looks like a table's cells.
#[test]
fn a_drag_ending_in_the_gutter_takes_no_rows_from_the_next_column() {
    let mut h = opened("beside.pdf", columns_beside_short_lines());
    let starts = line_starts(&BESIDE_LEFT, &BESIDE_RIGHT);
    // The gutter, from the end of the left column's first line to the start of the right one's.
    let (g0, g1) = (glyph_rect(&h, starts[1] - 1).right(), glyph_rect(&h, starts[8]).left());
    let from = glyph(&h, 0) - vec2(4.0, 0.0);
    // Level with the fourth line, nearer the left column than the right one.
    let level = glyph_rect(&h, starts[3]).center().y;
    drag(&mut h, from, egui::pos2(g0 + (g1 - g0) * 0.35, level), Modifiers::NONE);
    assert_eq!(text(&h), Some(BESIDE_LEFT[..4].join("\n")));
}

/// Two columns of running text 20 pt apart whose left column goes on as a list of short entries.
/// The lines around the lower entries do not show the gutter, as no running text ends at it
/// there; those around the first entries do, and beside the entries the two columns look like the
/// cells of a table's rows.
fn columns_with_a_list() -> Vec<u8> {
    courier_columns(&LIST_LEFT, &LIST_RIGHT, 190, "")
}

const LIST_LEFT: [&str; 11] = [
    "The left column of a page",
    "set in two columns starts",
    "with three lines of text,",
    "then a list:",
    "first entry",
    "the second",
    "third entry",
    "the fourth",
    "fifth entry",
    "the sixth",
    "last entry",
];
const LIST_RIGHT: [&str; 11] = [
    "while the right column of",
    "the page is running text,",
    "all of it as wide as that",
    "column is, from the first",
    "line of the page down to,",
    "and past, the last of the",
    "entries beside it. Eleven",
    "lines of it stand here so",
    "that each entry has a row",
    "of the right column level",
    "with it, as a table does.",
];

/// A drag down the list that ends in the gutter, nearer the right column's text than its own
/// entry's, is held in its column by the gutter the lines around its start show. Level with the
/// entry it ends on, the lines show no gutter, and the right column's line is the nearest text:
/// the drag still ends at its head, and takes no rows across the gutter.
#[test]
fn a_drag_held_in_its_column_beside_a_list_takes_no_rows_across_the_gutter() {
    let mut h = opened("list.pdf", columns_with_a_list());
    let starts = line_starts(&LIST_LEFT, &LIST_RIGHT);
    // The gutter, from the end of the left column's first line to the start of the right one's.
    let (g0, g1) = (glyph_rect(&h, starts[1] - 1).right(), glyph_rect(&h, starts[11]).left());
    // From the first entry down to the fifth, a sixth of the gutter before the right column.
    let from = glyph(&h, starts[4]) - vec2(4.0, 0.0);
    let level = glyph_rect(&h, starts[8]).center().y;
    drag(&mut h, from, egui::pos2(g1 - (g1 - g0) / 6.0, level), Modifiers::NONE);
    assert_eq!(text(&h), Some(LIST_LEFT[4..=8].join("\n")));
}

/// A Shift-click extends the selection to the glyph nearest the click, as it did before a drag
/// stayed in its column: pressed and released in one pass, it is no drag, and the column the
/// selection began in does not hold it back from the next column's line.
#[test]
fn a_shift_click_in_the_gutter_extends_to_the_nearest_text() {
    let mut h = opened("columns.pdf", narrow_columns());
    let starts = line_starts(&NARROW_LEFT, &NARROW_RIGHT);
    // A selection in the left column, from the start of its fourth line into its last.
    let (from, to) = (glyph(&h, starts[3]) - vec2(4.0, 0.0), glyph(&h, starts[4] + 3));
    drag(&mut h, from, to, Modifiers::NONE);
    assert_eq!(text(&h), Some([NARROW_LEFT[3], &NARROW_LEFT[4][..=3]].join("\n")));
    h.run_steps(60);
    // In the gutter, a sixth of it before the right column's first line: that line is the nearest text.
    let (g0, g1) = (glyph_rect(&h, starts[1] - 1).right(), glyph_rect(&h, starts[5]).left());
    let at = egui::pos2(g1 - (g1 - g0) / 6.0, glyph_rect(&h, starts[5]).center().y);
    shift_click(&mut h, at, 0);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
    assert_eq!(text(&h), Some([NARROW_LEFT[3], NARROW_LEFT[4], &NARROW_RIGHT[0][..1]].join("\n")));
}

// Generated in memory from the geometry reported by KenM76 in
// https://github.com/storytold/pdfcraft/pull/9325#pullrequestreview-6344607041.
// The coordinates are in points on a 585 by 774 page. No external fonts or files.
fn credits(contacts: bool) -> (String, Vec<String>, Vec<String>) {
    let mut stream = String::new();
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut put = |x: f64, y: f64, size: f64, label: &str| {
        stream.push_str(&format!("BT /F1 {size} Tf 1 0 0 1 {x:.2} {y:.2} Tm ({label}) Tj ET\n"));
    };
    for n in 1..=if contacts { 24 } else { 22 } {
        let start = if contacts { 374. } else { 654. };
        if n == 1 {
            put(345.23, start, 6., "SECTION ONE");
        }
        if n == 13 {
            put(344.73, start - 99.1, 6., "SECTION TWO");
        }
        let y = start - 8.7 - 7.2 * f64::from(n - 1) - if n > 12 { 12.7 } else { 0. };
        // Left names end at 361.2. The labels sit 0.8 pt lower than the names.
        let (x, pad, suffix) = match n % 4 {
            0 => (271.55, 0, " / AREA"),
            1 if contacts => (206.80, 19, " / LONGER AREA NAME"),
            1 => (233.21, 0, " / LONGER AREA NAME"),
            2 => (289.33, 0, ""),
            _ if contacts => (206.78, 39, " / MID AREA"),
            _ => (260.99, 0, " / MID AREA"),
        };
        let label = format!("LEFT ROLE {n:02}{suffix}");
        let name = format!(" Left Name {n:02}");
        put(x, y - 0.8, 5., &format!("{}{label}", " ".repeat(pad)));
        put(323.51, y, 6., &name);
        left.push(label + &name);

        let (x, suffix) = match n % 3 {
            0 => (425.89, " / AREA"),
            1 => (408.11, ""),
            _ => (464.23, " / LONGER AREA NAME"),
        };
        let label = format!("RIGHT ROLE {n:02}{suffix}");
        let name = format!(" Right Name {n:02}");
        put(370.6, y - 0.8, 5., &label);
        put(x, y, 6., &name);
        right.push(label + &name);
    }
    for i in 0..if contacts { 55 } else { 48 } {
        put(40., 674. - 11.3 * f64::from(i), 9.4, &format!("Body prose line {:02} of the left column.", i + 1));
    }
    if contacts {
        put(258.34, 154.8, 5., "A spanning line of text across the block alpha beta gamma delta epsilon zeta theta kappa lambda");
        put(274.74, 148.3, 5., "A spanning line of text across the block alpha beta gamma delta epsilon zeta theta");
        put(341.63, 137.8, 6., "CONTACT HEAD");
    }
    (stream, left, right)
}

fn credit_page(stream: &str) -> Harness<'static, PdfCraftApp> {
    let bytes = pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 585 774] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>")
        .stream("", stream)
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
        .build();
    let mut h = opened("credits.pdf", bytes);
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::Page;
    h.run_steps(3);
    h
}

fn check_endpoints(h: &mut Harness<'static, PdfCraftApp>, [x, y, u, v]: [f32; 4], expected: &[String]) {
    let rect = h.state().views[0].page_screen_rect(0).unwrap();
    let at = |x, y| rect.min + vec2(rect.width() * x / 585., rect.height() * y / 774.);
    let (a, b) = (at(x, y), at(u, v));
    for (from, to) in [(a, b), (b, a)] {
        drag(h, from, to, Modifiers::NONE);
        assert_eq!(text(h).unwrap(), expected.join("\n"));
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
    }
}

#[test]
fn dragging_down_the_middle_of_a_compact_grid_keeps_only_that_column() {
    // At 30 pt pitch each row already fits in a single text run before grid joining.
    let mut stream = String::new();
    for row in 0..4 {
        for (x, column) in [(40, "A"), (70, "B"), (100, "C")] {
            stream.push_str(&format!("BT /F1 10 Tf {x} {} Td ({column}{row}) Tj ET\n", 674 - row * 14));
        }
    }
    let mut h = credit_page(&stream);
    check_endpoints(&mut h, [72., 98., 79., 140.], &["B0".into(), "B1".into(), "B2".into(), "B3".into()]);
}

#[test]
fn staggered_credit_labels_stay_with_their_names_past_a_section_break() {
    let (stream, mut left, mut right) = credits(false);
    let mut h = credit_page(&stream);
    let mut across = left[11..].to_vec();
    across[0] = "eft Name 12".into();
    across.extend_from_slice(&right[..14]);
    across.push("RIGHT R".into());
    left[0] = "eft Name 01".into();
    left[21] = "LEFT ROLE 22 Le".into();
    right[0] = "ROLE 01 Right Name 01".into();
    right[21] = "RIGHT R".into();
    check_endpoints(&mut h, [330., 126.7, 330., 290.6], &left);
    check_endpoints(&mut h, [390., 126.7, 390., 290.6], &right);
    check_endpoints(&mut h, [330., 205.9, 390., 240.2], &across);
}

#[test]
fn relative_line_moves_beside_a_blank_preserve_the_short_contact() {
    let (mut stream, _, _) = credits(true);
    // Each column is one text object. Offsets are relative to the preceding line
    // in the scaled text space. One and Three each skip a different baseline.
    let mut column = |name: &str, x: f64, skip: usize, steps: &[(f64, usize)]| {
        let mut lines = vec![format!("{name} 01 alpha")];
        stream.push_str(&format!("BT /F1 1 Tf 5 0 0 5 {x} 131.2 Tm ({}) Tj\n", lines[0]));
        for (i, &(dx, words)) in steps.iter().enumerate() {
            let n = i + 2;
            let dy = if n == skip { -2.4 } else { -1.2 };
            let suffix = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"][..words].join(" ");
            let extra = if n == 7 && name == "Two" { " narrow" } else { "" };
            let line = format!("{name} {n:02}{extra} {suffix}");
            stream.push_str(&format!("{dx} {dy} Td ({line}) Tj\n"));
            lines.push(line);
        }
        stream.push_str("ET\n");
        lines
    };
    let mut one =
        column("One", 242.09, 7, &[(-5.864, 5), (1.723, 4), (0., 4), (-1.723, 5), (4.752, 2), (1.112, 1), (-2.918, 3), (-4.03, 6), (4.03, 3)]);
    let mut two = column("Two", 350.893, 0, &[(-4.141, 4), (1.223, 3), (1.806, 2), (-4.752, 5), (2.946, 3), (0.139, 2), (-1.362, 4), (4.141, 1)]);
    column(
        "Three",
        457.285,
        8,
        &[(-5.864, 5), (0., 5), (0., 5), (1.723, 4), (0., 4), (-1.723, 5), (5.864, 1), (-5.864, 5), (0., 5), (0., 5), (4.752, 2)],
    );
    let mut h = credit_page(&stream);
    one[0] = "1 alpha".into();
    one[9] = "One 10 alpha".into();
    two[0] = "1 alpha".into();
    two[8] = "Two 09".into();
    check_endpoints(&mut h, [257., 640.8, 257., 700.8], &one);
    check_endpoints(&mut h, [366., 640.8, 366., 688.8], &two);
}

/// Courier table with columns at 0, 11 and 21 characters, drawn cell by cell. The two longest
/// cities end close enough to the prices to share a text run with them.
#[test]
fn a_drag_down_a_table_with_uneven_gutters_keeps_its_first_column() {
    let rows = [
        ["Alpha", "Paris", "28.50"],
        ["Beta", "Rome", "99.00"],
        ["Delta", "Oslo", "11.00"],
        ["Pear", "Berlin", "15.60"],
        ["Plum", "Madrid", "17.25"],
    ];
    let mut stream = String::new();
    for (r, row) in rows.iter().enumerate() {
        for (x, cell) in [60, 126, 186].into_iter().zip(row) {
            stream.push_str(&format!("BT /F1 10 Tf {x} {} Td ({cell}) Tj ET\n", 250 - 14 * r));
        }
    }
    let mut h = opened("uneven-gutters.pdf", courier_page(&stream));
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let at = |x, y| page.min + vec2(page.width() * x / 400., page.height() * y / 300.);
    let (top, bottom) = (at(63., 47.), at(75., 103.));
    for (from, to) in [(top, bottom), (bottom, top)] {
        drag(&mut h, from, to, Modifiers::NONE);
        assert_eq!(text(&h).as_deref(), Some("Alpha\nBeta\nDelta\nPear\nPlu"));
        h.key_press(egui::Key::Escape);
        h.run_steps(60);
    }
}
