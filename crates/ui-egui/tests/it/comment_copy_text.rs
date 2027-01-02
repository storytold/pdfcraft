//! "Copy text" on a text markup without a note copies the page text the mark covers, from the page's
//! menu and the Comments panel's card menu; a note is copied as it is; nothing to copy writes nothing.

use crate::support::{self, AppHarness as _, RecordingClipboard};
use egui::{Event, PointerButton, Pos2, pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable as _},
};
use pdfcraft_ui_egui::PdfCraftApp;

/// One 300×200 page: "Alpha beta gamma" over "Delta epsilon", each line its own text run, with
/// `annots` (each a highlight dictionary body) as its annotations.
fn page(annots: &[String]) -> Vec<u8> {
    page_of("BT /F1 14 Tf 20 150 Td (Alpha beta gamma) Tj 0 -24 Td (Delta epsilon) Tj ET", annots)
}

/// [`page`] with `content` as its content stream.
fn page_of(content: &str, annots: &[String]) -> Vec<u8> {
    let refs: String = (0..annots.len()).map(|k| format!("{} 0 R ", 6 + k)).collect();
    let objects: String =
        annots.iter().enumerate().map(|(k, a)| format!("{} 0 obj << /Type /Annot /F 4 /C [1 1 0] {a} >> endobj\n", 6 + k)).collect();
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [{refs}] >> endobj
4 0 obj << /Length {} >> stream
{content}
endstream endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
{objects}trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    )
    .into_bytes()
}

/// A highlight with `quads` (x1 y1 x2 y2 boxes, one per marked line) and an optional note.
fn highlight(boxes: &[[f32; 4]], note: Option<&str>) -> String {
    let quads: Vec<String> = boxes.iter().map(|[x1, y1, x2, y2]| format!("{x1} {y2} {x2} {y2} {x1} {y1} {x2} {y1}")).collect();
    let top = boxes.iter().map(|b| b[3]).fold(0.0, f32::max);
    let (bottom, right) = (boxes.iter().map(|b| b[1]).fold(f32::MAX, f32::min), boxes.iter().map(|b| b[2]).fold(0.0, f32::max));
    let note = note.map(|n| format!(" /Contents ({n})")).unwrap_or_default();
    format!("/Subtype /Highlight /Rect [18 {bottom} {right} {top}] /QuadPoints [{}]{note}", quads.join(" "))
}

/// "Alpha" on the first line: the word beside it, "beta", starts past x = 59.
const ALPHA: [f32; 4] = [18.0, 146.0, 56.0, 164.0];
/// The whole first line.
const LINE_1: [f32; 4] = [18.0, 146.0, 200.0, 164.0];
/// "Delta" on the second line; "epsilon" starts past x = 56.
const DELTA: [f32; 4] = [18.0, 122.0, 54.0, 140.0];
/// Blank page below the text.
const BLANK: [f32; 4] = [18.0, 40.0, 100.0, 60.0];

fn harness(bytes: Vec<u8>, clipboard: &RecordingClipboard) -> Harness<'static, PdfCraftApp> {
    let clipboard = clipboard.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        {
            let mut app = support::app_with_clipboard(clipboard);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "marks.pdf", None, bytes).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app.set_option(&egui::Context::default(), "panel", "comments").unwrap();
            app.set_option(&egui::Context::default(), "quick", "select").unwrap();
            app
        }
    });
    support::wait_until(&mut h, "the page's text layer", |app| app.views[0].glyph_screen_pos(0, 0).is_some() && !app.render_pending());
    h
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    pos2(r.left() + x / 300.0 * r.width(), r.top() + (200.0 - y) / 200.0 * r.height())
}

fn click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2, button: PointerButton) {
    h.hover_at(p);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: p, button, pressed, modifiers: Default::default() });
        h.run_steps(1);
    }
    h.run_steps(3);
}

/// Right-click the mark at page point (x, y): selects it and opens the page's menu.
fn open_page_menu(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    let p = at(h, x, y);
    click(h, p, PointerButton::Primary);
    click(h, p, PointerButton::Secondary);
}

fn copy_from_page_menu(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    open_page_menu(h, x, y);
    h.get_by_label("Copy text").click();
    h.run_steps(6);
}

fn copy_from_card_menu(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    click(h, at(h, x, y), PointerButton::Primary);
    h.get_by_label("More").click();
    h.run_steps(2);
    h.get_by_label("Copy text").click();
    h.run_steps(6);
}

#[test]
fn copy_text_on_a_highlight_without_a_note_copies_the_marked_text() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], None)]), &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha"), "the neighbouring word is left out");
}

#[test]
fn the_comments_panel_menu_copies_the_marked_text_too() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], None)]), &clipboard);
    copy_from_card_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha"));
}

#[test]
fn a_mark_over_two_lines_copies_one_line_per_marked_line() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[LINE_1, DELTA], None)]), &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha beta gamma\nDelta"));
}

#[test]
fn a_highlight_with_a_note_still_copies_the_note() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Check this"));
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_from_card_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Check this"));
}

/// A mark over no text (a scan, or blank paper) leaves "Copy text" off and the clipboard as it was.
#[test]
fn a_mark_over_no_text_writes_nothing() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[BLANK], None)]), &clipboard);
    assert!(h.state_mut().views[0].select_all());
    assert!(h.execute("edit.copy"));
    h.run_steps(4);
    let before = clipboard.writes().len();
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha beta gamma\nDelta epsilon"));
    open_page_menu(&mut h, 30.0, 50.0);
    let row = h.get_by_label("Copy text");
    assert!(row.accesskit_node().is_disabled(), "nothing to copy, so the row is off");
    row.click();
    h.run_steps(4);
    assert_eq!(clipboard.writes().len(), before, "nothing was written");
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha beta gamma\nDelta epsilon"));
}

/// Why a disabled "Copy text" is off is the row's description, and shows beside it once it is hovered.
fn assert_reason_shown(h: &mut Harness<'static, PdfCraftApp>, reason: &str) {
    let row = h.get_by_label("Copy text");
    assert!(row.accesskit_node().is_disabled(), "the row is off");
    assert_eq!(row.accesskit_node().description().as_deref(), Some(reason), "a screen reader is told why");
    row.hover();
    h.run_steps(30);
    assert!(h.query_by_label(reason).is_some(), "the reason {reason:?} is shown");
}

/// The page menu's row says why when the mark covers only blank glyphs, and nothing is written.
#[test]
fn the_page_menu_says_why_a_blank_mark_cannot_be_copied() {
    let clipboard = RecordingClipboard::default();
    let content = "BT /F1 14 Tf 20 150 Td (Alpha) Tj 0 -24 Td (     ) Tj ET";
    let mut h = harness(page_of(content, &[highlight(&[DELTA], None)]), &clipboard);
    open_page_menu(&mut h, 30.0, 131.0);
    assert_reason_shown(&mut h, "There is no text to copy");
    h.get_by_label("Copy text").click();
    h.run_steps(4);
    assert!(clipboard.writes().is_empty(), "nothing was written");
}

/// The Comments panel's card menu says why too, and its row is off.
#[test]
fn the_card_menu_says_why_a_mark_over_no_text_cannot_be_copied() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[BLANK], None)]), &clipboard);
    let p = at(&h, 30.0, 50.0);
    click(&mut h, p, PointerButton::Primary);
    h.get_by_label("More").click();
    h.run_steps(2);
    assert_reason_shown(&mut h, "There is no text to copy");
    assert!(clipboard.writes().is_empty());
}

/// A document that withholds copying keeps its marked text in: a notice, and no write.
#[test]
fn marked_text_follows_the_documents_copying_permission() {
    let clipboard = RecordingClipboard::default();
    let bytes = crate::editing::encrypted(page(&[highlight(&[ALPHA], None)]), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000);
    let mut h = harness(bytes, &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert!(clipboard.writes().is_empty(), "nothing was copied");
    assert_eq!(support::shown_notice(&h).as_deref(), Some("The document's security settings don't allow copying text and images"));
}

const COMMENTS_MIME: &str = "application/x-pdfcraft-comments-v1";
const NOTE: &str = "/Subtype /Text /Rect [150 100 170 120] /Contents (Remember this)";
const BOX: &str = "/Subtype /Square /Rect [150 100 190 130]";

/// Click the mark at page point (x, y) to select it, then Copy comment.
fn copy_comment(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    let p = at(h, x, y);
    click(h, p, PointerButton::Primary);
    assert!(h.execute("comment.copy"), "a comment is selected");
    h.run_steps(2);
}

/// The paste bundle hung on the pointer in tab 0: how many comments a Paste brought.
fn pasting(h: &Harness<'static, PdfCraftApp>) -> Option<usize> {
    h.state().views[0].session.comments.paste.as_ref().map(|p| p.count)
}

/// Paste with `text` delivered by the paste event, as every desktop and the web do for a non-empty clipboard text.
fn paste_text(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    assert!(!text.is_empty(), "no platform sends an empty paste event");
    h.event(Event::Paste(text.to_owned()));
    h.run_steps(3);
}

/// Paste with nothing delivered (the menu's Paste on a desktop): the app reads the clipboard itself.
fn paste_nothing_delivered(h: &mut Harness<'static, PdfCraftApp>) {
    assert!(h.execute("edit.paste"));
    h.run_steps(3);
}

#[test]
fn copy_comment_on_a_highlight_puts_its_words_then_its_note_on_the_clipboard() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha\nCheck this"));
}

#[test]
fn copy_comment_on_a_sticky_note_puts_its_note_on_the_clipboard() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[NOTE.to_owned()]), &clipboard);
    copy_comment(&mut h, 160.0, 110.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Remember this"));
}

#[test]
fn the_text_of_a_copied_comment_is_not_xfdf_and_the_xfdf_rides_in_its_own_flavour() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    let text = clipboard.copied().expect("text");
    assert!(!text.contains("xfdf") && !text.contains('<'), "{text}");
    let xfdf = String::from_utf8(clipboard.flavor(COMMENTS_MIME).expect("the comments flavour")).unwrap();
    assert!(pdfcraft_engine::is_xfdf_comments(&xfdf), "{xfdf}");
    assert_eq!(clipboard.writes().len(), 1, "one write holds both flavours");
}

#[test]
fn copied_comments_paste_in_the_same_window_and_in_another_app_sharing_the_clipboard() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    let readable = clipboard.copied().unwrap();
    assert!(!pdfcraft_engine::is_xfdf_comments(&readable), "a person can read it");
    // Paste delivers the text only.
    paste_text(&mut h, &readable);
    assert_eq!(pasting(&h), Some(1), "the readable text pastes the comments");
    // Another process: no in-app copy, the system clipboard alone.
    let mut other = harness(page(&[]), &clipboard);
    assert!(other.state().comment_clipboard.is_none());
    paste_text(&mut other, &readable);
    assert_eq!(pasting(&other), Some(1), "text delivered with Paste");
    let mut third = harness(page(&[]), &clipboard);
    paste_nothing_delivered(&mut third);
    assert_eq!(pasting(&third), Some(1), "nothing delivered: the flavour is read");
}

#[test]
fn something_copied_later_elsewhere_wins_over_the_copied_comments() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    // Text that is not the copy's own wins even where the clipboard still shows the copy's flavour.
    paste_text(&mut h, "a word from elsewhere");
    assert_eq!(pasting(&h), None);
    clipboard.copy_elsewhere("a word from elsewhere");
    paste_text(&mut h, "a word from elsewhere");
    assert_eq!(pasting(&h), None);
    paste_nothing_delivered(&mut h);
    assert_eq!(pasting(&h), None, "the clipboard's own text is the word");
}

#[test]
fn copying_comments_from_a_document_that_forbids_copying_leaks_no_page_words() {
    let clipboard = RecordingClipboard::default();
    let bytes =
        crate::editing::encrypted(page(&[highlight(&[ALPHA], Some("Check this"))]), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000);
    let mut h = harness(bytes, &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Check this"), "the note, not the words");
    assert!(clipboard.flavor(COMMENTS_MIME).is_some(), "the comment still copies");
    assert_eq!(support::shown_notice(&h).as_deref(), Some("The document's security settings don't allow copying text and images"));
    paste_text(&mut h, "Check this");
    assert_eq!(pasting(&h), Some(1));
}

#[test]
fn a_comment_with_nothing_to_read_copies_its_type_name_as_text() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    clipboard.copy_elsewhere("older text");
    copy_comment(&mut h, 170.0, 115.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Rectangle"), "the type name replaces the older text");
    assert!(clipboard.flavor(COMMENTS_MIME).is_some());
    paste_nothing_delivered(&mut h);
    assert_eq!(pasting(&h), Some(1), "the comments still paste");
    let mut other = harness(page(&[]), &clipboard);
    paste_nothing_delivered(&mut other);
    assert_eq!(pasting(&other), Some(1), "and in another app");
}

#[test]
fn several_comments_with_nothing_to_read_give_one_line_each() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[BOX.to_owned(), "/Subtype /Circle /Rect [20 20 60 60]".to_owned()]), &clipboard);
    h.state_mut().views[0].session.comments.select_keys(&[(0, 0), (0, 1)]);
    assert!(h.execute("comment.copy"));
    h.run_steps(2);
    assert_eq!(clipboard.copied().as_deref(), Some("Rectangle\n\nOval"));
}

/// Wayland without data-control, or in a sandbox: the write carries text, so a copy of a comment with nothing
/// to read still replaces the older text and pastes from the app's own copy.
#[test]
fn a_clipboard_that_drops_the_app_flavour_still_copies_and_pastes_a_textless_comment() {
    let clipboard = RecordingClipboard::carrying_text_only();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    clipboard.copy_elsewhere("older text");
    copy_comment(&mut h, 170.0, 115.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Rectangle"));
    assert!(clipboard.flavor(COMMENTS_MIME).is_none(), "the flavour did not travel");
    assert_eq!(support::shown_notice(&h), None, "the copy did not fail");
    paste_nothing_delivered(&mut h);
    assert_eq!(pasting(&h), Some(1));
}

/// Wayland's window route: a paste delivers the text and hides the flavour, so the app's own copy pastes.
#[test]
fn where_a_paste_hides_the_flavour_the_apps_own_copy_pastes_when_its_text_matches() {
    let clipboard = RecordingClipboard::window_route();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    let readable = clipboard.copied().unwrap();
    paste_text(&mut h, "a word from elsewhere");
    assert_eq!(pasting(&h), None, "other text is other text");
    paste_text(&mut h, &readable);
    assert_eq!(pasting(&h), Some(1), "the same window");
    let mut other_tab_text = harness(page(&[]), &clipboard);
    paste_text(&mut other_tab_text, &readable);
    assert_eq!(pasting(&other_tab_text), None, "another process has only the text");
}

/// The web: only text reaches the page, and it never sends an empty one, so a textless comment copies its type name.
#[test]
fn on_the_web_a_textless_comment_copies_a_non_empty_text_that_pastes() {
    let clipboard = RecordingClipboard::text_only();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    let text = clipboard.copied().expect("a text was written");
    assert_eq!(text, "Rectangle");
    assert!(clipboard.writes().iter().flatten().all(|f| f.mime != "text/plain" || !f.data.is_empty()), "no empty text is written");
    paste_text(&mut h, &text);
    assert_eq!(pasting(&h), Some(1));
}

/// Both lines of the page.
const LINE_2: [f32; 4] = [18.0, 122.0, 200.0, 140.0];

/// Copies a highlight with no note over `boxes` of a page drawn by `content`, whose readable text is `words`: a later
/// copy of those same words by the app itself (page text, or the objects of Edit a PDF) is not those comments.
fn copy_a_highlight(content: &str, boxes: &[[f32; 4]], words: &str, clipboard: &RecordingClipboard) -> Harness<'static, PdfCraftApp> {
    let mut h = harness(page_of(content, &[highlight(boxes, None)]), clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some(words));
    h
}

#[test]
fn a_later_copy_of_the_same_page_text_pastes_as_text_not_as_the_comment() {
    let clipboard = RecordingClipboard::default();
    let content = "BT /F1 14 Tf 20 150 Td (Alpha beta gamma) Tj 0 -24 Td (Delta epsilon) Tj ET";
    let mut h = copy_a_highlight(content, &[LINE_1, LINE_2], "Alpha beta gamma\nDelta epsilon", &clipboard);
    assert!(h.state_mut().views[0].select_all());
    assert!(h.execute("edit.copy"));
    h.run_steps(4);
    assert!(clipboard.flavor(COMMENTS_MIME).is_none(), "the copy replaced the comments");
    paste_text(&mut h, "Alpha beta gamma\nDelta epsilon");
    assert_eq!(pasting(&h), None, "the text is not the comments");
}

#[test]
fn a_later_copy_of_the_same_words_as_objects_pastes_the_objects() {
    let clipboard = RecordingClipboard::default();
    let mut h = copy_a_highlight("BT /F1 14 Tf 20 150 Td (Alpha beta gamma) Tj ET", &[LINE_1], "Alpha beta gamma", &clipboard);
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(4);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.run_steps(4);
    assert!(h.state().object_clipboard.is_some(), "the objects are copied");
    let words = clipboard.copied().expect("the objects' text");
    let before = h.state().session.get(h.state().views[0].id).unwrap().can_undo().map(str::to_owned);
    paste_text(&mut h, &words);
    assert_eq!(pasting(&h), None, "no comments hang on the pointer");
    let after = h.state().session.get(h.state().views[0].id).unwrap().can_undo().map(str::to_owned);
    assert_ne!(after, before, "the objects pasted");
}

/// A document of `n` pages, each with one word and a highlight over its line.
fn many_pages(n: usize) -> Vec<u8> {
    let kids: String = (0..n).map(|k| format!("{} 0 R ", 4 + 3 * k)).collect();
    let mut pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [{kids}] /Count {n} >> endobj\n3 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n"
    );
    for k in 0..n {
        let (page, content, annot) = (4 + 3 * k, 5 + 3 * k, 6 + 3 * k);
        let text = format!("BT /F1 14 Tf 20 150 Td (Word{k}) Tj ET");
        pdf += &format!(
            "{page} 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents {content} 0 R /Resources << /Font << /F1 3 0 R >> >> /Annots [{annot} 0 R] >> endobj\n{content} 0 obj << /Length {} >> stream\n{text}\nendstream endobj\n{annot} 0 obj << /Type /Annot /F 4 /C [1 1 0] {} >> endobj\n",
            text.len(),
            highlight(&[LINE_1], None)
        );
    }
    pdf += "trailer << /Root 1 0 R >>\n%%EOF";
    pdf.into_bytes()
}

#[test]
fn words_left_out_of_a_copy_because_pages_were_not_read_are_said_so() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(many_pages(40), &clipboard);
    let keys: Vec<(usize, usize)> = (0..40).map(|k| (k, 0)).collect();
    h.state_mut().views[0].session.comments.select_keys(&keys);
    assert!(h.execute("comment.copy"));
    h.run_steps(2);
    let text = clipboard.copied().expect("a text was written");
    assert!(text.starts_with("Word0\n\n"), "the first page's words are there: {text}");
    assert!(text.contains("Highlight"), "a page not read gives its type name: {text}");
    let words = text.matches("Word").count();
    assert!((17..=20).contains(&words), "the loaded pages and 16 more give their words: {words} in {text}");
    assert_eq!(
        support::shown_notice(&h).as_deref(),
        Some("The marked words of some comments were left out; those comments were copied with their note or type only")
    );
}

#[test]
fn words_of_a_page_whose_text_was_cut_short_are_left_out_and_said_so() {
    let clipboard = RecordingClipboard::default();
    // A second content stream that ends before its compressed data does.
    let whole = String::from_utf8(page(&[highlight(&[ALPHA], Some("Check this"))])).unwrap();
    let cut = whole
        .replace("/Contents 4 0 R", "/Contents [4 0 R 20 0 R]")
        .replace("trailer", "20 0 obj << /Length 4 /Filter /FlateDecode >> stream\nabcd\nendstream endobj\ntrailer");
    let mut h = harness(cut.into_bytes(), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Check this"));
    assert_eq!(
        support::shown_notice(&h).as_deref(),
        Some("The marked words of some comments were left out; those comments were copied with their note or type only")
    );
}

#[test]
fn on_a_clipboard_read_only_by_paste_the_readable_text_pastes_the_apps_own_comments() {
    let clipboard = RecordingClipboard::text_only();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_comment(&mut h, 30.0, 155.0);
    paste_text(&mut h, "a word from elsewhere");
    assert_eq!(pasting(&h), None, "other text is other text");
    paste_text(&mut h, &clipboard.copied().unwrap());
    assert_eq!(pasting(&h), Some(1));
}

#[test]
fn xfdf_inside_a_note_pastes_the_note_not_its_contents() {
    let clipboard = RecordingClipboard::default();
    let inner = r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><annots></annots></xfdf>"#;
    let note = format!("/Subtype /Text /Rect [150 100 170 120] /Contents ({inner})");
    let mut h = harness(page(&[note]), &clipboard);
    copy_comment(&mut h, 160.0, 110.0);
    assert_eq!(clipboard.copied().as_deref(), Some(inner));
    assert!(pdfcraft_engine::is_xfdf_comments(inner));
    paste_text(&mut h, inner);
    assert_eq!(pasting(&h), Some(1), "the copied note must be the pasted annotation");
}

#[test]
fn a_rejected_copy_never_associates_an_unrelated_identical_text_with_comments() {
    let clipboard = RecordingClipboard::refusing(COMMENTS_MIME);
    clipboard.copy_elsewhere("Rectangle");
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    let point = at(&h, 170.0, 115.0);
    click(&mut h, point, PointerButton::Primary);
    h.execute("comment.copy");
    h.run_steps(2);
    assert!(clipboard.flavor(COMMENTS_MIME).is_none());
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), None, "the attempted copy failed");
}

/// A system clipboard that cannot be written (no display, a sandbox) still lets the app copy and paste its comments,
/// and says why the system clipboard has none of them.
#[test]
fn a_copy_the_system_clipboard_refuses_still_pastes_inside_the_app_and_says_so() {
    let clipboard = RecordingClipboard::refusing(COMMENTS_MIME);
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    assert!(clipboard.flavor(COMMENTS_MIME).is_none() && clipboard.copied().is_none());
    assert!(h.state().comment_clipboard.is_some(), "the app still holds the copy");
    assert!(support::shown_notices(&h).iter().any(|n| n.contains("none of the formats")), "the user is told the copy failed");
    assert!(h.execute("comment.paste"));
    h.run_steps(3);
    assert_eq!(pasting(&h), Some(1), "Paste comments brings the copy");
}

#[test]
fn whitespace_paste_does_not_match_an_older_comment_payload() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    let mut other = harness(page(&[]), &clipboard);
    paste_text(&mut other, " \r\n");
    assert_eq!(pasting(&other), None, "a whitespace-only event is not an absent event");
    paste_text(&mut h, " \r\n");
    assert_eq!(pasting(&h), None, "nor may whitespace resurrect the in-app copy");
}

#[test]
fn a_new_external_copy_of_identical_text_does_not_resurrect_a_comment_when_ownership_is_known() {
    let clipboard = RecordingClipboard::tracking_owner();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    clipboard.copy_elsewhere("Rectangle");
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), None, "the owner changed even though the text is identical");
}

#[test]
fn an_external_identical_text_copy_loses_our_x11_content_fingerprint() {
    let clipboard = RecordingClipboard::fingerprinting_owner();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Rectangle"));
    assert!(clipboard.flavor(COMMENTS_MIME).is_some());
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), Some(1), "the rich copy still pastes");
    h.state_mut().views[0].session.comments.paste = None;
    clipboard.copy_elsewhere("Rectangle");
    assert!(clipboard.flavor(COMMENTS_MIME).is_none());
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), None, "the owner fingerprint must distinguish identical plain text");
}

#[test]
fn a_rejected_copy_keeps_the_new_comments_for_the_app_and_the_system_clipboard_its_old_ones() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[BOX.to_owned(), "/Subtype /Square /Rect [20 20 60 60]".to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    let previous = clipboard.flavor(COMMENTS_MIME).expect("first copy");
    clipboard.refuse_writes_of(COMMENTS_MIME);
    let point = at(&h, 40.0, 40.0);
    click(&mut h, point, PointerButton::Primary);
    assert!(h.execute("edit.copy"));
    h.run_steps(2);
    assert_eq!(clipboard.flavor(COMMENTS_MIME).as_deref(), Some(previous.as_slice()), "the system clipboard kept the first copy");
    let held = h.state().comment_clipboard.as_ref().map(|c| c.xfdf.clone());
    assert_ne!(held.as_deref().map(str::as_bytes), Some(previous.as_slice()), "the app holds the new one");
}

/// The XFDF of the bundle a paste hung on the pointer in tab 0.
fn bundle(h: &Harness<'static, PdfCraftApp>) -> String {
    h.state().views[0].session.comments.paste.as_ref().map(|p| p.xfdf.to_lowercase()).unwrap_or_default()
}

/// The clipboard still holds the first copy's text and XFDF after a second copy failed: a paste of that text is the
/// first comments, never the second ones, while Paste comments brings the second.
#[test]
fn a_failed_copy_leaves_the_last_copy_that_reached_the_clipboard_to_a_text_only_paste() {
    let clipboard = RecordingClipboard::text_only();
    let mut h = harness(page(&[BOX.to_owned(), "/Subtype /Circle /Rect [20 20 60 60]".to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    clipboard.refuse_writes_of(COMMENTS_MIME);
    copy_comment(&mut h, 40.0, 40.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Rectangle"), "the clipboard kept the first copy");
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), Some(1), "the text on the clipboard is still the first comments'");
    assert!(bundle(&h).contains("<square") && !bundle(&h).contains("<circle"), "the first comments, not the second: {}", bundle(&h));
    h.state_mut().views[0].session.comments.paste = None;
    assert!(h.execute("comment.paste"));
    h.run_steps(3);
    assert!(bundle(&h).contains("<circle") && !bundle(&h).contains("<square"), "Paste comments brings the second: {}", bundle(&h));
}

/// A copy that fails says why and does not say its words were copied.
#[test]
fn a_failed_copy_does_not_claim_that_left_out_words_were_copied() {
    let clipboard = RecordingClipboard::refusing(COMMENTS_MIME);
    let mut h = harness(many_pages(40), &clipboard);
    let keys: Vec<(usize, usize)> = (0..40).map(|k| (k, 0)).collect();
    h.state_mut().views[0].session.comments.select_keys(&keys);
    assert!(h.execute("comment.copy"));
    h.run_steps(2);
    let notices = support::shown_notices(&h);
    assert!(notices.iter().any(|n| n.contains("none of the formats")), "the failure is said: {notices:?}");
    assert!(!notices.iter().any(|n| n.contains("left out") || n.contains("were copied")), "no copy is claimed: {notices:?}");
    assert!(h.state().comment_clipboard.is_some(), "the app still holds the copy");
}

/// An error the system words itself (the library has no text for it) still gets a notice.
#[test]
fn a_copy_the_system_fails_in_its_own_words_says_so_and_still_pastes_inside_the_app() {
    let clipboard = RecordingClipboard::failing_with("the clipboard owner went away");
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    let notices = support::shown_notices(&h);
    assert!(notices.iter().any(|n| n.contains("the clipboard owner went away") && n.contains("clipboard")), "{notices:?}");
    assert!(h.execute("comment.paste"));
    h.run_steps(3);
    assert_eq!(pasting(&h), Some(1), "Paste comments brings the copy");
}

/// The process-wide (OS) clipboard numbers its writes: the app's own copy pastes from its text until another copy
/// replaces it, even identical text.
#[test]
fn on_a_process_wide_clipboard_the_apps_own_copy_pastes_until_another_copy_replaces_it() {
    let clipboard = RecordingClipboard::process_wide().read_only_by_paste();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), Some(1), "the copy pastes from its text");
    h.state_mut().views[0].session.comments.paste = None;
    clipboard.copy_elsewhere("Rectangle");
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), None, "the same words copied elsewhere are not the comments");
}

/// Each owner check can read the clipboard (two X11 reads): a process-wide clipboard is asked by `holds_ours` alone.
#[test]
fn a_process_wide_clipboard_is_not_asked_who_owns_it_as_well() {
    let clipboard = RecordingClipboard::process_wide().read_only_by_paste();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    paste_text(&mut h, "Rectangle");
    assert_eq!(pasting(&h), Some(1));
    assert_eq!(clipboard.owner_queries(), 0, "one check, not two");
}

/// An empty paste event delivers no text: the comments on the clipboard still paste, in a process that copied none.
#[test]
fn an_empty_paste_event_still_takes_the_comments_flavour_in_another_process() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[BOX.to_owned()]), &clipboard);
    copy_comment(&mut h, 170.0, 115.0);
    let mut other = harness(page(&[]), &clipboard);
    other.event(Event::Paste(String::new()));
    other.run_steps(3);
    assert_eq!(pasting(&other), Some(1));
}
