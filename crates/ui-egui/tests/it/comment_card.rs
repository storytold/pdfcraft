//! Text typed in a comment's card on the page is lost only by Cancel: leaving the card any other way posts it.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::comments::CommentTool;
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

#[test]
fn a_command_or_a_dialog_posts_the_card() {
    for tool in CARD_TOOLS {
        for command in ["view.zoom.in", "view.read_mode", "file.print", "app.preferences", "page.insert_blank"] {
            let mut h = app(|_| {});
            tool_card(&mut h, tool, "Under it");
            support::fire_menu(&mut h, command);
            h.run_steps(6);
            assert_eq!((texts(&h), card(&h)), (vec!["Boxed".into(), "Under it".into()], None), "{tool}, {command}");
        }
    }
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
