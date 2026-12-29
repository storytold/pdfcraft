//! Marks over everything outside a box whose geometry a file keeps in objects of its own, shared
//! with another comment: moved, saved, reopened and applied.

use super::*;

const KEEP: &[u8] = pdfcraft_annot::REDACT_KEEP_KEY;
const PAGE: &[u8] = b"BT /F1 10 Tf 100 100 Td (OLDBOX) Tj ET BT /F1 10 Tf 150 200 Td (NEWBOX) Tj ET BT /F1 10 Tf 10 280 Td (CORNER) Tj ET BT /F1 10 Tf 2000000 200 Td (FARTEXT) Tj ET";
const WORDS: [&str; 4] = ["OLDBOX", "NEWBOX", "CORNER", "FARTEXT"];

fn numbers(doc: &Document, annot: &Dict, key: &[u8]) -> Vec<f64> {
    doc.resolve(annot.get(key).unwrap()).as_array().unwrap().iter().map(|v| doc.resolve(v).as_f64().unwrap()).collect()
}

fn saved_whole(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap()
}

/// The page's words that saved `bytes` still hold, as they are or in any decoded stream.
fn left_in(bytes: &[u8]) -> Vec<&'static str> {
    let doc = Document::open(Arc::new(bytes.to_vec())).unwrap();
    WORDS.into_iter().filter(|w| bytes.windows(w.len()).any(|b| b == w.as_bytes()) || any_stream_holds(&doc, w.as_bytes())).collect()
}

/// A page with a mark over everything outside `[90 90 210 130]`, whose /Rect, /QuadPoints and
/// kept box are each an object of their own holding a number that is one too. A highlight comment
/// after it uses the mark's /QuadPoints as its own, and the kept box as its /Rect.
fn shared_geometry() -> (Document, ObjRef) {
    let mut doc = one_page(PAGE, "", vec![]);
    let shape = Shape::RedactOutside { keep: [90.0, 90.0, 210.0, 130.0], outer: [-1000.0, -1000.0, 1000.0, 1000.0] };
    let style = Style::default_for(&shape);
    add_annotation(&mut doc, &NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Tester".into() }, &Meta::default()).unwrap();
    let mark = marks(&doc)[0].obj;
    let held = doc.get(mark).as_dict().cloned().unwrap();
    let mut own = |key: &[u8]| {
        let mut a = held.get(key).unwrap().as_array().unwrap().to_vec();
        a[1] = Object::Ref(doc.add(a[1].clone()));
        Object::Ref(doc.add(Object::Array(a)))
    };
    let (rect, quads, keep) = (own(b"Rect"), own(b"QuadPoints"), own(KEEP));
    let mut comment = Dict::new();
    for (k, v) in
        [(&b"Type"[..], Object::name("Annot")), (b"Subtype", Object::name("Highlight")), (b"Rect", keep.clone()), (b"QuadPoints", quads.clone())]
    {
        comment.set(k.to_vec(), v);
    }
    let comment = Object::Ref(doc.add(Object::Dict(comment)));
    doc.update_dict(mark, |d| {
        d.set(b"Rect".to_vec(), rect);
        d.set(b"QuadPoints".to_vec(), quads);
        d.set(KEEP.to_vec(), keep);
    })
    .unwrap();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(mark), comment]))).unwrap();
    (doc, mark)
}

/// Moved with its geometry behind references, the mark keeps its strips around its kept box, what
/// shares those objects stays put, and applying the reopened mark takes what is outside the moved
/// box out of the file, past the strips too.
#[test]
fn an_outside_mark_with_shared_indirect_geometry_moves_saves_and_applies() {
    for whole in [false, true] {
        let save = |doc: &Document| if whole { Document::open(Arc::new(saved_whole(doc))).unwrap() } else { reopen(doc) };
        let mut doc = save(&shared_geometry().0);
        let before = marks(&doc)[0].clone();
        assert_eq!(before.keep, Some([90.0, 90.0, 210.0, 130.0]), "read through the references");
        let highlight = |doc: &Document| {
            let annots = pdfcraft_model::pages(doc)[0].dict.get(b"Annots").cloned().unwrap();
            let held = doc.resolve(&doc.resolve(&annots).as_array().unwrap()[1]).as_dict().cloned().unwrap();
            (numbers(doc, &held, b"Rect"), numbers(doc, &held, b"QuadPoints"))
        };
        let untouched = highlight(&doc);

        pdfcraft_annot::move_annotation(&mut doc, 0, 0, 40.0, 100.0, &Meta::default()).unwrap();
        let mut doc = save(&doc);
        let moved = marks(&doc)[0].clone();
        assert_eq!(moved.keep, Some([130.0, 190.0, 250.0, 230.0]), "whole save: {whole}");
        let shifted: Vec<[f64; 4]> = before.rects.iter().map(|r| [r[0] + 40.0, r[1] + 100.0, r[2] + 40.0, r[3] + 100.0]).collect();
        assert_eq!(moved.rects, shifted, "the strips moved as far");
        assert_eq!(highlight(&doc), untouched, "the comment sharing the objects stayed");
        assert_eq!(left_in(&saved_whole(&doc)), WORDS, "only marked so far");

        apply(&mut doc, None).unwrap();
        let bytes = saved_whole(&doc);
        assert_eq!(left_in(&bytes), ["NEWBOX"], "whole save: {whole}");
        let applied = Document::open(Arc::new(bytes)).unwrap();
        assert!(content(&applied, 0).contains("(NEWBOX) Tj"), "drawn as it was");
        assert!(marks(&applied).is_empty());
    }
}

/// A kept box behind a reference to nothing is a lost box, not a mark without one: applying is
/// refused and nothing goes, rather than leaving what lies past the strips. A reference to a live
/// null is no box (ISO 32000-2 §7.3.9), so that mark takes what it covers.
#[test]
fn a_lost_kept_box_refuses_the_apply_and_a_null_one_is_none() {
    let (mut doc, mark) = shared_geometry();
    let gone = Object::Ref(ObjRef::new(9999, 0));
    doc.update_dict(mark, |d| d.set(KEEP.to_vec(), gone)).unwrap();
    let mut doc = reopen(&doc);
    assert!(matches!(apply(&mut doc, None), Err(RedactError::UnreadableMark(_))));
    assert_eq!(left_in(&saved_whole(&doc)), WORDS);

    let (mut doc, mark) = shared_geometry();
    let null = Object::Ref(doc.add(Object::Null));
    doc.update_dict(mark, |d| d.set(KEEP.to_vec(), null)).unwrap();
    let mut doc = reopen(&doc);
    apply(&mut doc, None).unwrap();
    assert_eq!(left_in(&saved_whole(&doc)), ["OLDBOX", "FARTEXT"]);
}
