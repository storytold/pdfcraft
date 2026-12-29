//! `doc_unembed_fonts` end to end, on a PDF built here with a stand-in font program.

use pdfcraft_automation::{Automation, Content, ToolError};
use pdfcraft_cos::{Dict, Document, Object, PdfString, SaveOptions, Stream, write_full};
use serde_json::{Value, json};

/// Bytes of the stand-in program: nothing parses them, so text is drawn with a substitute
/// before and after.
const PROGRAM: usize = 60_000;

fn fixture() -> Vec<u8> {
    declaring(Some("GTS_PDFX"), None)
}

/// The fixture with an output intent of type `intent` (none when `None`) and the XMP packet `xmp`.
fn declaring(intent: Option<&str>, xmp: Option<&str>) -> Vec<u8> {
    let mut doc = Document::new_empty();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let data: Vec<u8> = (0..PROGRAM).map(|i| (i * 13 % 251) as u8).collect();
    let program = doc.add(Object::Stream(Stream::from_raw(Dict::new(), data)));
    let descriptor = doc.add(Object::Dict(Dict::from_iter([
        (b"Type".to_vec(), Object::name("FontDescriptor")),
        (b"FontName".to_vec(), Object::name("KLMNOP+Bookish")),
        (b"Flags".to_vec(), 32.into()),
        (b"FontBBox".to_vec(), Object::Array(vec![0.into(), (-200).into(), 1000.into(), 900.into()])),
        (b"ItalicAngle".to_vec(), 0.into()),
        (b"Ascent".to_vec(), 900.into()),
        (b"Descent".to_vec(), (-200).into()),
        (b"CapHeight".to_vec(), 700.into()),
        (b"StemV".to_vec(), 80.into()),
        (b"FontFile2".to_vec(), Object::Ref(program)),
    ])));
    let widths: Vec<Object> = (32..=126).map(|_| 500.into()).collect();
    let font = doc.add(Object::Dict(Dict::from_iter([
        (b"Type".to_vec(), Object::name("Font")),
        (b"Subtype".to_vec(), Object::name("TrueType")),
        (b"BaseFont".to_vec(), Object::name("KLMNOP+Bookish")),
        (b"FirstChar".to_vec(), 32.into()),
        (b"LastChar".to_vec(), 126.into()),
        (b"Widths".to_vec(), Object::Array(widths)),
        (b"Encoding".to_vec(), Object::name("WinAnsiEncoding")),
        (b"FontDescriptor".to_vec(), Object::Ref(descriptor)),
    ])));
    let content = doc.add(Object::Stream(Stream::flate(Dict::new(), b"BT /F1 24 Tf 72 700 Td (Stays searchable) Tj ET")));
    let page = doc.add(Object::Dict(Dict::from_iter([
        (b"Type".to_vec(), Object::name("Page")),
        (b"Parent".to_vec(), Object::Ref(pages)),
        (b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()])),
        (
            b"Resources".to_vec(),
            Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Dict(Dict::from_iter([(b"F1".to_vec(), Object::Ref(font))])))])),
        ),
        (b"Contents".to_vec(), Object::Ref(content)),
    ])));
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::from(1i64));
    })
    .unwrap();
    // An output intent of type GTS_PDFX, as a PDF/X file carries: unembedding a font breaks that
    // conformance.
    let root = doc.root().unwrap();
    if let Some(kind) = intent {
        let intent = Dict::from_iter([
            (b"Type".to_vec(), Object::name("OutputIntent")),
            (b"S".to_vec(), Object::name(kind)),
            (b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::text("Test press"))),
        ]);
        doc.update_dict(root, |d| d.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(intent)]))).unwrap();
    }
    if let Some(packet) = xmp {
        let dict = Dict::from_iter([(b"Type".to_vec(), Object::name("Metadata")), (b"Subtype".to_vec(), Object::name("XML"))]);
        let metadata = doc.add(Object::Stream(Stream::from_raw(dict, packet.as_bytes().to_vec())));
        doc.update_dict(root, |d| d.set(b"Metadata".to_vec(), Object::Ref(metadata))).unwrap();
    }
    write_full(&doc, &SaveOptions::default()).unwrap()
}

fn call(a: &mut Automation, tool: &str, args: Value) -> Value {
    let result = a.call(tool, &args).unwrap();
    let Content::Json(value) = &result[0] else { panic!("expected JSON from {tool}") };
    value.clone()
}

fn text(a: &mut Automation, doc: u64) -> String {
    call(a, "text_extract", json!({ "doc": doc }))["pages"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[test]
fn unembedding_shrinks_the_saved_file_and_keeps_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.pdf");
    std::fs::write(&input, fixture()).unwrap();
    let before = std::fs::metadata(&input).unwrap().len();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let doc = call(&mut a, "doc_open", json!({ "path": "input.pdf" }))["doc"].as_u64().unwrap();
    let words = text(&mut a, doc);

    let preview = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true }));
    assert_eq!(preview["unembedded"], 1, "{preview}");
    assert_eq!(preview["fonts"][0]["renamed_to"], "Bookish", "{preview}");
    let loses = preview["loses_conformance"].as_array().map(Vec::len).unwrap_or_default();
    assert!(loses > 0, "the output intent's conformance is not reported as lost: {preview}");
    let again = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true }));
    assert_eq!(again["unembedded"], 1, "a dry run changed the document: {again}");

    let missing = a.call("doc_unembed_fonts", &json!({ "doc": doc, "fonts": ["Missing"] }));
    assert!(matches!(missing, Err(ToolError::Failed(_))), "a name no font has must fail: {missing:?}");
    let none = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true, "fonts": ["Missing"] }));
    assert_eq!(none["loses_conformance"], json!([]), "a plan that unembeds nothing loses no conformance: {none}");

    let done = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "fonts": ["Bookish"] }));
    assert_eq!(done["unembedded"], 1, "{done}");
    assert_eq!(done["dirty"], true, "the document summary is missing: {done}");
    assert_eq!(text(&mut a, doc), words, "unembedding changed the page's text");
    let left = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true }));
    assert_eq!(left["fonts"][0]["outcome"], "not-embedded", "{left}");

    // Saving over the file must rewrite it: an incremental update would keep the program.
    call(&mut a, "doc_save", json!({ "doc": doc }));
    let after = std::fs::metadata(&input).unwrap().len();
    assert!(after + (PROGRAM as u64) / 2 < before, "the saved file kept the program: {before} -> {after} bytes");

    call(&mut a, "edit_undo", json!({ "doc": doc }));
    let undone = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true }));
    assert_eq!(undone["unembedded"], 1, "undo did not bring the program back: {undone}");
}

#[test]
fn a_file_declaring_pdf_ua_is_told_unembedding_loses_it() {
    let xmp = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:pdfuaid="http://www.aiim.org/pdfua/ns/id/" pdfuaid:part="1"/></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;
    let mut doc = Document::open(std::sync::Arc::new(fixture())).unwrap();
    let meta = doc.add(Object::Stream(Stream::from_raw(
        Dict::from_iter([(b"Type".to_vec(), Object::name("Metadata")), (b"Subtype".to_vec(), Object::name("XML"))]),
        xmp.as_bytes().to_vec(),
    )));
    let root = doc.root().unwrap();
    doc.update_dict(root, |d| d.set(b"Metadata".to_vec(), Object::Ref(meta))).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ua.pdf"), write_full(&doc, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let id = call(&mut a, "doc_open", json!({ "path": "ua.pdf" }))["doc"].as_u64().unwrap();
    let preview = call(&mut a, "doc_unembed_fonts", json!({ "doc": id, "dry_run": true }));
    let lost = preview["loses_conformance"].as_array().cloned().unwrap_or_default();
    assert!(lost.iter().any(|l| l.as_str().is_some_and(|s| s.starts_with("PDF/UA"))), "PDF/UA is not reported as lost: {preview}");
}

/// A page with the fixture's font `Bookish` and two more fonts whose names, `Foo\xFF` and `Foo\xFE`,
/// read as one name as text. With `rename_original` the fixture's own font is the first of them.
fn ambiguous_fixture(rename_original: bool) -> Vec<u8> {
    let mut doc = Document::open(std::sync::Arc::new(fixture())).unwrap();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let page = doc.get(pages).as_dict().unwrap().get(b"Kids").and_then(|k| k.as_array().and_then(|k| k[0].as_ref())).unwrap();
    let font = {
        let p = doc.get(page);
        let res = p.as_dict().unwrap().get(b"Resources").and_then(Object::as_dict).unwrap().clone();
        res.get(b"Font").and_then(Object::as_dict).unwrap().reference(b"F1").unwrap()
    };
    let descriptor = doc.get(font).as_dict().unwrap().reference(b"FontDescriptor").unwrap();
    let rename = |doc: &mut Document, f, d, name: &[u8]| {
        doc.update_dict(f, |x| x.set(b"BaseFont".to_vec(), Object::Name(name.to_vec()))).unwrap();
        doc.update_dict(d, |x| x.set(b"FontName".to_vec(), Object::Name(name.to_vec()))).unwrap();
    };
    let mut twins: Vec<(&[u8], &str)> = vec![(b"Foo\xFE", "F2")];
    if rename_original {
        rename(&mut doc, font, descriptor, b"Foo\xFF");
    } else {
        twins.insert(0, (b"Foo\xFF", "F3"));
    }
    for (name, key) in twins {
        let twin_descriptor = doc.add(Object::Dict(doc.get(descriptor).as_dict().unwrap().clone()));
        let twin = doc.add(Object::Dict({
            let mut d = doc.get(font).as_dict().unwrap().clone();
            d.set(b"FontDescriptor".to_vec(), Object::Ref(twin_descriptor));
            d
        }));
        rename(&mut doc, twin, twin_descriptor, name);
        doc.update_dict(page, |p| {
            let mut res = p.get(b"Resources").and_then(Object::as_dict).unwrap().clone();
            let mut fonts = res.get(b"Font").and_then(Object::as_dict).unwrap().clone();
            fonts.set(key.as_bytes().to_vec(), Object::Ref(twin));
            res.set(b"Font".to_vec(), Object::Dict(fonts));
            p.set(b"Resources".to_vec(), Object::Dict(res));
        })
        .unwrap();
    }
    write_full(&doc, &SaveOptions::default()).unwrap()
}

/// Two fonts whose names differ in a byte that is not text read as one name: the tool lists the
/// name as ambiguous in a dry run and refuses to apply it, changing nothing.
#[test]
fn a_name_two_fonts_share_as_text_is_listed_and_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("two.pdf"), ambiguous_fixture(true)).unwrap();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let id = call(&mut a, "doc_open", json!({ "path": "two.pdf" }))["doc"].as_u64().unwrap();
    let name = String::from_utf8_lossy(b"Foo\xFF").into_owned();

    let preview = call(&mut a, "doc_unembed_fonts", json!({ "doc": id, "dry_run": true, "fonts": [name] }));
    assert_eq!(preview["ambiguous"], json!([name]), "{preview}");
    let applied = a.call("doc_unembed_fonts", &json!({ "doc": id, "fonts": [name] }));
    assert!(matches!(applied, Err(ToolError::Failed(_))), "an ambiguous name must be refused: {applied:?}");
    let after = call(&mut a, "doc_unembed_fonts", json!({ "doc": id, "dry_run": true }));
    assert_eq!(after["unembedded"], 2, "the refused call changed a font: {after}");
    assert_eq!(after["status"], "applicable", "{after}");
}

/// A selection of one valid font and one ambiguous name is refused whole, so its dry run says it
/// is not applicable and reports no effect, keeping the fonts it would have changed apart.
#[test]
fn a_mixed_selection_reports_no_effect_when_the_ambiguous_name_refuses_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mixed.pdf"), ambiguous_fixture(false)).unwrap();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let id = call(&mut a, "doc_open", json!({ "path": "mixed.pdf" }))["doc"].as_u64().unwrap();
    let name = String::from_utf8_lossy(b"Foo\xFF").into_owned();
    let mixed = json!({ "doc": id, "fonts": ["Bookish", name] });

    let mut dry = mixed.clone();
    dry["dry_run"] = json!(true);
    let preview = call(&mut a, "doc_unembed_fonts", dry);
    assert_eq!(preview["status"], "not-applicable", "{preview}");
    assert_eq!(preview["ambiguous"], json!([name]), "{preview}");
    assert_eq!(preview["unembedded"], 0, "{preview}");
    assert_eq!(preview["bytes_freed"], 0, "{preview}");
    assert_eq!(preview["loses_conformance"], json!([]), "a refused selection loses no conformance: {preview}");
    assert_eq!(preview["candidate_unembedded"], 3, "{preview}");
    assert!(preview["candidate_bytes_freed"].as_u64().unwrap() > 0, "{preview}");

    let applied = a.call("doc_unembed_fonts", &mixed);
    assert!(matches!(applied, Err(ToolError::Failed(_))), "the mixed selection must be refused whole: {applied:?}");
    let after = call(&mut a, "doc_unembed_fonts", json!({ "doc": id, "dry_run": true, "fonts": ["Bookish"] }));
    assert_eq!(after["status"], "applicable", "{after}");
    assert_eq!(after["unembedded"], 1, "the refused call changed the valid font: {after}");
}

#[test]
fn optimize_unembeds_fonts_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("input.pdf"), fixture()).unwrap();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let doc = call(&mut a, "doc_open", json!({ "path": "input.pdf" }))["doc"].as_u64().unwrap();

    let plain = call(&mut a, "doc_optimize", json!({ "doc": doc, "path": "plain.pdf" }));
    let lean = call(&mut a, "doc_optimize", json!({ "doc": doc, "path": "lean.pdf", "unembed_fonts": true }));
    assert_eq!(plain["fonts_unembedded"], 0, "{plain}");
    assert_eq!(lean["fonts_unembedded"], 1, "{lean}");
    let loses = |r: &Value| r["loses_conformance"].as_array().map(Vec::len).unwrap_or_default();
    assert_eq!(loses(&plain), 0, "nothing was unembedded, so nothing is lost: {plain}");
    assert!(loses(&lean) > 0, "the output intent's conformance is not reported as lost: {lean}");

    let outcome = |a: &mut Automation, path: &str| {
        let opened = call(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
        call(a, "doc_unembed_fonts", json!({ "doc": opened, "dry_run": true }))["fonts"][0]["outcome"].clone()
    };
    assert_eq!(outcome(&mut a, "plain.pdf"), "unembed", "plain optimizing kept the program, so it could still be unembedded");
    assert_eq!(outcome(&mut a, "lean.pdf"), "not-embedded", "the copy still embeds the program");
    let open = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true }));
    assert_eq!(open["unembedded"], 1, "the open document must be unchanged: {open}");
}

#[test]
fn only_a_declared_standard_that_needs_embedded_fonts_is_reported_as_lost() {
    const UA: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:pdfuaid="http://www.aiim.org/pdfua/ns/id/" pdfuaid:part="1"/></rdf:RDF></x:xmpmeta>"#;
    let cases =
        [("a plain output intent", declaring(Some("GTS_PDFA1"), None), false, false), ("a PDF/UA file", declaring(None, Some(UA)), true, true)];
    for (what, bytes, loses_some, names_ua) in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("input.pdf"), bytes).unwrap();
        let mut a = Automation::new().with_root(dir.path()).unwrap();
        let doc = call(&mut a, "doc_open", json!({ "path": "input.pdf" }))["doc"].as_u64().unwrap();
        let preview = call(&mut a, "doc_unembed_fonts", json!({ "doc": doc, "dry_run": true }));
        assert_eq!(preview["unembedded"], 1, "{what}: {preview}");
        let loses = preview["loses_conformance"].as_array().unwrap();
        assert_eq!(!loses.is_empty(), loses_some, "{what}: {preview}");
        assert_eq!(loses.iter().any(|l| l.as_str().is_some_and(|l| l.starts_with("PDF/UA"))), names_ua, "{what}: {preview}");
    }
}
