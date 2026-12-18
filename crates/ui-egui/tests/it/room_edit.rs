//! The window's edit path through a live room: a local edit is submitted before the document
//! changes and reaches the other replica, a remote edit reaches the window, and a single-user
//! document keeps the ordinary path.

use std::sync::Arc;

use craft_live::{DocumentId, Join, MockHub};
use egui_kittest::Harness;
use pdfcraft_collab_adapter::{Access, PdfAdapter, PdfReplica, PdfSession, Replica};
use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
use pdfcraft_ui_egui::PdfCraftApp;

fn note(contents: &str, author: &str) -> Edit {
    let shape = Shape::Note { at: [40.0, 150.0], icon: NoteIcon::Comment };
    Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: contents.to_owned(), author: author.to_owned() })
}

/// An app whose one document is open and whose edit path joined the room as Ada.
fn harness(hub: Arc<MockHub>, document: DocumentId) -> Harness<'static, PdfCraftApp> {
    harness_with(hub, document, crate::support::fixtures::pdf_pages(1))
}

/// An app whose one document, opened from `bytes`, joined the room as Ada.
fn harness_with(hub: Arc<MockHub>, document: DocumentId, bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "room-edit.pdf", None, bytes.clone()).unwrap();
        let session = PdfSession::join(hub, document, "Ada", Access::Edit, Join::New).expect("Ada joins");
        let replica = PdfAdapter::open("ada.pdf", bytes).expect("Ada's replica opens");
        app.views[0].attach_replica(Box::new(PdfReplica::new(session, replica).expect("Ada's replica joins the room")));
        app
    });
    h.run_steps(2);
    h
}

#[test]
fn a_local_edit_goes_through_the_room_and_reaches_the_other_replica() {
    let hub = Arc::new(MockHub::new());
    let mut bo = PdfReplica::new(
        PdfSession::join(Arc::clone(&hub), DocumentId::new("room-edit"), "Bo", Access::Edit, Join::New).expect("Bo joins"),
        PdfAdapter::open("bo.pdf", crate::support::fixtures::pdf_pages(1)).expect("Bo's replica opens"),
    )
    .expect("Bo's replica joins the room");
    let mut h = harness(Arc::clone(&hub), DocumentId::new("room-edit"));
    let ctx = h.ctx.clone();

    assert!(h.state_mut().apply_edit(&ctx, note("from Ada", "Ada")), "the room takes the window's edit");
    let id = h.state().views[0].id;
    let document = h.state().session.get(id).expect("the window's document");
    assert_eq!(document.info.annotations.len(), 1, "the window shows the note it sent");
    assert_eq!(document.info.annotations[0].contents.as_deref(), Some("from Ada"));

    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1, "the entry reached the other replica");
    let notes = &bo.view().annotations;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].contents.as_deref(), Some("from Ada"));
    assert_eq!(notes[0].author.as_deref(), Some("Ada"));
}

#[test]
fn a_remote_edit_reaches_the_window() {
    let hub = Arc::new(MockHub::new());
    let mut bo = PdfReplica::new(
        PdfSession::join(Arc::clone(&hub), DocumentId::new("room-edit"), "Bo", Access::Edit, Join::New).expect("Bo joins"),
        PdfAdapter::open("bo.pdf", crate::support::fixtures::pdf_pages(1)).expect("Bo's replica opens"),
    )
    .expect("Bo's replica joins the room");
    bo.submit(&note("from Bo", "Bo")).expect("Bo's note reaches the relay");
    let mut h = harness(Arc::clone(&hub), DocumentId::new("room-edit"));
    let ctx = h.ctx.clone();

    assert_eq!(h.state_mut().poll_room_edits(&ctx), 1, "the window applies the entry the relay accepted");
    let id = h.state().views[0].id;
    let document = h.state().session.get(id).expect("the window's document");
    assert_eq!(document.info.annotations.len(), 1, "the window shows the remote note");
    assert_eq!(document.info.annotations[0].contents.as_deref(), Some("from Bo"));
    assert_eq!(document.info.annotations[0].author.as_deref(), Some("Bo"));
}

#[test]
fn a_window_template_revision_goes_through_the_room_and_reaches_the_other_replica() {
    let hub = Arc::new(MockHub::new());
    let mut bo = PdfReplica::new(
        PdfSession::join(Arc::clone(&hub), DocumentId::new("room-template"), "Bo", Access::Edit, Join::New).expect("Bo joins"),
        PdfAdapter::open("bo.pdf", crate::support::fixtures::pdf_template()).expect("Bo's replica opens"),
    )
    .expect("Bo's replica joins the room");
    let mut h = harness_with(Arc::clone(&hub), DocumentId::new("room-template"), crate::support::fixtures::pdf_template());
    let ctx = h.ctx.clone();

    let revise = Edit::ReviseTemplate { name: "Blank".to_owned(), bytes: Arc::new(crate::support::fixtures::pdf_other()) };
    assert!(h.state_mut().apply_edit(&ctx, revise), "the room takes a template revision the window makes");
    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1, "the revision reached the other replica");
    assert!(bo.base().expect("Bo saves").windows(5).any(|window| window == b"Other"), "Bo's template page shows the revision");

    // Show the template's own page: the window shows the revision's size, and the change is one
    // more ordered page-tree operation through the same room.
    assert!(
        h.state_mut().apply_edit(&ctx, Edit::SetTemplateHidden { name: "Blank".to_owned(), hidden: false }),
        "the room takes the template page being shown"
    );
    let id = h.state().views[0].id;
    let document = h.state().session.get(id).expect("the window's document");
    assert_eq!(document.info.pages.len(), 2, "the template's own page is in the page tree");
    assert_eq!((document.info.pages[1].width, document.info.pages[1].height), (400.0, 500.0), "the shown page is the revision's");
    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1, "the ordered show reached Bo too");
    assert_eq!(bo.view().pages.len(), 2);
}

#[test]
fn a_document_without_a_room_keeps_the_single_user_edit_path() {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "single.pdf", None, crate::support::fixtures::pdf_pages(1)).unwrap();
        app
    });
    h.run_steps(2);
    let ctx = h.ctx.clone();
    let shape = Shape::Ink { strokes: vec![vec![[30.0, 30.0], [80.0, 80.0]]] };
    let edit = Edit::AddAnnotation(NewAnnotation {
        page: 0,
        style: Style::default_for(&shape),
        shape,
        contents: "drawn".to_owned(),
        author: "Ada".to_owned(),
    });
    assert!(h.state_mut().apply_edit(&ctx, edit), "a single-user document keeps the ordinary path");
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.get(id).expect("the document").info.annotations.len(), 1);
}

#[test]
fn the_rooms_undo_takes_back_the_windows_own_edit_and_not_a_peers() {
    let hub = Arc::new(MockHub::new());
    let mut bo = PdfReplica::new(
        PdfSession::join(Arc::clone(&hub), DocumentId::new("room-edit"), "Bo", Access::Edit, Join::New).expect("Bo joins"),
        PdfAdapter::open("bo.pdf", crate::support::fixtures::pdf_pages(1)).expect("Bo's replica opens"),
    )
    .expect("Bo's replica joins the room");
    let mut h = harness(Arc::clone(&hub), DocumentId::new("room-edit"));
    let ctx = h.ctx.clone();

    // Bo's note reaches the window first; Ada's own note is what Undo may take back.
    bo.submit(&note("from Bo", "Bo")).expect("Bo's note reaches the relay");
    assert_eq!(h.state_mut().poll_room_edits(&ctx), 1, "the window shows Bo's note");
    assert!(h.state_mut().apply_edit(&ctx, note("from Ada", "Ada")), "Ada's note reaches the room");

    h.state_mut().undo(&ctx);
    let id = h.state().views[0].id;
    let document = h.state().session.get(id).expect("the window's document");
    let authors: Vec<&str> = document.info.annotations.iter().filter_map(|a| a.author.as_deref()).collect();
    assert_eq!(authors, vec!["Bo"], "Undo took back Ada's edit and left Bo's");
    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 2, "Ada's note and then her delete reached Bo");
    let kept = bo.view();
    let authors: Vec<&str> = kept.annotations.iter().filter_map(|annotation| annotation.author.as_deref()).collect();
    assert_eq!(authors, vec!["Bo"], "Bo's replica applied the delete and kept his own note");
}

#[test]
fn the_rooms_redo_puts_the_windows_undo_back_and_not_a_peers() {
    let hub = Arc::new(MockHub::new());
    let mut bo = PdfReplica::new(
        PdfSession::join(Arc::clone(&hub), DocumentId::new("room-edit"), "Bo", Access::Edit, Join::New).expect("Bo joins"),
        PdfAdapter::open("bo.pdf", crate::support::fixtures::pdf_pages(1)).expect("Bo's replica opens"),
    )
    .expect("Bo's replica joins the room");
    let mut h = harness(Arc::clone(&hub), DocumentId::new("room-edit"));
    let ctx = h.ctx.clone();

    // Bo's note is the peer's; Ada's own note is the step her Undo and Redo take.
    bo.submit(&note("from Bo", "Bo")).expect("Bo's note reaches the relay");
    assert_eq!(h.state_mut().poll_room_edits(&ctx), 1, "the window shows Bo's note");
    assert!(h.state_mut().apply_edit(&ctx, note("from Ada", "Ada")), "Ada's note reaches the room");
    assert!(h.state_mut().views[0].replica().as_ref().is_some_and(|replica| replica.can_undo()));

    h.state_mut().undo(&ctx);
    let id = h.state().views[0].id;
    let authors: Vec<&str> =
        h.state().session.get(id).expect("the window's document").info.annotations.iter().filter_map(|a| a.author.as_deref()).collect();
    assert_eq!(authors, vec!["Bo"], "Undo took back only Ada's note");
    assert!(h.state().views[0].replica().as_ref().is_some_and(|replica| replica.can_redo()));

    h.state_mut().redo(&ctx);
    let authors: Vec<&str> =
        h.state().session.get(id).expect("the window's document").info.annotations.iter().filter_map(|a| a.author.as_deref()).collect();
    assert_eq!(authors, vec!["Bo", "Ada"], "Redo put Ada's note back and left Bo's");
    assert!(!h.state().views[0].replica().as_ref().is_some_and(|replica| replica.can_redo()));
}

#[test]
fn a_window_page_change_goes_through_the_room_and_reaches_the_other_replica() {
    let hub = Arc::new(MockHub::new());
    let mut bo = PdfReplica::new(
        PdfSession::join(Arc::clone(&hub), DocumentId::new("room-page"), "Bo", Access::Edit, Join::New).expect("Bo joins"),
        PdfAdapter::open("bo.pdf", crate::support::fixtures::pdf_pages(1)).expect("Bo's replica opens"),
    )
    .expect("Bo's replica joins the room");
    let mut h = harness(Arc::clone(&hub), DocumentId::new("room-page"));
    let ctx = h.ctx.clone();

    assert!(
        h.state_mut().apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 300.0, height: 400.0 }),
        "the room takes a page change the window makes"
    );
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.get(id).expect("the window's document").info.pages.len(), 2, "the window shows the new page");

    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1, "the ordered page change reached the other replica");
    assert_eq!(bo.view().pages.len(), 2);
    assert_eq!((bo.view().pages[1].width, bo.view().pages[1].height), (300.0, 400.0), "the page is the same size on both");
}
