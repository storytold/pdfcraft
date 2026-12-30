//! Document-level associated files (ISO 32000-2 §14.13): an attachment with a relationship is
//! named by the catalog's `/AF` as well as by the `/EmbeddedFiles` name tree, and deleting it
//! takes the document's association with it, and nobody else's.

use super::*;

fn associated<'a>(name: &'a str, bytes: &'a [u8], relationship: AfRelationship) -> NewAttachment<'a> {
    NewAttachment { name, bytes, description: None, mime: mime_for_name(name), date: Some("D:20261229120000Z"), relationship: Some(relationship) }
}

/// The fixture written by a full save that declares `version` in its header.
fn fixture_declaring(version: &str) -> Document {
    let mut doc = open(fixture());
    doc.set_version(version);
    open(write_full(&doc, &SaveOptions::default()).expect("writes"))
}

/// The name tree's file specifications by key, as written (a reference or a direct dictionary).
fn tree(doc: &Document) -> Vec<(String, Object)> {
    crate::attachments::entries(doc).into_iter().map(|(k, v)| (PdfString::literal(k).to_text(), v)).collect()
}

fn spec_of(doc: &Document, key: &str) -> ObjRef {
    let found = tree(doc).into_iter().find(|(k, _)| k == key).unwrap_or_else(|| panic!("no attachment {key}"));
    found.1.as_ref().expect("an indirect file specification")
}

/// The catalog's `/AF` entries.
fn document_af(doc: &Document) -> Vec<Object> {
    catalog(doc).get(b"AF").map(|af| doc.resolve(af).as_array().cloned().expect("/AF is an array")).unwrap_or_default()
}

fn relationship_of(doc: &Document, spec: ObjRef) -> Option<String> {
    doc.get(spec).as_dict().and_then(|s| s.name(b"AFRelationship")).map(|n| String::from_utf8_lossy(n).into_owned())
}

/// The embedded file a specification names: its stream's reference, dictionary and decoded bytes.
fn embedded_file(doc: &Document, spec: ObjRef) -> (ObjRef, Dict, Vec<u8>) {
    let held = doc.get(spec);
    let files = held.as_dict().and_then(|s| s.get(b"EF")).and_then(Object::as_dict).expect("/EF");
    let (f, uf) = (files.reference(b"F").expect("/EF /F"), files.reference(b"UF").expect("/EF /UF"));
    assert_eq!(f, uf, "one stream under both keys");
    let Object::Stream(stream) = doc.get(f).as_ref().clone() else { panic!("the embedded file is a stream") };
    (f, stream.dict.clone(), stream.decoded().expect("decodes"))
}

/// How many embedded file streams a full save of `doc` would write.
fn embedded_streams_saved(doc: &Document) -> usize {
    let saved = full_roundtrip(doc);
    saved.scan_objects().filter(|(_, o)| matches!(&**o, Object::Stream(s) if s.dict.name(b"Type") == Some(b"EmbeddedFile"))).count()
}

/// The regression: deleting an attachment the catalog's `/AF` also names used to leave that
/// entry, so the "deleted" file stayed in the document and in every later save.
#[test]
fn deleting_an_associated_attachment_takes_its_file_out_of_the_document() {
    let mut doc = open(fixture());
    let key = attach(&mut doc, &associated("invoice.xml", b"<invoice/>", AfRelationship::Data)).unwrap().key;
    assert_eq!(embedded_streams_saved(&doc), 1);

    let removal = delete_attachment(&mut doc, &key).unwrap();
    assert_eq!(removal, AttachmentRemoval { associations_removed: 1, remaining: Vec::new(), checked: true });
    assert!(!catalog(&doc).contains(b"AF"), "an /AF left empty is not written");
    assert!(attachment_keys(&doc).is_empty());
    assert_eq!(embedded_streams_saved(&doc), 0, "nothing names the file any more, so a save drops it");
}

/// One file specification and one embedded stream, whichever way the file is reached; in a PDF
/// 1.7 and a PDF 2.0 file alike, after an incremental and after a full save, with the bytes that
/// went in. The version the file declares is not raised.
#[test]
fn an_associated_attachment_is_one_specification_and_one_stream_in_pdf_1_7_and_2_0() {
    let payload: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
    for (version, declared) in [("1.7", (1, 7)), ("2.0", (2, 0))] {
        let mut doc = fixture_declaring(version);
        let done = attach(&mut doc, &associated("readings.csv", &payload, AfRelationship::Source)).unwrap();
        assert_eq!((done.key.as_str(), done.relationship, done.pdf_version), ("readings.csv", Some(AfRelationship::Source), Some(declared)));
        // A plain attachment beside it stays what it was: listed, and not associated.
        add_attachment(&mut doc, "plain.csv", b"a,b", None, Some("text/csv"), None).unwrap();

        for (how, saved) in [("incremental", save_and_reopen(&doc)), ("full", full_roundtrip(&doc))] {
            let spec = spec_of(&saved, "readings.csv");
            assert_eq!(document_af(&saved), [Object::Ref(spec)], "{version} {how}: /AF names the name tree's own specification");
            assert_eq!(relationship_of(&saved, spec).as_deref(), Some("Source"), "{version} {how}");
            let (_, file, bytes) = embedded_file(&saved, spec);
            assert_eq!(bytes, payload, "{version} {how}: the bytes that were attached");
            assert_eq!(file.name(b"Subtype"), Some(&b"text/csv"[..]), "{version} {how}");
            let params = file.get(b"Params").and_then(Object::as_dict).expect("/Params");
            assert_eq!(params.int(b"Size"), Some(payload.len() as i64), "{version} {how}");
            assert!(params.contains(b"ModDate"), "{version} {how}");
            assert_eq!(relationship_of(&saved, spec_of(&saved, "plain.csv")), None, "{version} {how}: the plain one has no relationship");
            assert_eq!(pdf_version(&saved), Some(declared), "{version} {how}: the declared version is as it was");
            assert!(!catalog(&saved).contains(b"Version"), "{version} {how}: no /Version was added");
        }
        assert_eq!(embedded_streams_saved(&doc), 2, "{version}: one stream for each file, none twice");
    }
}

/// The later of the header's and the catalog's version is the document's, whichever is later.
#[test]
fn the_declared_version_is_the_later_of_the_header_and_the_catalog() {
    for (header, in_catalog, expected) in
        [("1.6", Some("2.0"), (2, 0)), ("2.0", Some("1.7"), (2, 0)), ("1.7", None, (1, 7)), ("1.7", Some("x"), (1, 7))]
    {
        let mut doc = fixture_declaring(header);
        if let Some(v) = in_catalog {
            let root = doc.root().unwrap();
            doc.update_dict(root, |c| c.set(b"Version".to_vec(), Object::name(v))).unwrap();
        }
        assert_eq!(pdf_version(&doc), Some(expected), "header {header}, catalog {in_catalog:?}");
        // And associating a file changes neither. (The header is read back: a full save writes
        // at least the version its own object streams need.)
        let header_before = doc.version().to_owned();
        let done = attach(&mut doc, &associated("a.txt", b"a", AfRelationship::Unspecified)).unwrap();
        assert_eq!(done.pdf_version, Some(expected));
        assert_eq!(doc.version(), header_before);
        assert_eq!(catalog(&doc).get(b"Version").cloned(), in_catalog.map(Object::name));
    }
}

/// A name outside Latin goes into the key and the specification as text, and a file whose type
/// nobody knows still gets the media type an associated file must have. A plain attachment of
/// the same unknown type gets none, as before.
#[test]
fn unicode_names_and_unknown_types_are_written_as_the_standard_asks() {
    let mut doc = open(fixture());
    let name = "請求書 № 7 – año.dat";
    let done =
        attach(&mut doc, &NewAttachment { description: Some("Dati della fattura"), ..associated(name, b"\x00\x01\x02", AfRelationship::Data) })
            .unwrap();
    assert_eq!(done.key, name);
    add_attachment(&mut doc, "plain.dat", b"x", None, mime_for_name("plain.dat"), None).unwrap();

    let saved = full_roundtrip(&doc);
    assert!(attachment_keys(&saved).iter().any(|k| k == name), "{:?}", attachment_keys(&saved));
    let spec = spec_of(&saved, name);
    let held = saved.get(spec);
    let text = |key: &[u8]| held.as_dict().and_then(|s| s.get(key)).and_then(Object::as_string).map(PdfString::to_text);
    assert_eq!((text(b"UF").as_deref(), text(b"F").as_deref(), text(b"Desc").as_deref()), (Some(name), Some(name), Some("Dati della fattura")));
    let (_, file, bytes) = embedded_file(&saved, spec);
    assert_eq!(bytes, b"\x00\x01\x02");
    assert_eq!(file.name(b"Subtype"), Some(&b"application/octet-stream"[..]));
    let (_, plain, _) = embedded_file(&saved, spec_of(&saved, "plain.dat"));
    assert!(!plain.contains(b"Subtype"), "a plain attachment of an unknown type is written as before");

    // A media type that is not one is refused, and nothing is attached.
    let before = attachment_keys(&doc);
    let refused = attach(&mut doc, &NewAttachment { mime: Some("not a type"), ..associated("bad.bin", b"x", AfRelationship::Data) });
    assert!(matches!(refused, Err(OrganizeError::Invalid(_))), "{refused:?}");
    assert_eq!(attachment_keys(&doc), before);
}

/// Several files, each with its own relationship; a relationship some other tool wrote, which
/// the standard doesn't define, stays as it is through adding and deleting around it.
#[test]
fn several_associated_files_keep_their_own_relationships_and_a_custom_one_is_left_alone() {
    let mut doc = open(fixture());
    let custom = attach(&mut doc, &associated("custom.bin", b"c", AfRelationship::Unspecified)).unwrap().key;
    let custom_spec = spec_of(&doc, &custom);
    doc.update_dict(custom_spec, |s| s.set(b"AFRelationship".to_vec(), Object::name("ACME_Ledger"))).unwrap();
    let mut doc = save_and_reopen(&doc);

    for relationship in AfRelationship::ALL {
        let name = format!("{}.txt", relationship.name());
        attach(&mut doc, &associated(&name, relationship.name().as_bytes(), relationship)).unwrap();
    }
    assert_eq!(document_af(&doc).len(), 8);
    delete_attachment(&mut doc, "Supplement.txt").unwrap();
    delete_attachment(&mut doc, "Source.txt").unwrap();

    let saved = full_roundtrip(&doc);
    let af = document_af(&saved);
    let listed: Vec<(String, ObjRef)> = tree(&saved).into_iter().map(|(k, v)| (k, v.as_ref().unwrap())).collect();
    assert_eq!(af.len(), 6);
    for (key, spec) in &listed {
        assert!(af.contains(&Object::Ref(*spec)), "{key} is associated by the specification the name tree holds");
        let expected = if *key == custom { "ACME_Ledger".to_string() } else { key.trim_end_matches(".txt").to_string() };
        assert_eq!(relationship_of(&saved, *spec), Some(expected.clone()), "{key}");
        if *key != custom {
            assert_eq!(embedded_file(&saved, *spec).2, expected.as_bytes(), "{key} kept its own bytes");
        }
    }
    assert_eq!(embedded_streams_saved(&doc), 6);
}

/// A page and an annotation that name the same file keep it when the document lets go of it;
/// the result says who still does. The array of associated files the catalog shared with a
/// page is the page's too, and is not edited.
#[test]
fn other_owners_keep_the_file_and_are_reported() {
    let mut doc = open(fixture());
    let kept = attach(&mut doc, &associated("kept.txt", b"kept", AfRelationship::Supplement)).unwrap().key;
    let key = attach(&mut doc, &associated("shared.txt", b"shared", AfRelationship::Data)).unwrap().key;
    let (spec, kept_spec) = (spec_of(&doc, &key), spec_of(&doc, &kept));
    // The catalog and the second page share one indirect array; the first page has its own; an
    // annotation on the third page points at the file as its own (/FS).
    let shared = doc.add(Object::Array(vec![Object::Ref(kept_spec), Object::Ref(spec)]));
    let root = doc.root().unwrap();
    doc.update_dict(root, |c| c.set(b"AF".to_vec(), Object::Ref(shared))).unwrap();
    let page = |doc: &Document, i: usize| pages(doc).unwrap()[i].obj;
    let (first, second, third) = (page(&doc, 0), page(&doc, 1), page(&doc, 2));
    doc.update_dict(first, |p| p.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(spec)]))).unwrap();
    doc.update_dict(second, |p| p.set(b"AF".to_vec(), Object::Ref(shared))).unwrap();
    let mut clip = Dict::new();
    clip.set(b"Type".to_vec(), Object::name("Annot"));
    clip.set(b"Subtype".to_vec(), Object::name("FileAttachment"));
    clip.set(b"FS".to_vec(), Object::Ref(spec));
    let clip = doc.add(clip);
    doc.update_dict(third, |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(clip)]))).unwrap();
    let mut doc = save_and_reopen(&doc);

    let removal = delete_attachment(&mut doc, &key).unwrap();
    assert_eq!(removal.associations_removed, 1);
    assert_eq!(
        removal.remaining,
        [AttachmentOwner::Page(0), AttachmentOwner::Page(1), AttachmentOwner::Annotation { page: 2, object: clip }],
        "each owner once, the page behind the shared array by its page"
    );

    let saved = full_roundtrip(&doc);
    assert_eq!(attachment_keys(&saved), ["kept.txt"]);
    let kept_spec = spec_of(&saved, "kept.txt");
    assert_eq!(document_af(&saved), [Object::Ref(kept_spec)], "the document keeps its other association");
    let page_af = |i: usize| saved.resolve(page_dict(&saved, i).get(b"AF").expect("the page's /AF")).as_array().cloned().unwrap();
    assert_eq!(page_af(0).len(), 1);
    assert_eq!(page_af(1).len(), 2, "the shared array still has both entries for the page");
    let still = page_af(0)[0].as_ref().unwrap();
    assert_eq!(embedded_file(&saved, still).2, b"shared", "and the file is whole for those who kept it");
    assert_eq!(embedded_streams_saved(&doc), 2);

    // Adding does not write into the shared array either: the page does not gain the new file.
    let mut doc = save_and_reopen(&doc);
    let root = doc.root().unwrap();
    let shared_now = pages(&doc).map(|p| doc.get(p[1].obj).as_dict().and_then(|d| d.reference(b"AF")).unwrap()).unwrap();
    doc.update_dict(root, |c| c.set(b"AF".to_vec(), Object::Ref(shared_now))).unwrap();
    attach(&mut doc, &associated("new.txt", b"new", AfRelationship::Data)).unwrap();
    assert_eq!(doc.get(shared_now).as_array().map(Vec::len), Some(2), "the page's array is as it was");
    assert_eq!(document_af(&doc).len(), 3, "the catalog has its own, with the new file");
}

/// The same specification under a second key is still the document's attachment: its
/// association stays until the last key goes.
#[test]
fn a_specification_two_keys_name_stays_associated_until_the_last_key_goes() {
    let mut doc = open(fixture());
    let key = attach(&mut doc, &associated("one.txt", b"1", AfRelationship::Data)).unwrap().key;
    let spec = spec_of(&doc, &key);
    let mut all = crate::attachments::entries(&doc);
    all.push((b"two.txt".to_vec(), Object::Ref(spec)));
    crate::import::set_attachments(&mut doc, all).unwrap();

    let removal = delete_attachment(&mut doc, "one.txt").unwrap();
    assert_eq!(removal.associations_removed, 0);
    assert_eq!(removal.remaining, [AttachmentOwner::Attachment("two.txt".into()), AttachmentOwner::Document]);
    assert_eq!(document_af(&doc), [Object::Ref(spec)]);

    let removal = delete_attachment(&mut doc, "two.txt").unwrap();
    assert_eq!((removal.associations_removed, removal.remaining.len()), (1, 0));
    assert_eq!(embedded_streams_saved(&doc), 0);
}

/// `/AF` as files in the wild have it: an entry repeated, entries that are not file
/// specifications, the specification itself instead of an array, a reference that leads only
/// to itself, something that is no list at all. Deleting takes exactly the entries that name
/// the file and leaves the rest; adding refuses what it cannot extend and changes nothing.
#[test]
fn a_malformed_af_loses_only_the_entries_that_name_the_file() {
    let with_af = |af: &dyn Fn(&mut Document, ObjRef) -> Object| {
        let mut doc = open(fixture());
        let key = attach(&mut doc, &associated("file.txt", b"file", AfRelationship::Data)).unwrap().key;
        let spec = spec_of(&doc, &key);
        let value = af(&mut doc, spec);
        let root = doc.root().unwrap();
        doc.update_dict(root, |c| c.set(b"AF".to_vec(), value)).unwrap();
        save_and_reopen(&doc)
    };

    // Repeated, among entries that are not file specifications.
    let mut doc = with_af(&|_, spec| Object::Array(vec![Object::Ref(spec), Object::Null, Object::Int(7), Object::Ref(spec)]));
    let removal = delete_attachment(&mut doc, "file.txt").unwrap();
    assert_eq!((removal.associations_removed, removal.remaining.len()), (2, 0));
    assert_eq!(document_af(&doc), [Object::Null, Object::Int(7)], "what did not name the file is kept as it was");
    assert_eq!(embedded_streams_saved(&doc), 0);

    // The specification itself where an array belongs.
    let mut doc = with_af(&|_, spec| Object::Ref(spec));
    let removal = delete_attachment(&mut doc, "file.txt").unwrap();
    assert_eq!((removal.associations_removed, removal.remaining.len()), (1, 0));
    assert!(!catalog(&doc).contains(b"AF"));

    // A reference that leads only to itself: nothing to edit, nothing lost, no endless walk.
    let mut doc = with_af(&|doc, _| {
        let own = doc.add(Object::Null);
        doc.set(own, Object::Ref(own));
        Object::Ref(own)
    });
    let af = catalog(&doc).get(b"AF").cloned();
    let removal = delete_attachment(&mut doc, "file.txt").unwrap();
    assert_eq!((removal.associations_removed, removal.remaining.len()), (0, 0));
    assert_eq!(catalog(&doc).get(b"AF").cloned(), af);

    // No list at all: deleting leaves it, and adding says it cannot associate and adds nothing.
    let mut doc = with_af(&|_, _| Object::Int(3));
    let before = (attachment_keys(&doc), catalog(&doc));
    let refused = attach(&mut doc, &associated("more.txt", b"more", AfRelationship::Data));
    assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("/AF")), "{refused:?}");
    assert_eq!((attachment_keys(&doc), catalog(&doc)), before, "a refused file is not left half attached");
    add_attachment(&mut doc, "plain.txt", b"plain", None, None, None).expect("a plain attachment needs no /AF");
    delete_attachment(&mut doc, "file.txt").unwrap();
    assert_eq!(catalog(&doc).get(b"AF"), Some(&Object::Int(3)));

    // A lone specification the catalog names is kept as the first entry when a file is added.
    let mut doc = with_af(&|_, spec| Object::Ref(spec));
    let first = spec_of(&doc, "file.txt");
    attach(&mut doc, &associated("more.txt", b"more", AfRelationship::Data)).unwrap();
    assert_eq!(document_af(&doc), [Object::Ref(first), Object::Ref(spec_of(&doc, "more.txt"))]);
}

/// Only the relationships the standard defines are written: `EncryptedPayload` needs an
/// encrypted payload document, which nothing here makes, and a name of one's own is not taken.
#[test]
fn only_the_relationships_that_can_be_written_are_accepted() {
    for relationship in AfRelationship::ALL {
        assert_eq!(AfRelationship::parse(relationship.name()), Ok(relationship));
    }
    for refused in ["EncryptedPayload", "ACME_Ledger", "data", ""] {
        assert!(matches!(AfRelationship::parse(refused), Err(OrganizeError::Invalid(_))), "{refused:?}");
    }
}

/// A second specification with the removed one's embedded file, as an object of its own under two
/// keys and written in the name tree itself: each name that keeps the file is reported.
#[test]
fn every_attachment_that_keeps_the_embedded_file_is_reported() {
    let sharing = |values: fn(&mut Document, Dict) -> Vec<(&'static str, Object)>| {
        let mut doc = open(fixture());
        let key = attach(&mut doc, &associated("a.txt", b"shared bytes", AfRelationship::Data)).unwrap().key;
        let mut twin = doc.get(spec_of(&doc, &key)).as_dict().cloned().expect("a specification");
        twin.remove(b"AFRelationship");
        let mut all = crate::attachments::entries(&doc);
        for (name, value) in values(&mut doc, twin) {
            all.push((name.as_bytes().to_vec(), value));
        }
        crate::import::set_attachments(&mut doc, all).unwrap();
        let mut doc = save_and_reopen(&doc);
        let removal = delete_attachment(&mut doc, &key).unwrap();
        assert_eq!((removal.associations_removed, removal.checked), (1, true));
        // Both kinds of save keep the one stream, and every name that stays still reads it.
        for (how, saved) in [("incremental save", save_and_reopen(&doc)), ("full save", full_roundtrip(&doc))] {
            let kept = tree(&saved);
            assert!(!kept.is_empty() && kept.iter().all(|(name, _)| *name != key), "{how}: {kept:?}");
            let mut streams = HashSet::new();
            for (name, value) in &kept {
                let spec = saved.resolve(value);
                let file = spec.as_dict().and_then(|s| s.get(b"EF")).and_then(Object::as_dict).and_then(|ef| ef.reference(b"F")).expect("/EF /F");
                let Object::Stream(stream) = saved.get(file).as_ref().clone() else { panic!("{how}: {name} has no embedded file") };
                assert_eq!(stream.decoded().expect("decodes"), b"shared bytes", "{how}: {name}");
                streams.insert(file);
            }
            assert_eq!(streams.len(), 1, "{how}: the names share one stream");
        }
        assert_eq!(embedded_streams_saved(&doc), 1, "the file is still in the document");
        removal.remaining
    };

    let two_keys = sharing(|doc, twin| {
        let twin = doc.add(twin);
        vec![("b2.txt", Object::Ref(twin)), ("b1.txt", Object::Ref(twin))]
    });
    let in_the_tree = sharing(|_, twin| vec![("direct.txt", Object::Dict(twin))]);
    let attachment = |name: &str| AttachmentOwner::Attachment(name.into());
    assert_eq!((two_keys, in_the_tree), (vec![attachment("b1.txt"), attachment("b2.txt")], vec![attachment("direct.txt")]));
}

/// An `/EF` dictionary that is an object of its own belongs to its specification: it is not
/// itself reported as an owner. A kept attachment that reaches the file through one is reported
/// by its name, written in the name tree too, and the removed specification's own is not listed
/// beside the page that still names that specification.
#[test]
fn an_embedded_file_dictionary_of_its_own_is_not_reported_as_an_owner() {
    let attached = || {
        let mut doc = open(fixture());
        let key = attach(&mut doc, &associated("a.txt", b"shared bytes", AfRelationship::Data)).unwrap().key;
        (doc, key)
    };
    // The same file through a second specification whose `/EF` is an object of its own.
    let twin_of = |doc: &mut Document, key: &str| {
        let mut twin = doc.get(spec_of(doc, key)).as_dict().cloned().expect("a specification");
        twin.remove(b"AFRelationship");
        let files = twin.get(b"EF").cloned().expect("/EF");
        let files = doc.add(files);
        twin.set(b"EF".to_vec(), Object::Ref(files));
        twin
    };
    let kept_by = |value: fn(&mut Document, Dict) -> Object| {
        let (mut doc, key) = attached();
        let twin = twin_of(&mut doc, &key);
        let value = value(&mut doc, twin);
        let mut all = crate::attachments::entries(&doc);
        all.push((b"b.txt".to_vec(), value));
        crate::import::set_attachments(&mut doc, all).unwrap();
        let mut doc = save_and_reopen(&doc);
        let removal = delete_attachment(&mut doc, &key).unwrap();
        assert_eq!((removal.associations_removed, removal.checked), (1, true));
        assert_eq!(embedded_streams_saved(&doc), 1, "the file is still in the document");
        removal.remaining
    };
    let b = [AttachmentOwner::Attachment("b.txt".into())];
    assert_eq!(kept_by(|doc, twin| Object::Ref(doc.add(twin))), b, "a specification that is an object");
    assert_eq!(kept_by(|_, twin| Object::Dict(twin)), b, "a specification written in the name tree");

    // The removed specification's own `/EF`, while a page still names that specification.
    let (mut doc, key) = attached();
    let spec = spec_of(&doc, &key);
    let files = doc.get(spec).as_dict().and_then(|s| s.get(b"EF")).cloned().expect("/EF");
    let files = doc.add(files);
    doc.update_dict(spec, |s| s.set(b"EF".to_vec(), Object::Ref(files))).unwrap();
    let page = pages(&doc).unwrap()[0].obj;
    doc.update_dict(page, |p| p.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(spec)]))).unwrap();
    let mut doc = save_and_reopen(&doc);
    let removal = delete_attachment(&mut doc, &key).unwrap();
    assert_eq!((removal.associations_removed, removal.checked), (1, true));
    assert_eq!(removal.remaining, [AttachmentOwner::Page(0)]);
    assert_eq!(embedded_streams_saved(&doc), 1);
}

/// The file's trailer can name the specification, through an entry the standard does not define
/// too, and both kinds of save keep what it names. The trailer is then reported as the owner,
/// not "nothing left".
#[test]
fn a_file_the_trailer_still_names_is_reported_with_the_trailer_as_its_owner() {
    let mut doc = open(fixture());
    let key = attach(&mut doc, &associated("a.txt", b"kept by the trailer", AfRelationship::Data)).unwrap().key;
    let spec = spec_of(&doc, &key);
    // Not the specification itself: an array of the trailer's own that leads to it.
    let list = doc.add(Object::Array(vec![Object::Ref(spec)]));
    doc.trailer_mut().set(b"VendorKept".to_vec(), Object::Ref(list));
    let mut doc = save_and_reopen(&doc);

    let removal = delete_attachment(&mut doc, &key).unwrap();
    assert_eq!((removal.associations_removed, removal.checked), (1, true));
    assert_eq!(removal.remaining, [AttachmentOwner::Trailer]);
    assert!(attachment_keys(&doc).is_empty());
    for (how, saved) in [("incremental save", save_and_reopen(&doc)), ("full save", full_roundtrip(&doc))] {
        let files = saved.scan_objects().filter(|(_, o)| matches!(&**o, Object::Stream(s) if s.dict.name(b"Type") == Some(b"EmbeddedFile"))).count();
        assert_eq!(files, 1, "{how}: the file is still in the document");
        assert!(saved.trailer().contains(b"VendorKept"), "{how}: the trailer's own entry is kept");
        assert!(attachment_keys(&saved).is_empty(), "{how}");
    }
}

/// A file ten thousand pages name, half of them through one shared array: every page is reported
/// once, in page order, with the attachment that keeps the file and the trailer that names it.
#[test]
fn ten_thousand_owners_are_each_reported_once_and_in_order() {
    const PAGES: usize = 10_000;
    let first_page = 8;
    let kids: String = (0..PAGES).map(|i| format!("{} 0 R ", first_page + i)).collect();
    let spec = "<< /Type /Filespec /F (shared.txt) /UF (shared.txt) /EF << /F 5 0 R /UF 5 0 R >> /AFRelationship /Data >>";
    let mut bodies: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 3 0 R >> /AF [4 0 R] >>".into(), // 1
        format!("<< /Type /Pages /Kids [{kids}] /Count {PAGES} /MediaBox [0 0 100 100] >>"),      // 2
        "<< /Names [(other.txt) 6 0 R (shared.txt) 4 0 R] >>".into(),                             // 3
        spec.into(),                                                                              // 4
        "<< /Type /EmbeddedFile /Length 6 >>\nstream\nshared\nendstream".into(),                  // 5
        spec.replace("shared.txt", "other.txt").replace("/AFRelationship /Data ", ""),            // 6: the same file under another name
        "[4 0 R]".into(),                                                                         // 7: the array the odd pages share
    ];
    bodies.extend((0..PAGES).map(|i| format!("<< /Type /Page /Parent 2 0 R /AF {} >>", if i % 2 == 0 { "[4 0 R]" } else { "7 0 R" })));
    let mut doc = open(build(&bodies, "/Root 1 0 R /Kept 4 0 R"));

    let removal = delete_attachment(&mut doc, "shared.txt").unwrap();
    let mut expected = vec![AttachmentOwner::Attachment("other.txt".into())];
    expected.extend((0..PAGES).map(AttachmentOwner::Page));
    expected.push(AttachmentOwner::Trailer);
    assert_eq!((removal.associations_removed, removal.checked), (1, true));
    assert_eq!(removal.remaining.len(), expected.len());
    assert_eq!(removal.remaining, expected);
}
