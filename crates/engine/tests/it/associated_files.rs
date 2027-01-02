//! A file attached with a relationship is an associated file of the document as one undo step,
//! through saving both ways and reopening; deleting it is one too, and says who else keeps it.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object};
use pdfcraft_engine::{AfRelationship, AssociatedFile, AttachmentOwner, DocId, Edit, Session};

fn file(name: &str, bytes: &[u8], relationship: AfRelationship) -> AssociatedFile {
    AssociatedFile {
        name: name.into(),
        bytes: bytes.to_vec(),
        description: Some("Machine-readable copy".into()),
        mime: Some("text/xml".into()),
        relationship,
    }
}

/// The file specifications the catalog's `/AF` names, and the ones the name tree holds.
fn associated_and_listed(doc: &Document) -> (Vec<ObjRef>, Vec<ObjRef>) {
    let catalog = doc.get(doc.root().unwrap());
    let catalog = catalog.as_dict().unwrap();
    let refs = |o: &Object| doc.resolve(o).as_array().map(|a| a.iter().filter_map(Object::as_ref).collect::<Vec<_>>()).unwrap_or_default();
    let af = catalog.get(b"AF").map(refs).unwrap_or_default();
    let listed = catalog
        .get(b"Names")
        .map(|n| doc.resolve(n))
        .and_then(|n| n.as_dict().and_then(|n| n.get(b"EmbeddedFiles").map(|t| doc.resolve(t))))
        .and_then(|t| t.as_dict().and_then(|t| t.get(b"Names").map(refs)))
        .unwrap_or_default();
    (af, listed)
}

/// What the attachment `key` holds, read the way the Attachments panel reads it.
fn extracted(session: &Session, id: DocId, key: &str) -> Option<Vec<u8>> {
    let doc = session.get(id).unwrap();
    let listed = doc.info.attachments.iter().find(|a| matches!(&a.source, pdfcraft_render::AttachmentSource::Document { key: k } if k == key))?;
    Some(pdfcraft_render::attachment_data(&doc.bytes, doc.password.as_deref(), listed).expect("the attachment reads"))
}

#[test]
fn an_associated_file_follows_undo_redo_and_both_kinds_of_save() {
    let payload = "<?xml version=\"1.0\"?><invoice total=\"1 234,50 €\"/>".as_bytes().to_vec();
    let mut session = Session::new();
    session.set_javascript(false);
    let blank = session.create_blank(300.0, 400.0, 2).unwrap();
    let id = session.open("Invoice.pdf", None, blank, None).unwrap();

    let attached = session.add_associated_file(id, file("fattura-è.xml", &payload, AfRelationship::Alternative)).unwrap();
    assert_eq!(attached.relationship, Some(AfRelationship::Alternative));
    let key = attached.key;
    assert_eq!(extracted(&session, id, &key).as_deref(), Some(&payload[..]));

    // Saved as an update of the file and as a full rewrite, each reopened from its bytes alone.
    let saves = [("incremental", session.save_bytes(id).unwrap()), ("full", session.save_full_bytes(id).unwrap())];
    for (how, bytes) in saves {
        let saved = Document::open(bytes.clone()).unwrap();
        let (af, listed) = associated_and_listed(&saved);
        assert_eq!(af.len(), 1, "{how}");
        assert_eq!(af, listed, "{how}: /AF and the name tree name one specification");
        let spec = saved.get(af[0]);
        assert_eq!(spec.as_dict().and_then(|s| s.name(b"AFRelationship")), Some(&b"Alternative"[..]), "{how}");
        let mut reopened = Session::new();
        reopened.set_javascript(false);
        let again = reopened.open("Invoice.pdf", None, bytes, None).unwrap();
        assert_eq!(extracted(&reopened, again, &key).as_deref(), Some(&payload[..]), "{how}: the same bytes come back out");
    }

    // One step back takes the attachment and the association together; one forward brings both.
    session.undo(id).unwrap();
    assert_eq!(associated_and_listed(&Document::open(session.save_bytes(id).unwrap()).unwrap()), (Vec::new(), Vec::new()));
    assert_eq!(extracted(&session, id, &key), None);
    session.redo(id).unwrap();
    let redone = Document::open(session.save_bytes(id).unwrap()).unwrap();
    let (af, listed) = associated_and_listed(&redone);
    assert_eq!((af.len(), &af), (1, &listed));
    assert_eq!(extracted(&session, id, &key).as_deref(), Some(&payload[..]));

    // Deleting is one step as well: the association goes with the entry, and comes back with it.
    let removal = session.delete_attachment(id, &key).unwrap();
    assert_eq!((removal.associations_removed, removal.remaining.len(), removal.checked), (1, 0, true));
    let deleted = Document::open(session.save_full_bytes(id).unwrap()).unwrap();
    assert_eq!(associated_and_listed(&deleted), (Vec::new(), Vec::new()));
    let left = deleted.scan_objects().filter(|(_, o)| matches!(&**o, Object::Stream(s) if s.dict.name(b"Type") == Some(b"EmbeddedFile"))).count();
    assert_eq!(left, 0, "a saved copy no longer carries the deleted file");
    session.undo(id).unwrap();
    let (af, listed) = associated_and_listed(&Document::open(session.save_bytes(id).unwrap()).unwrap());
    assert_eq!((af.len(), &af), (1, &listed));
    assert_eq!(extracted(&session, id, &key).as_deref(), Some(&payload[..]));
}

/// The plain edit, which the interface uses, takes the association too; and a page that names
/// the file keeps it, which the session reports.
#[test]
fn the_plain_delete_edit_also_lets_go_of_the_association_and_a_page_that_names_the_file_keeps_it() {
    let mut session = Session::new();
    session.set_javascript(false);
    let blank = session.create_blank(300.0, 400.0, 2).unwrap();
    // A file as another tool could have written it: the second page names the document's file.
    let mut doc = Document::open(blank).unwrap();
    let new = pdfcraft_organize::NewAttachment {
        name: "data.csv",
        bytes: b"a,b\n1,2\n",
        description: None,
        mime: Some("text/csv"),
        date: None,
        relationship: Some(AfRelationship::Data),
    };
    pdfcraft_organize::attach(&mut doc, &new).unwrap();
    let (af, _) = associated_and_listed(&doc);
    let second = pdfcraft_organize::pages(&doc).unwrap()[1].obj;
    doc.update_dict(second, |p| p.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(af[0])]))).unwrap();
    let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap());

    let id = session.open("Report.pdf", None, bytes.clone(), None).unwrap();
    session.apply(id, Edit::DeleteAttachment { key: "data.csv".into() }).unwrap();
    let saved = Document::open(session.save_full_bytes(id).unwrap()).unwrap();
    assert_eq!(associated_and_listed(&saved), (Vec::new(), Vec::new()), "the document's own association went with the entry");
    let page = saved.get(pdfcraft_organize::pages(&saved).unwrap()[1].obj);
    let kept = page.as_dict().and_then(|p| p.get(b"AF")).and_then(Object::as_array).map(Vec::len);
    assert_eq!(kept, Some(1), "the page's association is not the document's to remove");

    session.undo(id).unwrap();
    let removal = session.delete_attachment(id, "data.csv").unwrap();
    assert_eq!(removal.remaining, [AttachmentOwner::Page(1)]);
}
