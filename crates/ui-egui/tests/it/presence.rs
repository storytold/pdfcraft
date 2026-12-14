//! The participants row in the Comments panel: a single-user document shows none, a live room
//! lists its people with roles and pages, marks a restricted reader, and reports the connection.

use std::sync::Arc;

use craft_live::{DocumentId, Join, MockHub};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_collab_adapter::{Access, PageCaret, PageSelection, PdfSession, Room, RoomPeer, RoomPump};
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::presence::{Peer, PresenceView, Role as MemberRole, SyncState};

fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "presence.pdf", None, crate::support::fixtures::pdf_pages(2)).unwrap();
        app.set_option(&egui::Context::default(), "panel", "comments").unwrap();
        setup(&mut app);
        app
    });
    h.run_steps(6);
    h
}

#[test]
fn a_single_user_document_shows_no_participants() {
    let h = harness(|_| {});
    assert!(h.query_by_role_and_label(Role::List, "Participants").is_none(), "no room, no participants row");
    assert!(h.query_by_label("Participants").is_none());
}

#[test]
fn the_comments_panel_lists_the_room() {
    let h = harness(|app| {
        let mut view = PresenceView::join("Ada", MemberRole::Editor);
        view.set_sync(SyncState::Live);
        view.set_peers(vec![Peer::new("bob", "Bob", MemberRole::Viewer, 1)]);
        app.views[0].presence = view;
    });
    let list = h.get_by_role_and_label(Role::List, "Participants");
    assert_eq!(list.query_all_by_role(Role::ListItem).count(), 2, "the local reader and one peer");
    h.get_by_role_and_label(Role::ListItem, "Ada");
    h.get_by_role_and_label(Role::ListItem, "Bob");
    h.get_by_role_and_label(Role::Status, "Live");
    h.get_by_label("Page 2");
}

#[test]
fn a_viewer_is_marked_and_a_sync_error_says_why() {
    let h = harness(|app| {
        let mut view = PresenceView::join("Ada", MemberRole::Viewer);
        view.set_sync(SyncState::Error("the relay refused the token".to_owned()));
        app.views[0].presence = view;
    });
    h.get_by_label("View only");
    h.get_by_role_and_label(Role::Status, "Sync error: the relay refused the token");
    assert!(!h.state().views[0].presence.can_edit(), "the row's mark and the gate agree");
}

#[test]
fn a_joined_session_fills_the_room_from_the_live_feed() {
    let h = harness(|app| {
        let mut view = PresenceView::join("Ada", MemberRole::Editor);
        view.sync_room(&Room {
            me: RoomPeer { id: "peer-1".to_owned(), name: "Ada".to_owned(), access: Access::Edit, page: Some(0), selection: None, caret: None },
            peers: vec![RoomPeer {
                id: "peer-2".to_owned(),
                name: "Bo".to_owned(),
                access: Access::Comment,
                page: Some(1),
                selection: Some(PageSelection { page: 1, rects: vec![[1.0, 2.0, 3.0, 4.0]] }),
                caret: Some(PageCaret { page: 1, offset: [5.0, 6.0] }),
            }],
        });
        assert_eq!(view.me().map(|me| me.id.as_str()), Some("peer-1"), "the local identity comes from the join");
        assert_eq!(view.sync(), &SyncState::Live);
        app.views[0].presence = view;
    });
    let list = h.get_by_role_and_label(Role::List, "Participants");
    assert_eq!(list.query_all_by_role(Role::ListItem).count(), 2, "the local reader and one peer");
    h.get_by_role_and_label(Role::ListItem, "Bo");
    h.get_by_role_and_label(Role::Status, "Live");
    h.get_by_label("Page 2");
    assert_eq!(h.state().views[0].presence.peers()[0].selection.as_ref().map(|selection| selection.page), Some(1));
    assert_eq!(h.state().views[0].presence.peers()[0].caret.as_ref().map(|caret| caret.page), Some(1), "the caret rides with the peer");
}

#[test]
fn a_live_transport_fills_the_panel_and_announces_a_page_turn() {
    // Two clients on the in-process relay the adapter pins: Bo publishes a page and a selection,
    // Ada is this app and drives a `RoomPump` over a joined `PdfSession`.
    let hub = Arc::new(MockHub::new());
    let document = DocumentId::new("presence-transport");
    let bo = PdfSession::join(Arc::clone(&hub), document.clone(), "Bo", Access::Comment, Join::New).expect("Bo joins");
    bo.publish_page(1).expect("Bo's page publishes");
    bo.publish_selection(Some(&PageSelection { page: 1, rects: vec![[10.0, 20.0, 60.0, 40.0]] })).expect("Bo's selection publishes");

    let app_hub = Arc::clone(&hub);
    let mut h = harness(move |app| {
        let ada = PdfSession::join(app_hub, document, "Ada", Access::Edit, Join::New).expect("Ada joins");
        app.views[0].attach_room(RoomPump::new(Box::new(ada)));
    });

    let list = h.get_by_role_and_label(Role::List, "Participants");
    assert_eq!(list.query_all_by_role(Role::ListItem).count(), 2, "Ada and Bo");
    h.get_by_role_and_label(Role::ListItem, "Ada");
    h.get_by_role_and_label(Role::ListItem, "Bo");
    h.get_by_role_and_label(Role::Status, "Live");
    h.get_by_label("Page 2");
    assert_eq!(h.state().views[0].presence.peers()[0].selection.as_ref().map(|selection| selection.page), Some(1));

    // The app announced its first page, so the other client's room knows where Ada is.
    assert_eq!(bo.room().expect("Bo's room reads").peers[0].page, Some(0), "the app announced its page");

    // A page turn announces the new page once and the peer's room follows.
    h.state_mut().views[0].view.current = 1;
    h.run_steps(2);
    assert_eq!(bo.room().expect("Bo's room reads").peers[0].page, Some(1), "the page turn reached the peer");
}

#[test]
fn a_peer_row_jumps_to_that_peers_page() {
    let mut h = harness(|app| {
        let mut view = PresenceView::join("Ada", MemberRole::Editor);
        view.set_sync(SyncState::Live);
        view.set_peers(vec![Peer::new("bob", "Bob", MemberRole::Viewer, 1)]);
        app.views[0].presence = view;
    });
    assert_eq!(h.state().views[0].view.current, 0, "the document opens on its first page");
    h.get_by_role_and_label(Role::ListItem, "Bob").click();
    h.run_steps(2);
    assert_eq!(h.state().views[0].view.current, 1, "clicking a peer's row shows that peer's page");
}

#[test]
fn a_failed_room_read_stops_claiming_live() {
    let mut view = PresenceView::join("Ada", MemberRole::Editor);
    view.set_sync(SyncState::Live);
    view.sync_failed("the relay is gone");
    assert_eq!(view.sync(), &SyncState::Error("the relay is gone".to_owned()));
}
