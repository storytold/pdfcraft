//! `attachment_add` with a relationship makes the file an associated file of the document, and
//! `attachment_delete` takes that association with the attachment and says who else keeps the file.

use std::sync::Arc;

use pdfcraft_automation::{Automation, Content};
use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

/// A two-page file that declares `version`, written to `dir` as `name`.
fn blank(dir: &std::path::Path, name: &str, version: &str) {
    let bytes = pdfcraft_engine::Session::new().create_blank(300.0, 400.0, 2).unwrap();
    let mut doc = Document::open(bytes).unwrap();
    doc.set_version(version);
    std::fs::write(dir.join(name), write_full(&doc, &SaveOptions::default()).unwrap()).unwrap();
}

fn open(dir: &std::path::Path, name: &str) -> Document {
    Document::open(Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap()
}

/// The file specifications the catalog's `/AF` names, and the name tree's by key.
fn associated_and_listed(doc: &Document) -> (Vec<ObjRef>, Vec<(String, ObjRef)>) {
    let catalog = doc.get(doc.root().unwrap());
    let catalog = catalog.as_dict().unwrap();
    let af = catalog.get(b"AF").map(|af| doc.resolve(af).as_array().unwrap().iter().filter_map(Object::as_ref).collect()).unwrap_or_default();
    let pairs = catalog
        .get(b"Names")
        .map(|n| doc.resolve(n))
        .and_then(|n| n.as_dict().and_then(|n| n.get(b"EmbeddedFiles").map(|t| doc.resolve(t))))
        .and_then(|t| t.as_dict().and_then(|t| t.get(b"Names").map(|p| doc.resolve(p))))
        .and_then(|p| p.as_array().cloned())
        .unwrap_or_default();
    let listed = pairs.as_chunks::<2>().0.iter().map(|p| (p[0].as_string().unwrap().to_text(), p[1].as_ref().unwrap())).collect();
    (af, listed)
}

/// The embedded file of `spec`: its media type and its decoded bytes.
fn embedded(doc: &Document, spec: ObjRef) -> (Option<String>, Vec<u8>) {
    let held = doc.get(spec);
    let file = held.as_dict().unwrap().get(b"EF").and_then(Object::as_dict).unwrap().reference(b"F").unwrap();
    let Object::Stream(stream) = doc.get(file).as_ref().clone() else { panic!("the embedded file is a stream") };
    (stream.dict.name(b"Subtype").map(|n| String::from_utf8_lossy(n).into_owned()), stream.decoded().unwrap())
}

#[test]
fn a_relationship_associates_the_attachment_with_the_document_in_pdf_1_7_and_2_0() {
    let dir = tempfile::tempdir().unwrap();
    let payload = "id;importo\n7;1 234,50 €\n".as_bytes();
    std::fs::write(dir.path().join("dati.bin"), payload).unwrap();
    for version in ["1.7", "2.0"] {
        let source = format!("in-{version}.pdf");
        blank(dir.path(), &source, version);
        let mut auto = Automation::new().with_root(dir.path()).unwrap();
        let doc = tool(&mut auto, "doc_open", json!({ "path": source }))["doc"].as_u64().unwrap();

        let name = "dati-più-文書.bin";
        let added = tool(
            &mut auto,
            "attachment_add",
            json!({ "doc": doc, "path": "dati.bin", "name": name, "relationship": "Data", "description": "Righe" }),
        );
        assert_eq!(
            (added["name"].as_str(), added["relationship"].as_str(), added["associated_with"].as_str()),
            (Some(name), Some("Data"), Some("document"))
        );
        assert_eq!(added["pdf_version"], version, "{added}");
        // Said, not silent: the association is written into a file that says it is older, as it is.
        assert_eq!(added.get("note").is_some(), version == "1.7", "{added}");
        // A plain attachment answers as it always did.
        let plain = tool(&mut auto, "attachment_add", json!({ "doc": doc, "path": "dati.bin", "name": "plain.bin" }));
        assert_eq!(plain.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()), Some(vec!["document".to_string(), "name".to_string()]));

        // In place (an update appended to the file) and to a new path (a full rewrite).
        let full = format!("full-{version}.pdf");
        assert_eq!(tool(&mut auto, "doc_save", json!({ "doc": doc }))["incremental"], true);
        assert_eq!(tool(&mut auto, "doc_save", json!({ "doc": doc, "path": full }))["incremental"], false);
        for saved in [source.as_str(), full.as_str()] {
            let d = open(dir.path(), saved);
            let (af, listed) = associated_and_listed(&d);
            let spec = listed.iter().find(|(k, _)| k == name).map(|(_, r)| *r).expect("listed under its name");
            assert_eq!(af, [spec], "{saved}: only the file given a relationship is associated, by the listed specification");
            let relationship = d.get(spec).as_dict().and_then(|s| s.name(b"AFRelationship").map(<[u8]>::to_vec));
            assert_eq!(relationship.as_deref(), Some(&b"Data"[..]), "{saved}");
            let (kind, bytes) = embedded(&d, spec);
            assert_eq!(bytes, payload, "{saved}: the bytes of the file that was attached");
            assert_eq!(kind.as_deref(), Some("application/octet-stream"), "{saved}: an unknown type still gets a media type");
            assert_eq!(d.version(), version, "{saved}: the header is as it was");
            assert!(d.get(d.root().unwrap()).as_dict().is_some_and(|c| !c.contains(b"Version")), "{saved}: and no /Version was added");
        }

        // Undo and redo carry the association with the attachment.
        tool(&mut auto, "edit_undo", json!({ "doc": doc }));
        tool(&mut auto, "edit_undo", json!({ "doc": doc }));
        tool(&mut auto, "doc_save", json!({ "doc": doc, "path": "undone.pdf" }));
        assert_eq!(associated_and_listed(&open(dir.path(), "undone.pdf")), (Vec::new(), Vec::new()));
        tool(&mut auto, "edit_redo", json!({ "doc": doc }));
        tool(&mut auto, "doc_save", json!({ "doc": doc, "path": "redone.pdf" }));
        let (af, listed) = associated_and_listed(&open(dir.path(), "redone.pdf"));
        assert_eq!((af.len(), listed.len()), (1, 1));
        assert_eq!(af[0], listed[0].1);
    }
}

#[test]
fn an_explicit_media_type_is_used_and_what_cannot_be_written_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    blank(dir.path(), "a.pdf", "2.0");
    std::fs::write(dir.path().join("invoice.xml"), b"<invoice/>").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let doc = tool(&mut auto, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();

    for (args, said) in [
        (json!({ "relationship": "EncryptedPayload" }), "EncryptedPayload"),
        (json!({ "relationship": "ACME_Ledger" }), "ACME_Ledger"),
        (json!({ "relationship": "Data", "mime": "text/xml; charset=utf-8" }), "media type"),
        (json!({ "mime": "xml" }), "media type"),
    ] {
        let mut call = json!({ "doc": doc, "path": "invoice.xml" });
        call.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        let refused = auto.call("attachment_add", &call).expect_err("refused").to_string();
        assert!(refused.contains(said), "{call}: {refused}");
    }
    let info = tool(&mut auto, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["attachments"].as_array().map(Vec::len), Some(0), "a refused call attaches nothing: {info}");

    tool(&mut auto, "attachment_add", json!({ "doc": doc, "path": "invoice.xml", "relationship": "Alternative", "mime": "application/xml" }));
    tool(&mut auto, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
    let d = open(dir.path(), "out.pdf");
    let (af, _) = associated_and_listed(&d);
    assert_eq!(embedded(&d, af[0]).0.as_deref(), Some("application/xml"), "the type given, not the one the extension suggests");
}

#[test]
fn deleting_reports_the_page_that_still_names_the_file() {
    let dir = tempfile::tempdir().unwrap();
    blank(dir.path(), "a.pdf", "2.0");
    std::fs::write(dir.path().join("data.csv"), b"a,b\n1,2\n").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let doc = tool(&mut auto, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    tool(&mut auto, "attachment_add", json!({ "doc": doc, "path": "data.csv", "relationship": "Data" }));
    tool(&mut auto, "attachment_add", json!({ "doc": doc, "path": "data.csv", "name": "alone.csv", "relationship": "Source" }));
    tool(&mut auto, "doc_save", json!({ "doc": doc, "path": "both.pdf" }));
    // As another tool could have written it: the second page names the first file too.
    let mut d = open(dir.path(), "both.pdf");
    let (_, listed) = associated_and_listed(&d);
    let shared = listed.iter().find(|(k, _)| k == "data.csv").unwrap().1;
    let second = pdfcraft_model::pages(&d)[1].obj;
    d.update_dict(second, |p| p.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(shared)]))).unwrap();
    std::fs::write(dir.path().join("shared.pdf"), write_full(&d, &SaveOptions::default()).unwrap()).unwrap();

    let doc = tool(&mut auto, "doc_open", json!({ "path": "shared.pdf" }))["doc"].as_u64().unwrap();
    // A file only the document named goes without a word.
    let alone = tool(&mut auto, "attachment_delete", json!({ "doc": doc, "name": "alone.csv" }));
    assert!(alone.get("remaining_associations").is_none() && alone.get("warnings").is_none(), "{alone}");
    let deleted = tool(&mut auto, "attachment_delete", json!({ "doc": doc, "name": "data.csv" }));
    assert_eq!(deleted["remaining_associations"], json!([{ "owner": "page", "page": 2 }]), "{deleted}");
    assert!(deleted["warnings"].as_array().is_some_and(|w| w.iter().any(|w| w.as_str().is_some_and(|w| w.contains("page 2")))), "{deleted}");

    tool(&mut auto, "doc_save", json!({ "doc": doc, "path": "after.pdf" }));
    let after = open(dir.path(), "after.pdf");
    assert_eq!(associated_and_listed(&after), (Vec::new(), Vec::new()), "the document lists and associates neither");
    let page = after.get(pdfcraft_model::pages(&after)[1].obj);
    let kept = page.as_dict().and_then(|p| p.get(b"AF")).and_then(Object::as_array).and_then(|a| a[0].as_ref()).expect("the page's /AF");
    assert_eq!(embedded(&after, kept).1, b"a,b\n1,2\n", "the page still has its file, whole");
}
