//! Copy, Cut and Paste of an attached file in the Attachments panel, between open documents.

use crate::support::AppHarness as _;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

use super::attachment_row::{attachments_pdf, attachments_pdf_on_page, attachments_pdf_with, harness_with_pdf, right_click};

const OTHER: &[u8] = include_bytes!("../data/form.pdf");

type H = Harness<'static, PdfCraftApp>;

/// A second document opened beside `doc.pdf`, which then shows.
fn open_other(h: &mut H, name: &str, bytes: Vec<u8>) {
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, name, None, bytes).unwrap();
    h.run_steps(3);
}

fn show_tab(h: &mut H, name: &str) {
    // A changed document's tab carries a dot after its name.
    h.get_by(|n| n.role() == Role::Tab && n.label().is_some_and(|t| t.starts_with(name))).click();
    h.run_steps(3);
}

fn menu_pick(h: &mut H, row: &str, entry: &str) {
    right_click(h, row);
    h.get_by_role(Role::Menu).get_by_label(entry).click();
    h.run_steps(3);
}

/// The names of the attachments of the document in tab `tab`.
fn names(h: &H, tab: usize) -> Vec<String> {
    let app = h.state();
    app.session.get(app.views[tab].id).unwrap().info.attachments.iter().map(|a| a.name.clone()).collect()
}

/// A document the owner forbids changing.
fn locked() -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(OTHER.to_vec())).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 8,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

#[test]
fn a_copied_attachment_pastes_into_another_document_and_undoes() {
    let mut h = harness_with_pdf(attachments_pdf());
    menu_pick(&mut h, "notes.txt", "Copy attachment");
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"]);
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "a copy leaves the original");
    let app = h.state();
    let doc = app.session.get(app.views[1].id).unwrap();
    assert_eq!(doc.info.attachments[0].description.as_deref(), Some("Original"));
    assert!(doc.can_undo().is_some_and(|label| label.contains("notes.txt")), "the paste is one undo step");
    // The clip stays: a second paste into the same document takes a free name.
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt", "notes.txt (2)"]);
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    h.state_mut().undo(&ctx);
    assert!(names(&h, 1).is_empty());
}

#[test]
fn a_cut_attachment_leaves_its_document_only_when_pasted() {
    let mut h = harness_with_pdf(attachments_pdf());
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "nothing is removed by the cut itself");
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"]);
    assert_eq!(names(&h, 0), ["inner.pdf"], "the original goes once the paste worked");
    assert!(!h.state().has_attachment_clip(), "a cut is pasted once");
    show_tab(&mut h, "doc.pdf");
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "undo in the source brings the file back");
    assert_eq!(names(&h, 1), ["notes.txt"], "each document has its own history");
}

#[test]
fn a_cut_attachment_is_not_pasted_into_its_own_document() {
    let mut h = harness_with_pdf(attachments_pdf());
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"]);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("moves to another document"), "the user is told why: {notice}");
    assert!(h.state().has_attachment_clip(), "the clip stays for another document");
}

#[test]
fn paste_waits_for_a_copied_attachment_and_a_document_that_can_change() {
    let mut h = harness_with_pdf(attachments_pdf());
    assert!(h.get_by_label("Paste attachment").accesskit_node().is_disabled(), "nothing copied");
    right_click(&mut h, "notes.txt");
    assert!(h.get_by_role(Role::Menu).get_by_label("Paste attachment").accesskit_node().is_disabled());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    menu_pick(&mut h, "notes.txt", "Copy attachment");
    open_other(&mut h, "locked.pdf", locked());
    assert!(h.query_by_label("Paste attachment").is_none(), "a document that forbids changes offers no paste");
    assert!(names(&h, 1).is_empty());
}

#[test]
fn a_document_that_forbids_changes_lets_its_file_be_copied_but_not_cut() {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(attachments_pdf())).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 8,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    let mut h = harness_with_pdf(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap());
    right_click(&mut h, "notes.txt");
    let menu = h.get_by_role(Role::Menu);
    assert!(menu.query_by_label("Cut attachment").is_none());
    assert!(menu.query_by_label("Paste attachment").is_none());
    menu.get_by_label("Copy attachment").click();
    h.run_steps(3);
    assert!(h.state().has_attachment_clip());
}

#[test]
fn the_keys_copy_cut_and_paste_the_selected_attachment() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", attachments_pdf());
    show_tab(&mut h, "doc.pdf");
    let row = |h: &H| h.get_by(|n| n.role() == Role::ListItem && n.label().is_some_and(|t| t.starts_with("notes.txt"))).rect().center();
    let at = row(&h);
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.run_steps(3);
    assert!(h.state().has_attachment_clip(), "Ctrl+C in the list copies the selected row");
    show_tab(&mut h, "other.pdf");
    let at = row(&h);
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::V);
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["inner.pdf", "notes.txt", "notes.txt (2)"], "Ctrl+V in the list pastes, taking a free name");
}

/// The row `label` of the Attachments list in the front document.
fn row_center(h: &H, label: &str) -> egui::Pos2 {
    h.get_by(|n| n.role() == Role::ListItem && n.label().is_some_and(|t| t.starts_with(label))).rect().center()
}

#[test]
fn the_keys_cut_an_attachment_and_paste_removes_the_original() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", attachments_pdf());
    show_tab(&mut h, "doc.pdf");
    let at = row_center(&h, "notes.txt");
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::X);
    h.run_steps(3);
    assert!(h.state().has_attachment_clip(), "Ctrl+X in the list holds the selected row");
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "a cut removes nothing until it is pasted");
    show_tab(&mut h, "other.pdf");
    let at = row_center(&h, "inner.pdf");
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::V);
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["inner.pdf", "notes.txt", "notes.txt (2)"], "Ctrl+V in the list pastes the cut file");
    assert_eq!(names(&h, 0), ["inner.pdf"], "the original is gone once the paste worked");
    assert!(!h.state().has_attachment_clip(), "a cut is pasted once");
}

#[test]
fn a_paste_event_with_text_pastes_the_copied_attachment_when_the_list_has_focus() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", attachments_pdf());
    show_tab(&mut h, "doc.pdf");
    let at = row_center(&h, "notes.txt");
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.run_steps(3);
    show_tab(&mut h, "other.pdf");
    let at = row_center(&h, "inner.pdf");
    click_at(&mut h, at);
    h.event(egui::Event::Paste("text the system clipboard holds".into()));
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["inner.pdf", "notes.txt", "notes.txt (2)"], "the copied attachment is pasted, not the system text");
}

#[test]
fn a_paste_event_with_text_goes_to_the_page_when_the_list_is_not_focused() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", attachments_pdf());
    show_tab(&mut h, "doc.pdf");
    menu_pick(&mut h, "notes.txt", "Copy attachment");
    show_tab(&mut h, "other.pdf");
    assert!(h.state().has_attachment_clip());
    // Whatever the list held of the keyboard is given up, as a click on the page would.
    h.ctx.memory_mut(|m| {
        if let Some(f) = m.focused() {
            m.surrender_focus(f);
        }
    });
    h.run_steps(2);
    // Comments copied elsewhere arrive as XFDF text: the page hangs them on the pointer.
    let xfdf = "<?xml version=\"1.0\"?><xfdf xmlns=\"http://ns.adobe.com/xfdf/\"><annots><text page=\"0\" rect=\"10,10,30,30\" name=\"n1\"><contents>Hi</contents></text></annots></xfdf>";
    assert!(h.state().views[1].session.comments.paste.is_none());
    h.event(egui::Event::Paste(xfdf.into()));
    h.run_steps(3);
    assert!(h.state().views[1].session.comments.paste.is_some(), "the paste reached the page");
    assert_eq!(names(&h, 1), ["inner.pdf", "notes.txt"], "no attachment is added: the paste went to the page");
}

#[test]
fn the_keys_reach_an_attachments_list_shown_in_a_flyout() {
    use craft::behavior::dock::{Column, Floating, Group, Layout, Node, PanelState, Workspace};
    use pdfcraft_ui_egui::side_panels::PanelId;
    let mut h = harness_with_pdf(attachments_pdf());
    let rect = egui::Rect::from_min_size(egui::pos2(900.0, 150.0), egui::vec2(300.0, 500.0));
    let mut floating = Floating::single(1, vec![PanelId::Attachments], 0, rect);
    floating.column = Column::new(vec![Group::new(vec![PanelId::Attachments], 0)]).with_iconic(true);
    h.state_mut().dock = std::sync::Arc::new(Workspace::new(Layout::new(Some(Node::tabs(vec![PanelId::Document], 0)), vec![floating])));
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Attachments").click();
    h.run_steps(4);
    assert_eq!(h.state().dock.layout().panel_state(&PanelId::Attachments), PanelState::Open, "collapsed, by the layout");
    let at = row_center(&h, "notes.txt");
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.run_steps(3);
    assert!(h.state().has_attachment_clip(), "Ctrl+C copies from the list in the flyout");
}

#[test]
fn a_cut_after_a_switch_of_tab_in_the_same_batch_does_not_reach_the_new_document() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", attachments_pdf());
    show_tab(&mut h, "doc.pdf");
    let at = row_center(&h, "notes.txt");
    click_at(&mut h, at);
    // Another document becomes active after the list was painted and before the command runs.
    h.state_mut().active = Some(1);
    h.execute("edit.cut");
    assert!(!h.state().has_attachment_clip(), "the row belonged to the document just left");
    assert_eq!(names(&h, 1), ["inner.pdf", "notes.txt"]);
}

/// `doc.pdf` with `aaa.txt` added, so the list reads `aaa.txt`, `inner.pdf`, `notes.txt`, and its
/// row `inner.pdf` selected in the painted list.
fn with_aaa_and_inner_selected() -> H {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    show_tab(&mut h, "doc.pdf");
    let ctx = h.ctx.clone();
    let add = pdfcraft_engine::Edit::AddAttachment { name: "aaa.txt".into(), bytes: b"a".to_vec(), description: None, mime: None };
    assert!(h.state_mut().apply_edit(&ctx, add));
    h.run_steps(3);
    let at = row_center(&h, "inner.pdf");
    click_at(&mut h, at);
    h
}

#[test]
fn an_undo_and_a_cut_in_one_batch_cut_the_selected_file_not_the_row_that_took_its_place() {
    let mut h = with_aaa_and_inner_selected();
    // Undo drops `aaa.txt`, so `inner.pdf`'s row index now holds `notes.txt`; no repaint in between.
    h.undo();
    assert!(h.execute("edit.cut"));
    assert!(h.state().has_attachment_clip());
    show_tab(&mut h, "other.pdf");
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["inner.pdf"], "the file that was selected was cut");
    assert_eq!(names(&h, 0), ["notes.txt"], "and it is the one that left");
}

#[test]
fn a_cut_of_a_selected_file_that_has_gone_is_refused_with_a_notice_and_does_not_reach_the_page() {
    for command in ["edit.cut", "edit.copy"] {
        let mut h = with_aaa_and_inner_selected();
        let id = h.state().views[0].id;
        h.state_mut().session.apply(id, pdfcraft_engine::Edit::DeleteAttachment { key: "inner.pdf".into() }).unwrap();
        h.execute(command);
        h.run_steps(1);
        assert!(!h.state().has_attachment_clip(), "{command}: nothing is held");
        let notice = crate::support::shown_notice(&h).unwrap_or_default();
        assert!(notice.contains("no longer in the document"), "{command}: the user is told why: {notice}");
        assert_eq!(names(&h, 0), ["aaa.txt", "notes.txt"], "{command}: nothing else was cut");
    }
}

#[test]
fn the_keys_reach_an_attachments_list_that_is_not_the_first_open_panel() {
    use serde_json::json;
    let mut h = harness_with_pdf(attachments_pdf());
    let side = pdfcraft_ui_egui::side_panels::command;
    side(h.state_mut(), false, &json!({"panel": "comments", "open": true})).unwrap();
    let apart = json!({"action": {"Move": {"panel": "attachments", "anchor": "document", "placement": {"Edge": "Bottom"}}}});
    pdfcraft_ui_egui::side_panels::dock_method(h.state_mut(), "ui.dock.apply", &apart).unwrap().unwrap();
    let state = side(h.state_mut(), false, &json!({"panel": "side"})).unwrap();
    assert_eq!(state["side_panels"]["side_panel"], "Comments", "Comments is the first open side panel: {state}");
    h.run_steps(4);
    let at = row_center(&h, "notes.txt");
    click_at(&mut h, at);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.run_steps(3);
    assert!(h.state().has_attachment_clip(), "Ctrl+C copies from the visible Attachments list");
}

fn click_at(h: &mut H, at: egui::Pos2) {
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
}

/// `attachments_pdf` whose catalog's `/AF` lists the `notes.txt` file specification.
fn associated_pdf() -> Vec<u8> {
    attachments_pdf_with("/AF [7 0 R]", "")
}

#[test]
fn a_cut_of_an_associated_file_is_refused_with_a_notice_and_nothing_moves() {
    let mut h = harness_with_pdf(associated_pdf());
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    show_tab(&mut h, "doc.pdf");
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("still used in this document") && notice.contains("Copy it instead"), "the user is told why: {notice}");
    assert!(!h.state().has_attachment_clip(), "a refused cut holds nothing");
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "the source keeps its file");
    assert!(names(&h, 1).is_empty(), "nothing reached the other document");
    // A copy of the same file is still allowed, and pasting it says its association is not carried.
    menu_pick(&mut h, "notes.txt", "Copy attachment");
    assert!(h.state().has_attachment_clip());
    show_tab(&mut h, "other.pdf");
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"]);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("plain attachment"), "the user is told the association is not carried: {notice}");
}

#[test]
fn a_copy_or_cut_of_a_shared_key_is_refused_with_a_notice() {
    for entry in ["Copy attachment", "Cut attachment"] {
        let mut h = harness_with_pdf(attachments_pdf_with("", "(notes.txt) 8 0 R"));
        menu_pick(&mut h, "other.txt", entry);
        let notice = crate::support::shown_notice(&h).unwrap_or_default();
        assert!(notice.contains("more than one attachment"), "{entry}: the user is told why: {notice}");
        assert!(!h.state().has_attachment_clip(), "{entry}: nothing is held");
        assert_eq!(names(&h, 0).len(), 3, "{entry}: the source keeps every entry");
    }
}

#[test]
fn a_cut_whose_original_changed_before_the_paste_leaves_the_original_in_place() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    show_tab(&mut h, "doc.pdf");
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    let ctx = h.ctx.clone();
    let edit = pdfcraft_engine::Edit::EditAttachmentDescription { key: "notes.txt".into(), description: Some("Changed after the cut".into()) };
    assert!(h.state_mut().apply_edit(&ctx, edit));
    show_tab(&mut h, "other.pdf");
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"], "the cut file was pasted");
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "the changed original stays");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("changed since it was cut"), "the user is told why: {notice}");
}

#[test]
fn a_file_attached_to_a_comment_cannot_be_copied_or_cut() {
    let annots = "/Annots [<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 30 30] /Name /Paperclip /FS 8 0 R >>]";
    let mut h = harness_with_pdf(attachments_pdf_on_page("", "", annots));
    let row = h.get_by(|n| n.role() == Role::ListItem && n.label().is_some_and(|t| t.starts_with("other.txt"))).rect().center();
    right_click(&mut h, "other.txt");
    let menu = h.get_by_role(Role::Menu);
    assert!(menu.query_by_label("Copy attachment").is_none() && menu.query_by_label("Cut attachment").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    for key in [egui::Key::C, egui::Key::X] {
        click_at(&mut h, row);
        h.key_press_modifiers(egui::Modifiers::COMMAND, key);
        h.run_steps(3);
        let notice = crate::support::shown_notice(&h).unwrap_or_default();
        assert!(notice.contains("attached to a comment"), "{key:?}: the user is told why: {notice}");
        assert!(!h.state().has_attachment_clip(), "{key:?}: nothing is held");
    }
}

#[test]
fn a_cut_whose_original_was_deleted_before_the_paste_pastes_quietly() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    show_tab(&mut h, "doc.pdf");
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    menu_pick(&mut h, "notes.txt", "Delete attachment");
    assert_eq!(names(&h, 0), ["inner.pdf"], "the original is gone");
    show_tab(&mut h, "other.pdf");
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"], "the cut file was pasted");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(!notice.contains("could not be"), "nothing is said about the gone original: {notice}");
}

/// The file `notes.txt` stands for stops being an embedded file (its `/EF` entry is renamed, the
/// same length so no offset moves): the engine refuses to copy a file that is not embedded.
#[test]
fn a_cut_whose_original_can_no_longer_be_copied_pastes_and_says_the_original_stays() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    show_tab(&mut h, "doc.pdf");
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    let mut replaced = attachments_pdf();
    let at = replaced.windows(14).position(|w| w == b"/Desc (Origina").unwrap();
    let ef = at + replaced[at..].windows(3).position(|w| w == b"/EF").unwrap();
    replaced[ef..ef + 3].copy_from_slice(b"/XX");
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let id = app.views[0].id;
    app.session.reload(id, std::sync::Arc::new(replaced)).unwrap();
    let info = &app.session.get(id).unwrap().info;
    app.views[0].document_replaced(&ctx, info);
    assert!(app.session.attachment_clip(id, "notes.txt").is_some_and(|c| c.is_err()), "the replacement cannot be copied");
    show_tab(&mut h, "other.pdf");
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"], "the cut file was pasted");
    assert!(h.state().session.attachment_keys(h.state().views[0].id).is_some_and(|k| k.iter().any(|k| k == "notes.txt")), "the original stays");
    assert!(!h.state().has_attachment_clip(), "a cut is pasted once");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("could not be read"), "the user is told the original stays: {notice}");
}

#[test]
fn a_cut_whose_source_tab_was_closed_pastes_and_says_the_original_stays() {
    let mut h = harness_with_pdf(attachments_pdf());
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    show_tab(&mut h, "doc.pdf");
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    h.state_mut().close_tab(0);
    h.run_steps(3);
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 0), ["notes.txt"], "the cut file was pasted");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("tab was closed"), "the user is told the original stays: {notice}");
}

/// A page link that opens `notes.txt` by its key.
const LINK_TO_NOTES: &str =
    "/Annots [<< /Type /Annot /Subtype /Link /Rect [10 10 30 30] /A << /S /GoToE /D [0 /Fit] /T << /R /C /N (notes.txt) >> >> >>]";

#[test]
fn a_cut_of_a_file_a_link_opens_is_refused_and_names_the_page() {
    let mut h = harness_with_pdf(attachments_pdf_on_page("", "", LINK_TO_NOTES));
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("link on page 1") && notice.contains("Copy it instead"), "the user is told what uses it: {notice}");
    assert!(!h.state().has_attachment_clip(), "a refused cut holds nothing");
    menu_pick(&mut h, "inner.pdf", "Cut attachment");
    assert!(h.state().has_attachment_clip(), "a file nothing uses is cut");
}

#[test]
fn a_cut_original_that_came_into_use_before_the_paste_stays() {
    let mut h = harness_with_pdf(attachments_pdf_on_page("", "", LINK_TO_NOTES));
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::RemoveLinks { pages: None }));
    h.run_steps(3);
    menu_pick(&mut h, "notes.txt", "Cut attachment");
    assert!(h.state().has_attachment_clip(), "nothing uses the file once its link is deleted");
    h.state_mut().undo(&ctx);
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["notes.txt"], "the file is pasted");
    assert_eq!(names(&h, 0), ["inner.pdf", "notes.txt"], "the original its link opens again stays");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("its original stays") && notice.contains("link on page 1"), "the user is told why: {notice}");
}

#[test]
fn a_file_with_related_files_is_not_cut_and_its_paste_says_they_stay() {
    // A third attachment whose specification, written in place, lists a related file.
    let extra = "(pair.txt) << /Type /Filespec /F (pair.txt) /EF << /F 6 0 R >> /RF << /F [(part.txt) 4 0 R] >> >>";
    let mut h = harness_with_pdf(attachments_pdf_with("", extra));
    menu_pick(&mut h, "pair.txt", "Cut attachment");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("related files") && notice.contains("Copy it instead"), "the user is told why: {notice}");
    assert!(!h.state().has_attachment_clip(), "a refused cut holds nothing");
    menu_pick(&mut h, "pair.txt", "Copy attachment");
    open_other(&mut h, "other.pdf", OTHER.to_vec());
    h.get_by_label("Paste attachment").click();
    h.run_steps(3);
    assert_eq!(names(&h, 1), ["pair.txt"]);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("related files are not carried"), "the user is told what was left out: {notice}");
}
