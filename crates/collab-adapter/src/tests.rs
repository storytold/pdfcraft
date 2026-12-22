//! The five cases ported from `crates/collab-ws/tests/e2e.rs`, plus a viewer's refusal, an
//! unsupported edit refused before the document changes, and the rest of the TASK §9 matrix that
//! needs no wire: reconnect from a committed base, three clients on different pages, commenter and
//! viewer roles, an encrypted PDF refused at open, a 600-page document edited and committed, a
//! field value with its compare-and-set conflict, two clients editing one comment body, three
//! clients following ordered structural changes, and a commit that keeps links and bookmarks.
//!
//! The room is gone here, as it is in increment 1: a case applies the change the author proposed
//! to the author's replica and then the same accepted change to the others, which is what the
//! room broadcasts. A late joiner applies the accepted changes in order to a fresh replica.

use std::sync::Arc;

use base64::Engine as _;

use craft_live::{
    Body, DocumentId, ElementId, Entry, Frame, Join, JoinRequest, MockHub, ReplicaId, Role, Scope, Sequence, Session as LiveSession, SessionError,
    TextOp, Texts,
};
use pdfcraft_engine::{Markup, NoteIcon, ReviewState, Session};
use pdfcraft_render::LinkTarget;
use pdfcraft_testkit::Pdf;

use crate::apply::{Access, AdapterError, PdfAdapter};
use crate::change::{Mark, PdfChange, StyleOverride};
use crate::commit::{Cabinet, CabinetError, CabinetLink, CommitRequest, Committed, SaveAnswer, SessionSave, sha256};
use crate::control::Control;
use crate::hub::{DocSchema, HubAdapter, PAGE_TREE_SCOPE, PdfSession};
use crate::presence::{PAGE_KIND, PageSelection};
use crate::room::{CommitPolicy, Inbound, Outbound, RoomLink, RoomLoop, Seed};
use crate::schema::PdfSchema;
use crate::sink::{CommitSink, Resolved, SinkCabinet};
use crate::store::{CURRENT, CabinetCopy, JOURNAL, Store, scratch_dir};
use crate::text::TextTarget;

/// Two saves of one room may straddle a wall-clock second and so carry different PDF dates
/// (`/ModDate`, a comment's `/M` and `/CreationDate`); zero them before comparing the bytes.
fn undated(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut at = 0;
    while at + 3 < out.len() {
        if &out[at..at + 3] == b"(D:" {
            let mut end = at + 3;
            while end < out.len() && out[end] != b')' {
                out[end] = b'0';
                end += 1;
            }
            at = end;
        } else {
            at += 1;
        }
    }
    out
}

/// A one-page PDF that names a hidden page template `Blank` in its `/Names` tree.
fn template_fixture() -> Vec<u8> {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(Blank) 5 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Resources << /Font << /F1 3 0 R >> >> >>")
        .obj("<< /Type /Template /MediaBox [0 0 200 300] /Resources << /Font << /F1 3 0 R >> >> /Contents 6 0 R >>")
        .stream("", "BT /F1 24 Tf 20 150 Td (Template) Tj ET")
        .stream("", "BT /F1 24 Tf 20 150 Td (Page 1) Tj ET")
        .build()
}

/// A one-page PDF whose content says `Other`, the source of a Replace Pages change.
fn other_fixture() -> Vec<u8> {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>")
        .stream("", "BT /F1 24 Tf 20 150 Td (Other) Tj ET")
        .build()
}

/// A small PDF with `pages` pages, each showing `Page N`.
pub(crate) fn fixture(pages: usize) -> Vec<u8> {
    let kids: Vec<String> = (0..pages).map(|page| format!("{} 0 R", 4 + 2 * page)).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj(format!("<< /Type /Pages /Kids [{}] /Count {pages} /MediaBox [0 0 200 300] >>", kids.join(" ")))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for page in 0..pages {
        pdf = pdf
            .obj(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * page))
            .stream("", format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", page + 1));
    }
    pdf.build()
}

/// A one-page PDF with an AcroForm holding one text field `name`, whose value is `initial`.
fn acroform(initial: &str) -> Vec<u8> {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm 3 0 R >>")
        .obj("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>")
        .obj("<< /Fields [5 0 R] /DA (/Helv 10 Tf 0 g) /DR << /Font << /Helv 6 0 R >> >> >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Resources << /Font << /F1 6 0 R >> >> /Annots [5 0 R] >>")
        .obj(format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /TU (Name) /Rect [20 250 180 270] /P 4 0 R /F 4 /V ({initial}) >>"))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .stream("", "BT /F1 18 Tf 20 150 Td (Form) Tj ET")
        .build()
}

/// A two-page PDF with an external link on page 0 and two bookmarks pointing at the pages.
fn linked_and_bookmarked() -> Vec<u8> {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /Outlines 7 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Annots [6 0 R] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>")
        .stream("", "0 0 m 100 100 l S")
        .obj("<< /Type /Annot /Subtype /Link /Rect [10 10 60 60] /P 3 0 R /A << /S /URI /URI (https://example.com/) >> >>")
        .obj("<< /Type /Outlines /First 8 0 R /Last 9 0 R /Count 2 >>")
        .obj("<< /Title (Chapter 1) /Parent 7 0 R /Dest [3 0 R /Fit] /Next 9 0 R >>")
        .obj("<< /Title (Chapter 2) /Parent 7 0 R /Dest [4 0 R /Fit] >>")
        .build()
}

/// The same fixture encrypted with AES-256 and the given user password. An empty user password
/// opens without one and still reports `info.encrypted`.
fn encrypted_fixture(user_password: &str) -> Vec<u8> {
    let mut document = pdfcraft_cos::Document::open(Arc::new(fixture(1))).expect("the plain fixture opens");
    document
        .set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password,
            owner_password: "owner",
            permissions: -4,
            encrypt_metadata: true,
            seed: [3; 32],
        })
        .expect("the fixture is encrypted");
    pdfcraft_cos::write_full(&document, &pdfcraft_cos::SaveOptions::default()).expect("the encrypted fixture writes")
}

fn open(pages: usize) -> PdfAdapter {
    PdfAdapter::open("file-1.pdf", fixture(pages)).expect("the fixture opens")
}

fn note_on(name: &str, page: usize, contents: &str, author: &str) -> PdfChange {
    PdfChange::AddAnnotation {
        name: name.to_owned(),
        page,
        mark: Mark::Note { at: [40.0, 250.0], icon: NoteIcon::Comment },
        style: StyleOverride::default(),
        contents: contents.to_owned(),
        author: author.to_owned(),
    }
}

pub(crate) fn note(name: &str, contents: &str, author: &str) -> PdfChange {
    note_on(name, 0, contents, author)
}

/// A window's ordinary "add a sticky note" edit, for the replica path.
fn note_edit(contents: &str, author: &str) -> pdfcraft_engine::Edit {
    let shape = pdfcraft_engine::Shape::Note { at: [40.0, 250.0], icon: NoteIcon::Comment };
    pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
        page: 0,
        style: pdfcraft_engine::Style::default_for(&shape),
        shape,
        contents: contents.to_owned(),
        author: author.to_owned(),
    })
}

/// A window's "replace pages" edit, for the replica path.
fn replace_edit(bytes: Vec<u8>) -> pdfcraft_engine::Edit {
    pdfcraft_engine::Edit::ReplacePages { pages: vec![0, 2], name: "other.pdf".to_owned(), bytes: Arc::new(bytes), src_pages: vec![0, 0] }
}

fn names(adapter: &PdfAdapter) -> Vec<String> {
    adapter.view().annotation_names()
}

#[test]
fn three_clients_converge_and_a_late_joiner_catches_up() {
    let mut editor = open(1);
    let mut commenter = open(1);
    let mut viewer = open(1);

    // The editor adds a comment; everybody applies the name the room accepted.
    let add = note("ada-1", "hello", "ada");
    let applied = editor.submit(Access::Edit, add.clone()).expect("an editor may comment");
    assert_eq!(applied.name.as_deref(), Some("ada-1"));
    commenter.apply(add.clone()).expect("the accepted add");
    viewer.apply(add).expect("the accepted add");

    // The commenter replies in the same thread.
    let reply = PdfChange::Reply {
        name: "bo-1".to_owned(),
        parent: "ada-1".to_owned(),
        text: Some("agreed".to_owned()),
        author: "bo".to_owned(),
        state: None,
    };
    commenter.submit(Access::Edit, reply.clone()).expect("a commenter may reply");
    editor.apply(reply.clone()).expect("the accepted reply");
    viewer.apply(reply).expect("the accepted reply");
    for adapter in [&editor, &commenter, &viewer] {
        assert_eq!(names(adapter), vec!["ada-1".to_owned(), "bo-1".to_owned()]);
    }

    // A viewer may not write, even though the replica applies what the room accepts.
    let forbidden = note("cy-1", "x", "cy");
    assert!(matches!(viewer.submit(Access::View, forbidden), Err(AdapterError::Forbidden)));

    // The editor rotates the page; the change is structural, and everyone follows.
    let rotate = PdfChange::RotatePages { pages: vec![0], degrees: 90 };
    editor.submit(Access::Edit, rotate.clone()).expect("an editor may rotate");
    commenter.apply(rotate.clone()).expect("the accepted rotation");
    viewer.apply(rotate).expect("the accepted rotation");
    for adapter in [&editor, &commenter, &viewer] {
        assert_eq!(adapter.view().page(0).map(|page| page.rotation), Some(90));
    }

    // A late joiner starts from the original file and replays the accepted changes.
    let mut late = open(1);
    for change in [note("ada-1", "hello", "ada"), reply_change(), PdfChange::RotatePages { pages: vec![0], degrees: 90 }] {
        late.apply(change).expect("the journal replays");
    }
    assert_eq!(names(&late), vec!["ada-1".to_owned(), "bo-1".to_owned()]);
    assert_eq!(late.view().page(0).map(|page| page.rotation), Some(90));
    assert_eq!(late.view().annotations.len(), 2);
}

fn reply_change() -> PdfChange {
    PdfChange::Reply { name: "bo-1".to_owned(), parent: "ada-1".to_owned(), text: Some("agreed".to_owned()), author: "bo".to_owned(), state: None }
}

#[test]
fn two_clients_share_a_typed_highlight() {
    let mut ada = open(1);
    let mut bo = open(1);
    let quads = vec![[20.0, 200.0, 120.0, 200.0, 20.0, 190.0, 120.0, 190.0]];
    let change = PdfChange::AddAnnotation {
        name: "ada-hl-1".to_owned(),
        page: 0,
        mark: Mark::TextMarkup { markup: Markup::Highlight, quads: quads.clone() },
        style: StyleOverride { color: Some([0.1, 0.7, 0.3]), opacity: Some(0.4), ..StyleOverride::default() },
        contents: "look here".to_owned(),
        author: "ada".to_owned(),
    };
    ada.submit(Access::Edit, change.clone()).expect("an editor may highlight");
    bo.apply(change).expect("the accepted highlight");

    for adapter in [&ada, &bo] {
        let annotation = adapter.view().annotation("ada-hl-1").cloned().expect("the highlight reached the replica");
        assert_eq!(annotation.subtype, "Highlight");
        assert_eq!(annotation.contents.as_deref(), Some("look here"));
        assert_eq!(annotation.quads.len(), 1);
        for (got, want) in annotation.quads[0].iter().zip(&quads[0]) {
            assert!((got - want).abs() < 0.01);
        }
        let color = annotation.color.expect("the highlight carries its colour");
        for (got, want) in color.iter().zip([0.1, 0.7, 0.3]) {
            assert!((f64::from(*got) - want).abs() < 0.01);
        }
    }

    let mut late = open(1);
    late.apply(PdfChange::AddAnnotation {
        name: "ada-hl-1".to_owned(),
        page: 0,
        mark: Mark::TextMarkup { markup: Markup::Highlight, quads },
        style: StyleOverride { color: Some([0.1, 0.7, 0.3]), opacity: Some(0.4), ..StyleOverride::default() },
        contents: "look here".to_owned(),
        author: "ada".to_owned(),
    })
    .expect("the journal replays the highlight");
    assert!(late.view().annotation("ada-hl-1").is_some());
}

#[test]
fn two_clients_undo_a_deleted_comment_and_a_deleted_page() {
    let mut ada = open(2);
    let mut bo = open(2);

    let add = note("ada-1", "kept", "ada");
    ada.submit(Access::Edit, add.clone()).expect("the note");
    bo.apply(add).expect("the accepted note");

    // Bo deletes Ada's comment; both replicas lose it.
    let delete = PdfChange::DeleteAnnotation { name: "ada-1".to_owned() };
    let applied = bo.submit(Access::Edit, delete.clone()).expect("the delete");
    let copy = applied.copy.expect("the delete kept a copy");
    ada.apply(delete).expect("the accepted delete");
    for adapter in [&ada, &bo] {
        assert!(names(adapter).is_empty(), "the comment is gone on every replica");
    }

    // The undo names the server's copy; the restored body is what the room broadcasts.
    let restored = bo.submit(Access::Edit, PdfChange::RestoreAnnotation { copy: Some(copy), body: None }).expect("the undo");
    let body = restored.body.expect("a restore writes the body it put back");
    ada.apply(PdfChange::RestoreAnnotation { copy: None, body: Some(body) }).expect("the broadcast restore");
    for adapter in [&ada, &bo] {
        assert_eq!(names(adapter), vec!["ada-1".to_owned()], "the comment came back from the copy");
        assert_eq!(adapter.view().annotation("ada-1").and_then(|annotation| annotation.contents.clone()).as_deref(), Some("kept"));
    }

    // The same for a page: the copy the delete kept puts it back on both replicas.
    let delete = PdfChange::DeletePages { pages: vec![1] };
    let applied = ada.submit(Access::Edit, delete.clone()).expect("the page delete");
    bo.apply(delete).expect("the accepted page delete");
    for adapter in [&ada, &bo] {
        assert_eq!(adapter.page_count(), 1);
    }
    let restored = ada.submit(Access::Edit, PdfChange::RestorePage { at: 1, copy: applied.copy, page_copy: None }).expect("the page undo");
    let bytes = restored.page_copy.expect("the restore carries the page back");
    bo.apply(PdfChange::RestorePage { at: 1, copy: None, page_copy: Some(bytes) }).expect("the broadcast page");
    for adapter in [&ada, &bo] {
        assert_eq!(adapter.page_count(), 2, "the page is back on every replica");
    }
}

#[test]
fn a_delete_with_a_partly_restorable_set_puts_the_pages_back_in_order() {
    use crate::replica::restore_steps;

    // Deleting pages 0 and 1, only page 1 small enough to carry: page 0's disappearance shifts the
    // restore one place left, or the page would come back after the page that followed it.
    let steps = restore_steps(&[0, 1], &[(1, b"page B".to_vec())]);
    assert_eq!(steps, vec![(0, b"page B".to_vec())]);

    // Every deleted page has a copy: the original positions are kept.
    let steps = restore_steps(&[0, 2], &[(0, b"page A".to_vec()), (2, b"page C".to_vec())]);
    assert_eq!(steps, vec![(0, b"page A".to_vec()), (2, b"page C".to_vec())]);
}

#[test]
fn two_clients_insert_and_duplicate_a_page_and_converge() {
    let mut ada = open(2);
    let mut bo = open(2);

    // Bo edits page 0 first (a merge edit: it does not renumber anything).
    let comment = note("bo-1", "note", "bo");
    bo.submit(Access::Edit, comment.clone()).expect("the comment");
    ada.apply(comment).expect("the accepted comment");

    // Ada inserts a copy of page 1 at the top; the page travels whole.
    let copy = ada.page_copy(1).expect("a one-page copy");
    let insert = PdfChange::InsertPage { at: 0, copy };
    ada.submit(Access::Edit, insert.clone()).expect("the insert");
    bo.apply(insert).expect("the accepted insert");
    for adapter in [&ada, &bo] {
        assert_eq!(adapter.page_count(), 3, "the page is on every replica");
        assert_eq!(names(adapter), vec!["bo-1".to_owned()], "the comment survives the insert");
    }

    // The undo of the insert is a delete of the page it put there.
    let undo = PdfChange::DeletePages { pages: vec![0] };
    ada.submit(Access::Edit, undo.clone()).expect("the insert's undo");
    bo.apply(undo).expect("the accepted delete");
    for adapter in [&ada, &bo] {
        assert_eq!(adapter.page_count(), 2, "the undo returns the page count");
    }

    // Duplicate page 0 right after itself.
    let duplicate = PdfChange::DuplicatePages { pages: vec![0], at: Some(1) };
    ada.submit(Access::Edit, duplicate.clone()).expect("the duplicate");
    bo.apply(duplicate).expect("the accepted duplicate");
    for adapter in [&ada, &bo] {
        assert_eq!(adapter.page_count(), 3);
        // The copy carries the source page's comment and its `/NM` with it, so the document now
        // lists the name twice (the branch's page copy is whole bytes, not a rename). Both
        // replicas still agree on the order; addressing the first is increment 1's behaviour.
        assert_eq!(names(adapter), vec!["bo-1".to_owned(), "bo-1".to_owned()]);
    }
}

#[test]
fn a_commit_produces_a_readable_pdf() {
    let mut adapter = open(1);
    adapter.submit(Access::Edit, note("ada-1", "kept", "ada")).expect("the note");
    let bytes = adapter.save().expect("the commit writes the working file");
    assert!(bytes.starts_with(b"%PDF-"));

    let committed = PdfAdapter::open("committed.pdf", bytes).expect("the committed file opens");
    assert_eq!(committed.page_count(), 1);
    let annotation = committed.view().annotation("ada-1").cloned().expect("the comment is in the file");
    assert_eq!(annotation.contents.as_deref(), Some("kept"));
}

#[test]
fn a_viewer_cannot_write() {
    let mut viewer = open(1);
    let before = viewer.view();
    assert!(matches!(viewer.submit(Access::View, note("cy-1", "x", "cy")), Err(AdapterError::Forbidden)));
    assert_eq!(viewer.view(), before, "a refused change leaves the document as it was");
}

#[test]
fn an_unsupported_edit_is_refused_before_the_document_changes() {
    let adapter = open(1);
    let before = adapter.view();

    // The op table has no page-text path: it is refused at command entry.
    let text = serde_json::json!({"action": "page.text.set", "page": 0, "text": "x"});
    assert!(matches!(PdfChange::from_value(&text), Err(AdapterError::Unsupported(_))));

    // A shape the projection cannot carry is refused too, and nothing changes.
    let typewriter = serde_json::json!({
        "action": "annotation.add", "nm": "s-1", "page": 0,
        "shape": {"kind": "typewriter", "rect": [0, 0, 10, 10], "font_size": 12},
        "contents": "", "author": "ada"
    });
    assert!(matches!(PdfChange::from_value(&typewriter), Err(AdapterError::Unsupported(_))));
    // A stamp outside the palette is refused by name, as the branch names it.
    let unknown_stamp = serde_json::json!({
        "action": "annotation.add", "nm": "s-2", "page": 0,
        "shape": {"kind": "stamp", "rect": [0, 0, 10, 10], "stamp": "Freeform"},
        "contents": "", "author": "ada"
    });
    assert!(matches!(PdfChange::from_value(&unknown_stamp), Err(AdapterError::Unsupported(_))));
    assert_eq!(adapter.view(), before);
    assert_eq!(adapter.page_count(), 1);
}

#[test]
fn a_reply_to_a_comment_that_is_gone_is_refused() {
    let mut adapter = open(1);
    let reply = PdfChange::Reply {
        name: "bo-late".to_owned(),
        parent: "ada-1".to_owned(),
        text: Some("too late".to_owned()),
        author: "bo".to_owned(),
        state: None,
    };
    assert!(matches!(adapter.submit(Access::Edit, reply), Err(AdapterError::Conflict(_))));
    assert!(adapter.view().annotations.is_empty(), "the refused reply added nothing");
}

#[test]
fn a_status_reply_is_a_named_reply_and_survives_the_copy() {
    let mut ada = open(1);
    let mut bo = open(1);
    let add = note("ada-1", "please review", "ada");
    ada.submit(Access::Edit, add.clone()).expect("the note");
    bo.apply(add).expect("the accepted note");

    let status = PdfChange::Reply {
        name: "bo-status".to_owned(),
        parent: "ada-1".to_owned(),
        text: None,
        author: "bo".to_owned(),
        state: Some(ReviewState::Accepted),
    };
    bo.submit(Access::Edit, status.clone()).expect("the status");
    ada.apply(status).expect("the accepted status");
    for adapter in [&ada, &bo] {
        let reply = adapter.view().annotation("bo-status").cloned().expect("the status reply");
        assert_eq!(reply.state.as_deref(), Some("Accepted"));
        assert_eq!(reply.in_reply_to.as_deref(), Some("ada-1"));
        assert_eq!(reply.contents.as_deref(), Some("Accepted set by bo"));
    }

    // The status survives the delete copy: the restored reply is still a status reply.
    let delete = PdfChange::DeleteAnnotation { name: "bo-status".to_owned() };
    let applied = ada.submit(Access::Edit, delete.clone()).expect("the delete");
    bo.apply(delete).expect("the accepted delete");
    let restored = ada.submit(Access::Edit, PdfChange::RestoreAnnotation { copy: applied.copy, body: None }).expect("the undo");
    bo.apply(PdfChange::RestoreAnnotation { copy: None, body: restored.body }).expect("the broadcast restore");
    for adapter in [&ada, &bo] {
        let reply = adapter.view().annotation("bo-status").cloned().expect("the restored reply");
        assert_eq!(reply.state.as_deref(), Some("Accepted"));
        assert_eq!(reply.in_reply_to.as_deref(), Some("ada-1"));
    }
}

#[test]
fn a_field_value_is_a_whole_string_merge() {
    let mut ada = open(1);
    let mut bo = open(1);
    // The fixture has no form; a session refuses a field the document does not have.
    let set = PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() };
    assert!(matches!(ada.submit(Access::Edit, set.clone()), Err(AdapterError::Conflict(_))));
    assert!(matches!(bo.apply(set), Err(AdapterError::Conflict(_))));
    assert_eq!(ada.view(), bo.view());
}

#[test]
fn a_reconnecting_client_catches_up_from_the_committed_base() {
    let mut ada = open(2);
    let mut bo = open(2);

    // A change lands while both are connected; the room commits the head.
    let add = note("ada-1", "before the drop", "ada");
    ada.submit(Access::Edit, add.clone()).expect("the note");
    bo.apply(add.clone()).expect("the accepted note");
    let committed = ada.save().expect("the commit writes the base");

    // Bo reconnects from the committed file, not from the original bytes: the journal cursor is
    // the committed version, so the base already carries the first change.
    let mut reconnected = PdfAdapter::open("reconnected.pdf", committed).expect("the base opens");
    assert_eq!(names(&reconnected), vec!["ada-1".to_owned()]);
    assert!(matches!(reconnected.apply(add), Err(AdapterError::Conflict(_))), "the base is not replayed as a tail change");

    // The tail made after the commit: a reply on page 0 and a structural insert, in the room's
    // order. The reconnecting replica applies exactly those and reaches the head.
    let reply = reply_change();
    ada.submit(Access::Edit, reply.clone()).expect("the reply");
    bo.apply(reply.clone()).expect("the accepted reply");
    let insert = PdfChange::InsertPage { at: 1, copy: ada.page_copy(1).expect("a one-page copy") };
    ada.submit(Access::Edit, insert.clone()).expect("the insert");
    bo.apply(insert.clone()).expect("the accepted insert");
    for change in [reply, insert] {
        reconnected.apply(change).expect("the journal tail replays");
    }
    assert_eq!(reconnected.view(), ada.view(), "the reconnected replica reaches the head");
    assert_eq!(reconnected.view(), bo.view(), "and agrees with the client that stayed connected");
    assert_eq!(reconnected.page_count(), 3);
}

#[test]
fn three_clients_comment_different_pages_and_converge() {
    let mut ada = open(3);
    let mut bo = open(3);
    let mut cy = open(3);
    let c0 = note_on("ada-p0", 0, "first", "ada");
    let c1 = note_on("bo-p1", 1, "second", "bo");
    let c2 = note_on("cy-p2", 2, "third", "cy");

    // Each client authors one comment on its own page; the room broadcasts each accepted change
    // to the other two. The authors keep the name the room accepted (its `/NM`).
    ada.submit(Access::Edit, c0.clone()).expect("ada comments page 0");
    for adapter in [&mut bo, &mut cy] {
        adapter.apply(c0.clone()).expect("the accepted comment");
    }
    bo.submit(Access::Edit, c1.clone()).expect("bo comments page 1");
    for adapter in [&mut ada, &mut cy] {
        adapter.apply(c1.clone()).expect("the accepted comment");
    }
    cy.submit(Access::Edit, c2.clone()).expect("cy comments page 2");
    for adapter in [&mut ada, &mut bo] {
        adapter.apply(c2.clone()).expect("the accepted comment");
    }

    for adapter in [&ada, &bo, &cy] {
        let view = adapter.view();
        assert_eq!(view.annotations.len(), 3, "every replica holds all three comments");
        for (name, page) in [("ada-p0", 0), ("bo-p1", 1), ("cy-p2", 2)] {
            let annotation = view.annotation(name).expect("the comment is on every replica");
            assert_eq!(annotation.page, page, "{name} stays on its page");
        }
        assert_eq!(adapter.page_count(), 3, "no client's comment renumbers a page");
    }
    assert_eq!(ada.view(), bo.view());
    assert_eq!(ada.view(), cy.view());

    // A late joiner replays the three accepted changes in order and sees the same document.
    let mut late = open(3);
    for change in [c0, c1, c2] {
        late.apply(change).expect("the journal replays");
    }
    assert_eq!(late.view(), ada.view());
}

#[test]
fn a_commenter_annotates_and_a_viewer_reads_only() {
    let mut editor = open(2);
    let mut commenter = open(2);
    let mut viewer = open(2);

    let add = note("ada-1", "please look", "ada");
    editor.submit(Access::Edit, add.clone()).expect("the editor's note");
    commenter.apply(add.clone()).expect("the accepted note");
    viewer.apply(add).expect("the accepted note");

    // A commenter may reply and change the comment body: annotation changes only.
    let reply = reply_change();
    commenter.submit(Access::Comment, reply.clone()).expect("a commenter may reply");
    editor.apply(reply.clone()).expect("the accepted reply");
    viewer.apply(reply).expect("the accepted reply");
    let body = PdfChange::SetAnnotationContents { name: "ada-1".to_owned(), text: "look here".to_owned() };
    commenter.submit(Access::Comment, body.clone()).expect("a commenter may edit a comment body");
    editor.apply(body).expect("the accepted body");
    assert_eq!(editor.view().annotation("ada-1").and_then(|annotation| annotation.contents.clone()).as_deref(), Some("look here"));

    // A commenter may not rotate, delete or duplicate a page, nor write a form value; every
    // refusal happens before the replica changes.
    for change in [
        PdfChange::RotatePages { pages: vec![0], degrees: 90 },
        PdfChange::DeletePages { pages: vec![1] },
        PdfChange::DuplicatePages { pages: vec![0], at: None },
        PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() },
    ] {
        let before = commenter.view();
        assert!(matches!(commenter.submit(Access::Comment, change), Err(AdapterError::Forbidden)));
        assert_eq!(commenter.view(), before, "a refused commenter change leaves the replica as it was");
    }

    // A viewer may not even comment.
    let before = viewer.view();
    assert!(matches!(viewer.submit(Access::View, note("cy-1", "x", "cy")), Err(AdapterError::Forbidden)));
    assert_eq!(viewer.view(), before, "a refused viewer change leaves the replica as it was");
}

#[test]
fn an_encrypted_document_is_refused_before_it_opens() {
    // An owner-password-only file opens without a password, and the adapter still refuses it: a
    // collaborative replica would have to write through the encryption handler, and TASK §9 asks
    // for a correct refusal rather than a silent read-only mode.
    assert!(matches!(PdfAdapter::open("encrypted.pdf", encrypted_fixture("")), Err(AdapterError::Encrypted)));

    // With a user password the engine refuses the open first; the adapter reports the same
    // encryption refusal, not a generic parse error.
    assert!(matches!(PdfAdapter::open("locked.pdf", encrypted_fixture("user")), Err(AdapterError::Encrypted)));
}

#[test]
fn a_large_document_edits_and_commits() {
    const PAGES: usize = 600;
    let mut ada = open(PAGES);
    assert_eq!(ada.page_count(), PAGES);

    // Comments at both ends and a rotation in the middle: every page stays addressable.
    ada.submit(Access::Edit, note_on("ada-first", 0, "cover", "ada")).expect("a comment on page 0");
    ada.submit(Access::Edit, note_on("ada-last", PAGES - 1, "back cover", "ada")).expect("a comment on the last page");
    ada.submit(Access::Edit, PdfChange::RotatePages { pages: vec![PAGES / 2], degrees: 180 }).expect("a rotation");

    // A commenter's change on the last page reaches a second replica.
    let tail = note_on("bo-last", PAGES - 1, "seen", "bo");
    ada.submit(Access::Edit, tail.clone()).expect("a second comment on the last page");
    let mut bo = open(PAGES);
    bo.apply(tail).expect("the accepted comment");
    assert_eq!(bo.view().annotation("bo-last").map(|annotation| annotation.page), Some(PAGES - 1));
    assert_eq!(bo.page_count(), PAGES);

    // The commit stays a readable PDF with every page and the annotations.
    let committed = PdfAdapter::open("large.pdf", ada.save().expect("a 600-page commit writes")).expect("the commit opens");
    assert_eq!(committed.page_count(), PAGES);
    assert_eq!(committed.view().annotation("ada-first").map(|annotation| annotation.page), Some(0));
    assert_eq!(committed.view().annotation("ada-last").map(|annotation| annotation.page), Some(PAGES - 1));
    assert_eq!(committed.view().annotation("bo-last").map(|annotation| annotation.page), Some(PAGES - 1));
    assert_eq!(committed.view().page(PAGES / 2).map(|page| page.rotation), Some(180));
}

#[test]
fn a_field_value_is_a_resolved_whole_string_write() {
    let mut ada = open(1);
    let mut bo = open(1);
    // The fixture has no form: the resolved write is refused by the document, on every replica,
    // before anything changes. The user path to this write is `edit_text` on a live session.
    let set = PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() };
    assert!(matches!(ada.apply(set.clone()), Err(AdapterError::Conflict(_))));
    assert!(matches!(bo.apply(set), Err(AdapterError::Conflict(_))));
    assert_eq!(ada.view(), bo.view());
}

// ── increment 1.11: the two whole-string properties on `Texts` ───────────────

/// A form replica whose `name` field starts at `draft`.
fn form() -> PdfAdapter {
    PdfAdapter::open("form.pdf", acroform("draft")).expect("the form opens")
}

fn field_text(replica: &PdfAdapter) -> String {
    replica.view().field("name").and_then(|field| field.value.clone()).expect("the field is in the view")
}

fn apply_entries(session: &mut PdfSession<MockHub>, replica: &mut PdfAdapter, entries: &[Entry]) {
    for entry in entries {
        session.apply_entry(replica, entry).expect("the accepted text operation applies");
    }
}

#[test]
fn a_field_value_merges_through_texts_whatever_the_order() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut bo = live_session(&hub, Access::Edit, "bo", Join::New);
    let mut ada_doc = form();
    let mut bo_doc = form();
    let field = TextTarget::Field("name".to_owned());

    // The first edit seeds the text from the value the form already shows. A peer must see the
    // seed operations before it can name a character of its own.
    let seed = ada.edit_text(&field, "draft", "draft").expect("the seed");
    apply_entries(&mut ada, &mut ada_doc, &seed.entries);
    apply_entries(&mut bo, &mut bo_doc, &seed.entries);

    // Both append a word to the same characters, each from its own view of them.
    let ada_edit = ada.edit_text(&field, "draft", "draft copy").expect("Ada's edit");
    let bo_edit = bo.edit_text(&field, "draft", "draft final").expect("Bo's edit");

    // Each replica takes both edits, in opposite orders; the same operations read the same text.
    apply_entries(&mut ada, &mut ada_doc, &ada_edit.entries);
    apply_entries(&mut ada, &mut ada_doc, &bo_edit.entries);
    apply_entries(&mut bo, &mut bo_doc, &bo_edit.entries);
    apply_entries(&mut bo, &mut bo_doc, &ada_edit.entries);

    let (ada_value, bo_value) = (field_text(&ada_doc), field_text(&bo_doc));
    assert_eq!(ada_value, bo_value, "the replicas converge whatever order the entries arrive in");
    assert!(ada_value.starts_with("draft"), "the base stays: {ada_value:?}");
    assert!(ada_value.contains("copy") && ada_value.contains("final"), "both appended words survive: {ada_value:?}");
}

#[test]
fn the_text_layout_reads_the_same_in_any_order_and_on_a_repeat() {
    use crate::text;

    let (seed, next) = text::seed("draft", ReplicaId(1), 0);
    let base = text::layout(&seed);
    let (ada, _) = text::diff(&base, "draft copy", ReplicaId(1), next);
    let (bo, _) = text::diff(&base, "draft final", ReplicaId(2), 0);
    let mut all: Vec<TextOp> = seed.clone();
    all.extend(&ada);
    all.extend(&bo);

    let value = text::value(&all);
    let mut reversed = all.clone();
    reversed.reverse();
    reversed.extend(all.clone());
    assert_eq!(text::value(&reversed), value, "the same operations read the same in any order and on a repeat");
    assert!(value.contains("copy") && value.contains("final"), "both edits survive: {value:?}");
}

#[test]
fn two_clients_editing_one_comment_body_converge_through_texts() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut bo = live_session(&hub, Access::Edit, "bo", Join::New);
    let mut ada_doc = open(1);
    let mut bo_doc = open(1);
    let body = TextTarget::Annotation("ada-1".to_owned());

    // The comment itself is an ordinary merge-class change; its body is then a text.
    let add = note("ada-1", "draft", "ada");
    let sequence = ada.submit(add.clone()).expect("the note is sequenced");
    let add_entry = Entry { sequence, body: PdfSchema.body(&add).expect("the note body") };
    apply_entries(&mut ada, &mut ada_doc, std::slice::from_ref(&add_entry));
    apply_entries(&mut bo, &mut bo_doc, &[add_entry]);

    let seed = ada.edit_text(&body, "draft", "draft").expect("the seed");
    apply_entries(&mut ada, &mut ada_doc, &seed.entries);
    apply_entries(&mut bo, &mut bo_doc, &seed.entries);

    // Ada adds a sentence; Bo edits the same body from the same characters.
    let ada_edit = ada.edit_text(&body, "draft", "draft, reviewed").expect("Ada's edit");
    let bo_edit = bo.edit_text(&body, "draft", "draft, seen").expect("Bo's edit");
    apply_entries(&mut bo, &mut bo_doc, &ada_edit.entries);
    apply_entries(&mut bo, &mut bo_doc, &bo_edit.entries);
    apply_entries(&mut ada, &mut ada_doc, &bo_edit.entries);
    apply_entries(&mut ada, &mut ada_doc, &ada_edit.entries);

    let contents =
        |replica: &PdfAdapter| replica.view().annotation("ada-1").and_then(|annotation| annotation.contents.clone()).expect("the comment stays");
    assert_eq!(contents(&ada_doc), contents(&bo_doc), "the comment body converges");
    let value = contents(&ada_doc);
    assert!(value.contains("reviewed") && value.contains("seen"), "both sentences survive: {value:?}");
}

#[test]
fn an_edit_undoes_through_its_inverse() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut ada_doc = form();
    let field = TextTarget::Field("name".to_owned());

    let seed = ada.edit_text(&field, "draft", "draft").expect("the seed");
    apply_entries(&mut ada, &mut ada_doc, &seed.entries);
    let edit = ada.edit_text(&field, "draft", "draft copy").expect("the edit");
    apply_entries(&mut ada, &mut ada_doc, &edit.entries);
    assert_eq!(field_text(&ada_doc), "draft copy");

    // The undo is the edit's inverse submitted as an ordinary text operation, not a whole-string
    // overwrite: only the characters this edit inserted are removed.
    let undo = ada.undo_text(&field, &edit.inverse).expect("the inverse submits");
    apply_entries(&mut ada, &mut ada_doc, &undo);
    assert_eq!(field_text(&ada_doc), "draft", "the inverse puts the value back");
}

#[test]
fn a_session_that_never_saw_the_text_refuses_to_edit_it() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let field = TextTarget::Field("name".to_owned());
    ada.edit_text(&field, "draft", "draft copy").expect("the first session writes the text");

    // A second session holds the same document but never received the operations, so it cannot
    // name the characters it would delete; it is refused instead of seeding a duplicate.
    let mut fresh = live_session(&hub, Access::Edit, "bo", Join::New);
    assert!(matches!(fresh.edit_text(&field, "draft copy", "draft copy!"), Err(AdapterError::Invalid(_))));
}

#[test]
fn roles_gate_the_text_path_before_a_character_moves() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut bo = live_session(&hub, Access::Comment, "bo", Join::New);
    let mut cy = live_session(&hub, Access::View, "cy", Join::New);
    let mut ada_doc = form();
    let field = TextTarget::Field("name".to_owned());
    let body = TextTarget::Annotation("ada-1".to_owned());

    let seed = ada.edit_text(&field, "draft", "draft").expect("the seed");
    apply_entries(&mut ada, &mut ada_doc, &seed.entries);

    // A viewer is refused before the relay sequences anything, and the form does not move.
    assert!(matches!(cy.edit_text(&field, "draft", "x"), Err(AdapterError::Forbidden)));
    assert_eq!(field_text(&ada_doc), "draft");

    // A commenter may edit a comment body but not a form value; the field is unchanged.
    bo.edit_text(&body, "look", "look").expect("a commenter may write a comment body");
    assert!(matches!(bo.edit_text(&field, "draft", "Bo"), Err(AdapterError::Forbidden)));
    assert_eq!(field_text(&ada_doc), "draft");
}

#[test]
fn a_whole_string_change_is_directed_to_the_text_path() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    for change in [
        PdfChange::SetAnnotationContents { name: "ada-1".to_owned(), text: "x".to_owned() },
        PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() },
    ] {
        assert!(matches!(ada.submit(change), Err(AdapterError::Unsupported(_))), "the resolved write is not an operation");
    }
}

#[test]
fn a_late_joiner_replays_the_text_operations() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut ada_doc = form();
    let field = TextTarget::Field("name".to_owned());
    let seed = ada.edit_text(&field, "draft", "draft").expect("the seed");
    apply_entries(&mut ada, &mut ada_doc, &seed.entries);
    let edit = ada.edit_text(&field, "draft", "draft copy").expect("the edit");
    apply_entries(&mut ada, &mut ada_doc, &edit.entries);

    // The text operations are journaled like any lock-free body, so a late joiner replays them.
    let mut late = live_session(&hub, Access::Edit, "cy", Join::New);
    let mut late_doc = form();
    assert_eq!(late.replay(&mut late_doc).expect("the tail replays"), seed.entries.len() + edit.entries.len());
    assert_eq!(field_text(&late_doc), "draft copy", "the tail carries the operations, not only the resolved word");
}

#[test]
fn three_clients_follow_ordered_structural_changes_while_they_comment() {
    let mut ada = open(3);
    let mut bo = open(3);
    let mut cy = open(3);

    // Each client authors one comment on its own page; every accepted change reaches the others.
    let c0 = note_on("ada-p0", 0, "first", "ada");
    let c1 = note_on("bo-p1", 1, "second", "bo");
    let c2 = note_on("cy-p2", 2, "third", "cy");
    ada.submit(Access::Edit, c0.clone()).expect("ada comments page 0");
    bo.apply(c0.clone()).expect("the accepted comment");
    cy.apply(c0).expect("the accepted comment");
    bo.submit(Access::Edit, c1.clone()).expect("bo comments page 1");
    ada.apply(c1.clone()).expect("the accepted comment");
    cy.apply(c1).expect("the accepted comment");
    cy.submit(Access::Edit, c2.clone()).expect("cy comments page 2");
    ada.apply(c2.clone()).expect("the accepted comment");
    bo.apply(c2).expect("the accepted comment");

    // The room orders three structural changes by three different participants: a rotation, a
    // delete of a page that carries a comment, and an insert of a whole page from another file.
    let rotate = PdfChange::RotatePages { pages: vec![0], degrees: 90 };
    ada.submit(Access::Edit, rotate.clone()).expect("ada rotates page 0");
    bo.apply(rotate.clone()).expect("the accepted rotation");
    cy.apply(rotate).expect("the accepted rotation");

    let delete = PdfChange::DeletePages { pages: vec![1] };
    bo.submit(Access::Edit, delete.clone()).expect("bo deletes his own page");
    ada.apply(delete.clone()).expect("the accepted delete");
    cy.apply(delete).expect("the accepted delete");

    let insert = PdfChange::InsertPage { at: 2, copy: fixture(1) };
    cy.submit(Access::Edit, insert.clone()).expect("cy inserts a page");
    ada.apply(insert.clone()).expect("the accepted insert");
    bo.apply(insert).expect("the accepted insert");

    // Every participant followed the same order: one page fewer, one page in, and the comment on
    // the deleted page is gone on all three.
    for adapter in [&ada, &bo, &cy] {
        assert_eq!(adapter.page_count(), 3, "the structural changes keep one page count on every replica");
        assert_eq!(adapter.view().page(0).map(|page| page.rotation), Some(90));
        assert_eq!(names(adapter), vec!["ada-p0".to_owned(), "cy-p2".to_owned()], "the comment on the deleted page is gone");
    }
    assert_eq!(ada.view(), bo.view());
    assert_eq!(ada.view(), cy.view());
}

#[test]
fn a_commit_keeps_links_and_bookmarks() {
    let mut adapter = PdfAdapter::open("linked.pdf", linked_and_bookmarked()).expect("the fixture opens");
    assert_eq!(adapter.view().outline.iter().map(|node| node.title.as_str()).collect::<Vec<_>>(), vec!["Chapter 1", "Chapter 2"]);

    adapter.submit(Access::Edit, note("ada-1", "kept", "ada")).expect("a comment");
    let bytes = adapter.save().expect("the commit writes the working file");

    // The committed file still resolves the link and both bookmarks to their pages.
    let mut session = Session::new();
    let id = session.open_new("committed.pdf".to_owned(), Arc::new(bytes)).expect("the committed file opens");
    let document = session.get(id).expect("the document is open");
    let outline: Vec<(String, Option<usize>)> = document.info.outline.iter().map(|item| (item.title.clone(), item.page)).collect();
    assert_eq!(outline, vec![("Chapter 1".to_owned(), Some(0)), ("Chapter 2".to_owned(), Some(1))]);
    assert_eq!(document.info.links.len(), 1);
    assert!(matches!(&document.info.links[0].target, LinkTarget::Uri(uri) if uri.as_str() == "https://example.com/"));
    assert!(
        document.info.annotations.iter().any(|annotation| annotation.name.as_deref() == Some("ada-1")),
        "the comment is in the commit beside the link and the bookmarks"
    );
}

// ── increment 2: the RFC-0020 contract seams over `craft-live` ─────────────────

/// A participant on the shared in-process relay, joined through `PdfSession`.
fn live_session(hub: &Arc<MockHub>, access: Access, display: &str, join: Join) -> PdfSession<MockHub> {
    PdfSession::join(Arc::clone(hub), DocumentId::new("file-1"), display, access, join).expect("the session joins")
}

#[test]
fn two_clients_converge_through_the_contract_session() {
    let hub = Arc::new(MockHub::new());
    let mut author = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut replica = open(1);

    let add = note("ada-1", "hello", "ada");
    let first = author.submit(add.clone()).expect("the session sequences the comment");
    assert_eq!(first, Sequence(1));
    replica.apply(add).expect("the author applies its accepted change");

    let rotate = PdfChange::RotatePages { pages: vec![0], degrees: 90 };
    let second = author.submit(rotate.clone()).expect("the session sequences the rotation");
    assert_eq!(second, Sequence(2));
    replica.apply(rotate).expect("the accepted rotation");
    assert_eq!(author.sequence(), Sequence(2));

    // A late peer joins at the persistent counter and replays the tail it missed.
    let mut late = live_session(&hub, Access::Edit, "bo", Join::New);
    assert_eq!(late.tail().len(), 2);
    let mut late_doc = open(1);
    assert_eq!(late.replay(&mut late_doc).expect("the tail replays"), 2);
    assert_eq!(replica.view().pages, late_doc.view().pages);
    assert_eq!(names(&replica), names(&late_doc));
    assert_eq!(late_doc.view().page(0).map(|page| page.rotation), Some(90));
}

#[test]
fn the_page_tree_scope_serialises_structural_changes() {
    let hub = Arc::new(MockHub::new());
    let ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut bo = live_session(&hub, Access::Edit, "bo", Join::New);
    let document = DocumentId::new("file-1");
    let scope = Scope::new(PAGE_TREE_SCOPE);

    // The first client holds the tree; the second's ordered change is refused, not queued.
    hub.acquire(&document, ada.session(), &scope, 30_000).expect("the page tree is locked");
    assert!(matches!(bo.submit(PdfChange::RotatePages { pages: vec![0], degrees: 90 }), Err(AdapterError::Conflict(_))));
    hub.release(&document, ada.session(), &scope).expect("the tree is released");
    bo.submit(PdfChange::RotatePages { pages: vec![0], degrees: 90 }).expect("the ordered change goes once the tree is free");
}

#[test]
fn roles_are_enforced_before_the_session_accepts_a_change() {
    let hub = Arc::new(MockHub::new());
    let mut viewer = live_session(&hub, Access::View, "cy", Join::New);
    assert!(matches!(viewer.submit(note("cy-1", "x", "cy")), Err(AdapterError::Forbidden)));

    // The contract enforces the same role one layer down.
    let document = DocumentId::new("file-1");
    let request = JoinRequest { display: "di".to_owned(), role: Role::View, resume: Join::New };
    let joined = hub.join(&document, &request).expect("a viewer joins");
    let body = PdfSchema.body(&note("di-1", "x", "di")).expect("the schema writes a body");
    assert!(matches!(hub.submit(&document, &joined.session, body), Err(SessionError::ReadOnly)));

    // A commenter may comment but not restructure or fill a form.
    let mut commenter = live_session(&hub, Access::Comment, "bo", Join::New);
    commenter.submit(note("bo-1", "agreed", "bo")).expect("a commenter may comment");
    assert!(matches!(commenter.submit(PdfChange::RotatePages { pages: vec![0], degrees: 90 }), Err(AdapterError::Forbidden)));
    assert!(matches!(commenter.submit(PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() }), Err(AdapterError::Forbidden)));
}

#[test]
fn presence_reaches_peers_without_touching_the_document() {
    let hub = Arc::new(MockHub::new());
    let ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let cy = live_session(&hub, Access::View, "cy", Join::New);

    ada.publish("page", b"3".to_vec()).expect("presence publishes");
    cy.publish("cursor", b"1".to_vec()).expect("a viewer may publish presence");
    let peers = cy.peers().expect("the snapshot reads");
    let seen: Vec<(&str, &str)> = peers.iter().map(|entry| (entry.peer.display.as_str(), entry.kind.as_str())).collect();
    assert!(seen.contains(&("ada", "page")), "the editor's page is visible: {seen:?}");
    assert!(seen.contains(&("cy", "cursor")), "the viewer's cursor is visible: {seen:?}");
}

#[test]
fn the_room_feed_carries_each_peers_page_and_selection() {
    let hub = Arc::new(MockHub::new());
    let ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let cy = live_session(&hub, Access::View, "cy", Join::New);

    ada.publish_page(2).expect("the editor's page publishes");
    let selection = PageSelection { page: 1, rects: vec![[10.0, 20.0, 30.0, 40.0], [10.0, 42.0, 28.0, 56.0]] };
    cy.publish_selection(Some(&selection)).expect("a viewer publishes its selection");

    // Each side reads the other through the same contract snapshot; the local reader is skipped.
    let seen_by_ada = ada.room().expect("the room reads");
    assert_eq!(seen_by_ada.me.name, "ada");
    assert_eq!(seen_by_ada.me.access, Access::Edit);
    assert_eq!(seen_by_ada.peers.len(), 1);
    let cy_seen = &seen_by_ada.peers[0];
    assert_eq!((cy_seen.name.as_str(), cy_seen.access), ("cy", Access::View), "the relay's role reaches the row");
    assert_eq!(cy_seen.page, None, "cy published no page");
    assert_eq!(cy_seen.selection.as_ref(), Some(&selection));

    let seen_by_cy = cy.room().expect("a view-only session reads the room");
    assert_eq!(seen_by_cy.me.access, Access::View);
    assert_eq!(seen_by_cy.peers.len(), 1);
    assert_eq!(seen_by_cy.peers[0].name, "ada");
    assert_eq!(seen_by_cy.peers[0].page, Some(2));
    assert_eq!(seen_by_cy.peers[0].selection, None);

    // Latest wins: a second publish replaces the first, and `None` clears the selection. Cy's own
    // room excludes Cy, so the cleared selection is read from Ada, who sees Cy.
    ada.publish_page(0).expect("a page publish is latest-wins");
    cy.publish_selection(None).expect("a selection clears");
    let seen_by_cy = cy.room().expect("the room reads again");
    assert_eq!(seen_by_cy.peers[0].page, Some(0));
    let seen_by_ada = ada.room().expect("the editor reads the room");
    let cy_seen = seen_by_ada.peers.iter().find(|peer| peer.name == "cy").expect("Cy is in the editor's room");
    assert_eq!(cy_seen.selection, None, "the clear reached the other side");
}

#[test]
fn an_unreadable_presence_payload_keeps_the_peer_and_drops_the_value() {
    let hub = Arc::new(MockHub::new());
    let ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let bo = live_session(&hub, Access::Comment, "bo", Join::New);
    bo.publish(PAGE_KIND, b"not-a-page".to_vec()).expect("the payload publishes");
    bo.publish(craft_live::SELECTION, b"{\"page\":".to_vec()).expect("a truncated payload publishes");

    let room = ada.room().expect("the room reads");
    assert_eq!(room.peers.len(), 1, "version skew does not empty the row");
    assert_eq!(room.peers[0].name, "bo");
    assert_eq!(room.peers[0].access, Access::Comment);
    assert_eq!((room.peers[0].page, room.peers[0].selection.clone()), (None, None));

    // A peer that leaves takes its presence with it.
    let mut bo = bo;
    bo.leave().expect("the session leaves");
    assert!(ada.room().expect("the room reads after the leave").peers.is_empty());
}

#[test]
fn a_page_selection_round_trips_through_its_payload() {
    let selection = PageSelection { page: 7, rects: vec![[1.0, 2.0, 3.0, 4.0]] };
    assert_eq!(PageSelection::from_payload(&selection.to_payload()), Some(selection));
    for payload in [&b"null"[..], b"{}", b"{\"page\":1}", b"{\"page\":1,\"rects\":[[1,2,3]]}"] {
        assert_eq!(PageSelection::from_payload(payload), None, "{:?} is not a selection", String::from_utf8_lossy(payload));
    }
}

#[test]
fn a_comment_body_has_a_text_id_on_the_contract() {
    let hub = Arc::new(MockHub::new());
    let ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let change = PdfChange::SetAnnotationContents { name: "ada-1".to_owned(), text: "hi".to_owned() };
    let id = PdfSchema.text_id(&change).expect("a comment body is a text");
    assert_eq!(id.as_str(), "text:annotation:ada-1");
    ada.create_text(&change).expect("the text is created").expect("a comment body has a text id");

    // The engine behind `Texts` takes a causal operation and the adapter reads the text back.
    let document = DocumentId::new("file-1");
    hub.apply(&document, &id, &TextOp::Insert { id: ElementId { replica: ReplicaId(1), counter: 0 }, after: None, text: 'h' })
        .expect("the engine takes an insert");
    assert_eq!(ada.text(&change).expect("the text reads").as_deref(), Some("h"));
    assert_eq!(ada.text(&note("x", "y", "z")).expect("not a text"), None);
}

#[test]
fn every_change_round_trips_through_the_contract_body() {
    let changes = vec![
        note("ada-1", "hello", "ada"),
        PdfChange::SetAnnotationContents { name: "ada-1".to_owned(), text: "hello".to_owned() },
        PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() },
        PdfChange::RotatePages { pages: vec![0], degrees: 90 },
        PdfChange::InsertPage { at: 1, copy: b"%PDF-1.7\n".to_vec() },
        PdfChange::DeleteAnnotation { name: "ada-1".to_owned() },
    ];
    for change in changes {
        let body = PdfSchema.body(&change).expect("the schema writes a body");
        let back = PdfSchema.change(&body).expect("the schema reads its own body");
        assert_eq!(back, change);
    }

    // A body from another kind or an opaque frame is refused, never guessed at.
    let foreign = Body::Crdt { kind: "craft.text".to_owned(), payload: b"{}".to_vec() };
    assert!(matches!(PdfSchema.change(&foreign), Err(AdapterError::Unsupported(_))));
    let frame = Body::Frame(Frame::new(b"x".to_vec()));
    assert!(matches!(PdfSchema.change(&frame), Err(AdapterError::Unsupported(_))));
}

// ── increment 1.12: the cabinet's commit and the role rule ──────────────────

/// A cabinet that answers like the contract: an accepted commit becomes the copy it holds, and a
/// commit that names another etag is stale. The recorded requests are shared with the test, and
/// `down` answers `Unavailable` that many times first (the network, not a stale etag).
#[derive(Clone, Default)]
struct FakeCabinet {
    held: Arc<std::sync::Mutex<Option<Committed>>>,
    received: Arc<std::sync::Mutex<Vec<CommitRequest>>>,
    attempts: Arc<std::sync::Mutex<Vec<CommitRequest>>>,
    down: Arc<std::sync::Mutex<u32>>,
}

impl FakeCabinet {
    /// A cabinet that already holds another copy under `etag`.
    fn holding(etag: &str) -> Self {
        let cabinet = Self::default();
        *cabinet.held.lock().expect("the fake cabinet's lock") = Some(Committed { version: 4, etag: etag.to_owned() });
        cabinet
    }

    /// A cabinet the network cannot reach for the next `n` commits.
    fn down_for(n: u32) -> Self {
        let cabinet = Self::default();
        *cabinet.down.lock().expect("the fake cabinet's lock") = n;
        cabinet
    }

    fn accepted(&self) -> Vec<CommitRequest> {
        self.received.lock().expect("the fake cabinet's lock").clone()
    }

    fn attempted(&self) -> Vec<CommitRequest> {
        self.attempts.lock().expect("the fake cabinet's lock").clone()
    }
}

impl Cabinet for FakeCabinet {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
        let mut down = self.down.lock().expect("the fake cabinet's lock");
        self.attempts.lock().expect("the fake cabinet's lock").push(request.clone());
        if *down > 0 {
            *down -= 1;
            return Err(CabinetError::Unavailable("the network is down".to_owned()));
        }
        drop(down);
        let mut held = self.held.lock().expect("the fake cabinet's lock");
        let actual = held.as_ref().map(|committed| committed.etag.clone());
        if actual.as_deref() != request.expected.as_deref() {
            return Err(CabinetError::Stale { expected: request.expected.clone(), actual: actual.unwrap_or_default() });
        }
        self.received.lock().expect("the fake cabinet's lock").push(request.clone());
        let committed = Committed { version: request.version, etag: sha256(&request.bytes) };
        *held = Some(committed.clone());
        Ok(committed)
    }
}

#[test]
fn the_callback_carries_the_bytes_and_the_expected_etag() {
    let bytes = b"%PDF-1.7 first".to_vec();
    let request = CommitRequest::new("file-1", 1, Some("etag-0".to_owned()), bytes.clone());
    assert_eq!(request.idempotency_key(), format!("file-1:1:{}", sha256(&bytes)));

    let body = request.callback();
    assert_eq!(body["fileId"], "file-1");
    assert_eq!(body["version"], 1);
    assert_eq!(body["sha256"], sha256(&bytes));
    assert_eq!(body["expectedVersion"], "etag-0");
    let encoded = body["bytes"].as_str().expect("the bytes travel as base64");
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).expect("the bytes decode");
    assert_eq!(decoded, bytes);

    // A file's first commit has no copy to replace, and a replay of the same publish keeps its key.
    let first = CommitRequest::new("file-1", 1, None, bytes);
    assert!(first.callback().get("expectedVersion").is_none(), "the first commit names no predecessor");
    assert_eq!(first.idempotency_key(), first.clone().idempotency_key(), "a retried publish is one version");
}

#[test]
fn a_stale_etag_is_the_cabinets_409_and_leaves_the_link_alone() {
    let mut link = CabinetLink::new(FakeCabinet::default(), "file-1");
    let first = link.commit(b"one".to_vec()).expect("the cabinet takes the first commit");
    assert_eq!(first.version, 1);
    assert_eq!(first.etag, sha256(b"one"));

    // Somebody else published a newer copy: the cabinet holds an etag this commit does not name.
    let mut stale = CabinetLink::from_copy(FakeCabinet::holding("someone-elses-etag"), "file-1", 7, first.etag.clone());
    let refused = stale.commit(b"two".to_vec()).expect_err("the cabinet refuses the commit");
    let message = refused.to_string();
    assert!(matches!(refused, AdapterError::Conflict(_)), "a stale etag is the cabinet's 409: {message}");
    assert!(message.contains("409") && message.contains("someone-elses-etag"), "the refusal names both etags: {message}");
    assert_eq!(stale.version(), 7, "a refused commit does not renumber the room");
    assert_eq!(stale.expected(), Some(first.etag.as_str()), "the link keeps the etag it had");
    assert!(stale.last().is_none(), "nothing was accepted");
}

#[test]
fn accepted_commits_advance_the_version_and_the_expected_etag() {
    let mut link = CabinetLink::new(FakeCabinet::default(), "file-1");
    assert_eq!((link.version(), link.expected()), (0, None));

    let first = link.commit(b"one".to_vec()).expect("the first commit");
    assert_eq!(first.version, 1);
    assert_eq!(link.expected(), Some(first.etag.as_str()));

    let second = link.commit(b"two".to_vec()).expect("the second commit replaces the first");
    assert_eq!(second.version, 2);
    assert_eq!(second.etag, sha256(b"two"));
    assert_eq!(link.version(), 2);
    assert_eq!(link.expected(), Some(second.etag.as_str()));
    assert_eq!(link.last(), Some(&second));
}

#[test]
fn the_rooms_base_reaches_the_cabinet_as_its_next_version() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut replica = open(1);
    let comment = note("ada-1", "hello", "ada");
    ada.submit(comment.clone()).expect("the session accepts the comment");
    replica.apply(comment).expect("the author applies it");
    let base = replica.save().expect("the room's base saves");

    let mut link = CabinetLink::new(FakeCabinet::default(), "file-1");
    let committed = link.commit(base.clone()).expect("the cabinet takes the room's base");
    assert_eq!(committed.etag, sha256(&base), "the cabinet's etag is the base it received");

    // What the cabinet serves is the room's own base: it still opens, with the comment in it.
    let reopened = PdfAdapter::open("cabinet.pdf", base).expect("the cabinet's copy reads");
    assert_eq!(reopened.page_count(), 1);
    assert!(reopened.view().annotation("ada-1").is_some(), "the comment survives the commit");
}

#[test]
fn the_role_rule_covers_merge_class_and_structural_changes() {
    let annotation = note("bo-1", "agreed", "bo");
    let delete = PdfChange::DeleteAnnotation { name: "bo-1".to_owned() };
    let field = PdfChange::SetFieldValue { name: "name".to_owned(), value: "Ada".to_owned() };
    let rotate = PdfChange::RotatePages { pages: vec![0], degrees: 90 };
    let body = TextTarget::Annotation("bo-1".to_owned());
    let value = TextTarget::Field("name".to_owned());

    // A viewer may change nothing, whichever class the change is.
    assert!(!Access::View.may_change(&annotation));
    assert!(!Access::View.may_change(&rotate));
    assert!(!Access::View.may_edit(&body));

    // A commenter may write every annotation kind and neither a page nor a form value.
    assert!(Access::Comment.may_change(&annotation));
    assert!(Access::Comment.may_change(&delete));
    assert!(!Access::Comment.may_change(&field));
    assert!(!Access::Comment.may_change(&rotate));
    assert!(Access::Comment.may_edit(&body));
    assert!(!Access::Comment.may_edit(&value));

    // An editor may write both classes and both whole-string properties.
    assert!(Access::Edit.may_change(&field));
    assert!(Access::Edit.may_change(&rotate));
    assert!(Access::Edit.may_edit(&value));
}

#[test]
fn a_refused_structural_change_never_reaches_the_relay() {
    let hub = Arc::new(MockHub::new());
    let mut commenter = live_session(&hub, Access::Comment, "bo", Join::New);
    commenter.submit(note("bo-1", "agreed", "bo")).expect("a commenter may comment");
    assert!(matches!(commenter.submit(PdfChange::RotatePages { pages: vec![0], degrees: 90 }), Err(AdapterError::Forbidden)));
    assert_eq!(commenter.sequence(), Sequence(1), "the refused page change was never sequenced");
}

// ── increment 1.13: the app's Save is the cabinet's commit ──────────────────

#[test]
fn the_sessions_save_publishes_the_callback_and_advances_the_link() {
    let cabinet = FakeCabinet::default();
    let mut save = SessionSave::new(cabinet.clone(), "file-1");
    assert_eq!((save.version(), save.expected(), save.pending(), save.conflict()), (0, None, false, None));

    let base = b"%PDF-1.7 the room's base".to_vec();
    let first = match save.save(base.clone()) {
        SaveAnswer::Committed(committed) => committed,
        other => panic!("the cabinet takes the first base: {other:?}"),
    };
    assert_eq!(first.version, 1);
    assert_eq!(first.etag, sha256(&base));
    assert_eq!(save.version(), 1);
    assert_eq!(save.expected(), Some(first.etag.as_str()));

    // What the cabinet received is the contract's callback: the room's bytes and no predecessor.
    let accepted = cabinet.accepted();
    assert_eq!(accepted.len(), 1);
    let body = accepted[0].callback();
    assert_eq!(body["fileId"], "file-1");
    assert_eq!(body["version"], 1);
    assert_eq!(body["sha256"], sha256(&base));
    let encoded = body["bytes"].as_str().expect("the bytes travel as base64");
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(encoded).expect("the bytes decode"), base);
    assert!(body.get("expectedVersion").is_none(), "the first commit names no predecessor");

    // The next Save replaces the copy the first one made: the callback names its etag and version.
    let second = match save.save(b"%PDF-1.7 second".to_vec()) {
        SaveAnswer::Committed(committed) => committed,
        other => panic!("the cabinet takes the second base: {other:?}"),
    };
    assert_eq!(second.version, 2);
    let accepted = cabinet.accepted();
    assert_eq!(accepted[1].callback()["expectedVersion"], first.etag.as_str());
    assert_eq!(accepted[1].callback()["version"], 2);
    assert!(!save.pending(), "an accepted base leaves nothing queued");
}

#[test]
fn the_sessions_save_publishes_the_rooms_base_and_the_cabinet_serves_it_back() {
    let hub = Arc::new(MockHub::new());
    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut replica = open(1);
    let comment = note("ada-1", "hello", "ada");
    ada.submit(comment.clone()).expect("the session accepts the comment");
    replica.apply(comment).expect("the author applies it");
    let base = replica.save().expect("the room's base saves");

    let cabinet = FakeCabinet::default();
    let mut save = SessionSave::new(cabinet.clone(), "file-1");
    let SaveAnswer::Committed(committed) = save.save(base.clone()) else {
        panic!("the cabinet takes the room's base");
    };
    assert_eq!(committed.etag, sha256(&base));
    assert_eq!(cabinet.accepted()[0].bytes, base, "the cabinet received the room's own bytes");

    let reopened = PdfAdapter::open("cabinet.pdf", base).expect("the cabinet's copy reads");
    assert!(reopened.view().annotation("ada-1").is_some(), "the comment survives the commit");
}

#[test]
fn a_stale_etag_is_the_sessions_409_and_the_room_stays_dirty() {
    let cabinet = FakeCabinet::holding("someone-elses-etag");
    let mut save = SessionSave::from_copy(cabinet.clone(), "file-1", 7, "the-room-etag");
    assert_eq!(save.expected(), Some("the-room-etag"));

    let refused = match save.save(b"%PDF-1.7 local".to_vec()) {
        SaveAnswer::Refused(error) => error,
        other => panic!("the cabinet refuses the commit: {other:?}"),
    };
    assert!(matches!(&refused, AdapterError::Conflict(_)), "a stale etag is the cabinet's 409: {refused}");
    assert!(refused.to_string().contains("409") && refused.to_string().contains("someone-elses-etag"));
    assert_eq!(save.version(), 7, "a refused commit does not renumber the room");
    assert_eq!(save.expected(), Some("the-room-etag"), "the link keeps the etag it had");
    assert!(!save.pending(), "the same expectedVersion cannot succeed until the copy is resolved");
    assert!(save.last().is_none(), "nothing was accepted");
    assert_eq!(save.conflict().map(str::to_owned), Some(refused.to_string()), "the conflict is shown");
    assert!(cabinet.accepted().is_empty(), "nothing was published");
}

#[test]
fn a_retry_replays_the_same_base_and_the_newest_one_waits_behind_it() {
    // The network is down for both Saves: each base is refused, and the newest queues behind the
    // first so a retry never reorders versions.
    let cabinet = FakeCabinet::down_for(2);
    let mut save = SessionSave::new(cabinet.clone(), "file-1");
    let SaveAnswer::Refused(first) = save.save(b"%PDF-1.7 one".to_vec()) else { panic!("the cabinet is down") };
    assert!(matches!(&first, AdapterError::Live(_)), "an unreachable cabinet is retryable: {first}");
    assert!(save.pending());
    assert_eq!(save.conflict(), None, "a network failure is not the 409");
    let SaveAnswer::Refused(second) = save.save(b"%PDF-1.7 two".to_vec()) else { panic!("the cabinet is still down") };
    assert!(matches!(&second, AdapterError::Live(_)));
    assert!(save.pending());

    // The cabinet is back: the unanswered base is published first, the newest behind it.
    let SaveAnswer::Committed(last) = save.retry() else { panic!("the cabinet takes the queue") };
    assert_eq!(last.version, 2, "both bases became versions");
    assert_eq!(last.etag, sha256(b"%PDF-1.7 two"), "the cabinet ends on the newest base");
    assert!(!save.pending());
    let accepted = cabinet.accepted();
    assert_eq!(accepted.len(), 2);
    assert_eq!(accepted[0].bytes, b"%PDF-1.7 one");
    assert_eq!(accepted[1].bytes, b"%PDF-1.7 two");
    // The retry sent the first base's bytes unchanged: the same idempotency key as the lost attempt.
    let attempts = cabinet.attempted();
    assert_eq!(attempts[0].idempotency_key(), attempts[2].idempotency_key());
}

#[test]
fn a_restart_from_the_cabinet_names_the_copy_it_replaces() {
    // A restart that read `CABINET` knows the cabinet's version and etag: the next commit replaces
    // that copy rather than starting the file over.
    let cabinet = FakeCabinet::holding("etag-7");
    let mut save = SessionSave::from_copy(cabinet.clone(), "file-1", 7, "etag-7");
    let SaveAnswer::Committed(committed) = save.save(b"%PDF-1.7 resumed".to_vec()) else {
        panic!("the cabinet takes the resumed base");
    };
    assert_eq!(committed.version, 8);
    assert_eq!(save.version(), 8);
    let body = cabinet.accepted()[0].callback();
    assert_eq!(body["expectedVersion"], "etag-7");
    assert_eq!(body["version"], 8);
}

#[test]
fn a_retry_with_nothing_queued_is_idle() {
    let mut save = SessionSave::new(FakeCabinet::default(), "file-1");
    assert!(matches!(save.retry(), SaveAnswer::Idle));
    let _ = save.save(b"one".to_vec());
    assert!(matches!(save.retry(), SaveAnswer::Idle), "an accepted base is not published twice");
}

// ── increment 1.14: Save publishes the room's replica ───────────────────────

#[test]
fn the_sessions_base_is_the_room_replica_after_a_remote_edit() {
    let hub = Arc::new(MockHub::new());
    // Bo's comment is in the room before Ada joins, so the relay hands her the tail she missed.
    let mut bo = live_session(&hub, Access::Edit, "bo", Join::New);
    bo.submit(note("bo-1", "from the room", "bo")).expect("the relay accepts the comment");

    let mut ada = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut replica = open(1);
    ada.replay(&mut replica).expect("the replica applies the room's tail");
    assert_eq!(names(&replica), vec!["bo-1"], "the replica carries the remote edit");

    // Save publishes the replica, not a build of the window: the base is exactly `PdfAdapter::save`,
    // so the cabinet receives the remote comment the window never made.
    let room_base = replica.save().expect("the room's base saves");
    let cabinet = FakeCabinet::default();
    let mut save = SessionSave::new(cabinet.clone(), "file-1");
    let SaveAnswer::Committed(committed) = save.save_room(&replica) else {
        panic!("the cabinet takes the room's base");
    };
    assert_eq!(committed.etag, sha256(&room_base), "the etag is the replica's bytes");
    assert_eq!(cabinet.accepted()[0].bytes, room_base, "the cabinet received the room's own bytes");

    let reopened = PdfAdapter::open("cabinet.pdf", room_base).expect("the cabinet's copy reads");
    assert!(reopened.view().annotation("bo-1").is_some(), "the remote edit survives the commit");
    assert_eq!(ada.sequence(), bo.sequence(), "the commit published no new change");
}

#[test]
fn a_stale_room_base_is_the_sessions_409() {
    let mut replica = open(1);
    replica.apply(note("ada-1", "local", "ada")).expect("the local edit");

    // The cabinet holds a copy whose etag this link does not name: the room's base is refused.
    let cabinet = FakeCabinet::holding("someone-elses-etag");
    let mut save = SessionSave::from_copy(cabinet.clone(), "file-1", 7, "the-room-etag");
    let refused = match save.save_room(&replica) {
        SaveAnswer::Refused(error) => error,
        other => panic!("the cabinet refuses the room's base: {other:?}"),
    };
    assert!(matches!(&refused, AdapterError::Conflict(_)), "a stale base is the cabinet's 409: {refused}");
    assert_eq!(save.version(), 7, "a refused commit does not renumber the room");
    assert_eq!(save.expected(), Some("the-room-etag"), "the link keeps the etag it had");
    assert!(!save.pending(), "the same expectedVersion cannot succeed until the copy is resolved");
    assert_eq!(save.conflict().map(str::to_owned), Some(refused.to_string()), "the conflict is shown");
    assert!(cabinet.accepted().is_empty(), "nothing was published");
}

#[test]
fn a_window_edit_goes_through_the_room_and_reaches_the_other_replica() {
    use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style};

    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let ada_session = live_session(&hub, Access::Edit, "ada", Join::New);
    let mut ada = PdfReplica::new(ada_session, open(1)).expect("Ada's replica joins the room");
    let bo_session = live_session(&hub, Access::Edit, "bo", Join::New);
    let mut bo = PdfReplica::new(bo_session, open(1)).expect("Bo's replica joins the room");

    // The window's ordinary edit is what the room takes: the comment shape, its contents and the
    // author, with the `/NM` the replica names.
    let shape = Shape::Note { at: [40.0, 250.0], icon: NoteIcon::Comment };
    let edit = Edit::AddAnnotation(NewAnnotation {
        page: 0,
        style: Style::default_for(&shape),
        shape,
        contents: "from the window".to_owned(),
        author: "ada".to_owned(),
    });
    let submitted = ada.submit(&edit).expect("the room takes the window's edit");
    assert!(matches!(submitted.window, Edit::AddAnnotationNamed(..)), "the window writes the room's name");
    assert_eq!(submitted.entries.len(), 1, "one change, one entry");
    assert_eq!(ada.view().annotations.len(), 1, "the author's replica changed");

    // The other replica takes the entry the relay sequenced and shows the same comment.
    assert_eq!(bo.catch_up().expect("the peer catches up").len(), 1);
    let annotation = &bo.view().annotations[0];
    assert_eq!(annotation.contents.as_deref(), Some("from the window"));
    assert_eq!(annotation.author.as_deref(), Some("ada"));
    assert_eq!(annotation.name, ada.view().annotations[0].name, "both replicas address the same `/NM`");
}

// ── increment 1.16: ink, line, stamp and multi-page structural changes ──────

fn ink_change(name: &str) -> PdfChange {
    PdfChange::AddAnnotation {
        name: name.to_owned(),
        page: 0,
        mark: Mark::Ink { strokes: vec![vec![[10.0, 20.0], [30.0, 40.0]], vec![[50.0, 60.0]]] },
        style: StyleOverride::default(),
        contents: "drawn".to_owned(),
        author: "ada".to_owned(),
    }
}

fn line_change(name: &str) -> PdfChange {
    PdfChange::AddAnnotation {
        name: name.to_owned(),
        page: 0,
        mark: Mark::Line {
            from: [10.0, 10.0],
            to: [90.0, 90.0],
            start: pdfcraft_engine::LineEnding::None,
            end: pdfcraft_engine::LineEnding::OpenArrow,
        },
        style: StyleOverride::default(),
        contents: "an arrow".to_owned(),
        author: "ada".to_owned(),
    }
}

fn stamp_change(name: &str) -> PdfChange {
    PdfChange::AddAnnotation {
        name: name.to_owned(),
        page: 0,
        mark: Mark::Stamp { rect: [20.0, 20.0, 120.0, 50.0], stamp: pdfcraft_engine::StampKind::Approved, by: Some("Ada".to_owned()) },
        style: StyleOverride::default(),
        contents: String::new(),
        author: "ada".to_owned(),
    }
}

#[test]
fn two_clients_share_ink_a_line_and_a_stamp() {
    let mut ada = open(1);
    let mut bo = open(1);
    // Each widened shape crosses the wire as its own body and reads back unchanged.
    for change in [ink_change("ada-ink"), line_change("ada-line"), stamp_change("ada-stamp")] {
        let wire = PdfChange::from_value(&change.to_value()).expect("the widened shape reads back");
        assert_eq!(wire, change, "the widened shape round-trips");
        ada.submit(Access::Edit, change.clone()).expect("an editor may draw, line and stamp");
        bo.apply(change).expect("the accepted change reaches the other replica");
    }
    let mut subtypes: Vec<String> = bo.view().annotations.iter().map(|annotation| annotation.subtype.clone()).collect();
    subtypes.sort();
    assert_eq!(subtypes, vec!["Ink".to_owned(), "Line".to_owned(), "Stamp".to_owned()], "each mark kept its type");
    assert_eq!(ada.view(), bo.view(), "both replicas show the same shapes");
    // A commenter draws too: the class is a comment, and the role rule has not moved.
    let mut commenter = open(1);
    commenter.submit(Access::Comment, ink_change("cy-ink")).expect("a commenter may draw");
}

#[test]
fn a_multi_page_change_is_one_ordered_change_and_converges() {
    let mut ada = open(3);
    let mut bo = open(3);

    // Two pages rotate in one change; both replicas agree page by page.
    let rotate = PdfChange::RotatePages { pages: vec![0, 2], degrees: 90 };
    ada.submit(Access::Edit, rotate.clone()).expect("an editor rotates two pages");
    bo.apply(rotate).expect("the accepted rotation");
    assert_eq!(ada.view(), bo.view(), "the multi-page rotation converges");
    assert_eq!(ada.view().pages.iter().map(|page| page.rotation).collect::<Vec<_>>(), vec![90, 0, 90]);

    // A commenter may not change the page tree, however many pages the change names.
    let mut commenter = open(3);
    assert!(matches!(commenter.submit(Access::Comment, PdfChange::RotatePages { pages: vec![0, 2], degrees: 90 }), Err(AdapterError::Forbidden)));

    // Two pages duplicate at one position in one ordered change.
    let duplicate = PdfChange::DuplicatePages { pages: vec![0, 2], at: Some(1) };
    ada.submit(Access::Edit, duplicate.clone()).expect("the duplicate");
    bo.apply(duplicate).expect("the accepted duplicate");
    assert_eq!(ada.page_count(), 5, "the copies are in");
    assert_eq!(ada.view(), bo.view(), "the multi-page duplicate converges");

    // Two pages delete in one change, and the change carries each page's copy for its undo.
    let delete = PdfChange::DeletePages { pages: vec![0, 2] };
    let applied = ada.submit(Access::Edit, delete.clone()).expect("the delete");
    bo.apply(delete).expect("the accepted delete");
    assert_eq!(ada.page_count(), 3, "the pages are gone on both");
    assert_eq!(ada.view(), bo.view());
    assert_eq!(applied.page_copies.iter().map(|(at, _)| *at).collect::<Vec<_>>(), vec![0, 2], "a copy per page");

    // The undo restores both pages, each at its own position, on both replicas.
    let mut restored = bo;
    for (at, bytes) in applied.page_copies.clone() {
        let restore = PdfChange::RestorePage { at, copy: None, page_copy: Some(bytes) };
        ada.submit(Access::Edit, restore.clone()).expect("the page undo");
        restored.apply(restore).expect("the broadcast restore");
    }
    assert_eq!(ada.page_count(), 5, "the undo brought the pages back");
    assert_eq!(ada.view(), restored.view());
}

#[test]
fn the_rooms_undo_takes_back_only_this_participants_last_edit() {
    use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style};

    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(live_session(&hub, Access::Edit, "ada", Join::New), open(3)).expect("Ada joins");
    let mut bo = PdfReplica::new(live_session(&hub, Access::Edit, "bo", Join::New), open(3)).expect("Bo joins");

    // Bo draws before Ada edits: a remote entry never enters her undo.
    let shape = Shape::Ink { strokes: vec![vec![[10.0, 10.0], [20.0, 20.0]]] };
    let bo_ink = Edit::AddAnnotation(NewAnnotation {
        page: 0,
        style: Style::default_for(&shape),
        shape,
        contents: "bo's".to_owned(),
        author: "Bo".to_owned(),
    });
    bo.submit(&bo_ink).expect("Bo's ink reaches the relay");
    assert!(bo.can_undo(), "Bo's own edit is undoable");
    assert_eq!(ada.catch_up().expect("Ada catches up").len(), 1);
    assert!(!ada.can_undo(), "a remote entry is not Ada's to undo");

    // Ada adds a comment of her own; the two comments stand side by side.
    let note_shape = Shape::Note { at: [40.0, 250.0], icon: NoteIcon::Comment };
    ada.submit(&Edit::AddAnnotation(NewAnnotation {
        page: 0,
        style: Style::default_for(&note_shape),
        shape: note_shape,
        contents: "ada's".to_owned(),
        author: "Ada".to_owned(),
    }))
    .expect("Ada's note reaches the relay");
    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1);

    // Ada's undo deletes her own comment and leaves Bo's exactly where it was.
    let undone = ada.undo().expect("Ada's undo runs");
    assert_eq!(undone.len(), 1, "one change, one window edit");
    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1);
    assert_eq!(ada.view().annotations.len(), 1, "only Ada's comment went");
    assert_eq!(ada.view().annotations[0].author.as_deref(), Some("Bo"));
    assert!(!ada.can_undo(), "Ada's history is spent");
    assert!(bo.can_undo(), "Bo's history still holds his ink");

    // A multi-page delete undoes as one step: both pages come back at their positions.
    assert!(ada.submit(&Edit::DeletePages { pages: vec![0, 2] }).is_ok());
    assert_eq!(ada.view().pages.len(), 1);
    assert_eq!(bo.catch_up().expect("Bo catches up").len(), 1);
    let restored = ada.undo().expect("the page undo runs");
    assert_eq!(restored.len(), 2, "one window edit per restored page");
    assert_eq!(ada.view().pages.len(), 3, "both pages are back");
    let entries = bo.catch_up().expect("Bo applies both restores");
    assert!(!entries.is_empty(), "the room broadcast the restores");
    assert_eq!(bo.view().pages, ada.view().pages, "the replicas agree again");

    // A duplicate undoes by deleting the copies it inserted.
    assert!(ada.submit(&Edit::DuplicatePages { pages: vec![0], at: None }).is_ok());
    assert_eq!(ada.view().pages.len(), 4);
    let _ = bo.catch_up().expect("Bo catches up");
    assert!(ada.undo().is_ok());
    assert_eq!(ada.view().pages.len(), 3, "the copies are gone");
    let _ = bo.catch_up().expect("Bo catches up");
    assert_eq!(bo.view().pages, ada.view().pages);

    // A text edit undoes through its inverse operations, not a whole-string overwrite.
    let name = ada.view().annotations[0].name.clone().expect("Bo's ink is named");
    let page = ada.view().annotation(&name).expect("the ink is in view").page;
    let index = ada.view().annotation(&name).expect("the ink is in view").index;
    assert!(ada.submit(&Edit::SetAnnotationContents { page, index, text: "edited".to_owned() }).is_ok());
    assert_eq!(ada.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("edited"));
    let _ = bo.catch_up().expect("Bo catches up");
    let text_undo = ada.undo().expect("the text undo runs");
    // The inverse is per character, as a `Texts` edit is: one window edit per operation.
    assert!(!text_undo.is_empty(), "the inverse settles the body");
    assert_eq!(ada.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("bo's"));
    let _ = bo.catch_up().expect("Bo catches up");
    assert_eq!(bo.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("bo's"));
}

// ── increment 1.17: text boxes, fill and border, templates, replace pages, redo ──

#[test]
fn a_text_box_carries_its_fill_and_border_to_both_replicas() {
    let mut ada = open(1);
    let mut bo = open(1);
    let change = PdfChange::AddAnnotation {
        name: "ada-box".to_owned(),
        page: 0,
        mark: Mark::TextBox { rect: [20.0, 200.0, 160.0, 240.0], font_size: 12.0 },
        style: StyleOverride {
            color: Some([0.0, 0.0, 0.0]),
            opacity: Some(1.0),
            width: Some(1.0),
            fill: Some([1.0, 1.0, 0.8]),
            border_color: Some([0.2, 0.3, 0.4]),
            border_shape: Some(pdfcraft_engine::BorderShape::Oval),
        },
        contents: "a note in a box".to_owned(),
        author: "ada".to_owned(),
    };
    let wire = PdfChange::from_value(&change.to_value()).expect("the text box reads back");
    assert_eq!(wire, change, "a text box and its fill and border survive the wire");
    ada.submit(Access::Edit, change.clone()).expect("an editor may place a text box");
    bo.apply(change).expect("the accepted text box reaches the other replica");
    let annotation = bo.view().annotation("ada-box").cloned().expect("the box is in the view");
    assert_eq!(annotation.subtype, "FreeText");
    assert_eq!(ada.view(), bo.view(), "both replicas show the same comment");
}

#[test]
fn a_template_change_spawns_shows_and_hides_pages() {
    let mut ada = PdfAdapter::open("template.pdf", template_fixture()).expect("the template fixture opens");
    let mut bo = PdfAdapter::open("template.pdf", template_fixture()).expect("the template fixture opens");

    let spawn = PdfChange::SpawnTemplate { name: "Blank".to_owned(), at: 1, rename: false };
    let applied = ada.submit(Access::Edit, spawn.clone()).expect("an editor spawns a template page");
    bo.apply(spawn).expect("the accepted spawn");
    assert_eq!(ada.page_count(), 2, "the spawned page is in");
    assert_eq!(applied.page_at, Some(1), "the undo knows where the page went");
    assert_eq!(ada.view(), bo.view());

    let show = PdfChange::SetTemplateHidden { name: "Blank".to_owned(), hidden: false };
    ada.submit(Access::Edit, show.clone()).expect("the template page is shown");
    bo.apply(show).expect("the accepted show");
    assert_eq!(ada.page_count(), 3, "the shown template page goes at the end");

    let hide = PdfChange::SetTemplateHidden { name: "Blank".to_owned(), hidden: true };
    let applied = ada.submit(Access::Edit, hide.clone()).expect("the template page is hidden again");
    bo.apply(hide).expect("the accepted hide");
    assert_eq!(ada.page_count(), 2);
    assert_eq!(ada.view(), bo.view());
    assert_eq!(applied.template_was_hidden, Some(false), "the apply reports the state the template had");

    // Hiding an already hidden template changes nothing, and the inverse is that same state.
    let hide_again = PdfChange::SetTemplateHidden { name: "Blank".to_owned(), hidden: true };
    let applied = ada.submit(Access::Edit, hide_again).expect("hiding a hidden template is accepted as a no-op");
    assert_eq!(applied.template_was_hidden, Some(true));

    // A name the document does not carry is refused before the page tree changes.
    let unknown = PdfChange::SpawnTemplate { name: "Missing".to_owned(), at: 0, rename: false };
    assert!(matches!(ada.submit(Access::Edit, unknown), Err(AdapterError::Conflict(_))));
    assert_eq!(ada.page_count(), 2, "the refusal changed nothing");
}

#[test]
fn a_template_hidden_change_that_changes_nothing_carries_no_undo() {
    use crate::apply::Applied;
    use crate::replica::step_of;

    let same = PdfChange::SetTemplateHidden { name: "Blank".to_owned(), hidden: true };
    let applied = Applied { template_was_hidden: Some(true), ..Applied::default() };
    assert!(step_of(&same, &applied).is_none(), "the operation changed nothing, so it has no undo");

    let showed = PdfChange::SetTemplateHidden { name: "Blank".to_owned(), hidden: false };
    assert!(step_of(&showed, &applied).is_some(), "the show did change the state, so its inverse is the hidden state");
}

#[test]
fn a_template_revision_names_the_template_page_and_keeps_its_previous_revision() {
    let mut ada = PdfAdapter::open("template.pdf", template_fixture()).expect("the template fixture opens");
    let mut bo = PdfAdapter::open("template.pdf", template_fixture()).expect("the template fixture opens");

    let revise = PdfChange::ReviseTemplate { name: "Blank".to_owned(), copy: other_fixture() };
    let applied = ada.submit(Access::Edit, revise.clone()).expect("an editor revises the template's own page");
    bo.apply(revise.clone()).expect("the accepted revision");
    assert_eq!(ada.page_count(), 1, "a revision adds no page");
    assert_eq!(ada.view(), bo.view(), "both replicas agree");
    assert!(ada.save().expect("Ada saves").windows(5).any(|window| window == b"Other"), "the template's page now shows Other");
    assert!(template_text(&ada, "Blank").contains("Other"), "the extracted template page is the revision, not the document page");

    // The adapter kept the revision the template had: its undo is the same change with those bytes.
    let (name, previous) = applied.template_copy.expect("the previous revision is kept for the undo");
    assert_eq!(name, "Blank");
    assert!(previous.starts_with(b"%PDF-"));
    let restore = PdfChange::ReviseTemplate { name, copy: previous };
    ada.submit(Access::Edit, restore.clone()).expect("the undo puts the old revision back");
    bo.apply(restore).expect("the accepted undo");
    assert_eq!(ada.view(), bo.view());
    assert!(ada.save().expect("Ada saves").windows(8).any(|window| window == b"Template"), "the template's page shows its own text again");
    assert!(template_text(&ada, "Blank").contains("Template"), "the undo put the template's own drawing back");

    // A revision outside the projection is refused before the document changes.
    let unknown = PdfChange::ReviseTemplate { name: "Missing".to_owned(), copy: other_fixture() };
    assert!(matches!(ada.submit(Access::Edit, unknown), Err(AdapterError::Conflict(_))));
    let not_pdf = PdfChange::ReviseTemplate { name: "Blank".to_owned(), copy: b"not a PDF".to_vec() };
    assert!(matches!(ada.submit(Access::Edit, not_pdf), Err(AdapterError::Invalid(_))));
    let too_large = PdfChange::ReviseTemplate { name: "Blank".to_owned(), copy: vec![b' '; crate::schema::MAX_PAGE_COPY_BYTES + 1] };
    assert!(matches!(too_large.check(), Err(AdapterError::OverBound { .. })));
    // A commenter may not revise a template: it is a structural page-tree change.
    assert!(matches!(ada.submit(Access::Comment, revise), Err(AdapterError::Forbidden)));
    assert_eq!(ada.page_count(), 1, "the refusals changed nothing");
}

#[test]
fn a_replace_change_rewrites_several_pages_and_keeps_their_copies() {
    let mut ada = open(3);
    let mut bo = open(3);
    let before = ada.page_copy(0).expect("page 0 extracts");
    let replace = PdfChange::ReplacePages { pages: vec![0, 2], name: "other.pdf".to_owned(), bytes: other_fixture(), src_pages: vec![0, 0] };
    let applied = ada.submit(Access::Edit, replace.clone()).expect("an editor replaces two pages");
    bo.apply(replace).expect("the accepted replace");
    assert_eq!(ada.page_count(), 3, "a replace keeps the page count");
    assert_eq!(ada.view(), bo.view());
    assert_eq!(applied.page_copies.iter().map(|(at, _)| *at).collect::<Vec<_>>(), vec![0, 2], "a copy per replaced page");
    let after = ada.page_copy(0).expect("the replaced page extracts");
    assert_ne!(before, after, "the page content changed");
    assert!(after.windows(5).any(|window| window == b"Other"), "the source page content is in place");

    // A commenter may not rewrite pages, and a source list that does not match is refused.
    let mut commenter = open(3);
    assert!(matches!(
        commenter.submit(
            Access::Comment,
            PdfChange::ReplacePages { pages: vec![0], name: "x.pdf".to_owned(), bytes: other_fixture(), src_pages: vec![0] }
        ),
        Err(AdapterError::Forbidden)
    ));
    assert!(matches!(
        commenter.submit(
            Access::Edit,
            PdfChange::ReplacePages { pages: vec![0], name: "x.pdf".to_owned(), bytes: other_fixture(), src_pages: vec![0, 0] }
        ),
        Err(AdapterError::Invalid(_))
    ));
}

#[test]
fn the_rooms_redo_replays_the_undone_edit_and_never_a_peers() {
    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(live_session(&hub, Access::Edit, "ada", Join::New), open(1)).expect("Ada joins");
    let mut bo = PdfReplica::new(live_session(&hub, Access::Edit, "bo", Join::New), open(1)).expect("Bo joins");

    // Bo's note is remote to Ada and enters neither her Undo nor her Redo.
    bo.submit(&note_edit("bo's", "Bo")).expect("Bo's note reaches the room");
    assert_eq!(ada.catch_up().expect("Ada catches up").len(), 1);
    assert!(!ada.can_undo() && !ada.can_redo(), "a remote entry is nobody else's step");

    // Ada's own note, undone and then redone as a new operation.
    ada.submit(&note_edit("ada's", "Ada")).expect("Ada's note reaches the room");
    let name = ada
        .view()
        .annotations
        .iter()
        .find(|annotation| annotation.author.as_deref() == Some("Ada"))
        .and_then(|annotation| annotation.name.clone())
        .expect("Ada's note is named");
    assert!(ada.can_undo() && !ada.can_redo());
    assert_eq!(ada.undo().expect("the undo runs").len(), 1);
    assert!(ada.view().annotation(&name).is_none(), "the undo took Ada's note back");
    assert!(ada.can_redo(), "the undo left a step to redo");
    let _ = bo.catch_up().expect("Bo applies the undo");
    assert!(bo.view().annotation(&name).is_none());
    assert!(bo.view().annotations.iter().any(|annotation| annotation.author.as_deref() == Some("Bo")), "Bo's note stayed");

    assert_eq!(ada.redo().expect("the redo runs").len(), 1);
    let restored = ada.view().annotation(&name).cloned().expect("the redo put Ada's note back");
    assert_eq!(restored.contents.as_deref(), Some("ada's"));
    assert!(
        ada.view().annotations.iter().any(|annotation| annotation.author.as_deref() == Some("Bo") && annotation.contents.as_deref() == Some("bo's")),
        "the first peer note stayed"
    );
    assert!(!ada.can_redo(), "the redo consumed the step");
    assert!(ada.can_undo(), "the redo is itself undoable");

    let _ = bo.catch_up().expect("Bo applies the delete and the re-add");
    assert!(bo.view().annotation(&name).is_some());
    assert_eq!(bo.view(), ada.view(), "both replicas agree after the redo");
}

#[test]
fn a_local_submission_does_not_move_the_read_cursor_past_a_peers_entry() {
    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(live_session(&hub, Access::Edit, "ada", Join::New), open(1)).expect("Ada joins");
    let mut bo = PdfReplica::new(live_session(&hub, Access::Edit, "bo", Join::New), open(1)).expect("Bo joins");

    ada.submit(&note_edit("ada first", "Ada")).expect("Ada's first note is sequenced");
    bo.submit(&note_edit("bo between", "Bo")).expect("Bo's note is sequenced next");
    // Ada submits again before she polls: her own sequence jumps past Bo's and must not carry the
    // read cursor with it.
    ada.submit(&note_edit("ada second", "Ada")).expect("Ada's second note is sequenced");

    let edits = ada.catch_up().expect("Ada catches up");
    assert_eq!(edits.len(), 1, "one remote edit: Bo's note; Ada's own entries are already applied");
    assert!(
        ada.view().annotations.iter().any(|annotation| annotation.contents.as_deref() == Some("bo between")),
        "the peer's entry between Ada's two submissions reached her replica"
    );
    let _ = bo.catch_up().expect("Bo catches up");
    let mut ada_notes: Vec<String> = ada.view().annotations.iter().map(|annotation| annotation.contents.clone().unwrap_or_default()).collect();
    let mut bo_notes: Vec<String> = bo.view().annotations.iter().map(|annotation| annotation.contents.clone().unwrap_or_default()).collect();
    ada_notes.sort();
    bo_notes.sort();
    assert_eq!(ada_notes, bo_notes, "both replicas hold the same three notes");
    assert_eq!(ada_notes, ["ada first", "ada second", "bo between"], "the peer's entry is among them");
}

#[test]
fn a_remote_write_clears_the_redos_and_a_refused_one_keeps_them() {
    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(live_session(&hub, Access::Edit, "ada", Join::New), open(1)).expect("Ada joins");
    let mut bo = PdfReplica::new(live_session(&hub, Access::Edit, "bo", Join::New), open(1)).expect("Bo joins");

    ada.submit(&note_edit("take me back", "Ada")).expect("Ada's note reaches the room");
    ada.undo().expect("the undo leaves a step to redo");
    assert!(ada.can_redo());

    // A peer's accepted write is a new branch: the undone note is no longer the next Redo.
    bo.submit(&note_edit("bo moved on", "Bo")).expect("Bo's note reaches the room");
    assert_eq!(ada.catch_up().expect("Ada catches up").len(), 1);
    assert!(!ada.can_redo(), "a remote write clears Ada's Redo");
    assert!(ada.view().annotations.iter().any(|annotation| annotation.contents.as_deref() == Some("bo moved on")));

    // A remote entry the replica refuses changes nothing, so Redo stays: a delete of a comment
    // the file never had is a conflict before the write.
    ada.submit(&note_edit("again", "Ada")).expect("Ada submits another note");
    ada.undo().expect("the second undo leaves a step");
    assert!(ada.can_redo());
    let refused = PdfChange::DeleteAnnotation { name: "no-such-note".to_owned() };
    let entry = Entry { sequence: Sequence(999), body: PdfSchema.body(&refused).expect("the body encodes") };
    assert!(ada.receive(&entry).is_err(), "the missing comment is refused");
    assert!(ada.can_redo(), "a refused remote entry keeps Ada's Redo");
}

#[test]
fn a_text_edit_undoes_and_redoes_as_a_new_operation() {
    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(live_session(&hub, Access::Edit, "ada", Join::New), open(1)).expect("Ada joins");
    ada.submit(&note_edit("first", "Ada")).expect("Ada's note reaches the room");
    let annotation = ada.view().annotations[0].clone();
    let name = annotation.name.clone().expect("the note is named");
    assert!(
        ada.submit(&pdfcraft_engine::Edit::SetAnnotationContents { page: annotation.page, index: annotation.index, text: "second".to_owned() })
            .is_ok()
    );
    assert_eq!(ada.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("second"));

    assert!(!ada.undo().expect("the undo runs").is_empty());
    assert_eq!(ada.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("first"));
    assert!(ada.can_redo());
    assert!(!ada.redo().expect("the redo runs").is_empty());
    assert_eq!(ada.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("second"));
    assert!(!ada.can_redo() && ada.can_undo());
    let _ = ada.undo().expect("the second undo runs");
    assert_eq!(ada.view().annotation(&name).and_then(|annotation| annotation.contents.clone()).as_deref(), Some("first"));
}

#[test]
fn a_multi_page_delete_undoes_and_redoes() {
    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(live_session(&hub, Access::Edit, "ada", Join::New), open(3)).expect("Ada joins");
    ada.submit(&pdfcraft_engine::Edit::DeletePages { pages: vec![0, 2] }).expect("the delete reaches the room");
    assert_eq!(ada.view().pages.len(), 1);
    assert_eq!(ada.undo().expect("the undo runs").len(), 2, "one window edit per restored page");
    assert_eq!(ada.view().pages.len(), 3);
    assert_eq!(ada.redo().expect("the redo runs").len(), 1);
    assert_eq!(ada.view().pages.len(), 1, "the redo deletes both pages again");
}

#[test]
fn a_template_page_and_a_replaced_page_undo_and_redo_in_the_room() {
    use crate::replica::{PdfReplica, Replica};

    let hub = Arc::new(MockHub::new());
    let mut ada = PdfReplica::new(
        live_session(&hub, Access::Edit, "ada", Join::New),
        PdfAdapter::open("template.pdf", template_fixture()).expect("the template fixture opens"),
    )
    .expect("Ada joins");

    assert!(ada.submit(&pdfcraft_engine::Edit::SpawnTemplate { name: "Blank".to_owned(), at: 0, rename: false }).is_ok());
    assert_eq!(ada.view().pages.len(), 2);
    assert_eq!(ada.undo().expect("the spawn's undo runs").len(), 1);
    assert_eq!(ada.view().pages.len(), 1, "the spawned page is gone");
    assert_eq!(ada.redo().expect("the spawn's redo runs").len(), 1);
    assert_eq!(ada.view().pages.len(), 2, "the spawned page is back");

    let mut ada =
        PdfReplica::new(live_session(&Arc::new(MockHub::new()), Access::Edit, "ada-2", Join::New), open(3)).expect("Ada joins a fresh room");
    assert!(ada.base().expect("the base saves").windows(6).any(|window| window == b"Page 1"));
    assert!(ada.submit(&replace_edit(other_fixture())).is_ok());
    assert!(ada.base().expect("the base saves").windows(5).any(|window| window == b"Other"));
    assert!(!ada.undo().expect("the replace's undo runs").is_empty());
    assert!(ada.base().expect("the base saves").windows(6).any(|window| window == b"Page 1"), "the undo put the old pages back");
    assert!(!ada.redo().expect("the replace's redo runs").is_empty());
    assert!(ada.base().expect("the base saves").windows(5).any(|window| window == b"Other"), "the redo replaced them again");

    // A template's own page is revised by name, and the undo puts its previous revision back.
    let mut ada = PdfReplica::new(
        live_session(&Arc::new(MockHub::new()), Access::Edit, "ada-3", Join::New),
        PdfAdapter::open("template.pdf", template_fixture()).expect("the template fixture opens"),
    )
    .expect("Ada joins a fresh room");
    assert!(ada.submit(&pdfcraft_engine::Edit::ReviseTemplate { name: "Blank".to_owned(), bytes: Arc::new(other_fixture()) }).is_ok());
    assert!(ada.base().expect("the base saves").windows(5).any(|window| window == b"Other"), "the template's page shows the revision");
    assert!(!ada.undo().expect("the revision's undo runs").is_empty());
    assert!(ada.base().expect("the base saves").windows(8).any(|window| window == b"Template"), "the undo put the old revision back");
    assert!(!ada.redo().expect("the revision's redo runs").is_empty());
    assert!(ada.base().expect("the base saves").windows(5).any(|window| window == b"Other"), "the redo revised it again");
}

/// The text a template's own page shows, read through the engine from the one-page PDF the adapter
/// extracts: the document's visible page is not part of it, so this names the revision itself.
fn template_text(adapter: &PdfAdapter, name: &str) -> String {
    let bytes = Arc::new(adapter.template_copy(name).expect("the template extracts"));
    let mut session = Session::new();
    let id = session.open_new("template-check.pdf".to_owned(), bytes).expect("the template page opens");
    let extracted = session.extract(id, &[0]).expect("the template page extracts");
    String::from_utf8_lossy(&extracted).to_string()
}

/// The page order of a saved base, as the text each page shows, read through the engine.
fn contents(bytes: Vec<u8>, pages: usize) -> Vec<String> {
    let mut session = Session::new();
    let id = session.open_new("check.pdf".to_owned(), Arc::new(bytes)).expect("the base opens");
    (0..pages)
        .map(|page| {
            let extracted = session.extract(id, &[page]).expect("the page extracts");
            let text = String::from_utf8_lossy(&extracted).to_string();
            (1..=pages).find(|n| text.contains(&format!("Page {n}"))).map(|n| format!("Page {n}")).unwrap_or_default()
        })
        .collect()
}

/// Every page's effective boxes of a saved base, in the engine's order.
fn boxes(bytes: Vec<u8>) -> Vec<[[f64; 4]; 5]> {
    PdfAdapter::open("boxes.pdf", bytes).expect("the base opens").page_boxes()
}

#[test]
fn the_page_tree_remainder_converges_across_replicas() {
    use pdfcraft_engine::{BoxSpec, PageBox};

    let mut ada = open(3);
    let mut bo = open(3);

    // A move of two non-adjacent pages travels as one ordered change.
    let moving = PdfChange::MovePages { pages: vec![0, 2], to: 3 };
    ada.submit(Access::Edit, moving.clone()).expect("an editor moves two pages");
    bo.apply(moving).expect("the accepted move");
    assert_eq!(ada.view(), bo.view());
    assert_eq!(contents(ada.save().expect("Ada saves"), 3), vec!["Page 2", "Page 1", "Page 3"]);
    assert_eq!(contents(bo.save().expect("Bo saves"), 3), vec!["Page 2", "Page 1", "Page 3"], "both agree on the order");

    // Reverse the pages among their positions.
    let reverse = PdfChange::ReversePages { pages: vec![0, 1, 2] };
    ada.submit(Access::Edit, reverse.clone()).expect("the reverse");
    bo.apply(reverse).expect("the accepted reverse");
    assert_eq!(contents(ada.save().expect("Ada saves"), 3), vec!["Page 3", "Page 1", "Page 2"]);
    assert_eq!(ada.view(), bo.view());

    // A blank page is built from its size, so every replica adds the same one.
    let blank = PdfChange::InsertBlankPage { at: 1, width: 300.0, height: 400.0 };
    ada.submit(Access::Edit, blank.clone()).expect("the blank page");
    bo.apply(blank).expect("the accepted blank page");
    assert_eq!(ada.page_count(), 4);
    assert_eq!((ada.view().pages[1].width, ada.view().pages[1].height), (300.0, 400.0));
    assert_eq!(ada.view(), bo.view());

    // A crop box inset from the media box and a media box set whole cross alike.
    let crop = PdfChange::SetPageBox { pages: vec![0, 2], which: PageBox::Crop, spec: BoxSpec::Margins([10.0, 20.0, 30.0, 40.0]) };
    ada.submit(Access::Edit, crop.clone()).expect("the crop box");
    bo.apply(crop).expect("the accepted crop box");
    assert_eq!(ada.page_boxes()[0][1], [10.0, 20.0, 170.0, 260.0]);
    assert_eq!(ada.page_boxes(), bo.page_boxes());

    let media = PdfChange::SetPageBox { pages: vec![1], which: PageBox::Media, spec: BoxSpec::Rect([0.0, 0.0, 612.0, 792.0]) };
    ada.submit(Access::Edit, media.clone()).expect("the media box");
    bo.apply(media).expect("the accepted media box");
    assert_eq!(ada.page_boxes()[1][0], [0.0, 0.0, 612.0, 792.0]);
    assert_eq!(ada.page_boxes(), bo.page_boxes(), "both replicas agree on every box");

    // A commenter may not touch the page tree, and a viewer may not either.
    let mut commenter = open(3);
    for change in [
        PdfChange::MovePages { pages: vec![0], to: 2 },
        PdfChange::ReversePages { pages: vec![0, 1] },
        PdfChange::InsertBlankPage { at: 0, width: 200.0, height: 300.0 },
        PdfChange::SetPageBox { pages: vec![0], which: PageBox::Crop, spec: BoxSpec::Remove },
    ] {
        assert!(matches!(commenter.submit(Access::Comment, change.clone()), Err(AdapterError::Forbidden)));
        assert!(matches!(commenter.submit(Access::View, change), Err(AdapterError::Forbidden)));
    }
}

#[test]
fn the_page_tree_remainder_undoes_and_redoes_in_the_room() {
    use crate::replica::{PdfReplica, Replica};
    use pdfcraft_engine::{BoxSpec, PageBox};

    // A move of non-adjacent pages is undone by the single-page moves that restore the order.
    let mut ada = PdfReplica::new(live_session(&Arc::new(MockHub::new()), Access::Edit, "ada", Join::New), open(3)).expect("Ada joins");
    ada.submit(&pdfcraft_engine::Edit::MovePages { pages: vec![0, 2], to: 3 }).expect("the move reaches the room");
    assert_eq!(contents(ada.base().expect("the base saves"), 3), vec!["Page 2", "Page 1", "Page 3"]);
    assert_eq!(ada.undo().expect("the undo runs").len(), 1, "one move puts the order back");
    assert_eq!(contents(ada.base().expect("the base saves"), 3), vec!["Page 1", "Page 2", "Page 3"], "the undo restored the order");
    assert_eq!(ada.redo().expect("the redo runs").len(), 1);
    assert_eq!(contents(ada.base().expect("the base saves"), 3), vec!["Page 2", "Page 1", "Page 3"], "the redo moved them again");

    // A reverse is its own inverse.
    let mut ada =
        PdfReplica::new(live_session(&Arc::new(MockHub::new()), Access::Edit, "ada-2", Join::New), open(3)).expect("Ada joins a fresh room");
    ada.submit(&pdfcraft_engine::Edit::ReversePages { pages: vec![0, 1, 2] }).expect("the reverse reaches the room");
    assert_eq!(contents(ada.base().expect("the base saves"), 3), vec!["Page 3", "Page 2", "Page 1"]);
    assert_eq!(ada.undo().expect("the undo runs").len(), 1);
    assert_eq!(contents(ada.base().expect("the base saves"), 3), vec!["Page 1", "Page 2", "Page 3"]);
    assert_eq!(ada.redo().expect("the redo runs").len(), 1);
    assert_eq!(contents(ada.base().expect("the base saves"), 3), vec!["Page 3", "Page 2", "Page 1"]);

    // A blank page's undo deletes it where it went; its redo inserts it again.
    let mut ada =
        PdfReplica::new(live_session(&Arc::new(MockHub::new()), Access::Edit, "ada-3", Join::New), open(1)).expect("Ada joins a fresh room");
    ada.submit(&pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 300.0, height: 400.0 }).expect("the blank page reaches the room");
    assert_eq!(ada.view().pages.len(), 2);
    assert_eq!(ada.undo().expect("the undo runs").len(), 1);
    assert_eq!(ada.view().pages.len(), 1, "the blank page is gone");
    assert_eq!(ada.redo().expect("the redo runs").len(), 1);
    assert_eq!(ada.view().pages.len(), 2);
    assert_eq!((ada.view().pages[1].width, ada.view().pages[1].height), (300.0, 400.0), "the redo added the same page back");

    // A box change keeps every replaced box, so its undo puts each page's box back.
    let mut ada =
        PdfReplica::new(live_session(&Arc::new(MockHub::new()), Access::Edit, "ada-4", Join::New), open(2)).expect("Ada joins a fresh room");
    ada.submit(&pdfcraft_engine::Edit::SetPageBox { pages: vec![0, 1], which: PageBox::Crop, spec: BoxSpec::Margins([10.0, 20.0, 30.0, 40.0]) })
        .expect("the crop reaches the room");
    assert_eq!(boxes(ada.base().expect("the base saves"))[0][1], [10.0, 20.0, 170.0, 260.0]);
    assert_eq!(boxes(ada.base().expect("the base saves"))[1][1], [10.0, 20.0, 170.0, 260.0]);
    assert_eq!(ada.undo().expect("the undo runs").len(), 2, "one box per page goes back");
    assert_eq!(boxes(ada.base().expect("the base saves"))[0][1], [0.0, 0.0, 200.0, 300.0], "the first box is back");
    assert_eq!(boxes(ada.base().expect("the base saves"))[1][1], [0.0, 0.0, 200.0, 300.0], "the second box is back");
    assert_eq!(ada.redo().expect("the redo runs").len(), 1);
    assert_eq!(boxes(ada.base().expect("the base saves"))[0][1], [10.0, 20.0, 170.0, 260.0], "the redo set the boxes again");
}

// ── increment 1.20: the durable store and the publication queue ─────────────

/// A base a control-plane test commits, distinct at the start so a stale copy is visible.
fn base(text: &str) -> Vec<u8> {
    format!("%PDF-1.7 {text}").into_bytes()
}

#[test]
fn a_room_reopens_from_its_base_and_journal() {
    use std::io::Write as _;

    let dir = scratch_dir("reopen");
    let hello = note("hello", "first", "ada");
    {
        let mut store = Store::open(&dir).expect("the store opens");
        assert_eq!(store.base_state(), (0, 0));
        assert!(store.base().expect("the store reads").is_none());
        store.write_base(4, 2, b"%PDF-base").expect("the base is written");
        store.record(5, "ada", &hello, 1_000).expect("the change is recorded");
        store.record(6, "bo", &note("second", "later", "bo"), 2_000).expect("the second change is recorded");
    }

    let store = Store::open(&dir).expect("the store reopens");
    assert_eq!(store.base_state(), (4, 2), "CURRENT names the base");
    assert_eq!(store.base().expect("the store reads").as_deref(), Some(b"%PDF-base".as_slice()));
    let replay = store.replay().expect("the room replays");
    assert_eq!((replay.version, replay.epoch), (4, 2));
    assert_eq!(replay.records.len(), 2, "the tail after the base replays");
    assert_eq!((replay.records[0].version, replay.records[0].actor.as_str()), (5, "ada"));
    assert_eq!(replay.records[0].change, hello, "the typed change survives the journal");
    assert_eq!((replay.records[0].ms, replay.records[1].ms), (1_000, 2_000), "the acceptance time is durable");

    // A torn final line is the write of a change the client was never told about: it is dropped.
    let mut file = std::fs::OpenOptions::new().append(true).open(dir.join(JOURNAL)).expect("the journal opens");
    file.write_all(b"{\"version\":7,\"actor\":\"ada\",\"cha").expect("a torn write");
    drop(file);
    let store = Store::open(&dir).expect("a torn tail does not stop the room");
    assert_eq!(store.journal().expect("the journal reads").len(), 2, "the torn record is dropped");

    // The next append repairs the torn tail instead of gluing a record onto it, and a reopen
    // replays the acknowledged change after the repaired boundary.
    let mut store = Store::open(&dir).expect("the store opens");
    store.record(7, "bo", &note("after-torn", "third", "bo"), 3_000).expect("the append repairs the torn tail");
    assert_eq!(store.journal().expect("the journal reads").len(), 3, "the new record is whole");
    drop(store);
    let store = Store::open(&dir).expect("the repaired journal reopens");
    let records = store.journal().expect("the journal reads");
    assert_eq!(records.last().map(|record| record.version), Some(7), "the acknowledged record replays");

    // Killed mid-append before the base: the record stays, and the truncate after the base drops it.
    let mut store = Store::open(&dir).expect("the store opens");
    store.truncate(6).expect("the base's records are dropped");
    assert_eq!(store.journal().expect("the journal reads").len(), 1, "only the record after the base stays");

    // A broken line anywhere but the tail, and a broken CURRENT, stop the room from opening.
    let mut journal = std::fs::OpenOptions::new().append(true).open(dir.join(JOURNAL)).expect("the journal opens");
    journal.write_all(b"{not json}\n{\"version\":9,\"actor\":\"bo\",\"change\":{}}\n").expect("a corrupt record");
    drop(journal);
    assert!(Store::open(&dir).expect("the directory opens").journal().is_err(), "a corrupt record is refused");
    std::fs::write(dir.join(CURRENT), b"{not current}").expect("a broken marker");
    assert!(Store::open(&dir).is_err(), "a broken CURRENT is refused rather than guessed");
}

#[test]
fn a_base_ahead_of_the_cabinet_is_republished_after_a_restart() {
    let dir = scratch_dir("restart");
    let cabinet = FakeCabinet::default();
    {
        let mut control = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
        control.commit(1, 0, base("one")).expect("the commit lock writes the base");
        assert!(control.pending(), "the commit queues the publication");
        assert!(cabinet.attempted().is_empty(), "nothing leaves the process inside the lock");
        let answer = control.publish();
        assert!(matches!(answer, SaveAnswer::Committed(_)), "the publication after the lock reaches the cabinet");
        assert_eq!(cabinet.accepted()[0].version, 1);
        assert_eq!(control.cabinet().expect("the marker is written").version, 1);
        assert!(!control.dirty());
    }

    // Reopened after an accepted publication: clean, nothing queued, nothing re-sent.
    let reopened = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store reopens")).expect("the control plane reopens");
    assert!(!reopened.pending() && !reopened.dirty());
    assert_eq!(cabinet.attempted().len(), 1, "a clean room publishes nothing");

    // Killed after the base write and before the answer: `CURRENT` is ahead of `CABINET`, so the
    // restart queues the same base and republishes it with the key the interrupted attempt sent.
    {
        let mut control = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
        control.commit(2, 0, base("two")).expect("the second base is written");
        assert!(!control.dirty() || control.pending());
    }
    let mut restarted = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store reopens")).expect("the control plane reopens");
    assert_eq!(restarted.pending_version(), Some(2), "the base ahead of the marker is queued on open");
    assert!(matches!(restarted.retry(), SaveAnswer::Committed(_)), "the reconnect publishes it");
    assert_eq!(restarted.cabinet().expect("the marker advanced").version, 2);

    let accepted = cabinet.accepted();
    assert_eq!(accepted.iter().map(|request| request.version).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(accepted[1].expected.as_deref(), Some(sha256(&base("one")).as_str()), "the next commit replaces the copy the cabinet holds");
}

#[test]
fn the_queue_keeps_the_lost_base_and_drops_what_the_newest_supersedes() {
    let dir = scratch_dir("queue-order");
    // The cabinet is unreachable for the first attempt: that base's answer is the one the queue
    // exists for.
    let cabinet = FakeCabinet::down_for(1);
    let mut control = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
    control.commit(1, 0, base("one")).expect("the first base");
    assert!(matches!(control.publish(), SaveAnswer::Refused(_)), "the network failure is a retryable refusal");
    assert_eq!(control.pending_version(), Some(1), "the unanswered base keeps its place");

    // The room keeps accepting changes while the cabinet is down, and two more bases follow.
    control.record(2, "ada", &note("during", "x", "ada"), 10).expect("the journal takes a change while the cabinet is down");
    control.commit(2, 0, base("two")).expect("the second base");
    control.commit(3, 0, base("three")).expect("the third base");
    assert_eq!(control.pending_version(), Some(1), "a newer base never overtakes the unanswered one");

    assert!(matches!(control.publish(), SaveAnswer::Committed(_)));
    let attempts = cabinet.attempted();
    assert_eq!(
        attempts.iter().map(|request| request.version).collect::<Vec<_>>(),
        vec![1, 1, 3],
        "the lost base is sent again first; the middle base is superseded by the newest"
    );
    assert_eq!(attempts[0].idempotency_key(), attempts[1].idempotency_key(), "a retry repeats the key, so the cabinet sees one version");
    let accepted = cabinet.accepted();
    assert_eq!(accepted.iter().map(|request| request.version).collect::<Vec<_>>(), vec![1, 3], "the cabinet takes one version per published base");
    assert!(!control.pending() && !control.dirty());
}

#[test]
fn a_stale_etag_empties_the_queue_and_keeps_the_base() {
    let dir = scratch_dir("stale");
    let cabinet = FakeCabinet::holding("someone-elses-etag");
    let mut control = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
    control.commit(1, 0, base("mine")).expect("the base is written before the cabinet answers");
    let answer = control.publish();
    let SaveAnswer::Refused(refusal) = answer else { panic!("a stale etag is a refusal") };
    assert!(matches!(refusal, AdapterError::Conflict(_)), "the cabinet's 409: {refusal}");
    assert!(control.conflict().is_some(), "the interface shows the conflict");
    assert!(!control.pending(), "the same expectedVersion cannot succeed until the copy is resolved");
    assert_eq!(control.base_state().0, 1, "the room keeps its committed base");
    assert_eq!(control.replay().expect("the room replays").base.as_deref(), Some(base("mine").as_slice()), "the base is still on disk");
    assert!(control.dirty(), "the room stays dirty until the cabinet's copy is resolved");
    assert!(matches!(control.retry(), SaveAnswer::Idle), "an empty queue publishes nothing");
}

#[test]
fn a_copy_that_changed_outside_the_session_is_refused_before_the_base_is_written() {
    let dir = scratch_dir("external");
    {
        let mut store = Store::open(&dir).expect("the store opens");
        store.write_base(1, 0, &base("mine")).expect("the base is written");
        // The marker names the same version with different bytes: somebody replaced the cabinet's
        // copy while the room was live.
        store
            .set_cabinet(Some(CabinetCopy { version: 1, etag: "etag-1".to_owned(), expected: Some(1), sha256: Some(sha256(&base("someone-else"))) }))
            .expect("the marker is written");
    }
    let mut control = Control::open(FakeCabinet::default(), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
    assert!(control.conflict().is_some(), "the open sees the changed copy");
    assert!(!control.pending(), "a changed copy is not republished");
    assert!(matches!(control.commit(2, 0, base("new")), Err(AdapterError::Conflict(_))), "a commit is refused before the base is written");
    assert_eq!(control.base_state().0, 1, "nothing was written over the cabinet's copy");
}

#[test]
fn a_resolution_names_the_cabinets_copy_and_the_next_commit_replaces_it() {
    let dir = scratch_dir("resolve");
    let cabinet = FakeCabinet::holding("cabinet-etag");
    let mut control = Control::open(cabinet.clone(), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
    control.commit(1, 0, base("mine")).expect("the base is written");
    assert!(matches!(control.publish(), SaveAnswer::Refused(_)), "the cabinet holds another etag");
    assert!(control.conflict().is_some());

    // An operator names the copy the cabinet holds now: the room publishes over it instead of
    // retrying the etag it expected.
    control.resolve("cabinet-etag", 4).expect("the resolution is recorded");
    assert!(control.conflict().is_none(), "the conflict clears");
    assert!(!control.dirty(), "the marker now names the base");
    control.commit(2, 0, base("next")).expect("a newer base");
    assert!(matches!(control.publish(), SaveAnswer::Committed(_)), "the resolved copy is replaced");
    assert_eq!(
        cabinet.accepted().last().expect("the cabinet took the base").expected.as_deref(),
        Some("cabinet-etag"),
        "the commit names the resolved etag"
    );
}

// ── increment 1.21: the daemon's room loop over the control plane ───────────

fn room_seed() -> Seed {
    Seed { bytes: fixture(1), etag: None, cabinet_version: None }
}

/// A transport a test scripts: the messages the loop should read, and the answers it made.
struct Script {
    inbound: std::collections::VecDeque<Inbound>,
    sent: Vec<Outbound>,
}

impl Script {
    fn new(inbound: Vec<Inbound>) -> Self {
        Self { inbound: inbound.into(), sent: Vec::new() }
    }
}

impl RoomLink for Script {
    fn next(&mut self) -> Result<Option<Inbound>, AdapterError> {
        Ok(self.inbound.pop_front())
    }

    fn send(&mut self, outbound: Outbound) -> Result<(), AdapterError> {
        self.sent.push(outbound);
        Ok(())
    }
}

#[test]
fn the_room_loop_journals_a_change_before_it_answers_and_serves_a_late_joiner() {
    let dir = scratch_dir("loop-join");
    let cabinet = FakeCabinet::default();
    let mut room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens with its seed");
    assert_eq!((room.version(), room.epoch()), (0, 0), "a seeded room starts at its base");
    let accepted = room.submit("ada", Access::Edit, note("hello", "first", "ada"), 1_000).expect("the change is accepted");
    assert_eq!(accepted.version, 1);
    assert!(accepted.published.is_none(), "a change alone is under the commit thresholds");
    assert_eq!(room.room().view().annotations.len(), 1, "the room's replica took the change");

    // The journal is synced before the acknowledgement: a fresh room replays the same change.
    drop(room);
    let restarted = RoomLoop::open(cabinet.clone(), "file-1", &dir, None).expect("the room reopens from its journal");
    assert_eq!((restarted.version(), restarted.room().view().annotations.len()), (1, 1), "the journal replays");

    let joined = restarted.join().expect("the join reads");
    assert_eq!((joined.version, joined.tail.len()), (1, 1), "the joiner gets the base and the change after it");
    let mut late = PdfAdapter::open("late", joined.base).expect("the base opens");
    for record in &joined.tail {
        late.apply(record.change.clone()).expect("the tail applies");
    }
    assert_eq!(late.view().annotations.len(), 1, "base plus tail is the room");

    assert!(
        matches!(RoomLoop::open(cabinet, "file-1", scratch_dir("loop-empty"), None), Err(AdapterError::Invalid(_))),
        "a room with no base and no seed is refused rather than invented"
    );
}

#[test]
fn a_forced_commit_writes_the_base_and_publishes_it() {
    let dir = scratch_dir("loop-commit");
    let cabinet = FakeCabinet::default();
    let mut room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    room.set_policy(CommitPolicy { ops: 1, ..CommitPolicy::default() });
    let accepted = room.submit("ada", Access::Edit, note("hello", "first", "ada"), 1_000).expect("the change is accepted");
    assert!(matches!(accepted.published, Some(SaveAnswer::Committed(_))), "the size threshold commits and publishes");
    assert!(!room.pending() && room.conflict().is_none(), "the answer was accepted, nothing waits");
    assert_eq!(cabinet.accepted().len(), 1);
    assert_eq!(cabinet.accepted()[0].version, 1);

    drop(room);
    let mut reopened = RoomLoop::open(cabinet.clone(), "file-1", &dir, None).expect("the room reopens from its base");
    assert_eq!((reopened.version(), reopened.room().view().annotations.len()), (1, 1), "the base carries the change");
    assert!(matches!(reopened.resume(), SaveAnswer::Idle), "a clean room publishes nothing");
    assert_eq!(cabinet.attempted().len(), 1, "nothing was re-sent");
}

#[test]
fn the_room_loop_refuses_a_role_before_the_document_changes() {
    let dir = scratch_dir("loop-roles");
    let cabinet = FakeCabinet::default();
    let mut room = RoomLoop::open(cabinet, "file-1", &dir, Some(room_seed())).expect("the room opens");
    assert!(matches!(room.submit("eve", Access::View, note("hello", "first", "eve"), 1), Err(AdapterError::Forbidden)));
    assert!(
        matches!(
            room.submit("eve", Access::Comment, PdfChange::SetFieldValue { name: "amount".to_owned(), value: "7".to_owned() }, 1),
            Err(AdapterError::Forbidden)
        ),
        "a commenter may not write a form value"
    );
    assert_eq!((room.version(), room.room().view().annotations.len()), (0, 0), "nothing was written");
    let accepted = room.submit("cara", Access::Comment, note("hello", "first", "cara"), 2).expect("a commenter may annotate");
    assert_eq!(accepted.version, 1);
}

#[test]
fn a_token_restore_is_journaled_and_answered_with_its_body() {
    let dir = scratch_dir("loop-restore-body");
    let cabinet = FakeCabinet::default();
    {
        let mut room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
        room.submit("ada", Access::Edit, note("hello", "first", "ada"), 1).expect("the note is accepted");
        room.submit("ada", Access::Edit, PdfChange::DeleteAnnotation { name: "hello".to_owned() }, 2).expect("the delete keeps a copy");
        let accepted = room
            .submit("ada", Access::Edit, PdfChange::RestoreAnnotation { copy: Some("c1".to_owned()), body: None }, 3)
            .expect("the token restore is accepted");
        assert!(
            matches!(&accepted.change, PdfChange::RestoreAnnotation { copy: None, body: Some(_) }),
            "the room answers with the body-bearing form, so the broadcast needs no token"
        );
        assert!(room.room().view().annotation("hello").is_some());
        assert_eq!(room.version(), 3);
    }

    // A restart replays the journal: the token the deleting session held is gone, the body is not.
    let store = Store::open(&dir).expect("the store opens");
    let replay = store.replay().expect("the journal replays");
    assert!(
        replay.records.iter().all(|record| !matches!(&record.change, PdfChange::RestoreAnnotation { copy: Some(_), .. })),
        "no record names a session-local copy token"
    );
    let reopened = RoomLoop::open(cabinet, "file-1", &dir, None).expect("the room reopens from its journal");
    assert!(reopened.room().view().annotation("hello").is_some(), "the restored comment is in the replayed document");
}

#[test]
fn a_publication_lost_after_the_base_is_written_is_republished_on_the_reconnect() {
    let dir = scratch_dir("loop-restart");
    let cabinet = FakeCabinet::down_for(1);
    let mut room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    room.set_policy(CommitPolicy { ops: 1, ..CommitPolicy::default() });
    let accepted = room.submit("ada", Access::Edit, note("hello", "first", "ada"), 1_000).expect("the change is accepted");
    assert!(matches!(accepted.published, Some(SaveAnswer::Refused(_))), "an unreachable cabinet is a retryable refusal");
    assert!(room.pending(), "the base stays queued");
    assert_eq!(cabinet.accepted().len(), 0, "nothing reached the cabinet");
    drop(room);

    // The restart reads `CURRENT` ahead of `CABINET` and republishes the same version and key.
    let mut restarted = RoomLoop::open(cabinet.clone(), "file-1", &dir, None).expect("the room reopens");
    assert!(matches!(restarted.resume(), SaveAnswer::Committed(_)), "the reconnect publishes the interrupted base");
    let attempts = cabinet.attempted();
    assert_eq!(attempts.len(), 2, "the lost answer was tried twice");
    assert_eq!(attempts[0].idempotency_key(), attempts[1].idempotency_key(), "the retry is one version, not two");
    assert_eq!(attempts[1].version, 1);
}

#[test]
fn an_idle_room_commits_on_its_tick_and_not_before() {
    let dir = scratch_dir("loop-idle");
    let cabinet = FakeCabinet::default();
    let mut room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    room.set_policy(CommitPolicy { idle_ms: 1_000, ..CommitPolicy::default() });
    let accepted = room.submit("ada", Access::Edit, note("hello", "first", "ada"), 5_000).expect("the change is accepted");
    assert!(accepted.published.is_none(), "the journal has not been idle yet");
    assert!(room.tick(5_999).is_none(), "inside the idle window nothing is committed");
    assert!(matches!(room.tick(6_000), Some(SaveAnswer::Committed(_))), "the idle threshold commits and publishes");
    assert!(room.tick(60_000).is_none(), "a clean room has nothing to commit");
    assert_eq!(cabinet.accepted().len(), 1);
}

#[test]
fn a_conflicted_room_keeps_accepting_changes_until_the_copy_is_resolved() {
    let dir = scratch_dir("loop-conflict");
    let cabinet = FakeCabinet::holding("cabinet-etag");
    let mut room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    room.set_policy(CommitPolicy { ops: 1, ..CommitPolicy::default() });
    let first = room.submit("ada", Access::Edit, note("hello", "first", "ada"), 1_000).expect("the change is accepted");
    assert!(matches!(first.published, Some(SaveAnswer::Refused(AdapterError::Conflict(_)))), "the cabinet holds another copy: a 409");
    assert!(room.conflict().is_some());

    // The room stays live: the edit is accepted and journaled while the cabinet is in conflict.
    let second = room.submit("bo", Access::Edit, note("later", "second", "bo"), 2_000).expect("an edit keeps arriving");
    assert_eq!(second.version, 2);
    assert_eq!(room.room().view().annotations.len(), 2);

    room.resolve("cabinet-etag", 4).expect("the operator names the cabinet's copy");
    assert!(room.conflict().is_none(), "the conflict clears");

    let third = room.submit("ada", Access::Edit, note("after", "third", "ada"), 3_000).expect("the change is accepted");
    assert!(matches!(third.published, Some(SaveAnswer::Committed(_))), "the resolved copy is replaced");
    let accepted = cabinet.accepted();
    assert_eq!(accepted.len(), 1, "the conflicted attempts were refusals, not accepted commits");
    assert_eq!(accepted[0].version, 3);
    assert_eq!(accepted[0].expected.as_deref(), Some("cabinet-etag"), "the resolution's etag is what the commit replaces");
}

#[test]
fn the_room_loop_serves_a_scripted_link_in_order() {
    let dir = scratch_dir("loop-link");
    let cabinet = FakeCabinet::default();
    let mut room = RoomLoop::open(cabinet, "file-1", &dir, Some(room_seed())).expect("the room opens");
    room.set_policy(CommitPolicy { ops: 1, ..CommitPolicy::default() });
    let mut link = Script::new(vec![
        Inbound::Join,
        Inbound::Submit { actor: "ada".to_owned(), access: Access::Edit, change: Box::new(note("hello", "first", "ada")), ms: 1_000 },
        Inbound::Submit { actor: "eve".to_owned(), access: Access::View, change: Box::new(note("denied", "second", "eve")), ms: 1_001 },
        Inbound::Publish,
    ]);
    assert_eq!(room.serve(&mut link).expect("the link drains"), 4);
    assert!(matches!(link.sent.first(), Some(Outbound::Joined(_))), "the join answers first");
    assert!(
        matches!(link.sent.get(1), Some(Outbound::Accepted { version: 1, published: Some(SaveAnswer::Committed(_)), .. })),
        "the edit is accepted and committed"
    );
    assert!(matches!(link.sent.get(2), Some(Outbound::Refused(AdapterError::Forbidden))), "the viewer is told, and the loop keeps going");
    assert!(matches!(link.sent.get(3), Some(Outbound::Published(SaveAnswer::Idle))), "a clean room publishes nothing");
}

// ── increment 1.22: the desktop socket and the browser bridge drive one loop ─

use std::time::Duration;

use crate::host::{BridgeHost, HostDriver, Publication, RoomMessage};
#[cfg(not(target_arch = "wasm32"))]
use crate::host::{HostTransport, PeerMessage};
#[cfg(not(target_arch = "wasm32"))]
use crate::http::HttpCabinet;
use crate::worker::RoomUpdate;

#[test]
fn the_page_bridge_joins_submits_and_broadcasts_one_loop() {
    let dir = scratch_dir("host-bridge");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut host = BridgeHost::new();
    let ada = host.attach();
    let bo = host.attach();
    let mut driver = HostDriver::new(room, host);

    // A join is answered with the committed base and the tail after it; the base is a PDF.
    ada.join().expect("ada's join is written");
    assert_eq!(driver.pump(1_000).expect("the join is served").handled, 1);
    let Some(RoomMessage::Joined { version, base, tail, .. }) = ada.receive(Duration::from_millis(10)) else {
        panic!("the first answer is the join");
    };
    assert_eq!((version, tail.len()), (0, 0), "a seeded room has a base and no tail");
    assert!(base.starts_with("JVBERi0"), "the base is the document, base64");

    bo.join().expect("bo's join is written");
    assert!(bo.receive(Duration::ZERO).is_none(), "bo is answered by the pump, not before");
    driver.pump(1_001).expect("bo's join is served");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { version: 0, .. })));

    // Ada's accepted change reaches Bo as the change and the version it produced, not only as
    // an acknowledgement to Ada.
    let submitted = note("hello", "first", "ada");
    ada.submit("ada", Access::Edit, &submitted).expect("the submission is written");
    driver.pump(2_000).expect("the submission is served");
    assert!(ada.drain().iter().any(|answer| matches!(answer, RoomMessage::Accepted { version: 1, published: None })));
    let Some(RoomMessage::Applied { version, change }) = bo.receive(Duration::from_millis(10)) else {
        panic!("bo hears the accepted change");
    };
    assert_eq!(version, 1);
    assert_eq!(PdfChange::from_value(&change).expect("the broadcast change reads").to_value(), submitted.to_value());

    // A viewer is refused and stays connected; the room does not change.
    bo.submit("bo", Access::View, &note("denied", "second", "bo")).expect("bo's submission is written");
    driver.pump(3_000).expect("the refused submission is served");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Refused { kind, .. }) if kind == "forbidden"));

    // The commit runs inside the same loop and publishes the room's own bytes.
    ada.commit().expect("the commit is written");
    driver.pump(4_000).expect("the commit is served");
    let Some(RoomMessage::Published { answer }) = ada.receive(Duration::from_millis(10)) else {
        panic!("the commit is answered");
    };
    assert!(matches!(answer, crate::host::Publication::Committed { version: 1, .. }));
    assert_eq!(cabinet.accepted().len(), 1, "the cabinet took the room's base");
}

#[test]
fn the_hosts_clock_forces_the_rooms_commit_and_nothing_before() {
    let dir = scratch_dir("host-clock");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut host = BridgeHost::new();
    let ada = host.attach();
    let mut driver = HostDriver::new(room, host);
    driver.set_policy(CommitPolicy { idle_ms: 1_000, ..CommitPolicy::default() });

    ada.join().expect("the join is written");
    driver.pump(5_000).expect("the join is served");
    ada.submit("ada", Access::Edit, &note("hello", "first", "ada")).expect("the submission is written");
    driver.pump(5_000).expect("the submission is served");
    assert!(driver.pump(5_999).expect("the tick runs").committed.is_none(), "inside the idle window nothing is committed");
    let served = driver.pump(6_000).expect("the tick runs");
    assert!(matches!(served.committed, Some(SaveAnswer::Committed(_))), "the idle threshold commits");
    assert_eq!(cabinet.accepted().len(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_desktop_socket_serves_two_peers_and_their_broadcast() {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpStream};

    /// One dialled peer: the length-prefixed frame the socket host speaks, read without blocking.
    struct Client {
        stream: TcpStream,
        buffer: Vec<u8>,
    }

    impl Client {
        fn connect(addr: SocketAddr) -> Self {
            let stream = TcpStream::connect(addr).expect("the peer dials the room");
            stream.set_nonblocking(true).expect("the peer reads without blocking");
            Self { stream, buffer: Vec::new() }
        }

        fn write(&mut self, message: &PeerMessage) {
            let body = serde_json::to_vec(message).expect("the message writes");
            let mut frame = Vec::with_capacity(4 + body.len());
            frame.extend_from_slice(&u32::try_from(body.len()).expect("the frame fits").to_be_bytes());
            frame.extend_from_slice(&body);
            self.stream.write_all(&frame).expect("the frame is dialled");
        }

        fn next(&mut self) -> Option<RoomMessage> {
            let mut chunk = [0u8; 8 * 1024];
            loop {
                match self.stream.read(&mut chunk) {
                    Ok(0) => return None,
                    Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => break,
                    Err(_) => return None,
                }
            }
            if self.buffer.len() < 4 {
                return None;
            }
            let len = u32::from_be_bytes([self.buffer[0], self.buffer[1], self.buffer[2], self.buffer[3]]) as usize;
            if self.buffer.len() < 4 + len {
                return None;
            }
            let body: Vec<u8> = self.buffer[4..4 + len].to_vec();
            self.buffer.drain(..4 + len);
            serde_json::from_slice(&body).ok()
        }
    }

    /// Let the nonblocking host exchange what the peers wrote, then let the peers read it. The
    /// socket offers no delivery bound, so the loop runs to a generous overall deadline with the
    /// synthetic room time fixed, not a fixed pump count.
    fn settle(driver: &mut HostDriver<FakeCabinet, crate::host::SocketHost>, now: u64) {
        for _ in 0..600 {
            driver.pump(now).expect("the socket pump runs");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    let dir = scratch_dir("host-socket");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    let host = crate::host::SocketHost::listen("127.0.0.1:0".parse().expect("the loopback address parses")).expect("the room listens");
    let addr = host.local_addr().expect("the room has an address");
    let mut driver = HostDriver::new(room, host);
    let mut ada = Client::connect(addr);
    let mut bo = Client::connect(addr);

    // A change the room cannot read is the peer's refusal, not a loop failure: the host answers
    // it and keeps serving (the joins below would get nothing otherwise).
    ada.write(&PeerMessage::Submit {
        actor: "ada".to_owned(),
        access: crate::host::AccessWire::Edit,
        change: serde_json::json!({"action": "not-a-change"}),
    });
    settle(&mut driver, 500);
    assert!(
        matches!(ada.next(), Some(RoomMessage::Refused { kind, .. }) if kind == "unsupported"),
        "an unreadable submission is refused and the socket keeps serving"
    );

    ada.write(&PeerMessage::Join);
    bo.write(&PeerMessage::Join);
    settle(&mut driver, 1_000);
    assert!(matches!(ada.next(), Some(RoomMessage::Joined { version: 0, .. })), "ada joins over the socket");
    assert!(matches!(bo.next(), Some(RoomMessage::Joined { version: 0, .. })), "bo joins over the socket");

    ada.write(&PeerMessage::Submit {
        actor: "ada".to_owned(),
        access: crate::host::AccessWire::Edit,
        change: note("hello", "first", "ada").to_value(),
    });
    settle(&mut driver, 2_000);
    assert!(matches!(ada.next(), Some(RoomMessage::Accepted { version: 1, published: None })), "ada is acknowledged");
    assert!(matches!(bo.next(), Some(RoomMessage::Applied { version: 1, .. })), "bo hears the same change");

    bo.write(&PeerMessage::Submit {
        actor: "bo".to_owned(),
        access: crate::host::AccessWire::View,
        change: note("denied", "second", "bo").to_value(),
    });
    settle(&mut driver, 3_000);
    assert!(matches!(bo.next(), Some(RoomMessage::Refused { kind, .. }) if kind == "forbidden"), "the socket carries the refusal");

    ada.write(&PeerMessage::Commit);
    settle(&mut driver, 4_000);
    assert!(matches!(ada.next(), Some(RoomMessage::Published { answer: crate::host::Publication::Committed { version: 1, .. } })));
    assert_eq!(cabinet.accepted().len(), 1, "the socket loop published the room's base");
    assert_eq!(driver.transport().peers().len(), 2, "both peers are still connected");
}

// ── increment 1.23: the cabinet's HTTP callback behind `Cabinet` ────────────

/// A cabinet endpoint on loopback: one connection per prepared answer, and the callback body each
/// one received. The request is read before the answer is written, so a test that returns from
/// `commit` sees the record.
#[cfg(not(target_arch = "wasm32"))]
struct CabinetStub {
    address: std::net::SocketAddr,
    seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

#[cfg(not(target_arch = "wasm32"))]
fn serve_cabinet(answers: Vec<(u16, String)>) -> CabinetStub {
    use std::io::Write;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the cabinet stub listens");
    let address = listener.local_addr().expect("the stub has an address");
    let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::default();
    let recorded = Arc::clone(&seen);
    std::thread::spawn(move || {
        for (status, body) in answers {
            let (mut stream, _) = listener.accept().expect("the stub accepts");
            let request = read_callback(&mut stream);
            recorded.lock().expect("the stub's record opens").push(serde_json::from_slice(&request).expect("a JSON callback"));
            let response =
                format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(response.as_bytes()).expect("the stub answers");
        }
    });
    CabinetStub { address, seen }
}

/// Read one request until its headers and `Content-Length` body are complete, then return the body.
#[cfg(not(target_arch = "wasm32"))]
fn read_callback(stream: &mut std::net::TcpStream) -> Vec<u8> {
    use std::io::Read;

    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(split) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..split]);
            let length =
                head.lines().find_map(|line| line.strip_prefix("Content-Length:").and_then(|value| value.trim().parse::<usize>().ok())).unwrap_or(0);
            if buffer.len() >= split + 4 + length {
                return buffer[split + 4..split + 4 + length].to_vec();
            }
        }
        let read = stream.read(&mut chunk).expect("the request arrives");
        if read == 0 {
            return Vec::new();
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_http_callback_publishes_the_rooms_base_and_names_a_stale_copy() {
    let stub = serve_cabinet(vec![(201, r#"{"version":1,"etag":"etag-1"}"#.to_owned()), (409, r#"{"version":9,"etag":"etag-9"}"#.to_owned())]);
    let mut cabinet = HttpCabinet::new(&format!("http://{}/cabinet/commit", stub.address)).expect("the endpoint parses");

    let first = cabinet.commit(&CommitRequest::new("file-1", 1, None, b"%PDF-1.7 first".to_vec())).expect("the cabinet takes the first base");
    assert_eq!(first, Committed { version: 1, etag: "etag-1".to_owned() });

    let second = cabinet.commit(&CommitRequest::new("file-1", 2, Some("etag-1".to_owned()), b"%PDF-1.7 second".to_vec()));
    assert!(
        matches!(&second, Err(CabinetError::Stale { expected: Some(expected), actual }) if expected == "etag-1" && actual == "etag-9"),
        "a 409 names both copies: {second:?}"
    );

    let seen = stub.seen.lock().expect("the stub's record opens");
    assert_eq!(seen.len(), 2, "one callback per commit");
    assert_eq!(seen[0]["fileId"], "file-1");
    assert_eq!(seen[0]["version"], 1);
    assert!(seen[0].get("expectedVersion").is_none(), "the first commit replaces no copy");
    assert_eq!(seen[0]["sha256"], serde_json::json!(sha256(b"%PDF-1.7 first")), "the callback carries the bytes' digest");
    assert_eq!(seen[1]["expectedVersion"], "etag-1", "the second commit names the copy it replaces");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_chunked_body_is_read_chunk_by_chunk() {
    // Each chunk has its own bytes and CRLF: the parser must advance in the remaining body, or a
    // valid multi-chunk answer loses everything after the first chunk.
    let body = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
    assert_eq!(crate::http::decode_chunked(body).expect("the chunks decode"), b"hello world".to_vec());

    // A chunk size that overflows the address space is an unavailable cabinet, never a panic.
    assert!(matches!(crate::http::decode_chunked(b"ffffffffffffffff\r\nX"), Err(CabinetError::Unavailable(_))));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_host_driver_publishes_the_room_over_the_http_callback() {
    let stub = serve_cabinet(vec![(200, r#"{"version":1,"etag":"etag-1"}"#.to_owned())]);
    let dir = scratch_dir("http-cabinet");
    let cabinet = HttpCabinet::new(&format!("http://{}/cabinet/commit", stub.address)).expect("the endpoint parses");
    let room = RoomLoop::open(cabinet, "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut host = BridgeHost::new();
    let ada = host.attach();
    let mut driver = HostDriver::new(room, host);

    ada.join().expect("the join is written");
    driver.pump(1_000).expect("the join is served");
    assert!(matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { version: 0, .. })), "the join sees the seeded base");
    ada.submit("ada", Access::Edit, &note("hello", "first", "ada")).expect("the edit is written");
    driver.pump(2_000).expect("the edit is served");
    assert!(
        matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Accepted { version: 1, published: None })),
        "the edit is acknowledged and not yet forced"
    );
    ada.commit().expect("the commit is written");
    driver.pump(3_000).expect("the commit is served");
    assert!(
        matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Published { answer: Publication::Committed { version: 1, .. } })),
        "the real callback took the room's base"
    );

    let seen = stub.seen.lock().expect("the stub's record opens");
    assert_eq!(seen.len(), 1, "the commit is one callback");
    assert_eq!(seen[0]["fileId"], "file-1");
    assert_eq!(seen[0]["version"], 1);
    let bytes =
        base64::engine::general_purpose::STANDARD.decode(seen[0]["bytes"].as_str().expect("the callback carries base64")).expect("the bytes decode");
    assert!(bytes.starts_with(b"%PDF"), "the cabinet receives the room's document");
}

// ── increment 1.28: the browser room under the worker ───────────────────────

/// The newest status a pass sent, or `None` when this pass changed nothing.
fn last_status(updates: &[crate::worker::RoomUpdate]) -> Option<&crate::worker::RoomStatus> {
    updates.iter().rev().find_map(|update| match update {
        crate::worker::RoomUpdate::Status(status) => Some(status),
        _ => None,
    })
}

/// A page and its participants: the room over the page bridge, the window's end of the worker,
/// and the peers the page admitted. The page has no clock, so the test supplies it.
#[test]
fn the_page_room_runs_under_the_worker_on_the_pages_clock() {
    let dir = scratch_dir("page-room");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut page = crate::bridge::BridgeRoom::new(room);
    let ada = page.attach();
    let bo = page.attach();
    let (mut inline, worker) = crate::worker::InlineRoom::new(page);

    // The page's own participant joins the room the page is hosting: the page bridge is the
    // transport, and the answer is the committed base and the tail after it.
    ada.join().expect("ada's join is written");
    inline.tick(1_000).expect("the page's tick serves the join");
    assert!(matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { version: 0, base, .. }) if base.starts_with("JVBERi0")));
    bo.join().expect("bo's join is written");
    inline.tick(1_001).expect("the page's tick serves bo's join");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { version: 0, .. })));

    // A peer's accepted change reaches the other peer and the page's own window: the page hosts
    // the room, so it shows what the room accepted.
    ada.submit("ada", Access::Edit, &note("hello", "first", "ada")).expect("ada's edit is written");
    inline.tick(2_000).expect("the page's tick serves the edit");
    assert!(ada.drain().iter().any(|answer| matches!(answer, RoomMessage::Accepted { version: 1, published: None })));
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Applied { version: 1, .. })), "bo hears ada");
    let updates = worker.drain().expect("the page's window reads the room");
    assert!(matches!(last_status(&updates), Some(status) if status.version == 1), "the window reads the version");
    assert!(updates.iter().any(|update| matches!(update, RoomUpdate::Accepted(changes) if changes.len() == 1)), "the window shows the peer's change");

    // The page's own edit is a worker request: it is applied to the room in the window's order
    // and broadcast to the participants, exactly as the desktop's hosted window does.
    worker.submit("page", note("page", "second", "page")).expect("the page's edit is queued");
    inline.tick(3_000).expect("the page's tick serves its own edit");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Applied { version: 2, .. })), "bo hears the page");
    assert!(matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Applied { version: 2, .. })), "ada hears the page");
    assert!(matches!(last_status(&worker.drain().expect("the window reads the room")), Some(status) if status.version == 2));

    // A viewer is refused over the page bridge and stays connected.
    bo.submit("bo", Access::View, &note("denied", "third", "bo")).expect("bo's edit is written");
    inline.tick(4_000).expect("the page's tick serves the refusal");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Refused { kind, .. }) if kind == "forbidden"));

    // File › Save is a worker request too: the commit lock runs in the page's loop and the
    // receipt arrives on a later frame.
    worker.commit().expect("the Save is queued");
    inline.tick(5_000).expect("the page's tick runs the commit");
    let updates = worker.drain().expect("the window reads the Save");
    assert!(
        updates.iter().any(|update| matches!(update, RoomUpdate::Committed { answer: SaveAnswer::Committed(committed), base } if committed.version == 2 && base.as_ref().is_some_and(|bytes| bytes.starts_with(b"%PDF")))),
        "the window gets the room's base and its receipt"
    );
    assert!(matches!(last_status(&updates), Some(status) if status.published && !status.pending), "the room is published and its queue is empty");
    assert_eq!(cabinet.accepted().len(), 1, "the cabinet took the room's base");
}

/// A queued base is retried by the page's clock, not by every frame: the forced-commit policy
/// stops looking once the journal is empty, so the cadence is the only thing that looks again.
#[test]
fn the_page_room_retries_a_queued_base_on_its_clock() {
    let dir = scratch_dir("page-retry");
    let cabinet = FakeCabinet::down_for(1);
    let room = RoomLoop::open(cabinet.clone(), "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut page = crate::bridge::BridgeRoom::new(room);
    let ada = page.attach();
    let (mut inline, worker) = crate::worker::InlineRoom::new(page);

    ada.join().expect("ada's join is written");
    inline.tick(1_000).expect("the page's tick serves the join");
    worker.submit("page", note("hello", "first", "page")).expect("the page's edit is queued");
    inline.tick(2_000).expect("the page's tick serves its edit");
    worker.commit().expect("the Save is queued");
    inline.tick(3_000).expect("the page's tick runs the commit");

    let updates = worker.drain().expect("the window reads the refusal");
    assert!(
        updates.iter().any(|update| matches!(update, RoomUpdate::Committed { answer: SaveAnswer::Refused(_), .. })),
        "the down cabinet refuses the Save"
    );
    assert!(matches!(last_status(&updates), Some(status) if status.pending && !status.published), "the base stays queued");

    // Inside the cadence nothing is attempted, so a cabinet that is down is not hammered.
    inline.tick(7_999).expect("the page's tick runs inside the cadence");
    assert!(!worker.drain().expect("the window reads nothing").iter().any(|update| matches!(update, RoomUpdate::Published(_))));

    // The cadence (5 s after the refused Save) publishes the queued base.
    inline.tick(8_000).expect("the page's tick runs the retry");
    let updates = worker.drain().expect("the window reads the retry");
    assert!(
        updates.iter().any(|update| matches!(update, RoomUpdate::Published(SaveAnswer::Committed(committed)) if committed.version == 1)),
        "the retry publishes the queued base"
    );
    assert!(matches!(last_status(&updates), Some(status) if status.published && !status.pending));
    assert_eq!(cabinet.accepted().len(), 1);
}

// ── increment 1.29: the page's window over the bridge ──────────────────────

/// The page's own window opens on the room it hosts (increment 1.29): a participant's edit becomes
/// the window edit that shows it, the page's own edit reaches every participant, and both sides end
/// on the same document. This is the bridge wiring the web shell's room tick drives.
#[test]
fn two_pages_converge_through_the_bridge() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::replica::Replica;

    let dir = scratch_dir("page-shell-converge");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet, "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut page = PageReplica::new(BridgeRoom::new(room), "file-1", "page").expect("the page window binds");
    let ada = page.attach();
    let bo = page.attach();

    ada.join().expect("ada joins");
    bo.join().expect("bo joins");
    page.tick(1_000).expect("the page serves the joins");
    assert!(matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { .. })));
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { .. })));

    // A participant's accepted change is the window edit that shows it.
    ada.submit("ada", Access::Edit, &note("hello", "first", "ada")).expect("ada's edit is written");
    page.tick(2_000).expect("the page serves ada's edit");
    assert!(page.catch_up().expect("the window reads the room").len() == 1, "the peer's note is one window edit");
    assert_eq!(page.view().annotations.len(), 1, "the page's window shows the peer's note");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Applied { version: 1, .. })), "bo hears ada");
    // Ada's own `Accepted` is still waiting; drain it so the next assertion reads the broadcast.
    let _ = ada.drain();

    // The page's own edit is a queued request: it reaches the room, the window and both peers.
    let submitted = page.submit(&note_edit("from the page", "page")).expect("the page's edit is queued");
    assert!(matches!(submitted.window, pdfcraft_engine::Edit::AddAnnotationNamed(..)), "the page writes the room's name");
    page.tick(3_000).expect("the page serves its own edit");
    assert_eq!(page.version(), 2, "the room accepted the page's edit as the next version");
    assert!(matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Applied { version: 2, .. })), "ada hears the page");
    assert!(matches!(bo.receive(Duration::from_millis(10)), Some(RoomMessage::Applied { version: 2, .. })), "bo hears the page");
    assert_eq!(page.view().annotations.len(), 2, "the page's copy holds both notes");
    assert!(page.catch_up().expect("nothing peer-written is left").is_empty());
}

/// A page that joins after edits catches up from the committed base and the journal tail, the same
/// answer a desktop participant receives (increment 1.29): the tail before the commit, the base
/// after it.
#[test]
fn a_reconnecting_page_catches_up_from_the_base_and_the_tail() {
    use crate::bridge::{BridgeRoom, PageReplica};

    let dir = scratch_dir("page-shell-reconnect");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet, "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut page = PageReplica::new(BridgeRoom::new(room), "file-1", "page").expect("the page window binds");
    let ada = page.attach();
    ada.join().expect("ada joins");
    page.tick(1_000).expect("the page serves the join");
    assert!(matches!(ada.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { .. })));
    ada.submit("ada", Access::Edit, &note("hello", "first", "ada")).expect("ada's edit is written");
    page.tick(2_000).expect("the page serves ada's edit");

    // A page that reconnects before the commit gets the seed as the base and the accepted change
    // as the tail: applying both reproduces the room.
    let late = page.attach();
    late.join().expect("the late page joins");
    page.tick(3_000).expect("the page serves the late join");
    let Some(RoomMessage::Joined { version, base, tail, .. }) = late.receive(Duration::from_millis(10)) else {
        panic!("the late page's join is answered");
    };
    assert_eq!(version, 1, "the join reports the room's version");
    assert_eq!(tail.len(), 1, "the accepted change is the tail");
    assert!(base.starts_with("JVBERi0"), "the base is the seed, base64");

    // Once the room commits, a reconnecting page's base carries the edit and the tail is empty.
    page.request_commit().expect("the Save is queued");
    page.tick(4_000).expect("the page runs the commit");
    assert!(matches!(page.take_commits().as_slice(), [(SaveAnswer::Committed(committed), Some(_))] if committed.version == 1));
    let after = page.attach();
    after.join().expect("the next page joins");
    page.tick(5_000).expect("the page serves the next join");
    let Some(RoomMessage::Joined { version, base, tail, .. }) = after.receive(Duration::from_millis(10)) else {
        panic!("the next page's join is answered");
    };
    let base = base64::engine::general_purpose::STANDARD.decode(base).expect("the base decodes");
    assert_eq!((version, tail.len()), (1, 0), "the committed base and no tail");
    assert!(base.windows(5).any(|window| window == b"hello"), "the committed base carries the accepted note");
}

/// A viewer's submission is refused over the page bridge (increment 1.29): the page's window does
/// not change and the room's version does not move, exactly as the socket host refuses it.
#[test]
fn a_viewer_cannot_write_through_the_page() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::replica::Replica;

    let dir = scratch_dir("page-shell-viewer");
    let cabinet = FakeCabinet::default();
    let room = RoomLoop::open(cabinet, "file-1", &dir, Some(room_seed())).expect("the room opens");
    let mut page = PageReplica::new(BridgeRoom::new(room), "file-1", "page").expect("the page window binds");
    let viewer = page.attach();
    viewer.join().expect("the viewer joins");
    page.tick(1_000).expect("the page serves the join");
    assert!(matches!(viewer.receive(Duration::from_millis(10)), Some(RoomMessage::Joined { .. })));

    viewer.submit("viewer", Access::View, &note("denied", "first", "viewer")).expect("the viewer's edit is written");
    page.tick(2_000).expect("the page serves the refusal");
    assert!(matches!(viewer.receive(Duration::from_millis(10)), Some(RoomMessage::Refused { kind, .. }) if kind == "forbidden"));
    assert_eq!(page.version(), 0, "the room did not accept the viewer's change");
    assert!(page.catch_up().expect("the window reads the room").is_empty(), "a refused change is never a window edit");
    assert!(page.view().annotations.is_empty(), "the page's window is unchanged");
}

// ── increment 1.34: the commit that answers on a later frame ─────────────────

/// A stand-in for the page's `fetch`: it records what it was asked to send and answers only when
/// the test says so, exactly as a browser task resolves after the click returned.
#[derive(Clone, Default)]
struct ScriptedSink {
    started: Arc<std::sync::Mutex<Vec<CommitRequest>>>,
    answers: Arc<std::sync::Mutex<Vec<Resolved>>>,
}

impl ScriptedSink {
    fn started(&self) -> Vec<CommitRequest> {
        self.started.lock().expect("the scripted sink's lock").clone()
    }

    fn resolve(&self, request: CommitRequest, answer: Result<Committed, CabinetError>) {
        self.answers.lock().expect("the scripted sink's lock").push(Resolved { request, answer });
    }
}

impl CommitSink for ScriptedSink {
    fn send(&mut self, request: CommitRequest) {
        self.started.lock().expect("the scripted sink's lock").push(request);
    }

    fn take(&mut self) -> Vec<Resolved> {
        std::mem::take(&mut *self.answers.lock().expect("the scripted sink's lock"))
    }
}

#[test]
fn a_pending_commit_keeps_the_base_queued_until_the_answer_arrives() {
    let sink = ScriptedSink::default();
    let mut save = SessionSave::new(SinkCabinet::new(sink.clone()), "file-1");
    let bytes = b"%PDF-1.7 pending".to_vec();
    // The transport cannot answer inside the click: the base is queued, nothing failed, and the
    // link did not move.
    assert!(matches!(save.save(bytes.clone()), SaveAnswer::Pending), "a page's fetch answers later");
    assert!(save.pending(), "the base waits for the answer");
    assert_eq!((save.version(), save.expected()), (0, None), "a pending commit does not renumber the file");
    assert_eq!(sink.started().len(), 1, "the shell was handed exactly one request");
    assert!(!sink.started()[0].callback()["bytes"].as_str().unwrap_or_default().is_empty(), "the callback carries the base");

    // The fetch resolved: the same retry reads the answer and the link advances, as a socket's
    // answer would have in the commit that started it.
    let committed = Committed { version: 1, etag: sha256(&bytes) };
    sink.resolve(sink.started().remove(0), Ok(committed.clone()));
    let SaveAnswer::Committed(answer) = save.retry() else { panic!("the cabinet took the queued base") };
    assert_eq!(answer, committed);
    assert_eq!((save.version(), save.expected()), (1, Some(sha256(&bytes).as_str())));
    assert!(!save.pending());
}

#[test]
fn a_pending_commit_holds_its_expectation_and_a_409_keeps_the_copy_it_named() {
    let sink = ScriptedSink::default();
    let mut save = SessionSave::from_copy(SinkCabinet::new(sink.clone()), "file-1", 7, "etag-7");
    let bytes = b"%PDF-1.7 reopened".to_vec();
    assert!(matches!(save.save(bytes.clone()), SaveAnswer::Pending));
    let started = sink.started().remove(0);
    assert_eq!(started.callback()["expectedVersion"], "etag-7", "the commit names the copy it replaces");

    sink.resolve(started, Err(CabinetError::Stale { expected: Some("etag-7".to_owned()), actual: "etag-9".to_owned() }));
    let SaveAnswer::Refused(refusal) = save.retry() else { panic!("the cabinet refused the base") };
    assert!(matches!(&refusal, AdapterError::Conflict(_)), "the 409 is the save conflict: {refusal}");
    assert!(refusal.to_string().contains("etag-9"), "the cabinet's copy is named: {refusal}");
    assert_eq!((save.version(), save.expected()), (7, Some("etag-7")), "a refused commit keeps the link where it was");
    assert!(save.conflict().is_some());
    assert!(!save.pending(), "the same expectedVersion cannot succeed until the copy is resolved");
}

#[test]
fn a_ticket_the_cabinet_refuses_is_a_forbidden_commit() {
    let sink = ScriptedSink::default();
    let mut save = SessionSave::new(SinkCabinet::new(sink.clone()), "file-1");
    let bytes = b"%PDF-1.7 viewer".to_vec();
    assert!(matches!(save.save(bytes.clone()), SaveAnswer::Pending));
    let started = sink.started().remove(0);
    sink.resolve(started, Err(CabinetError::Forbidden));
    let SaveAnswer::Refused(refusal) = save.retry() else { panic!("the cabinet refused the ticket") };
    assert!(matches!(refusal, AdapterError::Forbidden), "a 403 is not retried: {refusal}");
    assert!(!save.pending());
}

#[test]
fn a_rooms_control_plane_waits_for_the_transport_and_settles_on_the_answer() {
    let dir = scratch_dir("sink-control");
    let sink = ScriptedSink::default();
    let mut control =
        Control::open(SinkCabinet::new(sink.clone()), "file-1", Store::open(&dir).expect("the store opens")).expect("the control plane opens");
    control.commit(1, 0, base("one")).expect("the commit lock writes the base");
    assert!(matches!(control.publish(), SaveAnswer::Pending), "the page's fetch has not answered yet");
    assert_eq!(control.pending_version(), Some(1), "the base keeps its place in the queue");
    assert!(control.dirty(), "the base is not in the cabinet yet");
    assert!(control.conflict().is_none());

    // The answer arrives; the room's retry settles the marker and drains the queue.
    let started = sink.started().remove(0);
    sink.resolve(started, Ok(Committed { version: 1, etag: sha256(&base("one")) }));
    assert!(matches!(control.retry(), SaveAnswer::Committed(_)));
    assert!(!control.pending());
    let marker = control.cabinet().expect("the cabinet marker is written");
    assert_eq!((marker.version, marker.etag.as_str()), (1, sha256(&base("one")).as_str()));
}

// ── increment 1.35: the page's room in a browser store ──────────────────────

/// A page keeps its room in the browser, not on a disk: the state travels as one snapshot the
/// shell stores (IndexedDB) and reads back on reload. Reopening replays the journal once, and a
/// commit whose truncate never ran does not apply its records again on top of the base.
#[test]
fn a_browser_room_reopens_from_its_snapshot_and_never_applies_a_record_twice() {
    let seed = room_seed();
    let mut room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(seed)).expect("the page's room opens in memory");
    assert_eq!(room.store().dir(), None, "a page's store has no directory");
    assert_eq!(room.version(), 0);
    room.submit("ada", Access::Edit, note("one", "first", "ada"), 1_000).expect("the first change is accepted");
    room.submit("ada", Access::Edit, note("two", "second", "ada"), 2_000).expect("the second change is accepted");
    assert_eq!(room.version(), 2);
    let persisted = room.store().snapshot().expect("the room snapshots for the page's store");
    let committed = room.room().save().expect("the room's document saves");
    assert!(room.store().generation() >= 3, "two journal writes and the seed moved the generation");
    drop(room);

    // The page reloaded: IndexedDB hands the snapshot back and the room opens from the journal.
    let store = Store::from_snapshot(&persisted).expect("the snapshot restores the room");
    assert_eq!(store.base_state(), (0, 0), "the seed is the base, the edits are the tail");
    assert_eq!(store.journal().expect("the journal reads").len(), 2);
    let reopened = RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the room reopens from the page's store");
    assert_eq!((reopened.version(), reopened.room().view().annotations.len()), (2, 2), "the reload continues the room");

    // A late page joins from the same store: the seed as the base and the two edits as the tail.
    let joined = reopened.join().expect("the join reads");
    assert_eq!((joined.version, joined.tail.len()), (2, 2));
    let mut late = PdfAdapter::open("late", joined.base).expect("the base opens");
    for record in &joined.tail {
        late.apply(record.change.clone()).expect("the tail applies");
    }
    assert_eq!(late.view().annotations.len(), 2, "base plus tail is the room, once");

    // A commit that wrote the base and was closed before the truncate: the replay skips every
    // record the base already contains, so a reload does not apply the edits a second time.
    let mut store = Store::from_snapshot(&persisted).expect("the page's store restores again");
    store.write_base(2, 0, &committed).expect("the commit's base is written");
    assert_eq!(store.journal().expect("the journal was not truncated").len(), 2, "the crash left the records behind");
    assert!(store.replay().expect("the store replays").records.is_empty(), "records at or below CURRENT are skipped");
    let after = RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the committed room reopens");
    assert_eq!((after.version(), after.room().view().annotations.len()), (2, 2), "the base carries both notes exactly once");
}

/// File › Save in a page room is the commit lock over the browser's cabinet: the room's own
/// replica goes to the cabinet (not the window's build), the answer arrives on a later frame,
/// and the `.pdf` the cabinet receives is what every participant applied.
#[test]
fn the_page_room_commits_its_replica_through_the_later_answer() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::replica::Replica;

    let sink = ScriptedSink::default();
    let cabinet: Box<dyn Cabinet> = Box::new(SinkCabinet::new(sink.clone()));
    let room = RoomLoop::open_with(cabinet, "file-1", Store::in_memory(), Some(room_seed())).expect("the page's room opens");
    let mut page = PageReplica::new(BridgeRoom::new(room), "file-1", "page").expect("the page window binds");
    page.submit(&note_edit("from the page", "page")).expect("the page's edit is queued");
    page.tick(1_000).expect("the page serves its own edit");
    assert_eq!(page.version(), 1);

    // File › Save queues the commit lock; the browser's `fetch` cannot answer inside the click.
    page.request_commit().expect("the Save is queued");
    page.tick(2_000).expect("the page runs the commit lock");
    assert!(matches!(page.take_commits().as_slice(), [(SaveAnswer::Pending, Some(_))]), "the base is queued for the cabinet");

    let started = sink.started();
    assert_eq!(started.len(), 1, "the shell started exactly one fetch");
    let request = started[0].clone();
    let replica = page.base().expect("the room's replica saves");
    assert!(replica.starts_with(b"%PDF"), "the replica is a PDF");
    assert_eq!(request.bytes, replica, "the cabinet is asked for the room's replica, not the window's build");
    assert_eq!(request.version, 1);

    // The answer lands: the window asks for the queued base again and gets its receipt.
    sink.resolve(request, Ok(Committed { version: 1, etag: sha256(&replica) }));
    page.request_publish().expect("the retry is queued");
    page.tick(3_000).expect("the page reads the answer");
    assert!(matches!(page.take_published(), Some(SaveAnswer::Committed(committed)) if committed.version == 1), "the cabinet took the page's base");
    assert!(page.published() && !page.pending(), "the room is clean and the queue is empty");
}

/// The page's room hands its state to the shell's store once per change, not once per frame: the
/// seed is persisted by the first pump as a snapshot, an accepted edit is one appended journal
/// record (increment 1.36), and the snapshot is rewritten only when the cadence says so.
#[test]
fn the_page_room_appends_one_journal_record_per_change() {
    use crate::bridge::{BridgeRoom, PageReplica};

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the page's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut page = PageReplica::new(bridge, "file-1", "page").expect("the page window binds");
    let ada = page.attach();

    page.tick(1_000).expect("the page's first pump stores the seed");
    assert_eq!(sink.written(), (1, 0), "the seed is restorable before any edit");
    page.tick(1_100).expect("an untouched room pumps");
    assert_eq!(sink.written(), (1, 0), "nothing changed, nothing is written");

    ada.join().expect("a participant joins");
    page.tick(1_200).expect("the join is served");
    assert_eq!(sink.written(), (1, 0), "a read does not move the store");
    ada.submit("ada", Access::Edit, &note("hello", "first", "ada")).expect("the participant's edit is written");
    page.tick(2_000).expect("the page journals the participant's edit");
    assert_eq!(sink.written(), (1, 1), "the accepted change is one appended record, not a whole snapshot");

    // The shell's state is the snapshot plus the one line after it, and it restores the room.
    let (snapshot, tail) = sink.state();
    let stored = Store::from_snapshot_with_tail(&snapshot.expect("the seed snapshot"), &tail).expect("the snapshot and its tail restore");
    assert_eq!(stored.journal().expect("the journal reads").len(), 1, "the reload continues from the appended line");
}

/// The compaction cadence (increment 1.36): every `n` appended records rewrite the snapshot and
/// drop the lines it now contains, so a long-lived page's store does not grow without bound.
#[test]
fn a_page_room_compacts_its_store_every_n_changes() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::replica::Replica;

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the page's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_compaction_every(2);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut page = PageReplica::new(bridge, "file-1", "page").expect("the page window binds");
    page.tick(1_000).expect("the seed is stored");
    for (index, contents) in ["one", "two", "three"].iter().enumerate() {
        page.submit(&note_edit(contents, "page")).expect("the page's edit is queued");
        page.tick(1_100 + index as u64).expect("the page journals its edit");
    }
    // The second change reaches the cadence: its plan rewrites the snapshot and clears the line
    // the first one appended; the third is appended after the new snapshot.
    assert_eq!(sink.written(), (2, 2), "one compaction at the cadence, and one append either side of it");
    let (snapshot, tail) = sink.state();
    assert_eq!(tail.len(), 1, "the compacted snapshot replaced the two records it contained");
    let stored = Store::from_snapshot_with_tail(&snapshot.expect("the compacted snapshot"), &tail).expect("the store restores");
    assert_eq!(stored.journal_version().expect("the journal reads"), 3, "the store stands at the room's version");
}

/// Two tabs on one `?page-room=` (increment 1.36): the tab that claims the store writes the
/// snapshot and the lines; a reload of that tab rebuilds the room from both; a second tab opens
/// the same state as a reader, whose writes are refused, and the owner's store is not touched by
/// it. The owner's next change still appends after the reader has read.
#[test]
fn a_second_tab_reads_the_page_room_without_writing_its_store() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::replica::Replica;

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the page's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut page = PageReplica::new(bridge, "file-1", "page").expect("the page window binds");
    page.tick(1_000).expect("the seed is stored");
    page.submit(&note_edit("one", "page")).expect("the page's edit is queued");
    page.tick(1_100).expect("the page journals its edit");
    let (snapshot, tail) = sink.state();
    let writer_bytes = page.base().expect("the writer's document saves");
    let (snapshots, appends) = sink.written();

    // The page reloaded: the browser store's snapshot plus the one appended line is the room.
    let store = Store::from_snapshot_with_tail(&snapshot.clone().expect("the snapshot"), &tail).expect("the store restores");
    let mut reopened = PageReplica::new(
        BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store.clone(), None).expect("the room reopens")),
        "file-1",
        "page",
    )
    .expect("the reloaded window binds");
    reopened.tick(2_000).expect("the reloaded page pumps");
    assert_eq!(reopened.version(), 1, "the reload continues the room's version");
    assert_eq!(undated(&reopened.base().expect("the reloaded document saves")), undated(&writer_bytes), "the reloaded document is the writer's");

    // The second tab opens the same state as a reader: it shows the document and refuses writes.
    let mut reader = PageReplica::reader(
        BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the reader's room opens")),
        "file-1",
        "tab-2",
    )
    .expect("the second tab binds");
    assert!(reader.read_only(), "the second tab is a reader");
    assert_eq!(undated(&reader.base().expect("the reader's document saves")), undated(&writer_bytes));
    assert!(matches!(reader.submit(&note_edit("two", "tab-2")), Err(AdapterError::ReadOnly)), "a reader's edit is refused");
    assert!(matches!(reader.request_commit(), Err(AdapterError::ReadOnly)), "a reader's Save is refused");
    assert!(matches!(reader.undo(), Err(AdapterError::ReadOnly)), "a reader cannot undo the room");

    // The owner's next change appends after the reader read; nothing the reader did reached the
    // store, and the owner's snapshot still holds the room's single note.
    page.submit(&note_edit("three", "page")).expect("the owner's edit is queued");
    page.tick(3_000).expect("the owner journals its edit");
    assert_eq!(sink.written(), (snapshots, appends + 1), "the owner appended exactly its own change");
    let (snapshot, tail) = sink.state();
    let stored = Store::from_snapshot_with_tail(&snapshot.expect("the snapshot"), &tail).expect("the store still restores");
    assert_eq!(
        (stored.journal_version().expect("the journal reads"), stored.journal().expect("the journal reads").len()),
        (2, 2),
        "the store holds both owner changes and neither reader write"
    );
}

/// A reader tab follows the owner's incremental journal (increment 1.37): the lines the owner
/// appended after the reader opened are decoded from its cursor and applied to the reader's copy
/// as window edits, with no reopen. A repeated poll applies nothing twice, a line that skips a
/// version is refused (the shell reloads), and the reader still refuses its own writes.
#[test]
fn a_reader_tab_follows_the_owner_journal_without_a_reload() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::relay::JournalFollow;
    use crate::replica::Replica;

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the owner's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut owner = PageReplica::new(bridge, "file-1", "owner").expect("the owner's window binds");
    owner.tick(1_000).expect("the seed is stored");
    owner.submit(&note_edit("one", "owner")).expect("the owner's first edit is queued");
    owner.tick(1_100).expect("the owner journals its first edit");

    // The second tab opens the same store as a reader, at the version the owner has written.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let mut reader = PageReplica::reader(
        BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the reader's room opens")),
        "file-1",
        "tab-2",
    )
    .expect("the reader binds");
    assert_eq!(reader.version(), 1, "the reader opens at the owner's version");
    assert_eq!(reader.view().annotations.len(), 1, "the reader opens on the owner's document");
    let mut follow = JournalFollow::after(reader.version());

    // The owner edits twice; each accepted change is one appended line.
    owner.submit(&note_edit("two", "owner")).expect("the owner's second edit is queued");
    owner.tick(2_000).expect("the owner journals its second edit");
    owner.submit(&note_edit("three", "owner")).expect("the owner's third edit is queued");
    owner.tick(2_100).expect("the owner journals its third edit");

    let (_, tail) = sink.state();
    let changes = follow.take(&tail).expect("the reader decodes the owner's new lines");
    assert_eq!(changes.len(), 2, "only the lines past the reader's cursor");
    let mut edits = Vec::new();
    for change in &changes {
        if let Some(edit) = reader.follow(change).expect("the reader applies the owner's change") {
            edits.push(edit);
        }
    }
    assert_eq!(edits.len(), 2, "each followed change is the window edit that shows it");
    assert_eq!(reader.view().annotations.len(), 3, "the reader follows without reopening");
    assert_eq!(follow.version(), 3, "the cursor stands at the owner's last line");

    // A poll that repeats the same lines applies nothing twice.
    assert!(follow.take(&tail).expect("a repeated poll is quiet").is_empty());
    assert_eq!(reader.view().annotations.len(), 3);

    // A line that skips a version is refused: the shell reloads rather than applying out of order.
    let skipped = crate::store::JournalRecord {
        version: follow.version() + 2,
        actor: "owner".to_owned(),
        body: note("four", "skipped", "owner").to_value(),
        ms: 9_000,
    };
    let skipped = serde_json::to_vec(&skipped).expect("the crafted line writes");
    assert!(matches!(follow.take(&[skipped]), Err(AdapterError::Invalid(_))), "a gap is refused");

    // The reader is still a reader: following never makes it a writer.
    assert!(matches!(reader.submit(&note_edit("mine", "tab-2")), Err(AdapterError::ReadOnly)));
}

// ── increment 1.38: the owner's broadcast wakes the reader beside its poll ──

/// The same two tabs as 1.37, with the owner's sink also posting each appended line as the channel
/// message a browser sends. One beat carries the owner's change with no store read; a beat the
/// channel dropped is still recovered by the next poll; a repeated beat is quiet; and a beat that
/// lies about its version, or skips one, is refused exactly as the line it carries would be.
#[test]
fn a_broadcast_beat_reaches_the_reader_before_its_poll() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::relay::{JournalFollow, RelayBeat, journal_change};
    use crate::replica::Replica;

    /// The owner's beats as its sink would post them, read back from the lines it appended.
    fn beats_after(tail: &[Vec<u8>], version: u64) -> Vec<String> {
        tail.iter()
            .filter(|line| journal_change(line).is_ok_and(|(line_version, _)| line_version == version))
            .map(|line| RelayBeat::of_line(line).expect("the owner's line is a beat").wire().expect("the beat encodes"))
            .collect()
    }

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the owner's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut owner = PageReplica::new(bridge, "file-1", "owner").expect("the owner's window binds");
    owner.tick(1_000).expect("the seed is stored");
    owner.submit(&note_edit("one", "owner")).expect("the owner's first edit is queued");
    owner.tick(1_100).expect("the owner journals its first edit");

    // The reader tab opens the same store, at the owner's version.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let mut reader = PageReplica::reader(
        BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the reader's room opens")),
        "file-1",
        "tab-2",
    )
    .expect("the reader binds");
    let mut follow = JournalFollow::after(reader.version());
    let opened_at = follow.version();

    // The owner's next change: the channel carries the line the store just appended.
    owner.submit(&note_edit("two", "owner")).expect("the owner's second edit is queued");
    owner.tick(2_000).expect("the owner journals its second edit");
    let (_, tail) = sink.state();
    let beats = beats_after(&tail, opened_at + 1);
    assert_eq!(beats.len(), 1, "one beat for the line the owner appended");

    // The beat alone moves the reader: no store read and no poll.
    let changes = follow.beat(&beats[0]).expect("the reader takes the owner's beat");
    assert_eq!(changes.len(), 1);
    assert!(reader.follow(&changes[0]).expect("the reader applies the owner's change").is_some());
    assert_eq!(reader.view().annotations.len(), 2, "the beat carries the change");
    assert_eq!(follow.version(), opened_at + 1, "the beat moves the cursor like a poll would");

    // A dropped message is the fallback's job: the poll reads the same line and the reader catches up.
    owner.submit(&note_edit("three", "owner")).expect("the owner's third edit is queued");
    owner.tick(2_100).expect("the owner journals its third edit");
    let (_, tail) = sink.state();
    let changes = follow.take(&tail).expect("the fallback poll catches the line the channel dropped");
    assert_eq!(changes.len(), 1, "only the line the beat did not carry");
    for change in &changes {
        reader.follow(change).expect("the reader applies the polled change");
    }
    assert_eq!(reader.view().annotations.len(), 3);

    // The channel repeats a beat the reader already applied: quiet, like a repeated poll.
    assert!(follow.beat(&beats[0]).expect("a repeated beat is quiet").is_empty());
    assert_eq!(reader.view().annotations.len(), 3);

    // A beat that names a version its own line did not produce is refused.
    let (_, tail) = sink.state();
    let line = tail.last().expect("the owner's last line").clone();
    let line = String::from_utf8(line).expect("a journal line is text");
    let lying = RelayBeat { version: follow.version() + 1, line: line.clone() };
    let lying = serde_json::to_string(&lying).expect("the crafted beat encodes");
    assert!(matches!(follow.beat(&lying), Err(AdapterError::Invalid(_))), "a beat's version must be its line's");

    // A beat that skips a version is refused, exactly as a skipped line: the shell reloads.
    let skipped = crate::store::JournalRecord {
        version: follow.version() + 2,
        actor: "owner".to_owned(),
        body: note("four", "skipped", "owner").to_value(),
        ms: 9_000,
    };
    let skipped = RelayBeat::of_line(&serde_json::to_vec(&skipped).expect("the crafted line writes")).expect("the crafted line is a beat");
    let skipped = skipped.wire().expect("the crafted beat encodes");
    assert!(matches!(follow.beat(&skipped), Err(AdapterError::Invalid(_))), "a gap is refused on the fast path too");

    // A beat still never makes the reader a writer.
    assert!(matches!(reader.submit(&note_edit("mine", "tab-2")), Err(AdapterError::ReadOnly)));
}

// ── increment 1.40: the room's lease passes to the tab still open ──

/// The lease both halves of the shell ask about: a fresh foreign record refuses the room, the tab's
/// own record keeps it (a reload of the owner is still the owner), a record older than the lease is
/// free (the owner's tab is gone), and a record this build did not write does not freeze the room.
#[test]
fn a_lease_holds_the_room_for_one_live_tab_and_frees_it_when_that_tab_goes() {
    use crate::lease::{LEASE_MS, Lease};

    let owner = Lease::new("tab-1");
    let reader = Lease::new("tab-2");
    let record = owner.record(1_000.0);
    assert_eq!(Lease::time(&record), Some(1_000.0), "the record names the millisecond it was written");
    assert!(owner.mine(&record), "the owner reads its own record back");
    assert!(!reader.mine(&record), "a different token is a different tab");

    // The owner reloaded: same token, so the room is still its own and the record moves with it.
    assert!(owner.free(Some(&record), 1_000.0), "the owner keeps the room across a reload");
    assert_eq!(owner.claim(Some(&record), 1_100.0), Some(owner.record(1_100.0)));

    // A second tab is refused while the owner's record is fresh…
    assert!(!reader.free(Some(&record), 1_000.0 + LEASE_MS / 2.0), "a live owner keeps the room");
    assert_eq!(reader.claim(Some(&record), 1_000.0 + LEASE_MS / 2.0), None);
    // …and takes it once the record has stood untouched for longer than the lease: the owner went away.
    let gone = 1_000.0 + LEASE_MS + 1.0;
    assert!(reader.free(Some(&record), gone), "a lease nobody touched is a tab nobody is in");
    assert_eq!(reader.claim(Some(&record), gone), Some(reader.record(gone)));

    // An empty store is free, and a value this build cannot read is taken rather than leaving the
    // room writerless for every tab after the one that wrote it.
    assert!(reader.free(None, 5.0));
    assert!(reader.free(Some("a value this build did not write"), 5.0));
}

/// A reader tab takes the room when the writer's tab goes away (increment 1.40). The owner appends
/// its changes and then stops touching its lease; the reader, which followed the journal, finds the
/// record older than the lease and claims it, then rebuilds its window as the room's writer on the
/// store it had followed. Its edit continues the journal at the owner's next version — no line
/// repeated, none skipped — and the owner's record is refused from then on, so the room has one
/// writer again.
#[test]
fn a_reader_tab_takes_the_room_when_the_writer_leaves() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::lease::{LEASE_MS, Lease};
    use crate::relay::JournalFollow;
    use crate::replica::Replica;

    let owner_lease = Lease::new("tab-1");
    let reader_lease = Lease::new("tab-2");
    // The owner's last touch of the lease, and the moment its tab is gone.
    let owner_touched = 1_000.0;
    let owner_gone = owner_touched + LEASE_MS + 1.0;

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the owner's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut owner = PageReplica::new(bridge, "file-1", "owner").expect("the owner's window binds");
    owner.tick(1_000).expect("the seed is stored");
    owner.submit(&note_edit("one", "owner")).expect("the owner's first edit is queued");
    owner.tick(1_100).expect("the owner journals its first edit");
    owner.submit(&note_edit("two", "owner")).expect("the owner's second edit is queued");
    owner.tick(1_200).expect("the owner journals its second edit");

    // The reader tab opens the same store and follows the two lines the owner appended.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let mut reader = PageReplica::reader(
        BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the reader's room opens")),
        "file-1",
        "tab-2",
    )
    .expect("the reader binds");
    let mut follow = JournalFollow::after(reader.version());
    for change in follow.take(&tail).expect("the reader follows the owner's lines") {
        reader.follow(&change).expect("the reader applies the owner's change");
    }
    assert_eq!((follow.version(), reader.view().annotations.len()), (2, 2), "the reader stands where the owner left the room");

    // The owner's lease is untouched past its lifetime: the reader may take the room, and while the
    // owner's record is fresh it may not.
    assert!(!reader_lease.free(Some(&owner_lease.record(owner_touched)), owner_touched + LEASE_MS / 2.0));
    let taken = reader_lease.claim(Some(&owner_lease.record(owner_touched)), owner_gone).expect("the owner's lease ran out");
    assert_eq!(taken, reader_lease.record(owner_gone));

    // The tab reloads into its writer half on the store it followed: the same state, no base lost.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let mut bridge = BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the room reopens"));
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    bridge.adopt_persisted();
    let mut promoted = PageReplica::new(bridge, "file-1", "tab-2").expect("the promoted tab's window binds");
    assert!(!promoted.read_only(), "the tab that took the lease writes the room");
    promoted.tick(owner_gone as u64).expect("the promoted page pumps");
    assert_eq!(promoted.version(), 2, "the promoted tab opens at the owner's last version");
    let (snapshots, appends) = sink.written();

    // Its edit continues the journal at the next version, and nothing it had followed is written again.
    promoted.submit(&note_edit("three", "tab-2")).expect("the new owner's edit is queued");
    promoted.tick(owner_gone as u64 + 100).expect("the new owner journals its edit");
    assert_eq!(sink.written(), (snapshots, appends + 1), "exactly the new owner's line was appended");
    let (snapshot, tail) = sink.state();
    let stored = Store::from_snapshot_with_tail(&snapshot.expect("the store still holds a snapshot"), &tail).expect("the store restores");
    assert_eq!(
        (stored.journal_version().expect("the journal reads"), stored.journal().expect("the journal reads").len()),
        (3, 3),
        "the owner's two lines and the new owner's one, with no gap and no repeat"
    );

    // The owner's tab is refused from now on: a live foreign record is not its own, so its shell
    // writes nothing and reloads into a reader.
    assert!(!owner_lease.free(Some(&taken), owner_gone + 100.0), "the old owner no longer holds the room");
}

/// A duplicated tab copies the tab's session storage and therefore its token (increment 1.43):
/// the record alone would read the owner's fresh record as its own, so both tabs would think they
/// hold the room. The shell asks the room's channel whether a live tab answers to the token; a
/// live twin rotates the duplicate to a fresh token, which the owner's live record refuses (an
/// honest reader), while a reload with no twin keeps its token and the room.
#[test]
fn a_duplicated_tab_does_not_share_the_owners_lease() {
    use crate::lease::{LEASE_MS, Lease, Opening};

    let now = 1_000.0;
    let owner = Lease::new("tab-1");
    let duplicate = Lease::new("tab-1");
    let record = owner.record(now);
    // Both tabs hold the same token, so to the old rule the owner's record is `mine` for both.
    assert!(duplicate.mine(&record), "a duplicated tab copied the token from the owner");
    assert!(duplicate.free(Some(&record), now), "by the token alone the duplicate reads the room as its own");

    // Another live page answered the probe for this token: this tab is a duplicate and rotates.
    assert_eq!(duplicate.opening(true), Opening::Rotate, "a live twin on the same token is a duplicated tab");
    let rotated = duplicate.renew("tab-1-copy");
    assert!(!rotated.mine(&record), "the rotated token is not the owner's");
    assert!(!rotated.free(Some(&record), now), "the owner's fresh record is foreign to the duplicate");
    assert_eq!(rotated.claim(Some(&record), now), None, "the duplicate is honestly refused while the owner lives");

    // A reload has no live twin: the owner keeps its token and the room.
    assert_eq!(owner.opening(false), Opening::Keep, "a reload of the owner is not a duplicate");
    assert_eq!(owner.claim(Some(&record), now), Some(owner.record(now)));

    // Once the owner's tab has gone the rotated duplicate may still take the room.
    let gone = now + LEASE_MS + 1.0;
    assert_eq!(rotated.claim(Some(&record), gone), Some(rotated.record(gone)));
}

/// A reader tab that fell behind more than one compaction catches up from the store's latest
/// snapshot plus tail without reopening the page (increment 1.43): the journal lines read back
/// from the store skip the versions the reader never saw, but the reader rebases its room and
/// cursor onto the compacted store, shows every note, and follows the next owner line.
#[test]
fn a_reader_catches_up_across_compactions_from_the_store() {
    use crate::bridge::{BridgeRoom, PageReplica};
    use crate::relay::JournalFollow;
    use crate::replica::Replica;

    let sink = RecordingSink::default();
    let room = RoomLoop::open_with(FakeCabinet::default(), "file-1", Store::in_memory(), Some(room_seed())).expect("the owner's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_compaction_every(2);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut owner = PageReplica::new(bridge, "file-1", "owner").expect("the owner's window binds");
    owner.tick(1_000).expect("the seed is stored");
    owner.submit(&note_edit("one", "owner")).expect("the owner's first edit is queued");
    owner.tick(1_100).expect("the owner journals its first edit");

    // The reader opens the store at the owner's version 1.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let mut reader = PageReplica::reader(
        BridgeRoom::new(RoomLoop::open_with(FakeCabinet::default(), "file-1", store, None).expect("the reader's room opens")),
        "file-1",
        "tab-2",
    )
    .expect("the reader binds");
    let mut follow = JournalFollow::after(reader.version());
    assert_eq!((reader.version(), reader.view().annotations.len()), (1, 1));

    // Five more edits pass three compactions: the store's snapshot moves to 6 with no tail left.
    for (index, contents) in ["two", "three", "four", "five", "six"].iter().enumerate() {
        owner.submit(&note_edit(contents, "owner")).expect("the owner's edit is queued");
        owner.tick(1_200 + index as u64 * 100).expect("the owner journals its edit");
    }
    let (snapshot, tail) = sink.state();
    let compacted = Store::from_snapshot_with_tail(&snapshot.expect("the store compacted"), &tail).expect("the compacted store restores");
    assert_eq!(compacted.journal_version().expect("the version reads"), 6, "three compactions stand between the reader and the store");
    assert!(follow.version() < compacted.journal_version().expect("the version reads"), "the store's base is past the reader's cursor");
    assert!(follow.take(&tail).expect("nothing follows the snapshot").is_empty(), "the compacted store dropped the lines the reader missed");

    // The shell rebuilds the room from the compacted store and rebases the reader onto it.
    let version = compacted.journal_version().expect("the version reads");
    let bytes = reader.rebase_from(compacted).expect("the reader rebases onto the store's base");
    follow.rebase(version);
    assert_eq!((reader.version(), follow.version()), (6, 6), "the room and the cursor stand at the new base");
    assert_eq!(reader.view().annotations.len(), 6, "every note the reader skipped arrives with the new base");
    assert_eq!(undated(&reader.base().expect("the rebased window saves")), undated(&bytes), "the shell gets the new base bytes for the document");
    assert!(reader.read_only(), "a caught-up reader is still refused writes");

    // The next owner line follows through the rebased cursor like any other.
    owner.submit(&note_edit("seven", "owner")).expect("the owner's seventh edit is queued");
    owner.tick(2_000).expect("the owner journals its seventh edit");
    let (_, tail) = sink.state();
    let changes = follow.take(&tail).expect("the next line after the rebased cursor");
    assert_eq!(changes.len(), 1, "only the line after the new base");
    assert!(reader.follow(&changes[0]).expect("the reader follows after the catch-up").is_some());
    assert_eq!(reader.view().annotations.len(), 7, "the reader keeps following without another rebase");
}

/// The shell's half in these tests: a sink that keeps the snapshot and the lines after it, as a
/// browser store would (`store` replaces both, `append` adds one).
#[derive(Clone, Default)]
struct RecordingSink {
    state: Arc<std::sync::Mutex<Recording>>,
}

#[derive(Default)]
struct Recording {
    snapshot: Option<Vec<u8>>,
    tail: Vec<Vec<u8>>,
    snapshots: usize,
    appends: usize,
}

impl RecordingSink {
    /// `(snapshots, appends)` written so far.
    fn written(&self) -> (usize, usize) {
        let state = self.state.lock().expect("the recording sink's lock");
        (state.snapshots, state.appends)
    }

    fn state(&self) -> (Option<Vec<u8>>, Vec<Vec<u8>>) {
        let state = self.state.lock().expect("the recording sink's lock");
        (state.snapshot.clone(), state.tail.clone())
    }
}

impl crate::bridge::SnapshotSink for RecordingSink {
    fn store(&mut self, _version: u64, snapshot: &[u8]) {
        let mut state = self.state.lock().expect("the recording sink's lock");
        state.snapshot = Some(snapshot.to_vec());
        state.tail.clear();
        state.snapshots += 1;
    }

    fn append(&mut self, _version: u64, record: &[u8]) {
        let mut state = self.state.lock().expect("the recording sink's lock");
        state.tail.push(record.to_vec());
        state.appends += 1;
    }

    fn incremental(&self) -> bool {
        true
    }
}
