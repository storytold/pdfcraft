//! Text typed in a comment's card on the page is lost only by Cancel: leaving the card any other way posts it.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style, rect_quad};
use pdfcraft_ui_egui::comments::{CommentTool, Composer, ComposerKind};
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

use crate::support;
use crate::support::AppHarness as _;

type App = Harness<'static, PdfCraftApp>;

/// Two empty 300×200 pages; the first has a text box, "Boxed", at its lower left.
const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] >> endobj
5 0 obj << /Type /Annot /Subtype /FreeText /Rect [10 10 70 30] /DA (/Helv 12 Tf 0 g) /T (Alpha) /Contents (Boxed) >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn app(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> App {
    app_on(FIXTURE.to_vec(), setup)
}

fn app_on(bytes: Vec<u8>, setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> App {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "text.pdf", None, bytes).expect("opens");
        app.set_option(&ctx, "left", "closed").unwrap();
        app.set_option(&ctx, "author", "Tester").unwrap();
        app.set_option(&ctx, "zoom", "150").unwrap();
        setup(&mut app);
        app
    });
    h.run_steps(4);
    support::settle(&mut h);
    h
}

fn at(h: &App, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    pos2(r.left() + x / 300.0 * r.width(), r.top() + (200.0 - y) / 200.0 * r.height())
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn click(h: &mut App, p: Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.event(button(p, true));
    h.run_steps(1);
    h.event(button(p, false));
    h.run_steps(4);
}

fn click_pt(h: &mut App, x: f32, y: f32) {
    let p = at(h, x, y);
    click(h, p);
}

fn typed(h: &mut App, text: &str) {
    h.event(Event::Text(text.into()));
    h.run_steps(2);
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn press(h: &mut App, k: Key) {
    h.event(key(k, Modifiers::NONE));
    h.run_steps(1);
    h.event(Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(4);
}

/// The first tab's comments, sorted.
fn texts(h: &App) -> Vec<String> {
    let app = h.state();
    let mut texts: Vec<String> = app.session.get(app.views[0].id).unwrap().info.annotations.iter().filter_map(|a| a.contents.clone()).collect();
    texts.sort();
    texts
}

fn card(h: &App) -> Option<String> {
    h.state().views[0].session.comments.composer.as_ref().map(|c| c.text.clone())
}

/// The tools whose card asks for a new comment's text on an empty part of the page.
const CARD_TOOLS: [&str; 2] = ["note", "freetext"];

/// The card `tool` opens at the page's right, with `text` typed.
fn tool_card(h: &mut App, tool: &str, text: &str) {
    h.set_option("quick", tool).unwrap();
    click_pt(h, 200.0, 180.0);
    assert_eq!(card(h).as_deref(), Some(""), "the card opens");
    typed(h, text);
}

/// The text box's edit card, with `more` typed after its text.
fn edit_card(h: &mut App, more: &str) {
    let p = at(h, 40.0, 20.0);
    support::input::double_click(h, p);
    h.run_steps(4);
    assert_eq!(card(h).as_deref(), Some("Boxed"), "a double click edits the text box");
    typed(h, more);
}

fn undo(h: &mut App) {
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    h.run_steps(3);
}

#[test]
fn a_click_elsewhere_posts_the_card_and_starts_no_other() {
    for pinned in [false, true] {
        for tool in CARD_TOOLS {
            let mut h = app(move |app| app.comment_prefs.pinned = pinned);
            tool_card(&mut h, tool, "Żółć Привет\nsecond line");
            click_pt(&mut h, 100.0, 60.0);
            assert_eq!(card(&h), None, "{tool}, pinned {pinned}: no card is left");
            assert_eq!(texts(&h), ["Boxed", "Żółć Привет\nsecond line"], "{tool}, pinned {pinned}");
            assert_eq!(h.state().quick_tool != QuickTool::Select, pinned, "{tool}: the tool is put down as after Post");
            undo(&mut h);
            assert_eq!(texts(&h), ["Boxed"], "{tool}: one Undo takes it back");
        }
    }
}

/// A slow frame brings the last letter and what follows it together.
#[test]
fn the_last_letter_counts_when_the_click_or_escape_comes_in_its_frame() {
    for escape in [false, true] {
        let mut h = app(|_| {});
        tool_card(&mut h, "note", "Fas");
        let p = at(&h, 100.0, 60.0);
        let leave = if escape { vec![key(Key::Escape, Modifiers::NONE)] } else { vec![Event::PointerMoved(p), button(p, true), button(p, false)] };
        support::input::one_frame(&mut h, std::iter::once(Event::Text("t".into())).chain(leave));
        h.run_steps(5);
        assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "Fast".into()], None), "escape {escape}");
    }
}

#[test]
fn escape_posts_the_card_and_only_cancel_discards_it() {
    for tool in ["edit", "note", "freetext"] {
        let open = |h: &mut App| if tool == "edit" { edit_card(h, " again") } else { tool_card(h, tool, "Kept") };
        let mut h = app(|_| {});
        open(&mut h);
        // Keys that edit in the card's own field leave it open.
        for k in [Key::Z, Key::Y, Key::A, Key::C] {
            h.event(key(k, Modifiers::COMMAND));
            h.run_steps(2);
        }
        h.event(Event::Copy);
        h.run_steps(2);
        assert_eq!(card(&h).as_deref(), Some(if tool == "edit" { "Boxed again" } else { "Kept" }), "{tool}: still open");
        press(&mut h, Key::Escape);
        let kept: &[&str] = if tool == "edit" { &["Boxed again"] } else { &["Boxed", "Kept"] };
        assert_eq!((texts(&h).as_slice(), card(&h)), (kept.iter().map(|t| t.to_string()).collect::<Vec<_>>().as_slice(), None), "{tool}: Escape");
        undo(&mut h);
        assert_eq!(texts(&h), ["Boxed"], "{tool}: one Undo");

        for by in ["pointer", "keyboard", "screen reader"] {
            let mut h = app(|_| {});
            open(&mut h);
            let cancel = h.get_by_role_and_label(Role::Button, "Cancel");
            match by {
                "pointer" => {
                    let p = cancel.rect().center();
                    click(&mut h, p);
                }
                "keyboard" => {
                    cancel.focus();
                    h.run_steps(2);
                    press(&mut h, Key::Enter);
                }
                _ => {
                    cancel.click_accesskit();
                    h.run_steps(4);
                }
            }
            assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into()], None), "{tool}: Cancel by {by}");
        }
    }
}

/// An edit is saved on the way out, but a comment is not emptied by leaving its card.
#[test]
fn clicking_away_from_an_edit_saves_it_unless_it_is_empty() {
    let mut h = app(|_| {});
    edit_card(&mut h, " more");
    click_pt(&mut h, 250.0, 60.0);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed more".into()], None));

    let mut h = app(|_| {});
    edit_card(&mut h, "");
    h.event(key(Key::A, Modifiers::COMMAND));
    h.event(key(Key::Backspace, Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(card(&h).as_deref(), Some(""));
    click_pt(&mut h, 250.0, 60.0);
    press(&mut h, Key::Escape);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into()], None));
}

/// A text field that loses the focus keeps the text an input method was composing in it, so the comment has what the
/// card showed. A synthetic preedit, not an OS input method.
#[test]
fn clicking_away_while_composing_posts_what_the_card_shows() {
    let mut h = app(|_| {});
    tool_card(&mut h, "note", "done ");
    h.event(Event::Ime(egui::ImeEvent::Preedit { text: "ka".into(), active_range_chars: Some(0..2) }));
    h.run_steps(2);
    click_pt(&mut h, 100.0, 60.0);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "done ka".into()], None));
}

#[test]
fn choosing_another_tool_posts_the_card_and_keeps_that_tool() {
    for tool in CARD_TOOLS {
        let mut h = app(|_| {});
        tool_card(&mut h, tool, "Then the pen");
        h.set_option("quick", "ink").unwrap();
        h.run_steps(4);
        assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "Then the pen".into()], None), "{tool}");
        assert_eq!(h.state().quick_tool, QuickTool::Comment(CommentTool::Ink));
    }
}

/// Another command or a dialog leaves the card open, with the caret after its text.
#[test]
fn a_command_or_a_dialog_leaves_the_card_open() {
    for tool in CARD_TOOLS {
        for command in ["view.rulers", "app.preferences"] {
            let mut h = app(|_| {});
            tool_card(&mut h, tool, "Under");
            support::fire_menu(&mut h, command);
            h.run_steps(4);
            assert_eq!((texts(&h), card(&h).as_deref()), (vec!["Boxed".into()], Some("Under")), "{tool}, {command}");
            if command == "app.preferences" {
                press(&mut h, Key::Escape);
            }
            typed(&mut h, " it");
            press(&mut h, Key::Escape);
            assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "Under it".into()], None), "{tool}, {command}");
        }
    }
}

/// A command that brings another tab forward leaves the card open there alone.
#[test]
fn a_command_that_changes_the_tab_does_not_post_the_card_of_the_next_one() {
    let mut h = app(|_| {});
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, FIXTURE.to_vec()).unwrap();
    h.run_steps(3);
    let mine = Composer { page: 0, at: [200.0, 180.0], kind: ComposerKind::Note, text: "Mine".into(), focus: true };
    h.state_mut().views[0].session.comments.composer = Some(mine);
    support::fire_menu(&mut h, "view.next_tab");
    h.run_steps(4);
    assert_eq!((h.state().active, texts(&h), card(&h).as_deref()), (Some(0), vec!["Boxed".into()], Some("Mine")));
}

/// An edit card nobody typed in takes the comment's text as Undo leaves it, and writes nothing over it.
#[test]
fn an_untouched_edit_card_is_not_posted_over_an_undo() {
    let mut h = app(|_| {});
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, Edit::SetAnnotationContents { page: 0, index: 0, text: "Changed".into() }));
    let p = at(&h, 40.0, 20.0);
    support::input::double_click(&mut h, p);
    h.run_steps(4);
    assert_eq!(card(&h).as_deref(), Some("Changed"));
    undo(&mut h);
    assert_eq!(card(&h).as_deref(), Some("Boxed"));
    click_pt(&mut h, 250.0, 60.0);
    press(&mut h, Key::Escape);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into()], None));
}

/// Two comments can have the same name, author and text: the card stays with the one it opened for, by its object.
#[test]
fn an_edit_card_stays_with_its_own_comment() {
    let twins = String::from_utf8_lossy(FIXTURE)
        .replace("/Contents (Boxed)", "/NM (same) /Contents (Boxed)")
        .replace("/Annots [5 0 R]", "/Annots [6 0 R 5 0 R]")
        .replace("trailer", "6 0 obj << /Type /Annot /Subtype /FreeText /Rect [10 100 70 120] /DA (/Helv 12 Tf 0 g) /T (Alpha) /NM (same) /Contents (Boxed) >> endobj\ntrailer");
    let mut h = app_on(twins.into_bytes(), |_| {});
    let ctx = h.ctx.clone();
    edit_card(&mut h, " mine");
    for edit in [Edit::InsertBlankPage { at: 0, width: 300.0, height: 200.0 }, Edit::DeleteAnnotation { page: 1, index: 0 }] {
        assert!(h.state_mut().apply_edit(&ctx, edit));
        h.run_steps(2);
    }
    h.state_mut().views[0].view.go_to(1);
    h.run_steps(3);
    press(&mut h, Key::Escape);
    let all = &h.state().session.get(h.state().views[0].id).unwrap().info.annotations;
    assert_eq!(all.iter().map(|a| (a.page, a.contents.as_deref())).collect::<Vec<_>>(), [(1, Some("Boxed mine"))]);
}

/// Marks the text box for redaction and applies it.
fn redact_box(h: &mut App) {
    let shape = Shape::Redact { quads: vec![rect_quad([5.0, 5.0, 75.0, 35.0])], overlay: String::new(), look: Default::default() };
    let mark = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() };
    let ctx = h.ctx.clone();
    for edit in [Edit::AddAnnotation(mark), Edit::ApplyRedactions { pages: None }] {
        assert!(h.state_mut().apply_edit(&ctx, edit));
    }
}

/// A redaction takes the comment's text out of the file for good, so the card that was editing it closes and none of its
/// text is written again: not by Save, by leaving the page, or by Undo in the next card. The comment can lack an object
/// of its own, and the card can be one the document refused before, or be in the other pane.
#[test]
fn a_redacted_comments_card_closes_and_its_text_stays_out_of_the_file() {
    let inline = String::from_utf8_lossy(FIXTURE)
        .replace("[5 0 R]", "[<< /Type /Annot /Subtype /FreeText /Rect [10 10 70 30] /DA (/Helv 12 Tf 0 g) /T (Alpha) /Contents (Boxed) >>]");
    for case in ["object", "inline", "refused", "other pane"] {
        for save_at_once in [true, false] {
            let mut h = app_on(if case == "inline" { inline.clone().into_bytes() } else { FIXTURE.to_vec() }, |_| {});
            let ctx = h.ctx.clone();
            if case == "other pane" {
                support::fire_menu(&mut h, "view.split");
                h.run_steps(4);
                click_pt(&mut h, 150.0, 100.0);
            }
            edit_card(&mut h, " again");
            if case == "refused" {
                h.state_mut().views[0].session.comments.composer.as_mut().unwrap().page = 9;
                assert!(!h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace));
            }
            if case == "other pane" {
                h.state_mut().active = Some(1);
            }
            redact_box(&mut h);
            if !save_at_once {
                h.run_steps(3);
                assert_eq!(card(&h), None, "{case}");
                h.set_option("quick", "note").unwrap();
                click_pt(&mut h, 200.0, 180.0);
                typed(&mut h, "New");
                h.event(key(Key::Z, Modifiers::COMMAND));
                h.run_steps(2);
                assert_eq!(card(&h).as_deref(), Some(""), "{case}");
                press(&mut h, Key::Escape);
            }
            // It asks for a new name; what it would write is known already.
            h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace);
            let app = h.state();
            let saved = app.session.save_bytes(app.views[0].id).unwrap().to_vec();
            assert_eq!(texts(&app_on(saved, |_| {})), Vec::<String>::new(), "{case}, at once {save_at_once}");
        }
    }
}

/// A comment written in the page's own list has no object to be found by: its card stays while nothing in the list moves.
#[test]
fn the_card_of_a_comment_without_an_object_stays_while_its_place_is_the_same() {
    let inline = String::from_utf8_lossy(FIXTURE)
        .replace("[5 0 R]", "[<< /Type /Annot /Subtype /FreeText /Rect [10 10 70 30] /DA (/Helv 12 Tf 0 g) /T (Alpha) /Contents (Boxed) >>]");
    let mut h = app_on(inline.clone().into_bytes(), |_| {});
    let ctx = h.ctx.clone();
    edit_card(&mut h, " more");
    assert!(h.state_mut().apply_edit(&ctx, Edit::RotatePages { pages: vec![1], degrees: 90 }));
    h.run_steps(3);
    assert_eq!(card(&h).as_deref(), Some("Boxed more"));
    press(&mut h, Key::Escape);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed more".into()], None));

    let mut h = app_on(inline.into_bytes(), |_| {});
    edit_card(&mut h, " and");
    assert!(h.state_mut().apply_edit(&ctx, Edit::InsertBlankPage { at: 0, width: 300.0, height: 200.0 }));
    h.run_steps(3);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into()], None), "its place is another's now");
}

/// Quitting asks once about a document shown in two panes: Don't Save drops the cards in both and Save writes both. The
/// quit then ends, and nothing is left asking.
#[test]
fn quitting_answers_for_the_cards_in_both_panes() {
    for save in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("text.pdf");
        std::fs::write(&file, FIXTURE).unwrap();
        let path = file.to_string_lossy().into_owned();
        let mut h = app(move |app| {
            app.close_tab(0);
            app.open_bytes(&egui::Context::default(), "text.pdf", Some(path), FIXTURE.to_vec()).unwrap();
        });
        support::fire_menu(&mut h, "view.split");
        h.run_steps(4);
        for (view, text) in ["Left", "Right"].into_iter().enumerate() {
            h.state_mut().views[view].session.comments.composer =
                Some(Composer { page: 0, at: [150.0, 180.0], kind: ComposerKind::Note, text: text.into(), focus: true });
        }
        h.run_steps(3);
        h.ctx.set_os(egui::os::OperatingSystem::Nix);
        h.event(key(Key::Q, Modifiers::COMMAND));
        h.run_steps(4);
        assert!(h.query_all_by_label_contains("Save changes to “text.pdf”").next().is_some(), "it asks");
        let answer = |l: &str| if save { l == "Save" } else { l.starts_with("Don") && l.to_lowercase().contains("save") };
        h.query_all_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| answer(&l))).last().expect("the answer").click();
        h.run_steps(6);
        assert!(h.query_all_by_label_contains("Save changes to").next().is_none(), "save {save}: it asks once");
        assert!(!h.state().views.iter().any(|v| v.session.comments.composer.is_some()), "save {save}: no card is left");
        let h = app_on(std::fs::read(&file).unwrap(), |_| {});
        let all: &[&str] = if save { &["Boxed", "Left", "Right"] } else { &["Boxed"] };
        assert_eq!(texts(&h), all, "save {save}");
    }
}

/// Undo and Redo step through the earlier edits, with the card open over them.
#[test]
fn undo_and_redo_leave_the_card_open() {
    for tool in CARD_TOOLS {
        let mut h = app(|_| {});
        let ctx = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx, Edit::SetAnnotationContents { page: 0, index: 0, text: "Changed".into() }));
        tool_card(&mut h, tool, "Still");
        for (command, first) in [("Undo", "Boxed"), ("Redo", "Changed"), ("Undo", "Boxed")] {
            // The toolbar's button: the menu's Undo is the card's own while its field has the focus.
            let button = h.query_all_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(command))).next();
            let p = button.expect("the toolbar has it").rect().center();
            click(&mut h, p);
            assert_eq!((texts(&h), card(&h).as_deref()), (vec![first.into()], Some("Still")), "{tool}, {command}");
        }
        press(&mut h, Key::Escape);
        assert_eq!(texts(&h), ["Boxed", "Still"], "{tool}");
    }
}

/// Escape posts the card with the focus on its buttons too.
#[test]
fn escape_on_the_cards_button_posts_it() {
    let mut h = app(|_| {});
    tool_card(&mut h, "note", "From Post");
    h.get_by_role_and_label(Role::Button, "Post").focus();
    h.run_steps(2);
    press(&mut h, Key::Escape);
    assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "From Post".into()], None));
}

/// The card stays with its page when a command moves it.
#[test]
fn the_card_follows_its_page() {
    let mut h = app(|_| {});
    let ctx = h.ctx.clone();
    tool_card(&mut h, "note", "Moved");
    assert!(h.state_mut().apply_edit(&ctx, Edit::InsertBlankPage { at: 0, width: 300.0, height: 200.0 }));
    h.run_steps(3);
    let on = |h: &App| h.state().views[0].session.comments.composer.as_ref().map(|c| (c.page, c.text.clone()));
    assert_eq!(on(&h), Some((1, "Moved".into())));
    undo(&mut h);
    assert_eq!(on(&h), Some((0, "Moved".into())));

    // Its page is moved, then deleted.
    let mut h = app(|_| {});
    tool_card(&mut h, "note", "Homeless");
    assert!(h.state_mut().apply_edit(&ctx, Edit::MovePages { pages: vec![0], to: 1 }));
    h.run_steps(3);
    assert_eq!(on(&h), Some((1, "Homeless".into())));
    assert!(h.state_mut().apply_edit(&ctx, Edit::DeletePages { pages: vec![1] }));
    h.run_steps(3);
    assert_eq!(on(&h), Some((0, "Homeless".into())), "on the page left");
}

/// The card is posted to its own document as its tab is left, whatever is done in the next one.
#[test]
fn another_tab_posts_the_card_to_its_own_document() {
    for tool in CARD_TOOLS {
        let mut h = app(|_| {});
        tool_card(&mut h, tool, "Here");
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "other.pdf", None, FIXTURE.to_vec()).unwrap();
        h.run_steps(3);
        assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "Here".into()], None), "{tool}");
        let app = h.state();
        assert_eq!(
            (app.active, app.session.get(app.views[1].id).unwrap().info.annotations.len()),
            (Some(1), 1),
            "{tool}: the new tab stays in front"
        );
    }
}

/// Split view: the click that leaves a card for the other pane starts no card there either.
#[test]
fn a_click_in_the_other_pane_posts_the_card_and_starts_no_other() {
    for pinned in [false, true] {
        let mut h = app(move |app| app.comment_prefs.pinned = pinned);
        support::fire_menu(&mut h, "view.split");
        h.run_steps(4);
        click_pt(&mut h, 150.0, 100.0);
        tool_card(&mut h, "note", "One pane");
        let other = h.state().views[1].page_screen_rect(0).expect("the other pane's page").center();
        click(&mut h, other);
        let cards = h.state().views.iter().filter(|v| v.session.comments.composer.is_some()).count();
        assert_eq!((texts(&h), cards), (vec!["Boxed".into(), "One pane".into()], 0), "pinned {pinned}");
    }
}

/// A card the document refuses stays with its text, and is not posted again on every pass.
#[test]
fn a_refused_card_is_posted_once_and_kept() {
    let mut h = app(|_| {});
    tool_card(&mut h, "note", "Refused");
    let ctx = h.ctx.clone();
    h.state_mut().views[0].session.comments.composer.as_mut().unwrap().page = 9;
    h.state_mut().open_bytes(&ctx, "other.pdf", None, FIXTURE.to_vec()).unwrap();
    h.run_steps(3);
    assert!(support::shown_notice(&h).is_some_and(|n| n.contains("failed")), "it says why");
    // A second try would succeed now.
    h.state_mut().views[0].session.comments.composer.as_mut().unwrap().page = 0;
    h.run_steps(5);
    assert_eq!((texts(&h), card(&h).as_deref()), (vec!["Boxed".into()], Some("Refused")));
}

/// Save tells once that the document refused the card, and writes nothing. The draft outlives the next edit.
#[test]
fn a_refused_card_stops_save_and_is_kept() {
    let mut h = app(|_| {});
    let ctx = h.ctx.clone();
    tool_card(&mut h, "note", "Refused");
    h.state_mut().views[0].session.comments.composer.as_mut().unwrap().page = 9;
    support::fire_menu(&mut h, "file.save");
    h.run_steps(4);
    let failed = craft::ui::runtime::toast::cards(&ctx, &craft::ui::runtime::env::WindowKey::main())
        .iter()
        .filter(|card| {
            [card.toast.title.as_ref().map(|t| t.as_str()), Some(card.toast.message.as_str())].iter().flatten().any(|t| t.contains("failed"))
        })
        .count();
    assert_eq!((failed, card(&h).as_deref()), (1, Some("Refused")), "one notice");
    assert!(!support::dialog_open(&h), "Save goes no further");
    assert!(h.state_mut().apply_edit(&ctx, Edit::DeleteAnnotation { page: 0, index: 0 }));
    h.run_steps(3);
    assert_eq!(card(&h).as_deref(), Some("Refused"));
}

/// A Save shortcut meant for the tab just left does nothing to the one now in front.
#[test]
fn a_save_for_another_tab_does_not_post_the_card() {
    let mut h = app(|_| {});
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, FIXTURE.to_vec()).unwrap();
    h.run_steps(3);
    let front = Composer { page: 0, at: [200.0, 180.0], kind: ComposerKind::Note, text: "Mine".into(), focus: true };
    h.state_mut().views[0].session.comments.composer = Some(front);
    h.input_mut().events.push(key(Key::S, Modifiers::COMMAND));
    h.step();
    h.state_mut().active = Some(0);
    h.run_steps(1);
    assert_eq!((texts(&h), card(&h).as_deref()), (vec!["Boxed".into()], Some("Mine")));
}

/// Text put into the card in the frame of its Escape goes where the caret is.
#[test]
fn a_letter_in_the_frame_of_escape_goes_in_at_the_caret() {
    let mut h = app(|_| {});
    tool_card(&mut h, "note", "Żcd");
    for _ in 0..2 {
        press(&mut h, Key::ArrowLeft);
    }
    support::input::one_frame(&mut h, [Event::Text("ab".into()), key(Key::Escape, Modifiers::NONE)]);
    h.run_steps(4);
    assert_eq!(texts(&h), ["Boxed", "Żabcd"]);
}

/// Split view: Escape in the card of the pane that is not in front posts that card.
#[test]
fn escape_posts_the_card_of_its_own_pane() {
    let mut h = app(|_| {});
    support::fire_menu(&mut h, "view.split");
    h.run_steps(4);
    click_pt(&mut h, 150.0, 100.0);
    assert_eq!(h.state().active, Some(0));
    h.state_mut().views[1].session.comments.composer =
        Some(Composer { page: 0, at: [20.0, 190.0], kind: ComposerKind::Note, text: "Over there".into(), focus: true });
    h.run_steps(4);
    press(&mut h, Key::Escape);
    assert_eq!(texts(&h), ["Boxed", "Over there"]);
    assert!(h.state().views[1].session.comments.composer.is_none());
}

/// Ending split view, or dragging a tab onto the pane that shows its document, closes a view. Its card is posted first,
/// whatever the other view holds, and a refusal keeps the view.
#[test]
fn a_view_that_closes_posts_its_card_first() {
    for drag in [false, true] {
        for refused in [false, true] {
            let mut h = app(|_| {});
            support::fire_menu(&mut h, "view.split");
            h.run_steps(4);
            let ctx = h.ctx.clone();
            for (view, page, text) in [(0, 0, "First pane"), (1, if refused { 9 } else { 0 }, "Second pane")] {
                h.state_mut().views[view].session.comments.composer =
                    Some(Composer { page, at: [150.0, 180.0], kind: ComposerKind::Note, text: text.into(), focus: true });
            }
            h.run_steps(3);
            if drag {
                h.state_mut().move_tab_to(&ctx, 1, pdfcraft_ui_egui::panes::Place::Main);
            } else {
                h.state_mut().toggle_split(&ctx);
            }
            h.run_steps(4);
            let kept: Vec<String> = h.state().views.iter().filter_map(|v| v.session.comments.composer.as_ref().map(|c| c.text.clone())).collect();
            let all = texts(&h).into_iter().chain(kept.iter().cloned());
            assert_eq!(all.filter(|t| t.ends_with("pane")).count(), 2, "drag {drag}, refused {refused}: neither is lost");
            assert_eq!((h.state().views.len(), kept.iter().any(|t| t == "Second pane")), if refused { (2, true) } else { (1, false) }, "drag {drag}");
        }
    }
}

/// Closing one of a document's two tabs asks about the card before anything is posted, and Don't Save drops the card
/// alone.
#[test]
fn closing_one_view_of_two_asks_before_posting() {
    let mut h = app(|_| {});
    support::fire_menu(&mut h, "view.split");
    h.run_steps(4);
    click_pt(&mut h, 150.0, 100.0);
    tool_card(&mut h, "note", "Only here");
    support::fire_menu(&mut h, "file.close");
    h.run_steps(4);
    assert!(h.query_all_by_label_contains("Save changes to “text.pdf”").next().is_some(), "it asks");
    assert_eq!((h.state().views.len(), texts(&h), card(&h).as_deref()), (2, vec!["Boxed".into()], Some("Only here")));
    h.query_all_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with("Don") && l.to_lowercase().contains("save")))
        .next()
        .expect("Don't Save")
        .click();
    h.run_steps(4);
    assert_eq!((h.state().views.len(), texts(&h)), (1, vec!["Boxed".into()]));
}

/// Typing counts as an unsaved change, and Save writes it.
#[test]
fn closing_asks_and_saving_writes_the_card() {
    for tool in CARD_TOOLS {
        for window in [false, true] {
            let mut h = app(|_| {});
            tool_card(&mut h, tool, "In the file");
            let ctx = h.ctx.clone();
            if window {
                h.ctx.set_os(egui::os::OperatingSystem::Nix);
                h.event(key(Key::Q, Modifiers::COMMAND));
            } else {
                h.state_mut().request_close_tab(&ctx, 0);
            }
            h.run_steps(4);
            assert!(h.query_all_by_label_contains("Save changes to “text.pdf”").next().is_some(), "{tool}, window {window}: it asks");
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("text.pdf");
        std::fs::write(&file, FIXTURE).unwrap();
        let path = file.to_string_lossy().into_owned();
        let mut h = app(move |app| {
            app.close_tab(0);
            app.open_bytes(&egui::Context::default(), "text.pdf", Some(path), FIXTURE.to_vec()).unwrap();
        });
        tool_card(&mut h, tool, "In the file");
        let ctx = h.ctx.clone();
        assert!(h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace), "saved");
        let h = app_on(std::fs::read(&file).unwrap(), |_| {});
        assert_eq!(texts(&h), ["Boxed", "In the file"], "{tool}");
    }
}

/// A post nobody pressed Post for is said in a live region.
#[test]
fn a_screen_reader_hears_the_post() {
    let mut h = app(|_| {});
    tool_card(&mut h, "note", "Heard");
    h.event(key(Key::Escape, Modifiers::NONE));
    let heard = (0..6).any(|_| {
        h.run_steps(1);
        h.query_all_by(|n| n.label().as_deref() == Some("Comment saved") || n.value().as_deref() == Some("Comment saved")).next().is_some()
    });
    assert!(heard);
}
