//! Viewer conveniences: close all, revert, fit height, view history, select all, find options,
//! cover page, a scroll position per tab.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::{By, Queryable};
use std::sync::{Arc, Mutex};

use craft::host::{Host, Picked, ScriptedFiles, Wake};
use craft::platform::clipboard::{Clipboard, EventClipboard};
use craft::platform::open::FileIntake;
use craft::platform::watch::FileWatch;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::HostedParamDialog;
use pdfcraft_ui_egui::side_panels::PanelId;
use pdfcraft_ui_egui::{AppServices, PdfCraftApp, PropsTab};
use serde_json::json;

/// Opens Document Properties on `tab`, as the command and the tab strip do.
fn open_properties(h: &mut Harness<'static, PdfCraftApp>, tab: PropsTab) {
    assert!(h.execute("file.properties"));
    h.run_steps(2);
    let dialog = h.state_mut().dialogs.get_mut_by_id::<HostedParamDialog>(dialog_id("file.properties")).expect("Document Properties is open");
    dialog.set_tab(tab.index());
    h.run_steps(2);
}

/// Sets one row of the open Document Properties dialog, as automation does.
fn set_properties_field(h: &mut Harness<'static, PdfCraftApp>, field: &str, value: serde_json::Value) {
    let ctx = h.ctx.clone();
    h.state_mut().dialogs.set_json_field(&ctx, dialog_id("file.properties"), field, value).unwrap();
}

/// The text of one row of the open Document Properties dialog.
fn properties_text(h: &Harness<'static, PdfCraftApp>, field: &str) -> Option<String> {
    let dialog = h.state().dialogs.get_by_id::<HostedParamDialog>(dialog_id("file.properties"))?;
    dialog.fields().text(field).map(str::to_owned)
}

/// The position in the tab strip of the tab the open Document Properties dialog shows.
fn shown_properties_tab(h: &Harness<'static, PdfCraftApp>) -> Option<usize> {
    h.state().dialogs.get_by_id::<HostedParamDialog>(dialog_id("file.properties")).map(|dialog| dialog.shown_tab())
}

/// `n` pages of 200×300; page i says "Page i+1" plus "page" and "Pages" for find tests.
fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 18 Tf 20 150 Td (Page {} pages PAGE) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// What the app wrote to its clipboard: the `(mime, data)` flavours of each write.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Writes>>);

/// Each clipboard write, as its `(mime, data)` flavours.
type Writes = Vec<Vec<(String, Vec<u8>)>>;

/// An app whose pickers answer from `files` and whose clipboard writes land in `written`.
fn app_on(files: Arc<ScriptedFiles>, written: &Written) -> PdfCraftApp {
    app_with_intake(files, written).0
}

/// [`app_on`], and the sender the file intake's opens arrive through.
fn app_with_intake(files: Arc<ScriptedFiles>, written: &Written) -> (PdfCraftApp, craft::platform::open::IntakeSender) {
    let sink = written.0.clone();
    let clipboard = Clipboard::new(EventClipboard::new(
        || 0,
        move |flavors| {
            sink.lock().unwrap().push(flavors.iter().map(|f| (f.mime.to_string(), f.data.clone())).collect());
            Ok(flavors.len())
        },
    ));
    let (intake, sender) = FileIntake::new(Wake::none());
    let services = AppServices::new(Wake::none(), clipboard, None, None, intake, FileWatch::new(Wake::none()).inline());
    (PdfCraftApp::with_host(Arc::new(Host::builder(crate::control::info()).files(files).build()), services), sender)
}

fn harness() -> Harness<'static, PdfCraftApp> {
    harness_on(Arc::new(ScriptedFiles::new()), &Written::default())
}

/// The two documents of [`harness`] on an app whose pickers answer from `files`, and whose clipboard writes land in `written`.
fn harness_on(files: Arc<ScriptedFiles>, written: &Written) -> Harness<'static, PdfCraftApp> {
    let written = written.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(files, &written);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "a.pdf", None, fixture(5)).unwrap();
            app.open_bytes(&egui::Context::default(), "b.pdf", None, fixture(2)).unwrap();
            app
        }
    });
    // Background rendering and text extraction can take seconds on a loaded CI runner (FreeBSD VM).
    crate::support::settle(&mut h);
    h
}

#[test]
fn close_all_asks_only_for_changed_documents() {
    let mut h = harness();
    // Change the active document (b.pdf).
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.execute("file.close_all");
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 1, "the clean document closed at once");
    // b.pdf asks to be saved: the close dialog is on screen.
    assert!(h.query_all_by_label_contains("Save changes to “").next().is_some());
}

#[test]
fn revert_after_confirming() {
    let mut h = harness();
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::DeletePages { pages: vec![0] });
    assert!(h.execute("file.revert"));
    h.run_steps(2);
    h.get_all_by_label("Revert").last().expect("the button").click();
    h.run_steps(3);
    let s = h.state();
    let d = s.session.get(s.views[1].id).unwrap();
    assert_eq!((d.info.pages.len(), d.dirty), (2, false));
}

/// #3632: Alt+← / Alt+→ go back to where a link was followed from and forward again, as in
/// Acrobat and browsers, while ← / → still turn the page.
#[test]
fn alt_arrows_go_back_and_forward_through_the_view_history() {
    use egui::{Key, Modifiers};
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    // A followed link jumps the same way (`go_to_dest` → `go_to_page`).
    h.state_mut().views[0].go_to_page(3);
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(h.state().views[0].current(), 0, "back to where the jump started");
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(h.state().views[0].current(), 3, "forward to the jump's target");
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(h.state().views[0].current(), 2, "← still turns the page");
    h.ctx.set_os(egui::os::OperatingSystem::Nix);
    assert!(h.execute("help.shortcuts"));
    h.run_steps(3);
    // The keys are the history commands' own bindings, listed with the catalog's rows; the search
    // brings the row into the list.
    h.get_by_label("Search:").type_text("Previous view");
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Previous view: Alt+").next().is_some(), "Previous view is listed with its Alt chord");
}

#[test]
fn view_history_select_all_and_find_options() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].go_to_page(3);
    h.run_steps(2);
    h.state_mut().views[0].go_to_page(1);
    h.run_steps(2);
    assert!(h.state_mut().views[0].view_history(false));
    assert_eq!(h.state().views[0].current(), 3, "previous view");
    assert!(h.state_mut().views[0].view_history(false));
    assert_eq!(h.state().views[0].current(), 0);
    assert!(h.state_mut().views[0].view_history(true));
    assert_eq!(h.state().views[0].current(), 3, "next view");
    // Select all on the current page (once its text is known), one page at a time: scrolling
    // continuously it takes the whole document's text (#2639).
    h.state_mut().views[0].view.continuous = false;
    // Background rendering and text extraction can take seconds on a loaded CI runner (FreeBSD VM).
    for _ in 0..3000 {
        h.run_steps(2);
        if h.state_mut().views[0].select_all() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].selected_text().as_deref(), Some("Page 4 pages PAGE"));
    h.state_mut().views[0].select_text(3, 0, 0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    assert_eq!(h.state().views[0].selected_text().as_deref(), Some("Page 4 pages PAGE"), "the viewer shortcut still selects text");
    assert!(h.state().views[0].selected.items.is_empty(), "the viewer shortcut doesn't select pages");
    // Find: "page" matches three times a page; whole words, case-sensitive narrows it.
    h.state_mut().views[0].open_find();
    h.state_mut().views[0].find.as_mut().unwrap().query = "page".into();
    h.state_mut().views[0].rerun_find();
    // Find runs in the background: wait for it by a deadline, not a frame count, which a loaded
    // machine (the whole workspace testing at once) can use up before the last page is searched.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline && h.state().views[0].find.as_ref().unwrap().matches.len() < 15 {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), 15);
    {
        let f = h.state_mut().views[0].find.as_mut().unwrap();
        f.options.whole_word = true;
        f.options.match_case = true;
    }
    h.state_mut().views[0].rerun_find();
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), 0, "\"page\" alone, lower case, appears nowhere");
    h.state_mut().views[0].find.as_mut().unwrap().query = "PAGE".into();
    h.state_mut().views[0].rerun_find();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline && h.state().views[0].find.as_ref().unwrap().matches.len() < 5 {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), 5);
}

#[test]
fn find_shortcuts_advance_and_retreat_matches() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].open_find();
    h.state_mut().views[0].find.as_mut().unwrap().query = "page".into();
    h.state_mut().views[0].rerun_find();
    // Find runs in the background: wait by a deadline, not a frame count, which a loaded machine
    // can use up before the last page is searched.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if h.state().views[0].find.as_ref().unwrap().matches.len() >= 15 {
            break;
        }
    }
    let n = h.state().views[0].find.as_ref().unwrap().matches.len();
    assert_eq!(n, 15);
    // Surrender text edit focus so canvas shortcut handler receives key events.
    let focused = h.ctx.memory(|m| m.focused());
    if let Some(field) = focused {
        h.ctx.memory_mut(|m| m.surrender_focus(field));
    }
    h.run_steps(2);
    let start = h.state().views[0].find.as_ref().unwrap().matches.current().unwrap();
    // ⌘G advances to next match.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::G);
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some((start + 1) % n));
    // ⇧⌘G retreats to previous match.
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::G);
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some(start));
    // ⇧⌘G again wraps backwards.
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::G);
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some((start + n - 1) % n));
}

/// #2669: ⌘G and ⇧⌘G step through the matches while the find field still has the focus.
#[test]
fn find_shortcuts_work_from_the_find_field() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].open_find();
    h.state_mut().views[0].find.as_mut().unwrap().query = "page".into();
    h.state_mut().views[0].rerun_find();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if h.state().views[0].find.as_ref().unwrap().matches.len() >= 15 {
            break;
        }
    }
    let n = h.state().views[0].find.as_ref().unwrap().matches.len();
    assert_eq!(n, 15);
    assert!(h.ctx.egui_wants_keyboard_input(), "the find field has the focus");
    let start = h.state().views[0].find.as_ref().unwrap().matches.current().unwrap();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::G);
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some((start + 1) % n));
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::G);
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some(start));
    assert!(h.ctx.egui_wants_keyboard_input(), "and keeps it");
}

/// Open the find bar on the first document, search for the single uppercase "PAGE" on each
/// page, and wait until every text layer has answered. Returns the document's view index.
fn find_one_match_per_page(h: &mut Harness<'static, PdfCraftApp>) -> usize {
    h.state_mut().active = Some(0);
    h.run_steps(2);
    let view = h.state().active.expect("a document is shown");
    {
        let v = &mut h.state_mut().views[view];
        v.open_find();
        let f = v.find.as_mut().expect("the find bar is open");
        f.query = "PAGE".into();
        f.options.match_case = true;
        v.rerun_find();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if h.state().views[view].find.as_ref().is_some_and(|f| f.matches.len() >= 5) {
            break;
        }
    }
    assert_eq!(h.state().views[view].find.as_ref().unwrap().matches.len(), 5, "one PAGE on each of five pages");
    view
}

/// A match arrives late on the current match's page, ahead of the current one, as a text layer read after the
/// search started does. Says whether the current match stayed where it was: it does once the reader ended
/// the automatic following, and moves to the first match from the search's start page while that goes on.
fn late_match_leaves_current(h: &mut Harness<'static, PdfCraftApp>, view: usize) -> bool {
    let f = h.state_mut().views[view].find.as_mut().expect("the find bar is open");
    let before = f.matches.current_match().cloned().expect("a current match");
    // Ahead of the current match on its own page, or on the page before when it starts the page.
    let page = if before.range.start > 0 { before.page } else { before.page.checked_sub(1).expect("room for an earlier match") };
    let mut ranges: Vec<std::ops::Range<usize>> = f.matches.matches().iter().filter(|m| m.page == page).map(|m| m.range.clone()).collect();
    if !ranges.iter().any(|r| r.start == 0) {
        ranges.insert(0, 0..1);
    }
    f.matches.set_page(page, ranges);
    f.matches.current_match() == Some(&before)
}

/// Automatic following ends when the reader scrolls inside the viewed page, not only when the
/// page changes. This drives the production document area with a real wheel event.
#[test]
fn wheel_scrolling_ends_automatic_search_following_on_the_same_page() {
    let mut h = harness();
    let view = find_one_match_per_page(&mut h);
    h.run_steps(4);
    let center = h.state().views[view].viewport_rect().center();
    h.event(egui::Event::PointerMoved(center));
    h.run_steps(1);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -20.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(12);
    assert_eq!(h.state().views[view].current(), 0, "a small wheel scroll stays within page 1");
    assert!(late_match_leaves_current(&mut h, view), "the reader's wheel ends automatic following");
}

/// A programmatic search flash is not reader scrolling, even while an unrelated drag is held.
/// Holding a text selection on the page keeps a pointer drag active; the flash still needs to
/// move the viewport, and automatic following must survive so a late layer can still follow it.
#[test]
fn a_search_flash_preserves_following_while_an_unrelated_drag_is_held() {
    let mut h = harness();
    let view = find_one_match_per_page(&mut h);
    h.run_steps(4);
    let start = h.state().views[view].page_screen_rect(0).expect("page 1 is on screen").center();
    h.event(egui::Event::PointerMoved(start));
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    // Move enough to turn the press into a text-selection drag. That drag owns the pointer but
    // does not scroll the document; only the document scroll area scrolls it.
    let held = start + egui::vec2(24.0, 0.0);
    h.event(egui::Event::PointerMoved(held));
    h.run_steps(2);
    assert!(h.ctx.dragged_id().is_some(), "an unrelated page drag is held");
    assert!(h.state().views[view].page_screen_rect(1).is_none(), "page 2 starts off screen");

    // A flash to page 2 visibly moves the viewport from under the held drag.
    {
        let f = h.state_mut().views[view].find.as_mut().unwrap();
        f.query = "Page 2".into();
        f.options.match_case = true;
    }
    h.state_mut().views[view].rerun_find();
    h.run_steps(3);
    let v = &h.state().views[view];
    assert_eq!(v.current(), 1, "the automatic choice moved to page 2");
    assert_eq!(v.find.as_ref().unwrap().matches.current_match().map(|m| m.page), Some(1), "the automatic choice is the match on page 2");
    assert!(v.page_screen_rect(1).is_some(), "page 2 is visibly on screen after the flash");

    // Releasing the unrelated drag leaves the automatic follow in place.
    h.event(egui::Event::PointerButton { pos: held, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    assert!(
        !late_match_leaves_current(&mut h, view),
        "a flash's own jump and the page drag never ended following: a late match still moves the automatic choice"
    );
}

/// #9001: the document thumb is visibly wide at rest and can be dragged from that width.
#[test]
fn document_scrollbar_is_wide_at_rest_and_draggable() {
    fn painted_thumb(shape: &egui::Shape, bar: egui::Rect) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Vec(children) => children.iter().find_map(|child| painted_thumb(child, bar)),
            egui::Shape::Rect(paint)
                if paint.fill.a() > 0
                    && bar.expand(1.0).contains_rect(paint.rect)
                    && paint.rect.width() >= bar.width() - 1.0
                    && paint.rect.height() > paint.rect.width()
                    && paint.rect.height() < bar.height() - 1.0 =>
            {
                Some(paint.rect)
            }
            _ => None,
        }
    }

    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(5);
    let bar = h.get_by_role_and_label(egui::accesskit::Role::ScrollBar, "Vertical scroll bar").rect();
    assert!(bar.width() >= 14.0, "the document target is comfortably wide: {bar:?}");
    let thumb = h.output().shapes.iter().find_map(|shape| painted_thumb(&shape.shape, bar)).expect("a full-width thumb is painted before hovering");
    let start = egui::pos2(thumb.left() + 2.0, thumb.center().y);
    let before = h.state().views[0].page_screen_rect(0).expect("first page visible").top();
    h.hover_at(start);
    h.run_steps(2);
    h.drag_at(start);
    h.run_steps(2);
    h.hover_at(start + egui::vec2(0.0, bar.height() * 0.3));
    h.run_steps(3);
    h.drop_at(start + egui::vec2(0.0, bar.height() * 0.3));
    h.run_steps(3);
    let after = h.state().views[0].page_screen_rect(0).map(|r| r.top());
    assert!(after.is_none_or(|top| top < before - 10.0), "dragging the visible thumb moves the document: {before} -> {after:?}");
}

/// The document scroll bar is its own scroll surface: a track click moves the offset with no
/// pointer motion, and dragging from that press keeps moving it. Both are the reader scrolling,
/// so automatic following ends. A global "any drag is scrolling" check would miss the click.
#[test]
fn scroll_bar_track_click_and_drag_end_automatic_search_following() {
    let mut h = harness();
    let view = find_one_match_per_page(&mut h);
    h.run_steps(4);
    // Aim below the handle, clear of the horizontal bar and independent of the bar width.
    let bar = h.get_by_role_and_label(egui::accesskit::Role::ScrollBar, "Vertical scroll bar").rect();
    let track = egui::pos2(bar.center().x, bar.top() + bar.height() * 0.75);
    let before = h.state().views[view].page_screen_rect(0).expect("page 1 is on screen").top();
    h.event(egui::Event::PointerMoved(track));
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: track, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    {
        assert!(late_match_leaves_current(&mut h, view), "a track click that jumps the view ends automatic following");
        let v = &h.state().views[view];
        let after = v.page_screen_rect(0).map(|r| r.top());
        assert!(after.is_none_or(|top| top < before - 100.0), "the track click moved the viewport ({before} -> {after:?})");
    }

    // Keep dragging from the press: the scroll bar follows the pointer, still reader scrolling.
    let dragged = egui::pos2(bar.center().x, bar.top() + bar.height() * 0.4);
    h.event(egui::Event::PointerMoved(dragged));
    h.run_steps(2);
    assert!(late_match_leaves_current(&mut h, view), "the track drag is the reader scrolling");
    let v = &h.state().views[view];
    assert!(v.page_screen_rect(0).is_none_or(|r| r.top() < before - 100.0), "dragging the track kept moving the viewport");
    h.event(egui::Event::PointerButton { pos: dragged, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn marking_while_searching_does_not_jitter_or_reset_search_state() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].open_find();
    h.state_mut().views[0].find.as_mut().unwrap().query = "page".into();
    h.state_mut().views[0].rerun_find();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if h.state().views[0].find.as_ref().unwrap().matches.len() >= 15 {
            break;
        }
    }
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), 15);
    let current_before = h.state().views[0].find.as_ref().unwrap().matches.current();
    assert!(current_before.is_some());
    // Clear any pending goto from initial find
    h.run_steps(2);
    assert!(h.state().views[0].view.go_to.is_none());

    // User draws or marks an annotation on page 0
    let shape = pdfcraft_engine::Shape::Ink { strokes: vec![vec![[10.0, 10.0], [20.0, 20.0]]] };
    let stroke = pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
        page: 0,
        style: pdfcraft_engine::Style::default_for(&shape),
        shape,
        contents: String::new(),
        author: "tester".into(),
    });
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, stroke);

    // Right after applying the edit, search matches and current match must still be valid
    assert_eq!(
        h.state().views[0].find.as_ref().unwrap().matches.current(),
        current_before,
        "applying an annotation must not wipe current search match"
    );

    // Let the canvas process the reload
    let reload_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < reload_deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(h.state().views[0].view.go_to.is_none(), "page reload after annotation must not set goto / trigger display jitter");
        if h.state().views[0].glyph_screen_pos(0, 0).is_some() {
            break;
        }
    }
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), current_before);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), 15);

    // If user is viewing page 3 and reruns find, the selected match must be on page 3 (index 9), not page 0
    h.state_mut().views[0].go_to_page(3);
    h.run_steps(2);
    h.state_mut().views[0].rerun_find();
    let current_p3 = h.state().views[0].find.as_ref().unwrap().matches.current();
    assert_eq!(current_p3, Some(9), "rerun_find must select the first match at or after the viewed page (page 3), but selected {:?}", current_p3);

    // Continuous drawing across multiple pages must never trigger viewport jumps or wipe search state
    h.run_steps(2);
    h.state_mut().views[0].view.go_to = None;
    for p in 1..=4 {
        let shape = pdfcraft_engine::Shape::Ink { strokes: vec![vec![[15.0 * p as f64, 20.0], [30.0 * p as f64, 40.0]]] };
        let stroke = pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
            page: p,
            style: pdfcraft_engine::Style::default_for(&shape),
            shape,
            contents: String::new(),
            author: "tester".into(),
        });
        let ctx_h = h.ctx.clone();
        h.state_mut().apply_edit(&ctx_h, stroke);
        h.run_steps(2);
        assert!(h.state().views[0].view.go_to.is_none(), "drawing on page {p} must not set goto");
        assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some(9));
    }
    let multi_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < multi_deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(h.state().views[0].view.go_to.is_none(), "multi-page reload after annotations must not set goto");
    }
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), Some(9));
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), 15);
}

#[test]
fn layouts_fit_height_labels_and_system_theme() {
    use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};
    let mut h = harness();
    h.state_mut().active = Some(0);
    // Fit height: the page's height fills the view (less the margins).
    h.state_mut().views[0].view.fit = Fit::Height;
    h.run_steps(4);
    let r = h.state().views[0].page_screen_rect(0).expect("on screen");
    let vp = h.state().views[0].viewport_rect();
    assert!(r.height() > vp.height() * 0.85 && r.top() >= vp.top() && r.bottom() <= vp.bottom() + 1.0, "page {r:?} in {vp:?}");
    // Two-page view scrolls continuously; a cover puts page 1 alone on the right.
    h.state_mut().views[0].view.fit = Fit::Width;
    h.state_mut().views[0].view.display = PageDisplay::TwoUp;
    h.run_steps(4);
    let (a, b) = (h.state().views[0].page_screen_rect(0).unwrap(), h.state().views[0].page_screen_rect(1).unwrap());
    assert!((a.top() - b.top()).abs() < 1.0 && b.left() > a.right(), "side by side");
    h.state_mut().views[0].view.cover = true;
    h.run_steps(4);
    let (a, b, c) = (
        h.state().views[0].page_screen_rect(0).unwrap(),
        h.state().views[0].page_screen_rect(1).unwrap(),
        h.state().views[0].page_screen_rect(2).unwrap(),
    );
    assert!(a.left() > vp.center().x - 1.0, "the cover sits on the right");
    assert!(b.top() > a.bottom() && (b.top() - c.top()).abs() < 1.0, "then pairs 2–3");
    // Page labels in the page box.
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(
        &ctx_h,
        pdfcraft_engine::Edit::NumberPages { from: 0, to: 1, style: pdfcraft_engine::LabelStyle::LowerRoman, prefix: String::new(), first: 1 },
    );
    h.run_steps(2);
    let labels: Vec<String> = {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().info.pages.iter().map(|p| p.label.clone()).collect()
    };
    assert_eq!(labels[1], "ii");
    assert!(h.state_mut().views[0].go_to_typed("ii", &labels));
    assert_eq!(h.state().views[0].current(), 1);
    // Under the box, the physical position, since "ii" does not say which page it is (#2834).
    h.run_steps(2);
    h.get(By::new().label(&format!("2/{}", labels.len())));
    assert!(!h.state_mut().views[0].go_to_typed("xx", &labels));
    assert!(h.state_mut().views[0].go_to_typed("999", &labels));
    assert_eq!(h.state().views[0].current(), labels.len() - 1, "a number past the end goes to the last page");
    // Follow the system theme.
    h.set_option("theme", "system").unwrap();
    assert_eq!(h.state().theme_preference, craft::theme::ModeChoice::System);
}

fn page_input_focused(h: &Harness<'static, PdfCraftApp>) -> bool {
    use egui_kittest::kittest::NodeT as _;
    // The view rail shows the active document's editor alone.
    h.query_all(By::new().role(egui::accesskit::Role::TextInput).label("Current page")).any(|n| n.accesskit_node().is_focused())
}

/// Exercise the real navigation editor, including its focus and Enter handling.
fn focus_page_input(h: &mut Harness<'static, PdfCraftApp>) {
    let text = h.state().views[h.state().active.unwrap()].page_input.clone();
    h.get(By::new().role(egui::accesskit::Role::TextInput).label("Current page").value(&text)).focus();
    h.run_steps(1);
    assert!(page_input_focused(h), "the actual page editor has focus");
}

fn type_page_input(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    focus_page_input(h);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    let old = h.state().views[h.state().active.unwrap()].page_input.clone();
    h.get(By::new().role(egui::accesskit::Role::TextInput).label("Current page").value(&old)).type_text(text);
    h.run_steps(2);
}

fn restart_page_labels(h: &mut Harness<'static, PdfCraftApp>) {
    use pdfcraft_engine::{Edit, LabelStyle};
    let session = std::mem::take(&mut h.state_mut().session);
    h.state_mut().session = session.with_clock(|| 1_700_000_000);
    h.state_mut().active = Some(0);
    for (from, to, style, first) in [(0, 1, LabelStyle::LowerRoman, 1), (2, 4, LabelStyle::Decimal, 1)] {
        let ctx_h = h.ctx.clone();
        h.state_mut().apply_edit(&ctx_h, Edit::NumberPages { from, to, style, prefix: String::new(), first });
    }
    h.run_steps(3);
}

/// End shows the end of the document, the last page's bottom edge, when the page is taller than
/// the window; Home goes back to the first page's top (#6434).
#[test]
fn end_shows_the_bottom_of_the_last_page() {
    use egui::Key;
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::Width;
    h.run_steps(4);
    let vp = h.state().views[0].viewport_rect();
    assert!(h.state().views[0].page_screen_rect(0).is_some_and(|r| r.height() > vp.height()), "a page is taller than the window");

    h.key_press(Key::End);
    h.run_steps(4);
    let v = &h.state().views[0];
    assert_eq!(v.current(), 4, "the last page");
    let last = v.page_screen_rect(4).expect("the last page is on screen");
    assert!(last.bottom() <= vp.bottom() + 1.0 && last.bottom() > vp.bottom() - 40.0, "its bottom edge is at the window's: {last:?} in {vp:?}");

    h.key_press(Key::Home);
    h.run_steps(4);
    let v = &h.state().views[0];
    assert_eq!(v.current(), 0, "the first page");
    let first = v.page_screen_rect(0).expect("the first page is on screen");
    assert!(first.top() >= vp.top() - 1.0 && first.top() < vp.top() + 40.0, "its top edge is at the window's: {first:?} in {vp:?}");

    // The keys listed with them for Go to first / last page do the same.
    let shift_cmd = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    for (last, first) in [(Key::ArrowDown, Key::ArrowUp), (Key::PageDown, Key::PageUp)] {
        h.key_press_modifiers(shift_cmd, last);
        h.run_steps(4);
        let v = &h.state().views[0];
        let bottom = v.page_screen_rect(4).map(|r| r.bottom());
        assert!(v.current() == 4 && bottom.is_some_and(|b| (b - vp.bottom()).abs() < 40.0), "{last:?}: {bottom:?} in {vp:?}");
        h.key_press_modifiers(shift_cmd, first);
        h.run_steps(4);
        let v = &h.state().views[0];
        let top = v.page_screen_rect(0).map(|r| r.top());
        assert!(v.current() == 0 && top.is_some_and(|t| (t - vp.top()).abs() < 40.0), "{first:?}: {top:?} in {vp:?}");
    }
}

#[test]
fn page_label_input_keeps_current_page_when_submitted_unchanged() {
    let mut h = harness();
    restart_page_labels(&mut h);
    // Physical page 3 has logical label 1. The old editor showed 3, then interpreted it as
    // logical label 3 (physical page 5) when Enter was pressed without changing anything.
    h.state_mut().views[0].go_to_page(2);
    h.run_steps(3);
    focus_page_input(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().views[0].current(), 2, "unchanged Enter must stay on the current physical page");

    let id = h.state().views[0].id;
    let before = h.state().session.get(id).unwrap();
    let undo = before.can_undo().map(str::to_owned);
    let dirty = before.dirty;
    let before_bytes = h.state().session.save_bytes(id).unwrap();
    for (page, label) in ["i", "ii", "1", "2", "3"].into_iter().enumerate() {
        h.state_mut().views[0].go_to_page(page);
        h.run_steps(3);
        assert_eq!(h.state().views[0].page_input, label);
        focus_page_input(&mut h);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().views[0].current(), page, "{label}");
        assert_eq!(h.state().views[0].page_input, label);
    }
    let after = h.state().session.get(id).unwrap();
    assert_eq!(after.can_undo().map(str::to_owned), undo);
    assert_eq!(after.dirty, dirty, "navigation does not edit the PDF");
    assert_eq!(h.state().session.save_bytes(id).unwrap(), before_bytes, "navigation preserves saved PDF bytes");
    let mut empty = pdfcraft_ui_egui::canvas::DocView::new(pdfcraft_engine::DocId(0), &Default::default(), Default::default(), true);
    assert!(!empty.go_to_typed("1", &[]), "an empty view has no current page to retain");
}

#[test]
fn page_label_input_resolves_labels_numbers_and_restores_invalid_input() {
    use pdfcraft_engine::{Edit, LabelStyle};
    let mut h = harness();
    restart_page_labels(&mut h);
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::NumberPages { from: 4, to: 4, style: LabelStyle::Decimal, prefix: "A-".into(), first: 8 });
    h.run_steps(3);
    for (typed, page, displayed) in [("ii", 1, "ii"), ("2", 3, "2"), ("A-8", 4, "A-8"), ("3", 2, "1"), ("missing", 2, "1")] {
        type_page_input(&mut h, typed);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().views[0].current(), page, "{typed}");
        assert_eq!(h.state().views[0].page_input, displayed, "{typed}");
    }
    // Scripted page selection remains physical and one-based even when a numeric label differs.
    h.set_option("page", "2").unwrap();
    h.run_steps(3);
    assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (1, "ii"));

    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::NumberPages { from: 0, to: 1, style: LabelStyle::None, prefix: "Appendix".into(), first: 1 });
    h.state_mut().views[0].go_to_page(1);
    h.run_steps(3);
    assert_eq!(h.state().views[0].page_input, "Appendix");
    focus_page_input(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().views[0].current(), 1, "a duplicate current label must not resolve to its first occurrence");
    h.state_mut().views[0].go_to_page(2);
    h.run_steps(3);
    type_page_input(&mut h, "Appendix");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().views[0].current(), 0, "a changed label keeps the existing first-match lookup");

    h.state_mut().views[0].go_to_page(0);
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::NumberPages { from: 0, to: 0, style: LabelStyle::None, prefix: String::new(), first: 1 });
    h.run_steps(3);
    assert_eq!(h.state().views[0].page_input, "1", "an empty label falls back to the physical number");
    focus_page_input(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().views[0].current(), 0, "the current fallback number must not jump to another page labelled 1");
}

/// A page's label and its position need not coincide (ISO 32000-2 §12.4.2). Typed in the page
/// box, "(n)" goes to the nth page whatever its label, as print ranges take it, while a bare
/// number is still a label first. On these pages (i, ii, 1, 2, 3) "1" is the third page and
/// "(1)" the first; a position past the end goes to the last page, and anything else in
/// parentheses leaves the page and says so.
#[test]
fn page_label_input_takes_a_position_in_parentheses() {
    let mut h = harness();
    restart_page_labels(&mut h);
    h.run_steps(3);
    for (typed, page, displayed) in [
        ("(1)", 0, "i"),
        ("1", 2, "1"),
        ("(4)", 3, "2"),
        ("( 2 )", 1, "ii"),
        ("", 1, "ii"),
        ("   ", 1, "ii"),
        ("(9)", 4, "3"),
        ("999", 4, "3"),
        ("0", 0, "i"),
        ("(x)", 0, "i"),
    ] {
        if typed.is_empty() {
            focus_page_input(&mut h);
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.key_press(egui::Key::Backspace);
            h.run_steps(2);
        } else {
            type_page_input(&mut h, typed);
        }
        assert_eq!(h.state().views[0].page_input, typed, "draft before Enter");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().views[0].current(), page, "{typed}");
        assert_eq!(h.state().views[0].page_input, displayed, "{typed}");
        // Only nonblank text that names no page is answered with a notice.
        let cards = craft::ui::runtime::toast::cards(&h.ctx, &craft::ui::runtime::env::WindowKey::main()).len();
        assert_eq!(cards, usize::from(typed == "(x)"), "{typed}");
    }
}

#[test]
fn page_label_input_preserves_literal_whitespace_before_trimmed_lookup() {
    use pdfcraft_render::{DocInfo, PageInfo};
    use pdfcraft_ui_egui::canvas::DocView;
    // The importer trims label prefixes, so supply literal labels directly to the view.
    for label in [" 1", "1 "] {
        let info = DocInfo {
            pages: [label, "ii", "1"]
                .into_iter()
                .map(|label| PageInfo { width: 200.0, height: 300.0, label: label.into(), crop: [0.0, 0.0, 200.0, 300.0], rotation: 0 })
                .collect(),
            ..Default::default()
        };
        let labels: Vec<String> = info.pages.iter().map(|page| page.label.clone()).collect();
        let mut view = DocView::new(pdfcraft_engine::DocId(0), &info, Default::default(), true);
        view.document_replaced(&egui::Context::default(), &info);
        assert_eq!(view.page_input, label, "the displayed label retains its literal whitespace");
        let unchanged = view.page_input.clone();
        assert!(view.go_to_typed(&unchanged, &labels));
        assert_eq!(view.current(), 0, "unchanged spaces in {label:?} belong to the label");
        assert!(view.go_to_typed("1", &labels));
        assert_eq!(view.current(), 2, "changed input keeps the existing trimmed label lookup");
    }
}

#[test]
fn page_label_input_focus_command_refreshes_same_frame_navigation_and_preserves_a_draft() {
    let mut h = harness();
    restart_page_labels(&mut h);
    assert_eq!(h.state().views[0].page_input, "i");
    // No frame between navigation and the real command: it must not focus the old label.
    h.set_option("page", "3").unwrap();
    assert!(h.execute("view.focus_page_input"));
    h.run_steps(3);
    assert!(page_input_focused(&h));
    assert_eq!(h.state().views[0].page_input, "1");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().views[0].current(), 2, "the focus command selects the new current label");

    type_page_input(&mut h, "draft");
    h.set_option("page", "4").unwrap();
    assert!(h.execute("view.focus_page_input"));
    h.run_steps(3);
    assert_eq!(h.state().views[0].current(), 3);
    assert_eq!(h.state().views[0].page_input, "draft", "re-focusing keeps text already being edited");
}

#[test]
fn page_label_input_new_document_does_not_inherit_or_commit_the_previous_draft() {
    use pdfcraft_engine::{Edit, LabelStyle, Session};
    let mut h = harness();
    restart_page_labels(&mut h);
    h.state_mut().views[0].go_to_page(3);
    h.run_steps(3);
    type_page_input(&mut h, "ii");
    let original_id = h.state().views[0].id;
    let original_bytes = h.state().session.save_bytes(original_id).unwrap();

    let mut source = Session::new().with_clock(|| 1_700_000_000);
    let source_id = source.open("new-labels.pdf", None, std::sync::Arc::new(fixture(5)), None).unwrap();
    for (from, to, style) in [(0, 1, LabelStyle::LowerRoman), (2, 4, LabelStyle::Decimal)] {
        source.apply(source_id, Edit::NumberPages { from, to, style, prefix: String::new(), first: 1 }).unwrap();
    }
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "new-labels.pdf", None, source.save_bytes(source_id).unwrap().as_ref().clone()).unwrap();
    // Enter arriving with the switch must not submit the previous editor into this document.
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let next = h.state().active.unwrap();
    assert_ne!(h.state().views[next].id, original_id);
    assert_eq!((h.state().views[next].current(), h.state().views[next].page_input.as_str()), (0, "i"));
    assert!(!page_input_focused(&h), "the new document's editor starts idle");
    assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (3, "ii"), "the hidden valid draft is not committed");
    focus_page_input(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().views[next].current(), 0, "unchanged Enter stays on the new document's first page");

    tab(&h, "a.pdf").click();
    h.run_steps(3);
    assert_eq!(h.state().active, Some(0));
    assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (3, "2"));
    assert_eq!(h.state().session.save_bytes(original_id).unwrap(), original_bytes, "tab switching never edits the original PDF");
}

#[test]
fn page_label_input_preserves_typing_and_refreshes_after_navigation_and_tab_changes() {
    let mut h = harness();
    restart_page_labels(&mut h);
    h.state_mut().views[0].go_to_page(0);
    h.run_steps(3);
    type_page_input(&mut h, "draft");
    h.state_mut().views[0].go_to_page(3);
    h.run_steps(3);
    assert_eq!(h.state().views[0].page_input, "draft", "paging must not overwrite the focused editor");
    let editor_id = h.ctx.memory(|m| m.focused()).expect("focused page editor");
    h.ctx.memory_mut(|m| m.surrender_focus(editor_id));
    h.run_steps(3);
    assert_eq!(h.state().views[0].page_input, "2", "an idle editor follows the current page");

    type_page_input(&mut h, "unsent");
    h.get_by_label("b.pdf").click();
    h.run_steps(3);
    assert_eq!(h.state().active, Some(1));
    assert_eq!(h.state().views[0].page_input, "unsent", "switching tabs keeps the hidden document's draft");
    assert_eq!(h.state().views[1].page_input, "1", "the new document displays its own label");
    h.set_option("page", "2").unwrap();
    h.run_steps(3);
    focus_page_input(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!((h.state().views[1].current(), h.state().views[1].page_input.as_str()), (1, "2"), "default labels still work");
    tab(&h, "a.pdf").click();
    h.run_steps(3);
    assert_eq!(h.state().views[0].page_input, "2", "returning to a document refreshes its idle label");

    assert!(h.state_mut().views[0].view_history(false));
    h.run_steps(3);
    assert_eq!(h.state().views[0].page_input, "i", "history navigation refreshes the label");
}

#[test]
fn page_label_input_same_document_replacement_refreshes_the_focused_label() {
    use pdfcraft_engine::{Edit, LabelStyle, Session};
    use std::sync::Arc;
    for (pages, roman, page, label) in [(5, false, 3, "4"), (5, true, 3, "iv"), (3, false, 2, "3")] {
        let mut h = harness();
        h.state_mut().active = Some(0);
        h.state_mut().views[0].go_to_page(3);
        h.run_steps(3);
        assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (3, "4"));
        focus_page_input(&mut h);
        let editor_id = h.ctx.memory(|m| m.focused()).expect("focused page editor");
        let id = h.state().views[0].id;
        let before = h.state().session.get(id).unwrap();
        assert!(!before.dirty);
        assert_eq!((before.can_undo(), before.can_redo()), (None, None));

        let replacement = if roman {
            let mut source = Session::new().with_clock(|| 1_700_000_000);
            let source_id = source.open("replacement.pdf", None, Arc::new(fixture(pages)), None).unwrap();
            source
                .apply(source_id, Edit::NumberPages { from: 0, to: pages - 1, style: LabelStyle::LowerRoman, prefix: String::new(), first: 1 })
                .unwrap();
            source.save_bytes(source_id).unwrap()
        } else {
            Arc::new(fixture(pages))
        };
        // The file watcher uses this same reload/replacement path without changing DocId.
        let ctx_h = h.ctx.clone();
        let app = h.state_mut();
        app.session.reload(id, replacement.clone()).unwrap();
        let doc = app.session.get(id).unwrap();
        app.views[0].document_replaced(&ctx_h, &doc.info);
        h.run_steps(3);
        assert_eq!(h.state().views[0].id, id);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(editor_id), "reload retains the actual editor's focus");
        assert!(page_input_focused(&h));
        assert_eq!(
            (h.state().views[0].current(), h.state().views[0].page_input.as_str()),
            (page, label),
            "replacement labels and page-count clamping"
        );
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(
            (h.state().views[0].current(), h.state().views[0].page_input.as_str()),
            (page, label),
            "unchanged Enter retains the replacement's physical page"
        );
        assert_eq!(h.state().views[0].id, id);
        let after = h.state().session.get(id).unwrap();
        assert!(!after.dirty, "navigation does not edit the replacement");
        assert_eq!((after.can_undo(), after.can_redo()), (None, None));
        assert_eq!(h.state().session.save_bytes(id).unwrap(), replacement, "navigation preserves replacement PDF bytes");
    }
}

#[test]
fn page_label_input_same_document_replacement_keeps_full_label_selected_for_typing() {
    use pdfcraft_engine::{Edit, LabelStyle, Session};
    use std::sync::Arc;
    for settling_frames in [3, 0] {
        let mut h = harness();
        h.state_mut().active = Some(0);
        h.state_mut().views[0].go_to_page(3);
        h.run_steps(3);
        assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (3, "4"));
        assert!(h.execute("view.focus_page_input"));
        h.run_steps(3);
        assert!(page_input_focused(&h), "the real focus command focuses the page editor");
        let id = h.state().views[0].id;
        let original = h.state().session.get(id).unwrap();
        assert!(!original.dirty);
        assert_eq!((original.can_undo(), original.can_redo()), (None, None));

        let mut source = Session::new().with_clock(|| 1_700_000_000);
        let source_id = source.open("replacement.pdf", None, Arc::new(fixture(5)), None).unwrap();
        source.apply(source_id, Edit::NumberPages { from: 0, to: 4, style: LabelStyle::LowerRoman, prefix: String::new(), first: 1 }).unwrap();
        let replacement = source.save_bytes(source_id).unwrap();
        let ctx_h = h.ctx.clone();
        let app = h.state_mut();
        app.session.reload(id, replacement.clone()).unwrap();
        let doc = app.session.get(id).unwrap();
        app.views[0].document_replaced(&ctx_h, &doc.info);
        // Cover the reproduced settled case and typing before the replacement's first frame.
        if settling_frames > 0 {
            h.run_steps(settling_frames);
        }
        assert_eq!(h.state().views[0].id, id);
        assert!(page_input_focused(&h), "same-DocId reload retains the actual focused editor");
        assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (3, "iv"));

        // Ordinary typing must replace the whole refreshed label without another focus or select-all.
        h.event(egui::Event::Text("2".into()));
        h.run_steps(if settling_frames == 0 { 1 } else { 2 });
        assert!(page_input_focused(&h));
        assert_eq!(h.state().views[0].current(), 3, "typing has not submitted navigation yet");
        assert_eq!(h.state().views[0].page_input, "2", "typing replaces the entire replacement label");
        // Selection synchronization is consumed once: later input appends at the caret.
        h.event(egui::Event::Text("x".into()));
        h.run_steps(1);
        assert!(page_input_focused(&h));
        assert_eq!(h.state().views[0].page_input, "2x", "a second character appends without selecting the label again");
        h.key_press(egui::Key::Backspace);
        h.run_steps(1);
        assert_eq!(h.state().views[0].page_input, "2", "Backspace removes only the second character");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!((h.state().views[0].current(), h.state().views[0].page_input.as_str()), (1, "ii"), "Enter goes to physical page two");
        assert_eq!(h.state().views[0].id, id);
        let after = h.state().session.get(id).unwrap();
        assert!(!after.dirty, "navigation does not edit the replacement PDF");
        assert_eq!((after.can_undo(), after.can_redo()), (None, None));
        assert_eq!(h.state().session.save_bytes(id).unwrap(), replacement, "typing and navigation preserve replacement PDF bytes");
    }
}

#[test]
fn two_page_view_steps_a_spread_at_a_time() {
    // #70: ⌘→ went to the right-hand page of the same spread, so the view never moved.
    use egui::{Key, Modifiers};
    use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.state_mut().views[0].view.fit = Fit::Width;
    h.state_mut().views[0].view.display = PageDisplay::TwoUp;
    h.run_steps(4);
    let step = |h: &mut Harness<'static, PdfCraftApp>, key| {
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.run_steps(4);
        h.state().views[0].current()
    };
    let pages: Vec<usize> = [Key::ArrowRight, Key::ArrowRight, Key::ArrowRight, Key::ArrowLeft, Key::ArrowLeft].map(|k| step(&mut h, k)).into();
    assert_eq!(pages, [2, 4, 4, 2, 0], "spreads 1–2, 3–4, 5");
    // With a cover page the spreads are 1, 2–3, 4–5.
    h.state_mut().views[0].view.cover = true;
    h.run_steps(4);
    let pages: Vec<usize> = [Key::ArrowRight, Key::ArrowRight, Key::ArrowLeft, Key::ArrowLeft].map(|k| step(&mut h, k)).into();
    assert_eq!(pages, [1, 3, 1, 0]);
}

/// #7087: after End in two-page view, ↑ / ↓ still turn back and forward a spread, with the cover
/// page off and on.
#[test]
fn up_and_down_still_turn_spreads_after_end() {
    use egui::Key;
    use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};
    // Without a cover page 4 pages end on spread 3–4; with one, 5 pages end on spread 4–5.
    for (pages, cover, back) in [(4, false, 0), (5, true, 1)] {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "a.pdf", None, fixture(pages)).unwrap();
            app
        });
        crate::support::settle(&mut h);
        {
            let v = &mut h.state_mut().views[0].view;
            v.fit = Fit::Page;
            v.display = PageDisplay::TwoUp;
            v.cover = cover;
            // Two-page view a spread at a time, not scrolling.
            v.continuous = false;
        }
        h.run_steps(4);
        let press = |h: &mut Harness<'static, PdfCraftApp>, key| {
            h.key_press(key);
            h.run_steps(4);
            h.state().views[0].current()
        };
        assert_eq!(press(&mut h, Key::ArrowDown), if cover { 1 } else { 2 }, "↓ turns a spread from the start (cover {cover})");
        assert_eq!(press(&mut h, Key::End), pages - 1, "End: the last page, the right-hand one (cover {cover})");
        assert_eq!(press(&mut h, Key::ArrowUp), back, "↑ goes back a spread (cover {cover})");
        assert_eq!(press(&mut h, Key::ArrowDown), back + 2, "↓ comes forward again (cover {cover})");
        assert_eq!(press(&mut h, Key::End), pages - 1, "End again (cover {cover})");
        assert_eq!(press(&mut h, Key::ArrowDown), pages - 1, "↓ at the end stays (cover {cover})");
        assert_eq!(press(&mut h, Key::ArrowUp), back, "and ↑ still turns (cover {cover})");
    }
}

#[test]
fn damaged_files_say_they_were_repaired() {
    // No cross-reference table: the file is reconstructed.
    let damaged = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF"
        .to_vec();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "damaged.pdf", None, damaged.clone()).unwrap();
            app
        }
    });
    h.run_steps(4);
    h.get_by_label_contains("This file was damaged and has been repaired.");
    h.get_by_label("Details").click();
    h.run_steps(3);
    assert_eq!(shown_properties_tab(&h), Some(PropsTab::Advanced.index()), "Document Properties opens on the Advanced tab");
    // The section and its heading both carry the name.
    assert!(h.query_all_by_label("Repair log").next().is_some(), "the repair log shows");
}

/// A `/Perms` whose byte 8 disagrees with `/EncryptMetadata` is noted in the repair log, but
/// nothing read changes, so the file is not said to have been repaired.
#[test]
fn a_perms_note_alone_does_not_say_the_file_was_repaired() {
    use pdfcraft_cos::{Algorithm, NewEncryption, SaveOptions, write_full};
    let pdf = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdf.to_vec())).unwrap();
    let params = NewEncryption {
        algorithm: Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: false,
        seed: [5; 32],
    };
    doc.set_encryption(&params).unwrap();
    let saved = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    // `/Perms` says F; the dictionary now says true, in as many bytes.
    let at = saved.windows(21).position(|w| w == b"/EncryptMetadata fals").expect("/EncryptMetadata false");
    let mut edited = saved.clone();
    edited.splice(at..at + 22, b"/EncryptMetadata true ".iter().copied());
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "perms.pdf", None, edited.clone()).unwrap();
            app
        }
    });
    h.run_steps(4);
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.get(id).unwrap().repair_log().len(), 1, "the note is kept");
    assert!(h.query_by_label_contains("This file was damaged and has been repaired.").is_none());
}

/// Finding the fonts of form XObjects reads every image of an encrypted file, so Properties does it
/// when the Fonts tab is shown, and an edit under way on another tab is kept.
#[test]
fn properties_reads_the_fonts_when_their_tab_is_shown() {
    let pdf = pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /Fm 4 0 R >> >> >>")
        .stream("/Subtype /Form /BBox [0 0 9 9] /Resources << /Font << /F 5 0 R >> >>", "")
        .obj("<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+FormSans >>")
        .build();
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "form.pdf", None, pdf).unwrap();
    open_properties(&mut h, PropsTab::Description);
    let fonts = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[s.active.unwrap()].id).unwrap().info.fonts.len()
    };
    assert_eq!(fonts(&h), 0, "the Description tab does not read the fonts");
    set_properties_field(&mut h, "title", json!("Draft title"));
    let dialog = h.state_mut().dialogs.get_mut_by_id::<HostedParamDialog>(dialog_id("file.properties")).unwrap();
    dialog.set_tab(PropsTab::Fonts.index());
    h.run_steps(3);
    assert_eq!(fonts(&h), 1);
    assert!(h.query_all_by_label_contains("FormSans").next().is_some(), "the tab shows the fonts it read");
    assert!(h.query_all_by_label_contains("Not embedded").next().is_some(), "a subset name alone doesn't make it embedded");
    assert_eq!(properties_text(&h, "title").as_deref(), Some("Draft title"));
}

#[test]
fn initial_view_is_edited_and_honoured_on_open() {
    use pdfcraft_engine::{InitialLayout, Navigation};
    let mut h = harness();
    open_properties(&mut h, PropsTab::InitialView);
    // The form row names its field group; the field inside carries the same name.
    h.get_by_role_and_label(egui::accesskit::Role::Group, "Open to page");
    set_properties_field(&mut h, "navigation", json!("bookmarks"));
    set_properties_field(&mut h, "layout", json!("two-up-cover"));
    set_properties_field(&mut h, "magnification", json!("fit-width"));
    // The page row counts from 1.
    set_properties_field(&mut h, "page", json!(2));
    set_properties_field(&mut h, "language", json!("de-DE"));
    h.run_steps(2);
    // The dialog's height settles a frame after it opens; egui centers from the previous size.
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let s = h.state();
    let id = s.views[s.active.unwrap()].id;
    let v = s.session.get(id).unwrap().initial_view();
    assert_eq!((v.navigation, v.layout, v.page, v.language.as_deref()), (Navigation::Bookmarks, InitialLayout::TwoUpCoverPage, 1, Some("de-DE")));
    assert_eq!(s.session.get(id).unwrap().can_undo(), Some("Change document properties"));
    // Opening the saved file follows it.
    let bytes = s.session.save_bytes(id).unwrap();
    let mut app = crate::control::new_app();
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app.open_bytes(&egui::Context::default(), "again.pdf", None, bytes.to_vec()).unwrap();
    let view = &app.views[0];
    assert_eq!((view.current(), view.view.cover), (1, true));
    assert!(app.dock.layout().contains(&PanelId::Bookmarks), "the Bookmarks panel opens");
}

#[test]
fn initial_view_magnification_offers_25_and_100_percent() {
    use egui::accesskit::Role;
    use pdfcraft_engine::Magnification;
    use pdfcraft_ui_egui::canvas::Fit;
    fn open_initial_view(h: &mut Harness<'static, PdfCraftApp>) {
        open_properties(h, PropsTab::InitialView);
        // The dialog's height settles a frame after it opens; egui centers from the previous size.
        h.run_steps(6);
    }
    fn pick(h: &mut Harness<'static, PdfCraftApp>, label: &str) {
        h.get_by_role_and_label(Role::ComboBox, "Magnification").click();
        h.run_steps(3);
        // The list is taller than the popup, so the item may need scrolling into view.
        h.get_by_role_and_label(Role::ListBoxOption, label).scroll_to_me();
        h.run_steps(3);
        h.get_by_role_and_label(Role::ListBoxOption, label).click();
        h.run_steps(2);
    }
    /// Clicks OK, then reopens the saved file: its initial magnification, and the zoom and fit
    /// its view opens at.
    fn save(h: &mut Harness<'static, PdfCraftApp>) -> (Magnification, f64, Fit) {
        h.get_by_label("OK").click();
        h.run_steps(3);
        let s = h.state();
        let id = s.views[s.active.unwrap()].id;
        let bytes = s.session.save_bytes(id).unwrap();
        let mut app = crate::control::new_app();
        app.open_bytes(&egui::Context::default(), "again.pdf", None, bytes.to_vec()).unwrap();
        let view = &app.views[0];
        (app.session.get(view.id).unwrap().initial_view().magnification, view.zoom(), view.fit())
    }
    let mut h = harness();
    open_initial_view(&mut h);
    for (label, percent) in [("100%", 100.0), ("25%", 25.0)] {
        pick(&mut h, label);
        assert_eq!(properties_text(&h, "magnification").as_deref(), Some(format!("percent:{percent}").as_str()), "{label}");
    }
    assert_eq!(save(&mut h), (Magnification::Percent(25.0), 0.25, Fit::None));
    // 100% is saved as Actual Size is (/XYZ zoom 1), so it reads back as Actual Size. A file
    // without an opening zoom also opens at zoom 1, but fitting the width.
    open_initial_view(&mut h);
    pick(&mut h, "100%");
    assert_eq!(save(&mut h), (Magnification::ActualSize, 1.0, Fit::None));
}

fn drag(h: &mut Harness<'static, PdfCraftApp>, a: egui::Pos2, b: egui::Pos2) {
    h.hover_at(a);
    h.run_steps(1);
    h.drag_at(a);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(a + (b - a) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(b);
    h.run_steps(3);
}

#[test]
fn marquee_zoom_and_snapshot() {
    let mut h = harness();
    let i = h.state().active.unwrap();
    // Text "Page 2 pages PAGE" sits at y 150 (of 300) from x 20.
    let r = h.state().views[i].page_screen_rect(0).expect("on screen");
    let at = |x: f32, y: f32| egui::pos2(r.left() + x / 200.0 * r.width(), r.top() + (300.0 - y) / 300.0 * r.height());
    // Snapshot of the text line.
    assert!(h.execute("edit.snapshot"));
    drag(&mut h, at(15.0, 175.0), at(180.0, 140.0));
    let (w, hgt, px) = h.state().last_snapshot.clone().expect("a snapshot");
    assert!(w > 50 && hgt > 10, "{w} × {hgt}");
    assert!(px.as_chunks::<4>().0.iter().any(|p| p[0] < 100), "the text is in it");
}

/// Print a selected area: the area Snapshot copied stays outlined with a small menu under it;
/// Print area… opens Print on just that area (Fit to paper), and Save as image… writes a PNG.
#[test]
fn a_snapshot_area_prints_alone_or_saves_as_an_image() {
    use craft::print::ui::HostedPrint;
    use pdfcraft_ui_egui::PrintWhich;
    let dir = std::env::temp_dir().join(format!("pdfcraft-area-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The first pick is Save as image…'s, the second Print's Save as PDF.
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![dir.join("area.png")]), Picked::Paths(vec![dir.join("area.pdf")])]));
    let mut h = harness_on(Arc::clone(&files), &Written::default());
    let i = h.state().active.unwrap();
    let r = h.state().views[i].page_screen_rect(0).expect("on screen");
    let at = |x: f32, y: f32| egui::pos2(r.left() + x / 200.0 * r.width(), r.top() + (300.0 - y) / 300.0 * r.height());
    assert!(h.execute("edit.snapshot"));
    drag(&mut h, at(15.0, 175.0), at(115.0, 125.0));
    h.run_steps(2);
    let (page, area) = h.state().views[i].session.area_pick.expect("the copied area is kept");
    assert_eq!(page, 0);
    assert!(area[2] - area[0] > 90.0 && area[3] - area[1] > 40.0, "{area:?}");
    // Save as image… writes the copied picture as a PNG.
    h.get_by_label("Save as image…").click();
    assert!(crate::support::step_until(&mut h, |_| std::fs::read(dir.join("area.png")).is_ok()), "the PNG is written");
    assert!(std::fs::read(dir.join("area.png")).expect("written").starts_with(b"\x89PNG"));
    // Print area… opens Print on that area alone.
    h.get_by_label("Print area…").click();
    h.run_steps(4);
    assert!(h.state().dialogs.is_open::<HostedPrint>());
    assert_eq!(h.state().print_draft.which, PrintWhich::Area);
    h.get_by_label_contains("Selected area (page 1,");
    let ctx_h = h.ctx.clone();
    let print_id = h.state().dialogs.open_dialogs().last().expect("Print dialog open").id;
    h.state_mut().dialogs.set_json_field(&ctx_h, print_id, "printer", serde_json::Value::Null).unwrap();
    h.run_steps(2);
    h.get_by_label("Save as PDF").click();
    assert!(crate::support::step_until(&mut h, |_| files.file(&dir.join("area.pdf")).is_some()), "the PDF is written");
    h.run_steps(4);
    assert!(!h.state().dialogs.is_open::<HostedPrint>());
    let out = pdfcraft_cos::Document::open(std::sync::Arc::new(files.file(&dir.join("area.pdf")).expect("saved"))).unwrap();
    assert_eq!(pdfcraft_model::pages(&out).len(), 1, "one sheet for the area");
    // The next Print is for pages again.
    assert!(h.execute("print.dialog"));
    h.run_steps(3);
    assert_eq!(h.state().print_draft.which, PrintWhich::All);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    // Another snapshot keeps its area; another tool puts it away.
    drag(&mut h, at(15.0, 175.0), at(115.0, 125.0));
    h.run_steps(2);
    assert!(h.state().views[i].session.area_pick.is_some());
    h.set_option("quick", "select").unwrap();
    h.run_steps(2);
    assert!(h.state().views[i].session.area_pick.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// #5716: what a snapshot holds doesn't depend on how far the page is zoomed out.
#[test]
fn a_snapshot_keeps_its_resolution_when_zoomed_out() {
    let mut h = harness();
    let i = h.state().active.unwrap();
    let ctx_h = h.ctx.clone();
    let mut sizes = Vec::new();
    for zoom in ["25", "100"] {
        h.set_option("zoom", zoom).unwrap();
        h.run_steps(2);
        // The text line of the page, as a marquee would give it.
        sizes.push(h.state_mut().snapshot(&ctx_h, i, 0, [15.0, 125.0, 180.0, 160.0]).expect("a snapshot"));
    }
    assert_eq!(sizes[0], sizes[1], "the same pixels at either zoom");
    let (w, hgt) = sizes[0];
    assert!((w as f32 / hgt as f32 - 165.0 / 35.0).abs() < 0.1, "the area's proportions: {w} × {hgt}");
    let (_, _, px) = h.state().last_snapshot.clone().expect("a snapshot");
    assert!(px.as_chunks::<4>().0.iter().any(|p| p[0] < 100), "the text is in it");

    // Zoomed in past the minimum, a snapshot has every pixel the screen shows, however far.
    let ppp = h.ctx.pixels_per_point();
    for zoom in [400.0_f32, 1600.0] {
        h.set_option("zoom", &zoom.to_string()).unwrap();
        h.run_steps(2);
        let (w, _) = h.state_mut().snapshot(&ctx_h, i, 0, [15.0, 125.0, 180.0, 160.0]).expect("a snapshot");
        let on_screen = (165.0 * zoom / 100.0 * pdfcraft_ui_egui::canvas::PT * ppp).ceil() as u32;
        assert!(w.abs_diff(on_screen) <= 1, "{w} pixels at {zoom}%, {on_screen} on screen");
    }
}

/// #5716: at 300 ppi this page is more than the renderer draws in one tile, which would cut off
/// the side the snapshot was taken for. A 2000 pt square with a black mark in its far corner.
#[test]
fn a_snapshot_of_a_large_page_reaches_its_far_corner() {
    let stream = "0 0 0 rg 1900 0 100 100 re f";
    let pdf = format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 2000 2000] /Contents 4 0 R >> endobj
4 0 obj << /Length {} >> stream
{stream}
endstream endobj
trailer << /Root 1 0 R >>
%%EOF",
        stream.len()
    );
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()), &Written::default());
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "large.pdf", None, pdf.into_bytes()).unwrap();
            app
        }
    });
    h.run_steps(4);
    let i = h.state().active.unwrap();
    let ctx_h = h.ctx.clone();
    let (w, hgt) = h.state_mut().snapshot(&ctx_h, i, 0, [0.0, 0.0, 2000.0, 2000.0]).expect("a snapshot");
    assert!(w <= 4096 && hgt <= 4096 && w == hgt, "{w} × {hgt}");
    let (_, _, px) = h.state().last_snapshot.clone().expect("a snapshot");
    let at = |x: u32, y: u32| px[((y * w + x) * 4) as usize];
    assert!(at(w * 98 / 100, hgt * 98 / 100) < 100, "the mark in the far corner is in it");
    assert!(at(w / 2, hgt / 2) > 200, "and the page around it is white");
}

#[test]
fn fit_visible_zooms_to_the_content_width() {
    let mut h = harness();
    let i = h.state().active.unwrap();
    let before = h.state().views[i].zoom();
    assert!(h.execute("view.fit_visible"));
    for _ in 0..4 {
        h.run_steps(2);
    }
    let v = &h.state().views[i];
    assert!(v.zoom() > before * 1.2, "{before} → {}", v.zoom());
    // The text starts 20 pt in from the page's left; that edge is now near the window's left.
    let r = v.page_screen_rect(v.current()).expect("on screen");
    let ink_left = r.left() + 20.0 / 200.0 * r.width();
    let vp = v.viewport_rect();
    let side = v.spacing.as_ref().expect("laid out").side as f32;
    assert!((ink_left - vp.left() - side).abs() < 12.0, "ink at {ink_left}, viewport {vp:?}, side {side}");
}

#[test]
fn tab_and_window_show_the_document_title_when_asked() {
    use pdfcraft_engine::Edit;
    let mut h = harness();
    h.run_steps(2);
    assert_eq!(h.state().window_title, "b.pdf — PdfCraft");
    {
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, Edit::SetInfo { key: "Title".into(), value: "Quarterly report".into() }).unwrap();
        let mut v = s.session.get(id).unwrap().initial_view();
        v.display_title = true;
        s.session.apply(id, Edit::SetInitialView(Box::new(v))).unwrap();
    }
    h.run_steps(2);
    // The edits are unsaved, so the title says so (#3640).
    assert_eq!(h.state().window_title, "Quarterly report • — PdfCraft");
    tab(&h, "Quarterly report");
}

/// The document tab named `name`, saved or modified (the tab bar adds the modified state to the name).
fn tab<'h>(h: &'h Harness<'static, PdfCraftApp>, name: &str) -> egui_kittest::Node<'h> {
    let modified = format!("{name},");
    let name = name.to_owned();
    h.get_by(move |n| n.role() == egui::accesskit::Role::Tab && n.label().is_some_and(|l| l == name || l.starts_with(&modified)))
}

#[test]
fn the_window_title_marks_unsaved_changes_until_saved() {
    use pdfcraft_engine::Edit;
    // Removed on drop, so a failing assert below doesn't leave it behind.
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("pdfcraft-title-dirty-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    // The Save pick is answered with b.pdf's own name, so the title changes only by the mark.
    let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: dir.0.join("b.pdf"), file_type: None }]));
    let mut h = harness_on(files, &Written::default());
    h.run_steps(2);
    assert_eq!(h.state().window_title, "b.pdf — PdfCraft");
    {
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, Edit::SetInfo { key: "Subject".into(), value: "Budget".into() }).unwrap();
    }
    h.run_steps(2);
    assert_eq!(h.state().window_title, "b.pdf • — PdfCraft", "unsaved changes (#3640)");
    assert!(h.execute("file.save"));
    h.run_steps(2);
    let s = h.state();
    assert!(!s.session.get(s.views[s.active.unwrap()].id).unwrap().dirty);
    assert_eq!(s.window_title, "b.pdf — PdfCraft", "saved");
}

/// #3640: text typed but not yet applied is unsaved work too, as closing the tab says, so the
/// title marks it.
#[test]
fn the_window_title_marks_a_draft_that_is_not_applied_yet() {
    use pdfcraft_ui_egui::fill_sign::TypeBox;
    let mut h = harness();
    h.run_steps(2);
    assert_eq!(h.state().window_title, "b.pdf — PdfCraft");
    let i = h.state().active.unwrap();
    h.state_mut().views[i].session.fill_text = Some(TypeBox {
        page: 0,
        at: [40.0, 200.0],
        text: "Typed".into(),
        size: 10.0,
        color: [0.0; 3],
        border: pdfcraft_ui_egui::fill_sign::TextBorder::NONE,
        focus: false,
    });
    h.run_steps(2);
    let s = h.state();
    assert!(!s.session.get(s.views[i].id).unwrap().dirty, "nothing applied to the document yet");
    assert_eq!(s.window_title, "b.pdf • — PdfCraft");
    assert_eq!(s.page_title, "b.pdf • — PdfCraft");
}

/// #3640: a document that arrives while the window or browser tab is hidden, when eframe runs
/// only `App::logic` and no frame is drawn, still gives the titles its name.
#[test]
fn a_document_opened_while_hidden_names_the_titles() {
    // A deliberate Open whose picker answers with the file's contents, as a browser's does.
    let bytes = pdfcraft_engine::Session::new().create_from_text("Arrived", "Arrived while hidden").unwrap();
    let files = Arc::new(ScriptedFiles::answering([Picked::Contents(vec![("arrived.pdf".into(), bytes.to_vec())])]));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_with_intake(files, &Written::default()).0;
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "a.pdf", None, fixture(5)).unwrap();
            app.open_bytes(&egui::Context::default(), "b.pdf", None, fixture(2)).unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    h.run_steps(2);
    let before = h.state().views.len();
    let ctx = h.ctx.clone();
    assert!(h.state_mut().execute(&ctx, "file.open"));
    let mut frame = eframe::Frame::_new_kittest();
    // The open runs on a worker and is taken in by a later `logic`, as eframe keeps calling it.
    for _ in 0..500 {
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| eframe::App::logic(h.state_mut(), ctx, &mut frame));
        if h.state().views.len() > before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let s = h.state();
    assert_eq!(s.views.len(), before + 1, "the document opened in logic");
    assert_eq!(s.page_title, "arrived.pdf — PdfCraft");
    assert_eq!(s.window_title, "arrived.pdf — PdfCraft");
}

/// #3640: a document that asks to show its own title shows it in the window, but the web page's
/// title, which an embedding host reads to tell which file opened, keeps the file's name.
#[test]
fn the_web_page_title_names_the_file_when_the_document_shows_its_title() {
    use pdfcraft_engine::Edit;
    let mut h = harness();
    {
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, Edit::SetInfo { key: "Title".into(), value: "Budget 2026".into() }).unwrap();
        let mut v = s.session.get(id).unwrap().initial_view();
        v.display_title = true;
        s.session.apply(id, Edit::SetInitialView(Box::new(v))).unwrap();
    }
    h.run_steps(2);
    assert_eq!(h.state().window_title, "Budget 2026 • — PdfCraft");
    assert_eq!(h.state().page_title, "b.pdf • — PdfCraft");
}

#[test]
fn a_placeholder_title_leaves_the_file_name_on_the_tab_and_window() {
    // A browser's "Save as PDF" of a blank page or pop-up titles the document "about:blank"
    // and asks viewers to show the title: the file name says more.
    use pdfcraft_engine::Edit;
    let mut h = harness();
    {
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, Edit::SetInfo { key: "Title".into(), value: "about:blank".into() }).unwrap();
        let mut v = s.session.get(id).unwrap().initial_view();
        v.display_title = true;
        s.session.apply(id, Edit::SetInitialView(Box::new(v))).unwrap();
    }
    h.run_steps(2);
    assert_eq!(h.state().window_title, "b.pdf • — PdfCraft");
    assert!(h.query_by_label_contains("about:blank").is_none());
}

#[test]
fn an_earlier_revision_opens_from_document_properties() {
    use pdfcraft_engine::Edit;
    let mut h = harness();
    {
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, Edit::SetInfo { key: "Title".into(), value: "Second".into() }).unwrap();
        let bytes = s.session.save_bytes(id).unwrap();
        s.open_bytes(&egui::Context::default(), "updated.pdf", None, bytes.to_vec()).unwrap();
    }
    h.run_steps(2);
    open_properties(&mut h, PropsTab::Advanced);
    h.run_steps(2);
    // Let the dialog finish centering before the revision button is clicked.
    h.run_steps(2);
    h.get_by_label("View revision 1").click();
    h.run_steps(3);
    let s = h.state();
    assert!(shown_properties_tab(&h).is_none(), "Document Properties closes: {:?}", s.session.get(s.views[s.active.unwrap()].id).unwrap().name);
    let doc = s.session.get(s.views[s.active.unwrap()].id).unwrap();
    assert_eq!(doc.name, "updated (revision 1).pdf");
    assert_eq!(doc.info_value("Title"), None, "as it was before the update");
    // A repeat reuses the revision tab instead of opening another identical one.
    let views = s.views.len();
    let ids: Vec<_> = h.state().views.iter().map(|v| v.id).collect();
    let original = {
        let s = h.state();
        ids.iter().position(|id| s.session.get(*id).is_some_and(|d| d.name == "updated.pdf")).unwrap()
    };
    h.state_mut().active = Some(original);
    h.state_mut().open_revision(1);
    h.run_steps(1);
    let s = h.state();
    assert_eq!(s.views.len(), views);
    assert!(
        s.views[s.active.unwrap()]
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.kind == pdfcraft_ui_egui::canvas::SnapshotKind::Revision && snap.revision == 1)
    );
    // An unknown revision errors without opening a tab.
    h.state_mut().active = Some(original);
    h.state_mut().open_revision(99);
    h.run_steps(1);
    assert_eq!(h.state().views.len(), views);
    assert!(crate::support::shown_notice(&h).is_some_and(|notice| notice.contains("revision 99")), "unknown revisions error without opening a tab");
    // Another tab over the same original shares the snapshot: b.pdf's first revision is
    // byte-identical to updated.pdf's (incremental saves append), so it reuses the tab.
    let ids: Vec<_> = h.state().views.iter().map(|v| v.id).collect();
    let other = {
        let s = h.state();
        ids.iter().position(|id| s.session.get(*id).is_some_and(|d| d.name == "b.pdf")).unwrap()
    };
    h.state_mut().active = Some(other);
    h.state_mut().open_revision(1);
    h.run_steps(1);
    let s = h.state();
    assert_eq!(s.views.len(), views);
    assert!(
        s.views[s.active.unwrap()]
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.kind == pdfcraft_ui_egui::canvas::SnapshotKind::Revision && snap.revision == 1)
    );
}

#[test]
fn advanced_search_scrolls_long_results_with_the_wheel() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "long.pdf", None, fixture(24)).unwrap();
    let i = h.state().active.unwrap();
    assert!(h.execute("edit.advanced_search"));
    h.run_steps(2);
    h.state_mut().views[i].find.as_mut().unwrap().query = "pages".into();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        h.run_steps(2);
        if h.state().views[i].find.as_ref().is_some_and(|f| f.matches.len() == 24) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(3);
    h.get_by_label("24 instances");
    let row = h.get_by_label_contains("Page 4 pages PAGE").rect();
    let query = h.get_by_label("Whole words only").rect();
    h.event(egui::Event::PointerMoved(row.center()));
    h.run_steps(2);
    for _ in 0..3 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(12);
    }
    assert_eq!(h.get_by_label("Whole words only").rect(), query, "the search options stay in place");
    h.get_by_label_contains("Page 24 pages PAGE").click();
    h.run_steps(3);
    assert_eq!(h.state().views[i].current(), 23, "the last result should be reachable");
}

/// Opens a 24-page document and lists its 24 matches in the Search panel.
fn search_long_document(h: &mut Harness<'static, PdfCraftApp>, name: &str) -> usize {
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, name, None, fixture(24)).unwrap();
    let i = h.state().active.unwrap();
    assert!(h.execute("edit.advanced_search"));
    h.run_steps(2);
    h.state_mut().views[i].find.as_mut().unwrap().query = "pages".into();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        h.run_steps(2);
        if h.state().views[i].find.as_ref().is_some_and(|f| f.matches.len() == 24) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(3);
    i
}

/// Turns the wheel over the result list, far enough to reach either end (down is negative).
fn wheel_results(h: &mut Harness<'static, PdfCraftApp>, by: f32) {
    let options = h.get_by_label("Whole words only").rect();
    h.event(egui::Event::PointerMoved(egui::pos2(options.center().x, 500.0)));
    h.run_steps(2);
    for _ in 0..3 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, by),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(12);
    }
}

/// Whether the result on `page` shows: the list keeps a selected row that is scrolled away, with no height.
fn result_in_view(h: &Harness<'static, PdfCraftApp>, page: usize) -> bool {
    h.query_by_label_contains(&format!("Page {page} pages PAGE")).is_some_and(|row| row.rect().height() > 1.0)
}

#[test]
fn advanced_search_keeps_each_tabs_list_scroll() {
    let mut h = harness();
    let a = search_long_document(&mut h, "a.pdf");
    let b = search_long_document(&mut h, "b.pdf");
    wheel_results(&mut h, -2000.0);
    assert!(!result_in_view(&h, 1), "B's list is at its end");
    h.state_mut().active = Some(a);
    h.run_steps(4);
    assert!(result_in_view(&h, 1), "A's list is where A left it");
    h.state_mut().active = Some(b);
    h.run_steps(4);
    assert!(result_in_view(&h, 24), "B's list is where B left it");
}

#[test]
fn advanced_search_shows_a_new_searchs_current_match() {
    let mut h = harness();
    let i = search_long_document(&mut h, "long.pdf");
    wheel_results(&mut h, -2000.0);
    assert!(!result_in_view(&h, 1), "the list is at its end");
    h.state_mut().views[i].find.as_mut().unwrap().query = "page".into();
    h.run_steps(5);
    assert!(h.state().views[i].find.as_ref().unwrap().matches.len() > 24, "another long result list");
    assert!(h.query_all_by_label_contains("Page 1 pages PAGE").any(|row| row.rect().height() > 1.0), "the new results start in view");
}

#[test]
fn advanced_search_late_results_do_not_move_the_scrolled_list() {
    let mut h = harness();
    let i = search_long_document(&mut h, "long.pdf");
    let find = h.state_mut().views[i].find.as_mut().unwrap();
    let first = find.matches.matches()[0].clone();
    // Page 1 has not been read yet, and the reader picked a result far down.
    find.matches.set_page(first.page, Vec::new());
    h.state_mut().views[i].go_to_match(18);
    h.run_steps(4);
    wheel_results(&mut h, 2000.0);
    assert!(!result_in_view(&h, 20), "the list is at its top");
    // Page 1 arrives: the current match keeps its page and range, at a new index.
    h.state_mut().views[i].find.as_mut().unwrap().matches.set_page(first.page, vec![first.range.clone()]);
    h.run_steps(4);
    assert!(result_in_view(&h, 1) && !result_in_view(&h, 20), "the list stays where the reader left it");
}

#[test]
fn advanced_search_says_when_it_lists_only_the_first_results() {
    let mut h = harness();
    let i = search_long_document(&mut h, "long.pdf");
    let says_so = |h: &Harness<'static, PdfCraftApp>| h.query_all_by_label_contains("instances are listed").next().is_some();
    assert!(!says_so(&h), "every result is listed");
    // Page 1 with more matches than the panel lists.
    let find = h.state_mut().views[i].find.as_mut().unwrap();
    let first = find.matches.matches()[0].clone();
    find.matches.set_page(first.page, vec![first.range; 3000]);
    h.run_steps(4);
    h.get_by_label("3023 instances");
    assert!(says_so(&h), "the panel says its list is cut short");
}

#[test]
fn advanced_search_lists_results_with_context() {
    let mut h = harness();
    let i = h.state().active.unwrap();
    assert!(h.execute("edit.advanced_search"));
    h.run_steps(2);
    h.get_by_label("What word or phrase would you like to search for?");
    let whole = h.get_by_label("Whole words only").rect();
    let case = h.get_by_label("Case-sensitive").rect();
    assert!((whole.center().y - case.center().y).abs() < whole.height() / 2.0, "search options share a row");
    h.state_mut().views[i].find.as_mut().unwrap().query = "pages".into();
    // Background rendering and text extraction can take seconds on a loaded CI runner (FreeBSD VM).
    for _ in 0..3000 {
        h.run_steps(2);
        if h.state().views[i].find.as_ref().is_some_and(|f| f.matches.len() == 2) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(2);
    h.get_by_label("2 instances");
    h.get_by_label("Page 2");
    // A result shows its context; clicking it goes there.
    h.get_by_label_contains("Page 2 pages PAGE").click();
    h.run_steps(3);
    let v = &h.state().views[i];
    assert_eq!((v.find.as_ref().unwrap().matches.current(), v.current()), (Some(1), 1));
    // Closing the panel moves the search to the find bar.
    h.state_mut().choose_right_panel(None);
    h.run_steps(2);
    assert!(!h.state().views[i].find.as_ref().unwrap().in_panel);
}

/// The Search panel heads each page's results with the page's label, as the page box does.
#[test]
fn advanced_search_heads_results_with_page_labels() {
    let mut h = harness();
    let i = h.state().active.unwrap();
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(
        &ctx_h,
        pdfcraft_engine::Edit::NumberPages { from: 0, to: 1, style: pdfcraft_engine::LabelStyle::LowerRoman, prefix: String::new(), first: 1 },
    );
    h.run_steps(2);
    let labels: Vec<String> = {
        let s = h.state();
        s.session.get(s.views[i].id).unwrap().info.pages.iter().map(|p| p.label.clone()).collect()
    };
    assert_eq!(labels, ["i", "ii"]);
    assert!(h.execute("edit.advanced_search"));
    h.run_steps(2);
    h.state_mut().views[i].find.as_mut().unwrap().query = "pages".into();
    // Background rendering and text extraction can take seconds on a loaded CI runner (FreeBSD VM).
    for _ in 0..3000 {
        h.run_steps(2);
        if h.state().views[i].find.as_ref().is_some_and(|f| f.matches.len() == 2) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(2);
    h.get_by_label("2 instances");
    h.get_by_label("Page i");
    h.get_by_label("Page ii");
    for number in ["Page 1", "Page 2"] {
        assert!(h.query_by_label(number).is_none(), "{number}: the label, not the page number");
    }
}

#[test]
fn optimizer_audits_space_usage() {
    let mut h = harness();
    assert!(h.execute("optimize.advanced"));
    h.run_steps(2);
    h.get_by_label("Audit space usage…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Space Audit");
    assert!(
        crate::support::step_until(&mut h, |h| h.query_by_role_and_label(egui::accesskit::Role::ListItem, "Content Streams").is_some()),
        "the measure finished"
    );
    h.get_by_role_and_label(egui::accesskit::Role::ListItem, "Total");
    assert_eq!(h.state().dialogs.open_dialogs().len(), 2, "the audit is open over the optimizer");
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Space Audit").get_by_label("OK").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_dialogs().len(), 1, "back to the optimizer");
}

#[test]
fn audit_space_usage_opens_the_space_audit_on_its_own() {
    // #8993: All tools ▸ Compress a PDF ▸ Audit space usage was still Planned and did nothing.
    let mut h = harness();
    assert!(h.execute("optimize.audit"));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Space Audit");
    assert_eq!(h.state().dialogs.open_dialogs().len(), 1, "the audit opens without the optimizer");
    assert!(
        crate::support::step_until(&mut h, |h| h.query_by_role_and_label(egui::accesskit::Role::ListItem, "Content Streams").is_some()),
        "the measure finished"
    );
    h.get_by_role_and_label(egui::accesskit::Role::ListItem, "Total");
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Space Audit").get_by_label("OK").click();
    h.run_steps(2);
    assert!(h.state().dialogs.open_dialogs().is_empty(), "OK closes it");
}

#[test]
fn the_space_audit_measures_again_when_an_edit_lands_before_the_first_measure_finishes() {
    // #9004 review: the first measure's result is stale after an edit and is dropped; the dialog must not stay on "Measuring…".
    let mut h = harness();
    assert!(h.execute("optimize.audit"));
    {
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    }
    assert!(
        crate::support::step_until(&mut h, |h| h.query_by_role_and_label(egui::accesskit::Role::ListItem, "Content Streams").is_some()),
        "the audit of the edited document arrives"
    );
    assert!(h.query_by_label("Measuring…").is_none());
}

#[test]
fn the_space_audit_never_shows_another_documents_figures() {
    let rows = |h: &Harness<'static, PdfCraftApp>| h.state().space_audit.read().map(|r| r.clone()).unwrap_or_default();
    let mut h = harness();
    assert!(h.execute("optimize.audit"));
    assert!(crate::support::step_until(&mut h, |h| !rows(h).is_empty()), "the first document's audit");
    let first = rows(&h);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Space Audit").get_by_label("OK").click();
    h.run_steps(2);
    // The other document, which has fewer pages.
    let other = 1 - h.state().active.unwrap();
    h.state_mut().active = Some(other);
    h.run_steps(2);
    assert!(h.execute("optimize.audit"));
    let id = h.state().views[other].id;
    let expected = h.state().session.get(id).unwrap().space_audit_job().run();
    assert_ne!(expected, first, "the fixture distinguishes the two documents");
    let current = rows(&h);
    assert!(current.is_empty() || current == expected, "reopening may reuse only the active document's completed measurement");
    h.run_steps(1);
    if rows(&h).is_empty() {
        h.get_by_label("Measuring…");
    }
    assert!(crate::support::step_until(&mut h, |h| !rows(h).is_empty()), "the other document's audit");
    assert_ne!(rows(&h), first, "the audit is the active document's");
    // The rows can arrive after a frame is drawn and before the check above reads them, so that frame may still say
    // "Measuring…": wait for the frame that shows them (#10110).
    assert!(
        crate::support::step_until(&mut h, |h| h.query_by_role_and_label(egui::accesskit::Role::ListItem, "Content Streams").is_some()),
        "the dialog shows the other document's audit"
    );
    assert!(h.query_by_label("Measuring…").is_none());
}

#[test]
fn each_document_keeps_its_own_scroll_position() {
    // #189: every document's page view shared one scroll position, so switching tabs showed a
    // document at wherever the other one had been scrolled to (usually back at the top).
    use pdfcraft_ui_egui::canvas::Fit;
    let mut h = harness();
    for v in &mut h.state_mut().views {
        v.view.fit = Fit::Width;
    }
    let show = |h: &mut Harness<'static, PdfCraftApp>, i: usize| {
        h.state_mut().active = Some(i);
        h.run_steps(4);
        h.state().views[i].current()
    };
    show(&mut h, 0);
    h.state_mut().views[0].view.go_to(3);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 3, "a.pdf scrolled to page 4");
    // b.pdf opens where it was (the top), and is scrolled to its own last page.
    assert_eq!(show(&mut h, 1), 0);
    h.state_mut().views[1].view.go_to(1);
    h.run_steps(4);
    assert_eq!(h.state().views[1].current(), 1);
    // Back to a.pdf: still on page 4, and b.pdf still on page 2.
    assert_eq!(show(&mut h, 0), 3);
    assert_eq!(show(&mut h, 1), 1);
}

#[test]
fn a_new_document_opens_at_the_top_after_a_relaunch() {
    // eframe saves egui's memory, scroll offsets included, with the settings and restores it at
    // the next launch, where document ids start again at 1: the first document opened then
    // started at the offset the previous session's first document was left at.
    use pdfcraft_ui_egui::canvas::Fit;
    let mut h = harness();
    for v in &mut h.state_mut().views {
        v.view.fit = Fit::Width;
    }
    h.state_mut().active = Some(0);
    h.run_steps(4);
    h.state_mut().views[0].view.go_to(3);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 3, "a.pdf scrolled to page 4");
    // Quit: eframe writes egui's memory to app.ron, as below, and reads it back at the next launch.
    #[derive(Default)]
    struct Settings(std::collections::HashMap<String, String>);
    impl eframe::Storage for Settings {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }
    let mut settings = Settings::default();
    h.ctx.memory(|m| eframe::set_value(&mut settings, "egui", m));
    let memory: egui::Memory = eframe::get_value(&settings, "egui").expect("egui's memory round-trips");
    // Next launch: a document never seen before, which gets a.pdf's old id.
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        // eframe restores the memory before it calls the app's creator, which installs the runtime.
        cc.egui_ctx.memory_mut(|m| *m = memory);
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "c.pdf", None, fixture(5)).unwrap();
            app.views[0].view.fit = Fit::Width;
            app
        }
    });
    h.run_steps(4);
    assert_eq!(h.state().views[0].id, pdfcraft_engine::DocId(1));
    assert_eq!(h.state().views[0].current(), 0, "c.pdf opens on page 1");
    // It is still a scroll position of its own from then on.
    h.state_mut().views[0].view.go_to(2);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 2);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 2, "c.pdf stays on page 3");
}

#[test]
fn arrow_and_page_keys_move_through_a_scrolling_document() {
    // #185: in the continuous (default) and two-page views the arrow keys and Page Down / Up did
    // nothing without ⌘.
    use egui::Key;
    use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.state_mut().views[0].view.fit = Fit::Width;
    h.run_steps(4);
    assert_eq!(h.state().views[0].view.display, PageDisplay::Single);
    assert!(h.state().views[0].continuous(), "the default view scrolls continuously");
    let press = |h: &mut Harness<'static, PdfCraftApp>, key, times: usize| {
        for _ in 0..times {
            h.key_press(key);
            h.run_steps(2);
        }
        h.run_steps(2);
        h.state().views[0].current()
    };
    // → / ← turn pages, as in Acrobat
    assert_eq!(press(&mut h, Key::ArrowRight, 2), 2);
    assert_eq!(press(&mut h, Key::ArrowLeft, 1), 1);
    assert_eq!(press(&mut h, Key::ArrowLeft, 1), 0);
    // ↓ scrolls a line at a time, Page Down a screen: count the presses that reach page 2
    let presses = |h: &mut Harness<'static, PdfCraftApp>, key| {
        let mut n = 0;
        while h.state().views[0].current() == 0 {
            press(h, key, 1);
            n += 1;
            assert!(n < 500, "{key:?} never reached page 2");
        }
        n
    };
    let lines = presses(&mut h, Key::ArrowDown);
    assert_eq!(press(&mut h, Key::ArrowUp, lines + 1), 0);
    let screens = presses(&mut h, Key::PageDown);
    assert_eq!(press(&mut h, Key::PageUp, screens + 1), 0);
    assert!(screens >= 2 && lines > 2 * screens, "a fit-width page: {lines} lines, {screens} screens");
    // two-page view: → moves a spread
    h.state_mut().views[0].view.display = PageDisplay::TwoUp;
    h.run_steps(4);
    assert_eq!(press(&mut h, Key::ArrowRight, 1), 2);
    // single-page view keeps Page Down for the next page
    h.state_mut().views[0].view.display = PageDisplay::Single;
    h.state_mut().views[0].view.continuous = false;
    h.run_steps(4);
    assert_eq!(press(&mut h, Key::PageDown, 1), 3);
}

#[test]
fn up_and_down_turn_pages_in_single_page_view() {
    // #273: in single-page view ↓ / ↑ only scrolled, so on a page that fits (or once scrolled to
    // the end) they did nothing, while the wheel turned the page there.
    use egui::Key;
    use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.state_mut().views[0].view.display = PageDisplay::Single;
    h.state_mut().views[0].view.continuous = false;
    h.state_mut().views[0].view.fit = Fit::Page;
    h.run_steps(4);
    let press = |h: &mut Harness<'static, PdfCraftApp>, key, times: usize| {
        for _ in 0..times {
            h.key_press(key);
            h.run_steps(2);
        }
        h.run_steps(2);
        h.state().views[0].current()
    };
    // A page that fits: each press turns one page.
    assert_eq!(press(&mut h, Key::ArrowDown, 1), 1);
    assert_eq!(press(&mut h, Key::ArrowDown, 1), 2);
    assert_eq!(press(&mut h, Key::ArrowUp, 1), 1);
    assert_eq!(press(&mut h, Key::ArrowUp, 1), 0);
    assert_eq!(press(&mut h, Key::ArrowUp, 1), 0, "nothing before the first page");
    // A page taller than the window scrolls first, then turns at its bottom.
    h.state_mut().views[0].view.fit = Fit::Width;
    h.run_steps(4);
    let mut lines = 0;
    while press(&mut h, Key::ArrowDown, 1) == 0 {
        lines += 1;
        assert!(lines < 500, "↓ never reached page 2");
    }
    assert!(lines > 2, "↓ scrolled through page 1 before turning ({lines} lines)");
    // ↑ at the top of page 2 goes back to the bottom of page 1, then scrolls up it.
    assert_eq!(press(&mut h, Key::ArrowUp, 1), 0);
    assert_eq!(press(&mut h, Key::ArrowDown, 1), 1, "back at the bottom of page 1");
    assert_eq!(press(&mut h, Key::ArrowUp, 2), 0);
    assert_eq!(press(&mut h, Key::ArrowDown, 1), 0, "scrolled up from the bottom of page 1");
}

#[test]
fn left_and_right_scroll_a_page_wider_than_the_window_before_turning_it() {
    // A plan zoomed in: → / ← turned the page (#185) and so never showed its other side; the
    // view moved sideways only by the scroll bar, the wheel or the Hand.
    use egui::{Key, Modifiers};
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::None;
    h.state_mut().views[0].view.zoom = 12.0;
    h.run_steps(6);
    let press = |h: &mut Harness<'static, PdfCraftApp>, modifiers, key| {
        h.key_press_modifiers(modifiers, key);
        h.run_steps(4);
        let v = &h.state().views[0];
        (v.current(), v.page_screen_rect(v.current()).map(|r| r.left()))
    };
    let start = h.state().views[0].page_screen_rect(0).map(|r| r.left()).expect("on screen");
    let (page, left) = press(&mut h, Modifiers::NONE, Key::ArrowRight);
    assert_eq!(page, 0, "→ scrolls the wide page rather than turning it");
    assert!(left.is_some_and(|l| l < start - 10.0), "the page moved left: {left:?} from {start}");
    // At its right edge the next → turns the page.
    let mut n = 1;
    while press(&mut h, Modifiers::NONE, Key::ArrowRight).0 == 0 {
        n += 1;
        assert!(n < 500, "→ never reached the right edge");
    }
    assert!(n > 3, "→ scrolled across page 1 before turning ({n} presses)");
    assert_eq!(h.state().views[0].current(), 1);
    // Page 2 starts at its left edge, as reading on across: → scrolls it rather than turning
    // again at once.
    let shown = |h: &Harness<'static, PdfCraftApp>, page: usize| {
        let v = &h.state().views[0];
        (v.page_screen_rect(page).expect("on screen"), v.viewport_rect())
    };
    let (r, view) = shown(&h, 1);
    assert!(r.left() >= view.left() && r.right() > view.right(), "page 2 from its left edge: {r:?} in {view:?}");
    assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowRight).0, 1, "→ scrolls page 2 from its left edge");
    // ← goes back to that edge and turns back: page 1 comes at its right edge, so the next ← scrolls it.
    let mut n = 1;
    while press(&mut h, Modifiers::NONE, Key::ArrowLeft).0 == 1 {
        n += 1;
        assert!(n < 50, "← never turned back from page 2");
    }
    assert_eq!(h.state().views[0].current(), 0);
    let (r, view) = shown(&h, 0);
    assert!(r.right() <= view.right() && r.left() < view.left(), "page 1 from its right edge: {r:?} in {view:?}");
    assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowLeft).0, 0, "← scrolls page 1 from its right edge");
    // ⌘→ turns at once.
    assert_eq!(press(&mut h, Modifiers::COMMAND, Key::ArrowRight).0, 1, "⌘→ turns the page at once");
    assert_eq!(press(&mut h, Modifiers::COMMAND, Key::ArrowRight).0, 2);
    // A page that fits across: → turns pages as before.
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::Width;
    h.run_steps(6);
    assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowRight).0, 3);
}

/// Continuous view with pages of different widths: the content is as wide as the widest page, but
/// on a narrow page that shows whole → turns the page; on the wide one it scrolls first.
#[test]
fn left_and_right_follow_the_current_pages_width_in_continuous_view() {
    use egui::Key;
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "mixed.pdf", None, sized_fixture(&[(200, 1200), (3000, 1200), (200, 1200)])).unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    h.state_mut().active = Some(0);
    assert!(h.state().views[0].continuous());
    // Each page taller than the window, so one is the current page.
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::None;
    h.state_mut().views[0].view.zoom = 1.0;
    h.run_steps(6);
    h.state_mut().views[0].go_to_page(0);
    h.run_steps(6);
    let press = |h: &mut Harness<'static, PdfCraftApp>| {
        h.key_press(Key::ArrowRight);
        h.run_steps(4);
        let v = &h.state().views[0];
        (v.current(), v.page_screen_rect(1).map(|r| r.left()))
    };
    assert_eq!(h.state().views[0].current(), 0);
    let (page, start) = press(&mut h);
    assert_eq!(page, 1, "→ on the narrow page shown whole turns it");
    let (page, left) = press(&mut h);
    assert_eq!(page, 1, "→ on the wide page scrolls it");
    assert!(left.zip(start).is_some_and(|(l, s)| l < s - 10.0), "the wide page moved left: {left:?} from {start:?}");
}

/// A zoomed two-page spread scrolled so its first page ends inside the window and the second is
/// still wholly to the right of it: → scrolls on to the second page rather than turning the
/// spread. (Read from the pages on screen alone, the spread seemed to end with its first page.)
#[test]
fn right_scrolls_to_a_spreads_second_page_off_screen_before_turning() {
    use egui::Key;
    // The page gap (points on screen).
    const GAP: f32 = 14.0;
    let build = |zoom: f32| {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            {
                let mut app = crate::control::new_app();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "spread.pdf", None, sized_fixture(&[(600, 800); 4])).unwrap();
                app.set_option(&egui::Context::default(), "layout", "two-page").unwrap();
                // Before the first layout: zoomed about the content's top left, scrolled to it.
                app.views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::None;
                app.views[0].view.zoom = f64::from(zoom);
                app
            }
        });
        crate::support::settle(&mut h);
        h.state_mut().active = Some(0);
        h.run_steps(4);
        h
    };
    let shown =
        |h: &Harness<'static, PdfCraftApp>| (h.state().views[0].viewport_rect(), h.state().views[0].page_screen_rect(0).expect("page 1 on screen"));
    // Zoom until page 1's right edge sits half a gap inside the window's.
    let mut zoom = 2.0;
    let mut h = build(zoom);
    for _ in 0..3 {
        let (inner, first) = shown(&h);
        zoom *= (inner.right() - GAP / 2.0 - first.left()) / first.width();
        h = build(zoom);
    }
    let (inner, first) = shown(&h);
    assert!(first.right() <= inner.right() && first.right() + GAP > inner.right(), "the spread's gap at the window's edge: {first:?} in {inner:?}");
    assert!(h.state().views[0].page_screen_rect(1).is_none(), "its second page off screen");
    assert!(h.state().views[0].view.display == pdfcraft_ui_egui::canvas::PageDisplay::TwoUp && !h.state().views[0].continuous());
    h.key_press(Key::ArrowRight);
    h.run_steps(4);
    let v = &h.state().views[0];
    assert!(v.current() < 2, "→ doesn't turn the spread: page {}", v.current() + 1);
    assert!(v.page_screen_rect(1).is_some(), "it scrolls the second page into view");
}

#[test]
fn v_h_and_space_pick_the_quick_tools() {
    // The toolbar's tooltips promise "Select (V)" and "Hand (H)", but the keys did nothing.
    use egui::{Key, Modifiers};
    use pdfcraft_ui_egui::QuickTool;
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    let press = |h: &mut Harness<'static, PdfCraftApp>, key| {
        h.key_press(key);
        h.run_steps(2);
        h.state().quick_tool
    };
    assert_eq!(press(&mut h, Key::H), QuickTool::Hand);
    assert_eq!(press(&mut h, Key::V), QuickTool::Select);
    // V leaves any other tool too, as the toolbar button does.
    h.state_mut().quick_tool = QuickTool::Crop;
    assert_eq!(press(&mut h, Key::V), QuickTool::Select);
    // Holding Space pans with the Hand for as long as it is held (the tool host's momentary Hand), then gives the
    // tool back: a drag while it is held moves the page, as the Hand's does, and draws no crop box.
    h.state_mut().quick_tool = QuickTool::Crop;
    h.key_down(Key::Space);
    h.run_steps(4);
    let top = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].page_screen_rect(0).map(|r| r.top());
    let before = top(&h);
    let from = h.state().views[0].viewport_rect().center();
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    h.hover_at(from - egui::vec2(0.0, 120.0));
    h.run_steps(1);
    h.drop_at(from - egui::vec2(0.0, 120.0));
    h.run_steps(2);
    assert!(before.zip(top(&h)).is_some_and(|(b, a)| a < b - 60.0), "Space held: the drag pans ({before:?} -> {:?})", top(&h));
    assert_eq!(h.state().quick_tool, QuickTool::Crop, "the tool waits under the held Space");
    h.key_up(Key::Space);
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Crop, "Space released");
    // With a modifier the letters are someone else's shortcut.
    h.key_press_modifiers(Modifiers::SHIFT, Key::H);
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Crop);
    // They are letters to a text field: typing in the find bar keeps the tool.
    h.state_mut().quick_tool = QuickTool::Select;
    h.state_mut().views[0].open_find();
    h.run_steps(4);
    assert_eq!(press(&mut h, Key::H), QuickTool::Select, "typing H in the find bar");
    h.key_down(Key::Space);
    h.run_steps(2);
    h.key_up(Key::Space);
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "typing a space in the find bar");
}

/// Like [`fixture`], with each page's size given.
fn sized_fixture(sizes: &[(u32, u32)]) -> Vec<u8> {
    let n = sizes.len();
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for (i, (w, h)) in sizes.iter().enumerate() {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * i
        ));
        let body = format!("BT /F1 18 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn page_down_steps_every_spread_when_several_fit_on_screen() {
    // #188: in two-page view with a cover page, ⌘Page Down skipped spreads (or stuck) once more
    // than one spread fit on screen: the current page was whichever wholly visible page rounding
    // made "most visible", so the next step started from the wrong spread.
    use egui::{Key, Modifiers};
    use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};
    // a printed book: portrait cover and back, landscape two-page spreads between
    let mut sizes = vec![(200, 300)];
    sizes.extend([(400, 300); 10]);
    sizes.push((200, 300));
    for fit in [Fit::Width, Fit::Page, Fit::Height] {
        let bytes = sized_fixture(&sizes);
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            {
                let mut app = crate::control::new_app();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "book.pdf", None, bytes).unwrap();
                app
            }
        });
        h.run_steps(6);
        h.state_mut().active = Some(0);
        let v = &mut h.state_mut().views[0];
        (v.view.fit, v.view.display, v.view.cover) = (fit, PageDisplay::TwoUp, true);
        h.run_steps(6);
        let mut step = |key| {
            h.key_press_modifiers(Modifiers::COMMAND, key);
            h.run_steps(4);
            h.state().views[0].current()
        };
        let down: Vec<usize> = (0..6).map(|_| step(Key::PageDown)).collect();
        assert_eq!(down, [1, 3, 5, 7, 9, 11], "{fit:?}: cover, five spreads, back cover");
        let up: Vec<usize> = (0..6).map(|_| step(Key::PageUp)).collect();
        assert_eq!(up, [9, 7, 5, 3, 1, 0], "{fit:?}");
    }
}

/// Open `sizes` in Fit width, continuous, with the Pages panel showing.
fn pages_panel_harness(sizes: &[(u32, u32)]) -> Harness<'static, PdfCraftApp> {
    let bytes = sized_fixture(sizes);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "cheques.pdf", None, bytes).unwrap();
            app.choose_right_panel(Some(pdfcraft_ui_egui::RightPanel::Pages));
            app
        }
    });
    h.run_steps(6);
    h.state_mut().active = Some(0);
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::Width;
    h.run_steps(6);
    h
}

/// A thumbnail in the Pages panel (the panel lists pages as "Page n" buttons).
fn thumbnail(h: &Harness<'static, PdfCraftApp>, label: &str) -> egui::Pos2 {
    h.get_all_by_label(label).find(is_thumbnail).expect("the Pages panel thumbnail").rect().center()
}

/// Whether `node` is a thumbnail of the Pages panel: the panel lists its pages as list items.
fn is_thumbnail(node: &egui_kittest::Node<'_>) -> bool {
    use egui_kittest::kittest::NodeT;
    node.accesskit_node().role() == egui::accesskit::Role::ListItem
}

/// Press and release `button` at `at`.
fn press(h: &mut Harness<'static, PdfCraftApp>, at: egui::Pos2, button: egui::PointerButton) {
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button, pressed: false, modifiers: Default::default() });
}

#[test]
fn a_short_page_gone_to_from_the_pages_panel_stays_current() {
    // A short page (a cheque) above a tall one: going to it scrolls it to the top, where the tall
    // page below shows more of itself. The current page, and the Pages panel's highlight, moved
    // to the tall page.
    let mut h = pages_panel_harness(&[(600, 250), (600, 1800), (600, 250), (600, 1800)]);
    for page in [1, 0, 2] {
        let at = thumbnail(&h, &format!("Page {}", page + 1));
        press(&mut h, at, egui::PointerButton::Primary);
        h.run_steps(6);
        assert_eq!(h.state().views[0].current(), page, "clicked page {}", page + 1);
    }
}

#[test]
fn pages_panel_thumbnails_have_a_context_menu() {
    // Landscape thumbnails leave the third page in view at comfortable density.
    let mut h = pages_panel_harness(&[(300, 200); 4]);
    assert!(in_panel_view(&h, thumbnail_rect(&h, 3)), "page 3 is reachable before right-clicking it");
    let at = thumbnail(&h, "Page 3");
    press(&mut h, at, egui::PointerButton::Secondary);
    h.run_steps(2);
    // The page right-clicked becomes the selection the menu acts on.
    assert_eq!(h.state().views[0].target_pages(), vec![2]);
    for item in ["Extract pages", "Split document…", "Cut", "Paste after"] {
        h.get_by_label(item);
    }
    h.get_by_label("Copy").click();
    h.run_steps(3);
    assert_eq!(h.state().page_clipboard.as_ref().map(|c| c.pages.clone()), Some(vec![2]));
}

/// Where the Pages panel draws page `n`'s thumbnail.
fn thumbnail_rect(h: &Harness<'static, PdfCraftApp>, n: usize) -> egui::Rect {
    h.get_all_by_label(&format!("Page {n}")).find(is_thumbnail).expect("the Pages panel thumbnail").rect()
}

/// Whether `r` lies wholly in the part of the Pages panel in view.
fn in_panel_view(h: &Harness<'static, PdfCraftApp>, r: egui::Rect) -> bool {
    h.state().views[0].pages_panel.expect("the Pages panel is shown").contains_rect(r)
}

/// Whether page `n`'s thumbnail is wholly in the Pages panel's view. The panel builds only the thumbnails near its
/// view, so one it has not built is out of sight. The platform reports a node the view cuts off down to the view's
/// edge (none at all for one scrolled wholly out), so a thumbnail shorter than the tallest one built is cut off.
fn thumbnail_in_view(h: &Harness<'static, PdfCraftApp>, n: usize) -> bool {
    let tallest = h.query_all_by_role(egui::accesskit::Role::ListItem).map(|node| node.rect().height()).fold(0.0, f32::max);
    h.query_all_by_label(&format!("Page {n}"))
        .find(is_thumbnail)
        .is_some_and(|node| in_panel_view(h, node.rect()) && node.rect().height() >= tallest - 0.5)
}

#[test]
fn pages_panel_thumbnail_size_controls_show_more_pages_and_keep_the_selection() {
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    h.state_mut().views[0].select_pages(&[0, 1]);
    h.run_steps(2);
    let usual = thumbnail_rect(&h, 1).width();
    let zoom = h.state().views[0].zoom();
    let visible = |h: &Harness<'static, PdfCraftApp>| (1..=30).filter(|n| thumbnail_in_view(h, *n)).count();
    let before = visible(&h);
    h.get_by_label("Smaller Thumbnails").click();
    h.run_steps(4);
    assert!(thumbnail_rect(&h, 1).width() < usual);
    assert!(visible(&h) > before, "smaller thumbnails show more complete pages");
    assert_eq!(h.state().views[0].target_pages(), vec![0, 1]);
    assert_eq!(h.state().views[0].current(), 0);
    assert_eq!(h.state().views[0].zoom(), zoom, "only the thumbnails are resized");
    assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty);
    if let Ok(dir) = std::env::var("PDFCRAFT_THUMBNAIL_SHOTS") {
        let _gpu = crate::gpu();
        h.render().unwrap().save(format!("{dir}/small.png")).unwrap();
    }
    h.get_by_label("Larger Thumbnails").click();
    h.run_steps(4);
    assert!((thumbnail_rect(&h, 1).width() - usual).abs() < 0.1);
    h.get_by_label("Larger Thumbnails").click();
    h.run_steps(4);
    assert!(thumbnail_rect(&h, 1).width() > usual);
    assert_eq!(h.state().views[0].target_pages(), vec![0, 1]);
    if let Ok(dir) = std::env::var("PDFCRAFT_THUMBNAIL_SHOTS") {
        let _gpu = crate::gpu();
        h.render().unwrap().save(format!("{dir}/large.png")).unwrap();
        h.set_option("theme", "dark").unwrap();
        h.run_steps(4);
        h.render().unwrap().save(format!("{dir}/large-dark.png")).unwrap();
    }
}

#[test]
fn pages_panel_thumbnail_zoom_is_bounded_independent_and_survives_reload() {
    let mut h = pages_panel_harness(&[(200, 300); 6]);
    let usual = thumbnail_rect(&h, 1).width();
    let zoom = h.state().views[0].zoom();
    h.set_option("grid-zoom", "200").unwrap();
    h.set_option("thumbnail-zoom", "50%").unwrap();
    h.run_steps(4);
    let small = thumbnail_rect(&h, 1).width();
    assert!(small < usual);
    for invalid in ["0", "49", "151", "NaN", "inf", "nope"] {
        assert!(h.set_option("thumbnail-zoom", invalid).is_err(), "reject {invalid}");
    }
    h.run_steps(3);
    assert_eq!(thumbnail_rect(&h, 1).width(), small);
    assert_eq!(h.state().organize_zoom, 2.0);
    assert_eq!(h.state().views[0].zoom(), zoom);
    let info = h.state().session.get(h.state().views[0].id).unwrap().info.clone();
    let ctx_h = h.ctx.clone();
    h.state_mut().views[0].document_replaced(&ctx_h, &info);
    h.run_steps(4);
    assert_eq!(thumbnail_rect(&h, 1).width(), small, "file reload keeps the chosen thumbnail size");
    h.state_mut().views[0].set_thumbnail_zoom(f32::NAN);
    assert_eq!(h.state().views[0].thumbnail_zoom(), 0.5);
    h.state_mut().views[0].set_thumbnail_zoom(f32::MAX);
    assert_eq!(h.state().views[0].thumbnail_zoom(), 1.5);
    assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty);
    let mut empty = crate::control::new_app();
    assert!(empty.set_option(&egui::Context::default(), "thumbnail-zoom", "100").is_err());
}

#[test]
fn pages_panel_thumbnail_zoom_keeps_a_far_current_page_visible() {
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    h.state_mut().views[0].go_to_page(24);
    h.run_steps(4);
    for size in ["50", "150", "80", "100"] {
        h.set_option("thumbnail-zoom", size).unwrap();
        h.run_steps(4);
        assert!(in_panel_view(&h, thumbnail_rect(&h, 25)), "page 25 stays visible at {size}%");
        assert_eq!(h.state().views[0].current(), 24);
        h.get_by_label("Smaller Thumbnails");
        h.get_by_label("Larger Thumbnails");
    }
}

/// #2781: as in Acrobat, going to a page whose thumbnail is out of sight scrolls the Pages
/// panel to show it.
#[test]
fn going_to_a_far_page_scrolls_its_thumbnail_into_view() {
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    assert!(!thumbnail_in_view(&h, 25), "page 25 starts out of sight");
    h.state_mut().views[0].go_to_page(24);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 24);
    assert!(in_panel_view(&h, thumbnail_rect(&h, 25)), "page 25's thumbnail is shown");
}

/// #10791: the Pages panel opened at page 1, or wherever it was last scrolled to, whatever page was shown.
#[test]
fn opening_the_pages_panel_shows_the_current_pages_thumbnail() {
    use pdfcraft_ui_egui::RightPanel;
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    for page in [24, 11] {
        h.state_mut().choose_right_panel(None);
        h.run_steps(20);
        h.state_mut().views[0].go_to_page(page);
        h.run_steps(4);
        h.state_mut().choose_right_panel(Some(RightPanel::Pages));
        h.run_steps(20);
        assert_eq!(h.state().views[0].current(), page);
        assert!(thumbnail_in_view(&h, page + 1), "page {}'s thumbnail is in view when the panel opens", page + 1);
    }

    let panel = h.state().views[0].pages_panel.expect("the Pages panel is shown");
    scroll_at(&mut h, panel.center(), 1500.0);
    assert!(!thumbnail_in_view(&h, 12), "the panel stays where it is scrolled to");
    h.state_mut().choose_right_panel(None);
    h.run_steps(20);
    h.state_mut().choose_right_panel(Some(RightPanel::Pages));
    h.run_steps(20);
    assert!(thumbnail_in_view(&h, 12), "page 12's thumbnail is in view when the panel opens again on the same page");
}

/// The Pages panel is open all along, so the document shown next keeps its thumbnails where they were scrolled to.
#[test]
fn closing_a_tab_leaves_the_next_documents_thumbnails_where_they_were() {
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    let panel = h.state().views[0].pages_panel.expect("the Pages panel is shown");
    scroll_at(&mut h, panel.center(), 1500.0);
    assert!(!thumbnail_in_view(&h, 1), "the panel is scrolled away from the current page");
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "second.pdf", None, sized_fixture(&[(200, 300); 3])).unwrap();
    h.run_steps(20);
    assert_eq!(h.state().active, Some(1));
    h.state_mut().request_close_tab(&ctx, 1);
    h.run_steps(20);
    assert_eq!(h.state().active, Some(0));
    assert!(!thumbnail_in_view(&h, 1), "the thumbnails stay where they were scrolled to");
}

/// Scrolls down by `points` with the pointer at `at`.
fn scroll_at(h: &mut Harness<'static, PdfCraftApp>, at: egui::Pos2, points: f32) {
    h.hover_at(at);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -points),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::default(),
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(20);
}

/// #2781: a page whose thumbnail is already in view leaves the panel where it is, rather than
/// centring the thumbnail on every page change.
#[test]
fn going_to_a_page_in_view_leaves_the_pages_panel_still() {
    // Landscape pages, so several thumbnails share the panel.
    let mut h = pages_panel_harness(&[(300, 200); 30]);
    h.state_mut().views[0].go_to_page(14);
    h.run_steps(4);
    let clip = h.state().views[0].pages_panel.expect("the Pages panel is shown");
    // The topmost thumbnail wholly in view, other than the current page's.
    let (n, before) =
        (1..=30).filter(|n| *n != 15 && thumbnail_in_view(&h, *n)).map(|n| (n, thumbnail_rect(&h, n))).next().expect("another thumbnail in view");
    assert!(
        (before.center().y - clip.center().y).abs() > 50.0,
        "page {n} at {before:?} is away from the middle of {clip:?}, where centring would move it"
    );
    h.state_mut().views[0].go_to_page(n - 1);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), n - 1);
    assert_eq!(thumbnail_rect(&h, n), before, "page {n}'s thumbnail stayed put");
}

/// #2781: while the user drags thumbnails, a page change does not pull the panel away from
/// where they are being dropped.
#[test]
fn a_page_change_while_thumbnails_are_dragged_does_not_scroll_the_pages_panel() {
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    let first = thumbnail_rect(&h, 1);
    let at = first.center();
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run_steps(1);
    h.hover_at(at + egui::vec2(0.0, 30.0));
    h.run_steps(2);
    assert!(h.ctx.dragged_id().is_some(), "page 1 is being dragged");
    h.state_mut().views[0].go_to_page(24);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 24);
    assert_eq!(thumbnail_rect(&h, 1), first, "the panel stays put under the drag");
}

/// A view rotation turns the Pages panel's thumbnails too: a quarter turn makes a portrait card landscape.
#[test]
fn rotating_the_view_turns_the_pages_panel_thumbnails() {
    let mut h = pages_panel_harness(&[(200, 300); 3]);
    let before = thumbnail_rect(&h, 1);
    assert!(before.height() > before.width(), "a portrait page makes a portrait card");
    h.execute("view.rotate.cw");
    h.run_steps(4);
    let after = thumbnail_rect(&h, 1);
    assert!(after.width() > after.height(), "the quarter-turned page makes a landscape card");
}

/// Turns the view a quarter `times`, letting the panel settle after each.
fn turn(h: &mut Harness<'static, PdfCraftApp>, times: usize) {
    for _ in 0..times {
        h.execute("view.rotate.cw");
        h.run_steps(4);
    }
}

/// Turning the view changes the card shape; the Pages panel scrolls the current page back into view.
#[test]
fn rotating_the_view_keeps_a_far_current_page_in_view_in_the_pages_panel() {
    let mut h = pages_panel_harness(&[(200, 300); 30]);
    h.state_mut().views[0].go_to_page(24);
    h.run_steps(4);
    assert!(thumbnail_in_view(&h, 25));
    turn(&mut h, 1);
    assert_eq!(h.state().views[0].current(), 24);
    assert!(thumbnail_in_view(&h, 25), "after 90");
    turn(&mut h, 1);
    assert!(thumbnail_in_view(&h, 25), "after 180");
    turn(&mut h, 1);
    assert!(thumbnail_in_view(&h, 25), "after 270");
}

/// #444, #186: a mouse-wheel notch scrolls as far as the scroll speed preference says;
/// trackpad (point) scrolling keeps its own speed. The choice is saved.
#[test]
fn the_scroll_speed_preference_scales_mouse_wheel_notches() {
    use pdfcraft_ui_egui::scroll_speed::ScrollSpeed;
    let scrolled = |speed: ScrollSpeed, unit: egui::MouseWheelUnit, dy: f32| -> f32 {
        let mut h = harness();
        h.state_mut().scroll_speed = speed;
        h.run_steps(2);
        let i = h.state().active.expect("a document is shown");
        let top = |h: &Harness<'static, PdfCraftApp>| h.state().views[i].page_screen_rect(0).expect("page 1 on screen").min.y;
        let before = top(&h);
        h.event(egui::Event::PointerMoved(h.state().views[i].viewport_rect().center()));
        h.event(egui::Event::MouseWheel {
            unit,
            delta: egui::vec2(0.0, -dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        // egui spreads a wheel notch over a few frames.
        h.run_steps(30);
        before - top(&h)
    };
    let line = egui::MouseWheelUnit::Line;
    let normal = scrolled(ScrollSpeed::Normal, line, 1.0);
    assert!((normal - ScrollSpeed::Normal.wheel_line()).abs() < 1.0, "one notch at Normal scrolled {normal}");
    let (slow, fast) = (scrolled(ScrollSpeed::Slow, line, 1.0), scrolled(ScrollSpeed::Fast, line, 1.0));
    assert!((slow * 2.0 - normal).abs() < 1.0 && (fast - normal * 2.0).abs() < 1.0, "slow {slow}, normal {normal}, fast {fast}");
    let point = egui::MouseWheelUnit::Point;
    let (slow_points, fast_points) = (scrolled(ScrollSpeed::Slow, point, 30.0), scrolled(ScrollSpeed::Fast, point, 30.0));
    assert!(slow_points > 0.0, "trackpad: {slow_points}");
    // Linux touchpads (Wayland's raw finger distance) follow the choice (#1904); elsewhere the system's deltas stand.
    if cfg!(target_os = "linux") {
        assert!(fast_points > slow_points * 2.0, "trackpad: slow {slow_points}, fast {fast_points}");
    } else {
        assert!((slow_points - fast_points).abs() < 1.0, "trackpad: slow {slow_points}, fast {fast_points}");
    }
    let mut app = crate::control::new_app();
    app.set_option(&egui::Context::default(), "scroll_speed", "fast").unwrap();
    assert!(app.set_option(&egui::Context::default(), "scroll_speed", "warp").unwrap_err().contains("slow, normal, or fast"));
    let mut again = crate::control::new_app();
    again.apply_settings(&app.settings_snapshot());
    assert_eq!(again.scroll_speed, ScrollSpeed::Fast);
}

#[test]
fn the_invert_middle_drag_preference_is_off_by_default_and_kept_in_the_settings() {
    let mut app = crate::control::new_app();
    assert!(!app.invert_middle_drag, "the middle button keeps its direction unless asked");
    app.set_option(&egui::Context::default(), "invert_middle_drag", "true").unwrap();
    assert!(app.set_option(&egui::Context::default(), "invert_middle_drag", "yes").unwrap_err().contains("true or false"));
    let mut again = crate::control::new_app();
    again.apply_settings(&app.settings_snapshot());
    assert!(again.invert_middle_drag, "turned on, it survives a restart");
    again.set_option(&egui::Context::default(), "invert_middle_drag", "false").unwrap();
    let mut off = crate::control::new_app();
    off.invert_middle_drag = true;
    off.apply_settings(&again.settings_snapshot());
    assert!(!off.invert_middle_drag, "turned off, that is saved too");
}

/// A 40 × 30 picture (one red corner) and a harness showing a PDF of it.
fn picture_harness() -> (image::RgbaImage, Harness<'static, PdfCraftApp>) {
    picture_harness_sized(egui::vec2(1400.0, 900.0))
}

/// [`picture_harness`] in a window of this size.
fn picture_harness_sized(size: egui::Vec2) -> (image::RgbaImage, Harness<'static, PdfCraftApp>) {
    let mut px = image::RgbaImage::from_pixel(40, 30, image::Rgba([10, 200, 30, 255]));
    px.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(px.clone()).write_to(&mut png, image::ImageFormat::Png).unwrap();
    // A picture occupying only 25% of its page is not a scan. Keep the original
    // 40 × 30 pixels, but avoid the automatic OCR Edit would run on a full-page image.
    let mut session = pdfcraft_engine::Session::new();
    let blank = session.create_blank(80.0, 60.0, 1).unwrap();
    let id = session.open("picture-fixture.pdf", None, blank, None).unwrap();
    session
        .apply(
            id,
            pdfcraft_engine::Edit::AddImage {
                page: 0,
                rect: Some([20.0, 15.0, 60.0, 45.0]),
                name: "p.png".into(),
                bytes: Arc::new(png.into_inner()),
            },
        )
        .unwrap();
    let pdf = session.save_bytes(id).unwrap();
    let mut h = Harness::builder().with_size(size).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()), &Written::default());
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "pic.pdf", None, pdf.to_vec()).unwrap();
            app
        }
    });
    h.run_steps(4);
    let doc = h.state().session.get(h.state().active_ids().unwrap().1).unwrap();
    let images = doc.page_images(0);
    assert_eq!(images.len(), 1, "the fixture still has exactly one picture");
    let [x0, y0, x1, y1] = images[0].visible_rect.unwrap_or(images[0].rect);
    let page = &doc.info.pages[0];
    let coverage = ((x1 - x0) * (y1 - y0)).abs() / (f64::from(page.width) * f64::from(page.height));
    assert!((coverage - 0.25).abs() < 0.001, "the fixture must not trigger automatic OCR: {coverage}");
    (px, h)
}

#[test]
fn a_clicked_picture_is_selected_and_copied_in_its_original_format() {
    let (px, mut h) = picture_harness();
    let i = h.state().active.unwrap();
    let at = h.state().views[i].page_screen_rect(0).expect("on screen").center();
    crate::support::pick_page_picture(&mut h, at);
    assert_eq!(h.state().views[i].session.picked_images.first().map(|p| (p.page, p.index)), Some((0, 0)));
    h.event(egui::Event::Copy);
    h.run_steps(2);
    let (name, bytes) = h.state().last_copied_file.clone().expect("the image was copied as a file");
    assert_eq!(name, "pic p1 img1.png");
    let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap().into_rgba8();
    assert_eq!(decoded.into_raw(), px.into_raw(), "lossless, at full size");
    // Escape deselects.
    h.key_press(egui::Key::Escape);
    h.run_steps(1);
    assert!(h.state().views[i].session.picked_images.is_empty());
}

/// A picture picked with the Select tool, then deleted in Edit text & images, leaves no highlight
/// behind on the empty spot where it was.
#[test]
fn a_picked_picture_that_is_deleted_in_edit_mode_loses_its_highlight() {
    let (_, mut h) = picture_harness();
    let i = h.state().active.unwrap();
    let id = h.state().views[i].id;
    let at = h.state().views[i].page_screen_rect(0).expect("on screen").center();
    crate::support::pick_page_picture(&mut h, at);
    assert!(!h.state().views[i].session.picked_images.is_empty(), "picked with the Select tool");
    // Edit text & images: click the picture, delete it with the Delete key.
    assert!(h.execute("edit.edit_text"));
    h.run_steps(2);
    h.hover_at(at);
    h.run_steps(1);
    h.drag_at(at);
    h.run_steps(1);
    h.drop_at(at);
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    // One frame, no more input: the highlight goes at once, it does not wait for a click.
    h.run_steps(1);
    assert!(h.state().session.get(id).unwrap().page_images(0).is_empty(), "the picture is gone");
    assert!(h.state().views[i].session.picked_images.is_empty(), "and so is its highlight");
}

/// The highlight goes in the very edit that removes the picture, not on a later frame: the window
/// only redraws on the next input, so waiting for one leaves the highlight on screen until a click.
#[test]
fn an_edit_clears_the_picked_picture_at_once() {
    let (_, mut h) = picture_harness();
    let i = h.state().active.unwrap();
    let at = h.state().views[i].page_screen_rect(0).expect("on screen").center();
    crate::support::pick_page_picture(&mut h, at);
    assert!(!h.state().views[i].session.picked_images.is_empty(), "picked with the Select tool");
    let delete = pdfcraft_engine::Edit::EditPageImage { page: 0, index: 0, change: pdfcraft_engine::ImageEdit::Delete };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, delete));
    // No frame has run since the edit.
    assert!(h.state().views[i].session.picked_images.is_empty());
}

#[test]
fn right_click_on_a_picture_copies_it_at_full_size() {
    let (px, mut h) = picture_harness();
    let i = h.state().active.unwrap();
    let at = h.state().views[i].page_screen_rect(0).expect("on screen").center();
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
    h.get_by_label("Copy Image").click();
    h.run_steps(2);
    let (w, hgt, rgba) = h.state().last_copied_image.clone().expect("the image was copied");
    assert_eq!((w, hgt), (40, 30));
    assert_eq!(rgba, px.into_raw(), "the image's own pixels, not a rendering of the page");
}

/// #10032: a picture copied as a file is newer than the pages copied before it, so Create ▸ Clipboard doesn't open the
/// pages.
#[test]
fn a_picture_copied_as_a_file_is_newer_than_the_copied_pages() {
    let (_, mut h) = picture_harness();
    assert!(h.execute("page.copy"));
    // The picture is on a document with a name of its own, which names the copied file: no other test writes that file.
    let (ctx, pdf) = (h.ctx.clone(), h.state().session.docs()[0].bytes.to_vec());
    h.state_mut().open_bytes(&ctx, "photo.pdf", None, pdf).unwrap();
    h.run_steps(4);
    let at = h.state().views[1].page_screen_rect(0).expect("on screen").center();
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
    h.get_by_label("Copy Image in Original Format").click();
    h.run_steps(2);
    assert!(h.state().last_copied_file.is_some(), "the picture was copied as a file");
    assert!(h.execute("create.clipboard"));
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 2, "the older pages didn't open");
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("The clipboard has no image or text"));
}

/// A picture drawn through grouped Form artwork with a caption over it (as Word, InDesign and
/// scanners with OCR write them): a deliberate pick still selects it, and ⌘C copies the picture.
#[test]
fn a_picture_inside_form_artwork_under_text_is_selected_and_copied() {
    let stream = |dict: &str, data: &[u8]| {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> /XObject << /Fm1 6 0 R >> >> >>".to_vec(),
        stream("", b"q 180 0 0 280 10 10 cm /Fm1 Do Q BT /F1 40 Tf 15 130 Td (WWWWWWW) Tj ET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Im1 7 0 R >> >>", b"/Im1 Do"),
        stream("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", &[255, 0, 0, 0, 0, 255]),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()), &Written::default());
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, pdf).unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    let i = h.state().active.unwrap();
    let r = h.state().views[i].page_screen_rect(0).expect("on screen");
    // On the caption ("WWWWWWW" at y 130–170 of 300, from x 15).
    let at = egui::pos2(r.left() + 60.0 / 200.0 * r.width(), r.top() + (300.0 - 145.0) / 300.0 * r.height());
    crate::support::pick_page_picture(&mut h, at);
    assert_eq!(h.state().views[i].session.picked_images.first().map(|p| (p.page, p.index)), Some((0, 0)));
    h.event(egui::Event::Copy);
    h.run_steps(2);
    let (name, bytes) = h.state().last_copied_file.clone().expect("the picture was copied");
    assert_eq!(name, "scan p1 img1.png");
    let png = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap().into_rgba8();
    assert_eq!(png.into_raw(), vec![255, 0, 0, 255, 0, 0, 255, 255]);
}

/// A 200×300 page with two 60×60 pictures of one pixel each: red on the left, blue on the right.
fn two_pictures_pdf() -> Vec<u8> {
    two_pictures_pdf_of(0, [1, 1])
}

/// [`two_pictures_pdf`] with a comment of `padding` bytes, to make the file large, and a blue picture of `blue` pixels.
fn two_pictures_pdf_of(padding: usize, blue: [usize; 2]) -> Vec<u8> {
    let stream = |dict: &str, data: &[u8]| {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Im1 5 0 R /Im2 6 0 R >> >> >>".to_vec(),
        stream("", b"q 60 0 0 60 20 200 cm /Im1 Do Q q 60 0 0 60 120 200 cm /Im2 Do Q"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", &[255, 0, 0]),
        stream(
            &format!("/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8", blue[0], blue[1]),
            &[0, 0, 255].repeat(blue[0] * blue[1]),
        ),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    pdf.push(b'%');
    pdf.extend(std::iter::repeat_n(b'x', padding));
    pdf.push(b'\n');
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    pdf
}

/// Selecting multiple pictures with Ctrl/Cmd-click or Shift-click selects them together, toggles
/// individual pictures on repeat modified click, keeps the selection on modified click over empty
/// space, and copies all selected pictures as files on Copy.
#[test]
fn ctrl_and_shift_click_select_and_copy_multiple_pictures() {
    let pdf = two_pictures_pdf();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()), &Written::default());
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "two.pdf", None, pdf).unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    let i = h.state().active.unwrap();
    let r = h.state().views[i].page_screen_rect(0).expect("on screen");
    let pt = |x: f32, y: f32| egui::pos2(r.left() + x / 200.0 * r.width(), r.top() + (300.0 - y) / 300.0 * r.height());
    let click_mod = |h: &mut Harness<'_, PdfCraftApp>, p: egui::Pos2, modifiers: egui::Modifiers| {
        h.hover_at(p);
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers });
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers });
        h.run_steps(4);
    };

    let img1 = pt(50.0, 230.0);
    let img2 = pt(150.0, 230.0);
    let empty = pt(100.0, 80.0);

    // Plain click selects first image; Ctrl/Cmd-click adds second image.
    click_mod(&mut h, img1, egui::Modifiers::NONE);
    assert_eq!(h.state().views[i].session.picked_images.iter().map(|p| (p.page, p.index)).collect::<Vec<_>>(), vec![(0, 0)]);

    click_mod(&mut h, img2, egui::Modifiers::COMMAND);
    assert_eq!(h.state().views[i].session.picked_images.iter().map(|p| (p.page, p.index)).collect::<Vec<_>>(), vec![(0, 0), (0, 1)]);

    // Ctrl-click on empty space keeps the selection.
    click_mod(&mut h, empty, egui::Modifiers::COMMAND);
    assert_eq!(h.state().views[i].session.picked_images.len(), 2);

    // Copy copies both images as files.
    h.event(egui::Event::Copy);
    h.run_steps(2);
    let copied = h.state().last_copied_files.clone();
    assert_eq!(copied.len(), 2);
    assert_eq!(copied[0].0, "two p1 img1.png");
    assert_eq!(copied[1].0, "two p1 img2.png");
    let png1 = image::load_from_memory_with_format(&copied[0].1, image::ImageFormat::Png).unwrap().into_rgba8();
    let png2 = image::load_from_memory_with_format(&copied[1].1, image::ImageFormat::Png).unwrap().into_rgba8();
    assert_eq!(png1.into_raw(), vec![255, 0, 0, 255]);
    assert_eq!(png2.into_raw(), vec![0, 0, 255, 255]);

    // The menu's Copy on one of the selected pictures copies them all.
    let menu_copy = |h: &mut Harness<'_, PdfCraftApp>, p: egui::Pos2| {
        h.hover_at(p);
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
        }
        h.run_steps(2);
        h.get_by_label("Copy").click();
        h.run_steps(3);
    };
    h.state_mut().last_copied_files.clear();
    menu_copy(&mut h, img2);
    assert_eq!(h.state().last_copied_files.len(), 2);

    // Ctrl-click on an already-selected image toggles it off.
    click_mod(&mut h, img1, egui::Modifiers::COMMAND);
    assert_eq!(h.state().views[i].session.picked_images.iter().map(|p| (p.page, p.index)).collect::<Vec<_>>(), vec![(0, 1)]);

    // The menu's Copy on a picture that is not selected copies that picture, not the selected one.
    menu_copy(&mut h, img1);
    assert_eq!(h.state().last_copied_image.clone().map(|(_, _, rgba)| rgba), Some(vec![255, 0, 0, 255]));

    // Shift-click adds the first image back.
    click_mod(&mut h, img1, egui::Modifiers::SHIFT);
    assert_eq!(h.state().views[i].session.picked_images.iter().map(|p| (p.page, p.index)).collect::<Vec<_>>(), vec![(0, 1), (0, 0)]);

    // Escape clears all selected images.
    h.key_press(egui::Key::Escape);
    h.run_steps(1);
    assert!(h.state().views[i].session.picked_images.is_empty());
}

/// The two pictures in an app whose clipboard gives copied files back, as the system's does. `name` names the copied
/// files, so it is each test's own.
fn two_pictures_with_files(name: &'static str) -> Harness<'static, PdfCraftApp> {
    pictures_with_files(name, two_pictures_pdf())
}

/// [`two_pictures_with_files`] over `pdf`.
fn pictures_with_files(name: &'static str, pdf: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let clipboard = craft::platform::clipboard::MemoryClipboard::default();
        let mut app = PdfCraftApp::with_host(crate::support::host(), crate::support::services(clipboard));
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), name, None, pdf).unwrap();
        app
    });
    crate::support::settle(&mut h);
    h
}

/// The middle of the red (0) or the blue (1) picture on screen.
fn picture_centre(h: &Harness<'_, PdfCraftApp>, index: usize) -> egui::Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("on screen");
    let x = [50.0, 150.0][index];
    egui::pos2(r.left() + x / 200.0 * r.width(), r.top() + 70.0 / 300.0 * r.height())
}

fn menu_pick(h: &mut Harness<'_, PdfCraftApp>, at: egui::Pos2, row: &str) {
    h.hover_at(at);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
    }
    h.run_steps(2);
    h.get_by_label(row).click();
    h.run_steps(3);
}

fn image_rects(h: &Harness<'_, PdfCraftApp>) -> Vec<[f64; 4]> {
    let id = h.state().views[0].id;
    h.state().session.get(id).unwrap().page_images(0).iter().map(|i| i.rect).collect()
}

/// Pastes as Linux delivers copied files: their paths come as the paste's text too.
fn paste_files(h: &mut Harness<'_, PdfCraftApp>) {
    h.event(egui::Event::Paste("file:///copied.png".into()));
    h.run_steps(4);
}

/// Copy Image in Original Format on one of the pictures picked together copies them all, and Paste puts them all on
/// the page, apart from each other, in one undo step. A picture that is not picked is copied and pasted alone.
#[test]
fn pictures_copied_together_from_the_menu_paste_together() {
    let mut h = two_pictures_with_files("menu-many.pdf");
    let (red, blue) = (picture_centre(&h, 0), picture_centre(&h, 1));
    crate::support::pick_page_picture(&mut h, red);
    menu_pick(&mut h, blue, "Copy Image in Original Format");
    assert_eq!(h.state().last_copied_files.len(), 1, "the blue picture is not picked");

    crate::support::pick_page_picture(&mut h, blue);
    menu_pick(&mut h, blue, "Copy Image in Original Format");
    assert_eq!(h.state().last_copied_files.len(), 2);

    paste_files(&mut h);
    let rects = image_rects(&h);
    assert_eq!(rects.len(), 4);
    assert_ne!(rects[2], rects[3], "neither hides the other");
    assert!(h.execute("edit.undo"));
    h.run_steps(2);
    assert_eq!(image_rects(&h).len(), 2, "one undo step");

    // Pixels copied since are what Paste takes.
    menu_pick(&mut h, red, "Copy Image");
    h.event(egui::Event::PasteImage(Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::RED))));
    h.run_steps(4);
    assert_eq!(image_rects(&h).len(), 3);
}

/// Pictures selected together in Edit a PDF are copied as files, all of them, while Paste still puts the objects back
/// at their size; pictures copied with the Select tool since are newer than the objects.
#[test]
fn pictures_copied_together_in_edit_mode_are_all_copied_as_files() {
    let mut h = two_pictures_with_files("edit-many.pdf");
    assert!(h.execute("edit.edit_text"));
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(3);
    h.event(egui::Event::Copy);
    h.run_steps(3);
    assert_eq!(h.state().last_copied_files.len(), 2);
    paste_files(&mut h);
    let width = |r: &[f64; 4]| r[2] - r[0];
    let rects = image_rects(&h);
    assert_eq!(rects.len(), 4);
    assert!(rects.iter().all(|r| (width(r) - width(&rects[0])).abs() < 0.01), "objects keep their size: {rects:?}");
    assert!(h.execute("edit.undo"));
    h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::Select;
    h.run_steps(3);

    for index in [0, 1] {
        let at = picture_centre(&h, index);
        crate::support::pick_page_picture(&mut h, at);
    }
    h.event(egui::Event::Copy);
    h.run_steps(3);
    assert!(h.execute("edit.edit_text"));
    h.run_steps(3);
    paste_files(&mut h);
    let rects = image_rects(&h);
    assert_eq!(rects.len(), 4);
    assert!(width(&rects[3]) < width(&rects[0]), "the files, at their own size: {rects:?}");
}

/// Selects both pictures as objects in Edit a PDF and copies them.
fn copy_both_as_objects(h: &mut Harness<'_, PdfCraftApp>) {
    assert!(h.execute("edit.edit_text"));
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(3);
    h.event(egui::Event::Copy);
    h.run_steps(3);
    assert_eq!(h.state().last_copied_files.len(), 2);
}

/// Picks both pictures with the Select tool and copies them.
fn copy_both_picked(h: &mut Harness<'_, PdfCraftApp>) {
    for index in [0, 1] {
        let at = picture_centre(h, index);
        crate::support::pick_page_picture(h, at);
    }
    h.event(egui::Event::Copy);
    h.run_steps(3);
    assert_eq!(h.state().last_copied_files.len(), 2);
}

/// A picture the paste itself brings is newer than the files copied before it, and than the objects copied before them.
#[test]
fn a_delivered_picture_wins_over_copied_files_and_older_objects() {
    let mut h = two_pictures_with_files("delivered.pdf");
    copy_both_as_objects(&mut h);
    h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::Select;
    h.run_steps(3);
    copy_both_picked(&mut h);
    assert!(h.execute("edit.edit_text"));
    h.run_steps(3);
    h.event(egui::Event::PasteImage(Arc::new(egui::ColorImage::filled([5, 5], egui::Color32::GREEN))));
    h.run_steps(4);
    assert_eq!(image_rects(&h).len(), 3, "the delivered picture alone");
}

/// Copied pictures pasted anywhere on a page stay on it, as far apart as in the middle, and none hides another, also when
/// a large one lies over a small one.
#[test]
fn pictures_pasted_near_a_page_edge_do_not_hide_each_other() {
    for (name, blue) in [("corner.pdf", [1, 1]), ("corner-mixed.pdf", [150, 230])] {
        let mut h = pictures_with_files(name, two_pictures_pdf_of(0, blue));
        copy_both_picked(&mut h);
        let mut apart = None;
        for at in [[100.0, 150.0], [190.0, 150.0], [199.0, 1.0], [1.0, 299.0], [1.0, 1.0]] {
            let before = image_rects(&h).len();
            let ctx = h.ctx.clone();
            assert!(h.state_mut().paste_image_at(&ctx, 0, at));
            h.run_steps(3);
            let rects = image_rects(&h);
            let [red, blue] = rects[before..] else { panic!("two pictures: {rects:?}") };
            // From one top-left corner to the other.
            let offset = [blue[0] - red[0], blue[3] - red[3]];
            let middle = *apart.get_or_insert(offset);
            assert!(offset.iter().zip(middle).all(|(a, b)| (a - b).abs() < 0.01), "{name} at {at:?}: {offset:?}, in the middle {middle:?}");
            let covered = red[0] >= blue[0] && red[1] >= blue[1] && red[2] <= blue[2] && red[3] <= blue[3];
            assert!(!covered, "{name} at {at:?}: {red:?} is under {blue:?}");
            for r in [red, blue] {
                assert!(r[0] >= -0.01 && r[1] >= -0.01 && r[2] <= 200.01 && r[3] <= 300.01, "on the page: {r:?}");
            }
        }
    }
}

/// Pasting the same pictures again puts them exactly over the first ones: the new ones are selected all the same.
#[test]
fn pictures_pasted_again_in_the_same_place_are_selected() {
    let mut h = two_pictures_with_files("again.pdf");
    copy_both_picked(&mut h);
    paste_files(&mut h);
    paste_files(&mut h);
    assert_eq!(image_rects(&h).len(), 6);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert_eq!(image_rects(&h).len(), 4, "Delete takes the two just pasted");
}

/// Create ▸ Clipboard takes the pictures copied together in Edit a PDF, a page each.
#[test]
fn create_from_clipboard_takes_pictures_copied_together_in_edit_mode() {
    let mut h = two_pictures_with_files("create-many.pdf");
    copy_both_as_objects(&mut h);
    assert!(h.execute("create.clipboard"));
    h.run_steps(3);
    assert_eq!(h.state().views.len(), 2, "a new document opened");
    let id = h.state().views[1].id;
    assert_eq!(h.state().session.get(id).unwrap().info.pages.len(), 2);
}

/// On a large file a page's pictures are found on a job: a click made meanwhile is kept when the next one adds to it.
#[test]
fn clicks_made_while_the_pictures_are_being_found_all_count() {
    let jobs = Arc::new(craft::host::ManualJobs::new());
    let host = crate::support::host_with(jobs.clone(), Arc::new(ScriptedFiles::new()));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "large.pdf", None, two_pictures_pdf_of(8 * 1024 * 1024, [1, 1])).unwrap();
        app
    });
    for _ in 0..600 {
        jobs.run_all();
        h.run_steps(2);
        if h.state().views[0].page_screen_rect(0).is_some() {
            break;
        }
    }
    for index in [0, 1] {
        let at = picture_centre(&h, index);
        crate::support::pick_page_picture(&mut h, at);
    }
    assert!(h.state().views[0].session.picked_images.is_empty(), "the pictures are not known yet");
    for _ in 0..5 {
        jobs.run_all();
        h.run_steps(2);
    }
    assert_eq!(h.state().views[0].session.picked_images.iter().map(|p| p.index).collect::<Vec<_>>(), vec![0, 1]);
}

/// A picture in Edit text & images, right-clicked so its menu is open (in a tall window, so the
/// whole menu is on screen).
fn picture_menu() -> (image::RgbaImage, Harness<'static, PdfCraftApp>) {
    let (px, mut h) = picture_harness_sized(egui::vec2(1400.0, 1500.0));
    h.set_option("quick", "edit-text").unwrap();
    h.run_steps(3);
    let i = h.state().active.unwrap();
    let at = h.state().views[i].page_screen_rect(0).expect("on screen").center();
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    (px, h)
}

fn picture_count(h: &Harness<'static, PdfCraftApp>) -> usize {
    let s = h.state();
    s.session.get(s.active_ids().unwrap().1).unwrap().page_images(0).len()
}

#[test]
fn the_picture_menu_cuts_a_picture_to_the_clipboard_and_removes_it() {
    let (px, mut h) = picture_menu();
    assert_eq!(picture_count(&h), 1);
    h.get_by_label("Cut Image").click();
    h.run_steps(3);
    let (w, hgt, rgba) = h.state().last_copied_image.clone().expect("the image was copied first");
    assert_eq!((w, hgt), (40, 30));
    assert_eq!(rgba, px.into_raw());
    assert_eq!(picture_count(&h), 0, "then taken off the page");
    let ctx_h = h.ctx.clone();
    h.state_mut().undo(&ctx_h);
    h.run_steps(2);
    assert_eq!(picture_count(&h), 1, "one undo step puts it back");
}

#[test]
fn the_picture_menu_marks_a_picture_for_redaction() {
    let (_, mut h) = picture_menu();
    let marks = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.active_ids().unwrap().1).unwrap().redaction_marks()
    };
    assert_eq!(marks(&h), 0);
    h.get_by_label("Redact Image").click();
    h.run_steps(3);
    assert_eq!(marks(&h), 1);
    assert_eq!(picture_count(&h), 1, "marked, not yet removed: Redact a PDF applies it");
}

#[test]
fn the_picture_menu_opens_link_properties_and_recognize_text_for_the_picture() {
    let (_, mut h) = picture_menu();
    h.get_by_label("Create Link…").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_dialogs().len(), 1, "Link Properties is open");
    h.get_by_label("Go to a page view").click();
    h.run_steps(2);
    h.get_all_by_label("OK").last().expect("Link Properties' OK").click();
    h.run_steps(3);
    let s = h.state();
    let links = s.session.get(s.active_ids().unwrap().1).unwrap().links();
    assert_eq!(links.len(), 1, "the link was made");
    let link = &links[0];
    assert_eq!(link.page, 0);
    assert!(link.rect[2] > link.rect[0] && link.rect[3] > link.rect[1], "over the picture: {:?}", link.rect);

    let (_, mut h) = picture_menu();
    h.get_by_label("Recognize Text…").click();
    h.run_steps(3);
    let dialogs = h.state().dialogs.open_dialogs();
    assert_eq!(dialogs.len(), 1);
    assert!(dialogs[0].id == dialog_id("ocr.recognize"), "the host holds the Recognize Text dialog");
    let d = &h.state().ocr_draft;
    assert_eq!((format!("{:?}", d.pages), d.from, d.to), ("Range".to_string(), 1, 1));
}

/// The menu is longer than the picture is tall, so most items lie outside it: the pointer moving
/// onto them must not close the menu (it used to be drawn only while the pointer was over the
/// picture, so Delete and the items below the page could not be clicked).
#[test]
fn every_item_of_the_picture_menu_can_be_clicked_outside_the_picture() {
    let (_, mut h) = picture_menu();
    let s = h.state();
    let page = s.views[s.active.unwrap()].page_screen_rect(0).expect("on screen");
    let delete = h.get_by_label("Delete").rect();
    assert!(delete.center().y > page.bottom(), "Delete lies below the page: {delete:?} vs {page:?}");
    assert_eq!(picture_count(&h), 1);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert_eq!(picture_count(&h), 0);
}

#[test]
fn mouse_wheel_scrolls_while_selecting_text() {
    let mut h = harness();
    h.set_option("zoom", "200").unwrap();
    h.set_option("left", "closed").unwrap();
    h.set_option("panel", "none").unwrap();
    h.run_steps(8);
    let view = h.state().active.unwrap();
    let page = h.state().views[view].page_screen_rect(0).unwrap();
    let start = egui::pos2(page.left() + page.width() * 0.11, page.top() + page.height() * 0.48);
    let end = start + egui::vec2(100.0, 0.0);
    h.hover_at(start);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    h.hover_at(end);
    h.run_steps(2);
    assert!(h.state().views[view].selected_text().is_some_and(|s| !s.is_empty()), "a text selection is active");
    assert!(h.ctx.dragged_id().is_some(), "the primary drag is still held");
    let before = h.state().views[view].page_screen_rect(0).unwrap().top();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -3.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(20);
    let after = h.state().views[view].page_screen_rect(0).unwrap().top();
    assert!(after < before - 1.0, "wheel should move the page during selection: {before} -> {after}");
    assert!(h.state().views[view].selected_text().is_some_and(|s| !s.is_empty()));
    h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
}
fn selection_wheel_harness() -> (Harness<'static, PdfCraftApp>, usize, egui::Pos2) {
    let mut h = harness();
    h.set_option("zoom", "200").unwrap();
    h.set_option("left", "closed").unwrap();
    h.set_option("panel", "none").unwrap();
    h.run_steps(8);
    let view = h.state().active.unwrap();
    let page = h.state().views[view].page_screen_rect(0).unwrap();
    let start = egui::pos2(page.left() + page.width() * 0.11, page.top() + page.height() * 0.48);
    let end = start + egui::vec2(100.0, 0.0);
    h.hover_at(start);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    h.hover_at(end);
    h.run_steps(2);
    assert!(h.state().views[view].selected_text().is_some_and(|s| !s.is_empty()), "a text selection is active");
    assert!(h.ctx.dragged_id().is_some(), "the primary drag is still held");

    (h, view, end)
}

fn selection_wheel_delta(unit: egui::MouseWheelUnit, amount: f32, held: bool, animated: bool) -> f32 {
    let (mut h, view, end) = selection_wheel_harness();
    h.state_mut().set_motion(if animated { craft::theme::MotionChoice::Full } else { craft::theme::MotionChoice::Off });
    if !held {
        h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    }
    h.run_steps(2);
    let before = h.state().views[view].page_screen_rect(0).unwrap().top();
    h.event(egui::Event::MouseWheel {
        unit,
        delta: egui::vec2(0.0, -amount),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(40);
    before - h.state().views[view].page_screen_rect(0).unwrap().top()
}

#[test]
fn selection_wheel_preserves_normal_distance_and_reduced_motion() {
    for animated in [true, false] {
        let normal = selection_wheel_delta(egui::MouseWheelUnit::Line, 1.0, false, animated);
        let held = selection_wheel_delta(egui::MouseWheelUnit::Line, 1.0, true, animated);
        assert!(normal > 1.0);
        assert!((normal - held).abs() < 1.0, "animated={animated}: released={normal}, held={held}");
    }
    let on = selection_wheel_delta(egui::MouseWheelUnit::Line, 1.0, true, true);
    let off = selection_wheel_delta(egui::MouseWheelUnit::Line, 1.0, true, false);
    assert!((on - off).abs() < 1.0, "on={on}, off={off}");
}

#[test]
fn selection_point_scroll_is_not_applied_twice() {
    for animated in [true, false] {
        let normal = selection_wheel_delta(egui::MouseWheelUnit::Point, 30.0, false, animated);
        let held = selection_wheel_delta(egui::MouseWheelUnit::Point, 30.0, true, animated);
        eprintln!("Point animated={animated}: released={normal}, held={held}");
        assert!(normal > 1.0, "point wheel must scroll: {normal}");
        // The touchpad gain (Linux, #1904) scales the delta once, in the runtime; the held drag must not scale it again.
        let expected = 30.0 * pdfcraft_ui_egui::scroll_speed::ScrollSpeed::default().touchpad_gain();
        assert!((held - expected).abs() < 1.0, "animated={animated}: held precision motion={held}, expected={expected}, normal={normal}");
    }
}

#[test]
fn selection_control_wheel_still_zooms() {
    for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::COMMAND] {
        let (mut h, view, _) = selection_wheel_harness();
        let before = h.state().views[view].page_screen_rect(0).unwrap().width();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(40);
        let after = h.state().views[view].page_screen_rect(0).unwrap().width();
        assert!(after > before + 1.0, "control wheel should zoom: {before} -> {after}");
    }
}

/// A selection drag keeps the wheel until its release, wherever the pointer is: a wheel turned outside the
/// document scrolls it while the button is held, and no longer once it is up.
#[test]
fn selection_wheel_outside_document_scrolls_only_while_the_button_is_held() {
    let (mut h, view, _) = selection_wheel_harness();
    let outside = egui::pos2(1398.0, 2.0);
    h.hover_at(outside);
    h.run_steps(2);
    let wheeled = |h: &mut Harness<'static, PdfCraftApp>| {
        let before = h.state().views[view].page_screen_rect(0).unwrap().top();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(40);
        before - h.state().views[view].page_screen_rect(0).unwrap().top()
    };
    let held = wheeled(&mut h);
    assert!(held > 1.0, "the wheel scrolls the document being selected in: {held}");
    h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    let released = wheeled(&mut h);
    assert!(released.abs() < 1.0, "outside wheel moved document: {released}");
}

#[test]
fn selection_page_wheel_preserves_normal_distance() {
    for animated in [true, false] {
        let normal = selection_wheel_delta(egui::MouseWheelUnit::Page, 0.1, false, animated);
        let held = selection_wheel_delta(egui::MouseWheelUnit::Page, 0.1, true, animated);
        assert!(normal > 1.0);
        assert!((normal - held).abs() < 1.0, "animated={animated}: released={normal}, held={held}");
    }
}

#[test]
fn selection_wheel_does_not_scroll_behind_preferences() {
    let (mut h, view, _) = selection_wheel_harness();
    h.set_option("dialog", "preferences").unwrap();
    h.run_steps(3);
    let before = h.state().views[view].page_screen_rect(0).unwrap().top();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(40);
    let after = h.state().views[view].page_screen_rect(0).unwrap().top();
    assert!((after - before).abs() < 1.0, "modal wheel moved document: {before} -> {after}");
}

#[test]
fn selection_mouse_wheel_resumes_after_point_scrolling() {
    for delay in [1, 16, 40] {
        let (mut h, view, _) = selection_wheel_harness();
        let start = h.state().views[view].page_screen_rect(0).unwrap().top();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -30.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(delay);
        let before = h.state().views[view].page_screen_rect(0).unwrap().top();
        // One Line notch follows this platform's configured speed. A Point tail can
        // still add travel in the one-frame case, so require at least the whole notch.
        let expected = h.state().scroll_speed.wheel_line();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(40);
        let after = h.state().views[view].page_screen_rect(0).unwrap().top();
        eprintln!("Point-to-Line delay={delay}: point={}, line={}", start - before, before - after);
        let travelled = before - after;
        assert!(travelled >= expected - 1.0, "Line input must resume after Point at the configured speed: {travelled} vs {expected}");
        if delay >= 16 {
            assert!((travelled - expected).abs() < 1.0, "settled Line travel must match its configured speed: {travelled} vs {expected}");
        }
    }
}

#[test]
fn page_command_without_selection_acts_on_the_page_pressed() {
    let mut h = harness(); // b.pdf (2 pages) is active
    h.set_option("zoom", "50").unwrap();
    h.run_steps(3);
    // Page 2 was gone to earlier; both pages show whole, so it stays current.
    h.set_option("page", "2").unwrap();
    h.run_steps(5);
    let at = |h: &Harness<'static, PdfCraftApp>, page: usize| {
        let v = &h.state().views[h.state().active.unwrap()];
        v.page_screen_rect(page).expect("page on screen").center()
    };
    let first = at(&h, 0);
    h.event(egui::Event::PointerMoved(first));
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: first, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: first, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    assert_eq!(h.state().views[h.state().active.unwrap()].current(), 0, "the pressed page is the current one");
    h.execute("page.rotate");
    h.run_steps(3);
    let s = h.state();
    let d = s.session.get(s.views[s.active.unwrap()].id).unwrap();
    assert_eq!(d.info.pages.iter().map(|p| p.rotation).collect::<Vec<_>>(), [90, 0]);
}

/// ↓ / ↑ follow the Scroll speed preference as the wheel does (#985): Fast reaches the next page
/// in about half the presses of Normal, and Slow takes about twice as many.
#[test]
fn arrow_keys_follow_the_scroll_speed_preference() {
    use egui::Key;
    let lines_to_page_2 = |speed: &str| {
        let mut h = harness();
        h.state_mut().active = Some(0);
        h.set_option("scroll_speed", speed).unwrap();
        h.run_steps(4);
        let mut n = 0;
        while h.state().views[0].current() == 0 {
            h.key_press(Key::ArrowDown);
            h.run_steps(2);
            n += 1;
            assert!(n < 1000, "↓ never reached page 2 at {speed}");
        }
        n
    };
    let (slow, normal, fast) = (lines_to_page_2("slow"), lines_to_page_2("normal"), lines_to_page_2("fast"));
    assert!(fast * 3 < normal * 2 && normal * 3 < slow * 2, "presses to page 2: slow {slow}, normal {normal}, fast {fast}");
}

/// #2665: next to a very wide page the normal pages sit far to its right, outside the window.
/// Going to one changed the page counter but kept the horizontal scroll, so it stayed out of
/// sight; as in Acrobat, it is brought into view.
#[test]
fn go_to_page_brings_the_page_into_view_horizontally() {
    use pdfcraft_ui_egui::canvas::Fit;
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "wide.pdf", None, sized_fixture(&[(595, 842), (595, 842), (595, 842), (6000, 2000)])).unwrap();
            app.views[0].view.fit = Fit::None;
            app.views[0].view.zoom = 1.0;
            app
        }
    });
    h.run_steps(4);
    assert!(h.state().views[0].page_screen_rect(0).is_none(), "page 1 starts off-screen, right of the window");
    h.state_mut().views[0].go_to_page(2);
    h.run_steps(4);
    let v = &h.state().views[0];
    assert_eq!(v.current(), 2);
    let (r, vp) = (v.page_screen_rect(2).expect("page 3 on screen"), v.viewport_rect());
    assert!(r.left() >= vp.left() && r.right() <= vp.right(), "page 3 at {r:?}, viewport {vp:?}");
}

/// #4614: the accessible window is named like the native one, and follows it when the active
/// document changes, so a screen reader can find the window by its title.
#[test]
fn the_accessible_window_has_the_window_title_as_its_name() {
    use egui_kittest::kittest::NodeT as _;
    let mut h = harness();
    h.run_steps(2);
    let name = |h: &Harness<'static, PdfCraftApp>| h.root().accesskit_node().label().map(|l| l.to_string());
    assert_eq!(name(&h).as_deref(), Some("b.pdf — PdfCraft"));
    {
        use pdfcraft_engine::Edit;
        let s = h.state_mut();
        let id = s.views[s.active.unwrap()].id;
        s.session.apply(id, Edit::SetInfo { key: "Title".into(), value: "Quarterly report".into() }).unwrap();
        let mut v = s.session.get(id).unwrap().initial_view();
        v.display_title = true;
        s.session.apply(id, Edit::SetInitialView(Box::new(v))).unwrap();
    }
    h.run_steps(2);
    // Unsaved, so it carries the window title's mark too (#3640).
    assert_eq!(name(&h).as_deref(), Some("Quarterly report • — PdfCraft"));
    assert_eq!(name(&h), Some(h.state().window_title.clone()));
}

/// View ▸ Show/Hide ▸ Rulers (`view.rulers`, `Ctrl+R` / `⌘R`): toggles the top and left rulers,
/// reports the state through the control channel, reserves `RULER_THICKNESS` so pages are not
/// covered, and restores the full page area when turned off.
#[test]
fn rulers_toggle_reserves_space_and_reports_state() {
    use pdfcraft_ui_egui::canvas::rulers::RULER_THICKNESS;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.attach_control(craft::automation::ControlChannel::new(rx), None);
        app.open_bytes(&egui::Context::default(), "a.pdf", None, fixture(2)).unwrap();
        app
    });
    h.run_steps(4);

    let initial = crate::control::ok(&mut h, &tx, "ui.state", json!({}));
    assert_eq!(initial["rulers"], false);
    assert_eq!(initial["active"]["rulers"], false);
    let before = h.state().views[0].viewport_rect();

    // Toggle rulers on: state reports it and page viewport shrinks by RULER_THICKNESS on top and left.
    assert!(h.execute("view.rulers"));
    h.run_steps(3);
    let shown = crate::control::ok(&mut h, &tx, "ui.state", json!({}));
    assert_eq!(shown["rulers"], true);
    assert_eq!(shown["active"]["rulers"], true);
    let after = h.state().views[0].viewport_rect();
    assert!((after.min.x - before.min.x - RULER_THICKNESS).abs() < 0.5, "left edge reserved: before={before:?} after={after:?}");
    assert!((after.min.y - before.min.y - RULER_THICKNESS).abs() < 0.5, "top edge reserved: before={before:?} after={after:?}");
    assert!((before.width() - after.width() - RULER_THICKNESS).abs() < 0.5, "width shrunk by ruler thickness");
    assert!((before.height() - after.height() - RULER_THICKNESS).abs() < 0.5, "height shrunk by ruler thickness");

    // Control option rejects invalid values with an error naming the allowed ones.
    let err = h.set_option("rulers", "maybe").unwrap_err();
    assert!(err.contains("on") && err.contains("off"), "unexpected error: {err}");

    // Toggle rulers off: state reports false and viewport returns to its full area.
    assert!(h.execute("view.rulers"));
    h.run_steps(3);
    let hidden = crate::control::ok(&mut h, &tx, "ui.state", json!({}));
    assert_eq!(hidden["rulers"], false);
    assert_eq!(hidden["active"]["rulers"], false);
    let restored = h.state().views[0].viewport_rect();
    assert!((restored.min.x - before.min.x).abs() < 0.5 && (restored.min.y - before.min.y).abs() < 0.5);
    assert!((restored.width() - before.width()).abs() < 0.5 && (restored.height() - before.height()).abs() < 0.5);
}

/// The see-through fills painted inside `page` this frame, with their colour, groups of shapes included.
fn fills_on(h: &Harness<'static, PdfCraftApp>, page: egui::Rect) -> Vec<(egui::Color32, egui::Rect)> {
    fn walk(shape: &egui::Shape, page: egui::Rect, out: &mut Vec<(egui::Color32, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, page, out)),
            egui::Shape::Rect(r) if r.fill.a() > 0 && r.fill.a() < 255 && page.contains_rect(r.rect) => out.push((r.fill, r.rect)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|s| walk(&s.shape, page, &mut out));
    out
}

#[test]
fn select_all_while_scrolling_continuously_paints_the_selection() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    assert!(h.state().views[0].continuous(), "the document scrolls continuously");
    // Wait for page 1's text, then select all of it: its painted lines are what Select All must paint there.
    let mut glyphs = 0;
    for _ in 0..3000 {
        h.run_steps(2);
        glyphs = (0..64).take_while(|&g| h.state().views[0].glyph_screen_rect(0, g).is_some()).count();
        if glyphs > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(glyphs > 0, "page 1's text is read");
    let page = h.state().views[0].page_screen_rect(0).expect("page 1 is shown");
    let before = fills_on(&h, page);
    h.state_mut().views[0].select_text(0, 0, glyphs - 1);
    h.run_steps(2);
    let selected: Vec<_> = fills_on(&h, page).into_iter().filter(|fill| !before.contains(fill)).collect();
    assert!(!selected.is_empty(), "a page's text selection is painted");
    let color = selected[0].0;
    assert!(before.iter().all(|(c, _)| *c != color), "nothing was painted selected before");

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    assert!(h.state().views[0].all_text_active(), "⌘A selects the whole document");
    let painted: Vec<_> = fills_on(&h, page).into_iter().filter(|(c, _)| *c == color).map(|(_, r)| r).collect();
    for (_, line) in &selected {
        assert!(
            painted.iter().any(|r| (r.min - line.min).length() < 1.0 && (r.max - line.max).length() < 1.0),
            "page 1's line {line:?} is painted selected: {painted:?}"
        );
    }

    // A press on the page ends it, and its marks go.
    let at = page.center();
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.step();
    assert!(!h.state().views[0].all_text_active(), "a press on the page ends Select All");
    // The press starts the Select tool's own selection under it; Select All's whole lines must be gone already.
    let shown = fills_on(&h, page);
    assert!(selected.iter().all(|line| !shown.contains(line)), "the press's own frame paints no line of Select All: {shown:?}");
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
    assert!(fills_on(&h, page).iter().all(|(c, _)| *c != color), "no selection is painted after the press");
}

/// Runs frames until page `page`'s text is read, or a few seconds pass; whether it was.
fn text_read(h: &mut Harness<'static, PdfCraftApp>, page: usize) -> bool {
    for _ in 0..1500 {
        h.run_steps(2);
        if h.state().views[0].glyph_screen_rect(page, 0).is_some() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

#[test]
fn select_all_under_the_hand_reads_its_text_and_escape_ends_it() {
    // The Hand reads no page's text; Select All of the document paints the shown pages' text, so it must read it.
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::Hand;
    h.run_steps(20);
    assert!(h.state().views[0].glyph_screen_rect(0, 0).is_none(), "the Hand alone reads no text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    assert!(h.state().views[0].all_text_active(), "⌘A selects the whole document");
    assert!(text_read(&mut h, 0), "Select All under the Hand reads the shown page's text");
    // The Hand takes no Escape: the window's Escape ends Select All under it too.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!h.state().views[0].all_text_active(), "Escape under the Hand ends Select All");
}

#[test]
fn escape_and_full_screen_end_select_all() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    assert!(text_read(&mut h, 0), "page 1's text is read");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    assert!(h.state().views[0].all_text_active(), "⌘A selects the whole document");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!h.state().views[0].all_text_active(), "Escape ends Select All");

    // Full screen that keeps scrolling continuously (Fill screen off) drops it as it drops a text selection.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    assert!(h.state().views[0].all_text_active());
    h.state_mut().views[0].enter_full_screen(false);
    h.run_steps(2);
    assert!(h.state().views[0].continuous(), "Fill screen off keeps scrolling continuously");
    assert!(!h.state().views[0].all_text_active(), "full screen ends Select All");
}

/// #5141: ⌘F / Ctrl+F opens the find bar with the text selected in the document as the search,
/// run at once; with nothing selected it opens with the last search, as before.
#[test]
fn find_shortcut_searches_the_selected_text() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].view.continuous = false;
    for _ in 0..3000 {
        h.run_steps(2);
        if h.state_mut().views[0].select_all() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].selected_text().as_deref(), Some("Page 1 pages PAGE"));
    assert!(h.state().views[0].find.is_none(), "no find bar yet");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    h.run_steps(2);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline && h.state().views[0].find.as_ref().is_none_or(|f| f.matches.is_empty()) {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    {
        let f = h.state().views[0].find.as_ref().expect("the find bar is open");
        assert_eq!(f.query, "Page 1 pages PAGE", "the selection is the search");
        assert_eq!(f.case_query, f.query, "and it has run");
        assert_eq!(f.matches.len(), 1, "finding itself, once");
    }
    // Nothing selected: the bar comes up with the search it had.
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].open_find();
    h.state_mut().views[0].find.as_mut().unwrap().query = "pages".into();
    h.state_mut().views[0].rerun_find();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    h.run_steps(2);
    assert_eq!(h.state().views[0].find.as_ref().unwrap().query, "pages", "no selection leaves the search alone");
}

/// A one-page PDF with three lines of text.
fn three_lines() -> Vec<u8> {
    let body = "BT /F1 18 Tf 20 200 Td (alpha beta) Tj 0 -30 Td (gamma delta) Tj 0 -30 Td (epsilon zeta) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// #5141: a selection over three lines becomes one search phrase that the page's own search finds
/// again (it reads a line break as a space), so the bar shows what was selected and finds it.
#[test]
fn find_shortcut_searches_a_selection_over_three_lines() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(Arc::new(ScriptedFiles::new()), &Written::default());
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "lines.pdf", None, three_lines()).unwrap();
        app
    });
    crate::support::settle(&mut h);
    h.state_mut().views[0].view.continuous = false;
    for _ in 0..3000 {
        h.run_steps(2);
        if h.state_mut().views[0].select_all() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].selected_text().as_deref(), Some("alpha beta\ngamma delta\nepsilon zeta"));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    h.run_steps(2);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline && h.state().views[0].find.as_ref().is_none_or(|f| f.matches.is_empty()) {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let f = h.state().views[0].find.as_ref().expect("the find bar is open");
    assert_eq!(f.query, "alpha beta gamma delta epsilon zeta", "the lines are one line of words");
    assert_eq!(f.matches.len(), 1, "and the page's search finds them where they were selected");
}

/// #5141: Select All over the whole document is no search: the bar opens with what it had.
#[test]
fn find_shortcut_ignores_a_select_all_of_the_document() {
    let mut h = harness();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.state_mut().views[0].view.continuous = true;
    for _ in 0..3000 {
        h.run_steps(2);
        if h.state_mut().views[0].select_all() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(h.state().views[0].selected_text().is_some(), "the whole document is selected");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    h.run_steps(2);
    let f = h.state().views[0].find.as_ref().expect("the find bar is open");
    assert_eq!(f.query, "", "nothing of it is taken as the search");
}
