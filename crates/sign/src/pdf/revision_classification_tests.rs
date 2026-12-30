//! Changes made after signing are judged against what a reader resolves and by the role each
//! object held when signed: a newer generation, a repaired generation alias, or a widget
//! replaced, removed or moved never passes as a permitted change.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object};

use super::Modification;
use super::changes::classify_changes;

/// One cross-reference row: an object written with header generation `.0` under row generation `.1`.
enum Row<'a> {
    Obj(u16, u16, &'a str),
}

/// A classic-xref file built one revision at a time; each later revision points back with /Prev.
#[derive(Clone)]
struct File {
    bytes: Vec<u8>,
    size: u32,
    xref: Option<usize>,
}

impl File {
    fn new() -> Self {
        File { bytes: b"%PDF-1.7\n".to_vec(), size: 1, xref: None }
    }

    fn revision(mut self, rows: &[(u32, Row<'_>)]) -> Self {
        let mut table = Vec::new();
        for (num, row) in rows {
            self.size = self.size.max(num + 1);
            let Row::Obj(header, generation, body) = row;
            table.push(format!("{num} 1\n{:010} {generation:05} n \n", self.bytes.len()));
            self.bytes.extend_from_slice(format!("{num} {header} obj\n{body}\nendobj\n").as_bytes());
        }
        let at = self.bytes.len();
        self.bytes.extend_from_slice(b"xref\n");
        if self.xref.is_none() {
            self.bytes.extend_from_slice(b"0 1\n0000000000 65535 f \n");
        }
        self.bytes.extend_from_slice(table.concat().as_bytes());
        let prev = self.xref.map(|p| format!(" /Prev {p}")).unwrap_or_default();
        self.bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R{prev} >>\nstartxref\n{at}\n%%EOF\n", self.size).as_bytes());
        self.xref = Some(at);
        self
    }

    fn open(&self) -> Document {
        Document::open(Arc::new(self.bytes.clone())).unwrap()
    }
}

const PAGES: &str = "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>";
const TEXT_FIELD: &str = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /V (Ann) /Rect [20 20 120 40] /P 3 0 R >>";
const COMMENT: &str = "<< /Type /Annot /Subtype /Text /Rect [20 20 40 40] /Contents (note) >>";

fn page(extra: &str) -> String {
    format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] {extra} >>")
}

fn r(num: u32, generation: u16) -> ObjRef {
    ObjRef { num, generation }
}

fn assert_refused(doc: &Document, old: Document, p: u8) {
    let verdict = classify_changes(doc, Some(old), Some(p));
    assert!(matches!(verdict, Modification::Disallowed(_)), "P={p}: main returns {verdict:?}");
}

/// Two pages and a text field on page 3, listed in /Fields and in the page's inline /Annots.
fn form(page3: &str) -> File {
    File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page(page3))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
        (6, Row::Obj(0, 0, "[5 0 R]")),
    ])
}

#[test]
fn content_stream_intermediate_generation_cover() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page(""))),
        (4, Row::Obj(0, 0, &page("/Contents 5 0 R"))),
        (5, Row::Obj(0, 0, "<< /Length 3 >>\nstream\nq Q\nendstream")),
    ]);
    let now = signed
        .clone()
        .revision(&[(5, Row::Obj(0, 0, "<< /Length 3 >>\nstream\nQ q\nendstream"))])
        .revision(&[(5, Row::Obj(1, 1, "<< /Length 3 >>\nstream\nq Q\nendstream"))]);
    let (doc, old) = (now.open(), signed.open());
    assert_eq!(doc.revisions().len(), 3);
    assert!(doc.xref_oddities().is_empty());
    assert_eq!(doc.get(r(5, 1)), old.get(r(5, 0)), "the newest generation holds the signed bytes");
    assert_refused(&doc, old, 2);
}

#[test]
fn widget_removed_from_inline_annots() {
    let signed = form("/Annots [5 0 R]");
    let mut doc = signed.open();
    doc.update_dict(r(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(Vec::new()))).unwrap();
    assert_refused(&doc, signed.open(), 3);
}

#[test]
fn widget_moved_between_pages() {
    let signed = form("/Annots [5 0 R]");
    let mut doc = signed.open();
    doc.update_dict(r(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(Vec::new()))).unwrap();
    doc.update_dict(r(4, 0), |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(r(5, 0))]))).unwrap();
    doc.update_dict(r(5, 0), |w| w.set(b"P".to_vec(), Object::Ref(r(4, 0)))).unwrap();
    assert_refused(&doc, signed.open(), 3);
}

#[test]
fn annots_moved_to_new_object_dropping_widget() {
    let signed = form("/Annots 6 0 R");
    let mut doc = signed.open();
    let empty = doc.add(Object::Array(Vec::new()));
    doc.update_dict(r(3, 0), |p| p.set(b"Annots".to_vec(), Object::Ref(empty))).unwrap();
    assert_refused(&doc, signed.open(), 3);
}

#[test]
fn repaired_page_relabelled_as_field() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, "<< /Type /Pages /Kids [3 5 R 4 0 R] /Count 2 >>")),
        (3, Row::Obj(5, 0, &page(""))),
        (4, Row::Obj(0, 0, &page(""))),
    ]);
    let mut doc = signed.open();
    doc.update_dict(r(3, 0), |p| {
        p.remove(b"Type");
        p.set(b"FT".to_vec(), Object::name("Tx"));
        p.set(b"Rotate".to_vec(), Object::Int(180));
    })
    .unwrap();
    assert_refused(&doc, signed.open(), 2);
}

#[test]
fn resource_container_and_drawn_alias() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (3, Row::Obj(0, 0, &page("/Contents 6 0 R /Resources << /Font 4 0 R /ExtGState << /GS1 4 5 R >> >>"))),
        (4, Row::Obj(5, 0, "<< /F1 5 0 R /CA 1 >>")),
        (5, Row::Obj(0, 0, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")),
        (6, Row::Obj(0, 0, "<< /Length 3 >>\nstream\nq Q\nendstream")),
    ]);
    let mut doc = signed.open();
    doc.update_dict(r(4, 0), |d| d.set(b"FT".to_vec(), Object::name("Tx"))).unwrap();
    assert_refused(&doc, signed.open(), 2);
}

/// A field signed as `4 5 R` / `4 0 R` (header 5, row 0) that a later revision rewrites.
fn aliased_field(fields: &str, annots: &str) -> File {
    File::new().revision(&[
        (1, Row::Obj(0, 0, &format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{fields}] >> >>"))),
        (2, Row::Obj(0, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (3, Row::Obj(0, 0, &page(&format!("/Annots [{annots}]")))),
        (4, Row::Obj(5, 0, TEXT_FIELD)),
    ])
}

fn set_annots(doc: &mut Document, annot: ObjRef) {
    doc.update_dict(r(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annot)]))).unwrap();
}

#[test]
fn repaired_alias_set_changes_widget_to_comment() {
    let signed = aliased_field("4 0 R", "4 0 R");
    let now = signed.clone().revision(&[(4, Row::Obj(7, 0, COMMENT))]);
    let mut doc = now.open();
    set_annots(&mut doc, r(4, 7));
    assert_refused(&doc, signed.open(), 3);
}

#[test]
fn repaired_slot_becomes_disjoint_generation() {
    let signed = aliased_field("4 0 R", "4 0 R");
    let now = signed.clone().revision(&[(4, Row::Obj(7, 7, COMMENT))]);
    let mut doc = now.open();
    set_annots(&mut doc, r(4, 7));
    assert_refused(&doc, signed.open(), 3);
}

#[test]
fn hidden_shared_alias_form_fill() {
    let signed = aliased_field("4 5 R", "4 0 R");
    let filled = TEXT_FIELD.replace("(Ann)", "(Bob)");
    let now = signed.clone().revision(&[(4, Row::Obj(5, 1, &filled))]);
    let mut doc = now.open();
    set_annots(&mut doc, r(4, 1));
    // At P=3 a relisted annotation is permitted whatever it is: only the generations refuse it.
    for p in [2, 3] {
        assert_refused(&doc, signed.open(), p);
    }
}

fn verdict(doc: &Document, old: Document, p: Option<u8>) -> Modification {
    classify_changes(doc, Some(old), p)
}

/// A widget whose /Annots entry is rewritten to a generation its slot never had no longer
/// resolves: it is taken off the page, inline or through an indirect array.
#[test]
fn widget_dropped_through_a_dead_generation() {
    for (page3, num) in [("/Annots 6 0 R", 6), ("/Annots [5 0 R]", 3)] {
        let signed = form(page3);
        let body = if num == 6 { "[5 3 R]".to_owned() } else { page("/Annots [5 3 R]") };
        let now = signed.clone().revision(&[(num, Row::Obj(0, 0, &body))]);
        for p in [Some(2), Some(3), None] {
            let v = verdict(&now.open(), signed.open(), p);
            assert!(matches!(v, Modification::Disallowed(_)), "{page3} P={p:?}: {v:?}");
        }
    }
}

/// The same annotations, listed in a new array object, change nothing on the page; listed in
/// another order they change which is drawn on top.
#[test]
fn an_unchanged_annotation_list_is_no_change_and_a_reordered_one_is_a_comment_change() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (3, Row::Obj(0, 0, &page("/Annots [4 0 R 5 0 R]"))),
        (4, Row::Obj(0, 0, COMMENT)),
        (5, Row::Obj(0, 0, COMMENT)),
    ]);
    let moved = signed.clone().revision(&[(3, Row::Obj(0, 0, &page("/Annots 6 0 R"))), (6, Row::Obj(0, 0, "[4 0 R 5 0 R]"))]);
    assert_eq!(verdict(&moved.open(), signed.open(), Some(2)), Modification::Allowed(Vec::new()));
    let reordered = signed.clone().revision(&[(3, Row::Obj(0, 0, &page("/Annots [5 0 R 4 0 R]")))]);
    assert_eq!(verdict(&reordered.open(), signed.open(), Some(2)), Modification::Disallowed(vec![super::kind::COMMENTS]));
}

/// Many signed pages sharing one long /Annots array, all rewritten to list it through a new
/// object, are judged in bounded time.
#[test]
fn shared_annotation_arrays_are_judged_in_bounded_time() {
    const PAGES: u32 = 30_000;
    let first_page = 10;
    let kids: String = (0..PAGES).map(|i| format!("{} 0 R ", first_page + i)).collect();
    let annots: String = (0..PAGES).map(|i| format!("{} 0 R ", first_page + i)).collect();
    let mut rows = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_owned()),
        (2, format!("<< /Type /Pages /Kids [{kids}] /Count {PAGES} >>")),
        (3, format!("[{annots}]")),
    ];
    rows.extend((0..PAGES).map(|i| (first_page + i, page("/Annots 3 0 R"))));
    let rows: Vec<(u32, Row<'_>)> = rows.iter().map(|(n, b)| (*n, Row::Obj(0, 0, b))).collect();
    let signed = File::new().revision(&rows);
    let repointed: Vec<String> = (0..PAGES).map(|_| page("/Annots 4 0 R")).collect();
    let mut later: Vec<(u32, Row<'_>)> = repointed.iter().enumerate().map(|(i, b)| (first_page + i as u32, Row::Obj(0, 0, b))).collect();
    let copy = format!("[{annots}]");
    later.push((4, Row::Obj(0, 0, &copy)));
    let now = signed.clone().revision(&later);
    let (doc, old) = (now.open(), signed.open());
    let started = std::time::Instant::now();
    let _ = verdict(&doc, old, Some(3));
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "took {:?}", started.elapsed());
}

/// A damaged signed slot (header 5, row 0) rewritten cleanly as `4 0 obj` keeps the generation
/// every signed reference uses: a form fill. Had anything signed referred to it as `4 5 R`, that
/// reference would no longer resolve, and the change is refused.
#[test]
fn a_repaired_slot_rewritten_cleanly_is_judged_by_its_references() {
    let filled = TEXT_FIELD.replace("(Ann)", "(Bob)");
    let signed = aliased_field("4 0 R", "4 0 R");
    let now = signed.clone().revision(&[(4, Row::Obj(0, 0, &filled))]);
    assert_eq!(verdict(&now.open(), signed.open(), Some(2)), Modification::Allowed(vec![super::kind::FORM_FILL]));
    let signed = aliased_field("4 5 R", "4 0 R");
    let now = signed.clone().revision(&[(4, Row::Obj(0, 0, &filled))]);
    assert!(matches!(verdict(&now.open(), signed.open(), Some(2)), Modification::Disallowed(_)));
}

/// A signed catalog and text field whose strings a later save respells, given the catalog `extra`
/// entries and the field's `/T` as written in each revision.
fn respelled(signed_extra: &str, now_extra: &str, signed_t: &str, now_t: &str) -> (Document, Document) {
    let catalog = |extra: &str| format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >> {extra} >>");
    let field = |t: &str| format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T {t} /V (Ann) /Rect [20 20 120 40] /P 3 0 R >>");
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, &catalog(signed_extra))),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, &field(signed_t))),
    ]);
    let now = signed.clone().revision(&[(1, Row::Obj(0, 0, &catalog(now_extra))), (5, Row::Obj(0, 0, &field(now_t)))]);
    (now.open(), signed.open())
}

/// A string is its bytes (ISO 32000-2 §7.3.4.1): a later save that writes the catalog's /Lang in
/// hexadecimal instead of as a literal changes nothing, under every permission level.
#[test]
fn a_string_respelled_in_hex_is_no_change() {
    for p in [Some(1), Some(2), Some(3), None] {
        let (doc, old) = respelled("/Lang (en-US)", "/Lang <656E2D5553>", "(Name)", "(Name)");
        assert_eq!(verdict(&doc, old, p), Modification::Allowed(Vec::new()), "P={p:?}");
    }
}

/// The same holds for strings nested in dictionaries and arrays (a name tree's keys), with the
/// entries also in another order, and for a signed field's /T.
#[test]
fn nested_strings_respelled_and_reordered_are_no_change() {
    let (doc, old) = respelled(
        "/Names << /Dests << /Names [(intro) [3 0 R /Fit]] >> >> /Lang (en-US)",
        "/Lang <656e2d5553> /Names << /Dests << /Names [<696E74726F> [3 0 R /Fit]] >> >>",
        "(Name)",
        "<4E616D65>",
    );
    assert_eq!(verdict(&doc, old, Some(1)), Modification::Allowed(Vec::new()));
}

/// Different bytes are a different string however they are written: a catalog whose /Lang (or a
/// string deep in its name tree) now says something else is still a structure change.
#[test]
fn a_string_whose_bytes_change_is_still_a_change() {
    for (signed, now) in [
        ("/Lang (en-US)", "/Lang <64652D4445>"),
        ("/Names << /Dests << /Names [(intro) [3 0 R /Fit]] >> >>", "/Names << /Dests << /Names [<6F75747472> [3 0 R /Fit]] >> >>"),
    ] {
        let (doc, old) = respelled(signed, now, "(Name)", "(Name)");
        assert_eq!(verdict(&doc, old, Some(2)), Modification::Disallowed(vec![super::kind::STRUCTURE]), "{now}");
    }
}

/// A save that adds a signature field and respells the catalog's and the form's strings on the
/// way is judged by the field it added: the respelled /Lang and /DA are not a structure or form
/// change.
#[test]
fn a_signature_added_with_respelled_strings_is_signing() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /Lang (en-US) /AcroForm << /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
    ]);
    let catalog =
        |lang: &str, da: &str| format!("<< /Type /Catalog /Pages 2 0 R /Lang {lang} /AcroForm << /DA {da} /Fields [5 0 R 6 0 R] /SigFlags 3 >> >>");
    let sig = "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig1) /V 7 0 R /Rect [0 0 0 0] /P 4 0 R >>";
    // The signature value signs the revision that adds it: its /ByteRange ends where that
    // revision ends. Written once with a placeholder range of the same width to learn the end.
    let now = |lang: &str, da: &str| {
        let with_range = |a: usize, b: usize, c: usize| {
            let value = format!(
                "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>"
            );
            signed.clone().revision(&[
                (1, Row::Obj(0, 0, &catalog(lang, da))),
                (4, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
                (6, Row::Obj(0, 0, sig)),
                (7, Row::Obj(0, 0, &value)),
            ])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    let respelled = now("<656E2D5553>", "<2F48656C76203020546620302067>");
    assert_eq!(verdict(&respelled.open(), signed.open(), Some(2)), Modification::Allowed(vec![super::kind::SIGNATURE]));
    // A /DA that now says something else is a form change, however it is spelled.
    let restyled = now("<656E2D5553>", "<2F48656C7620313220546620302067>");
    assert_eq!(verdict(&restyled.open(), signed.open(), None), Modification::Allowed(vec![super::kind::FORM_FILL, super::kind::SIGNATURE]));
}

/// A signed widget whose /Rect was written with reals, filled and saved by PdfCraft's own writer,
/// which writes a whole real as an integer: the rectangle is the same numbers (ISO 32000-2
/// §7.3.3, "wherever a real number is expected, an integer may be used instead"), so the save is a
/// form fill. A rectangle whose numbers did change is still a moved widget.
#[test]
fn a_widget_rect_saved_back_as_integers_is_a_form_fill() {
    let field = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /V (Ann) /Rect [20.0 20.0 120.0 40.0] /P 3 0 R >>";
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, field)),
    ]);
    let save = |rect: Option<f64>| {
        let mut doc = signed.open();
        doc.update_dict(r(5, 0), |w| {
            w.set(b"V".to_vec(), Object::String(pdfcraft_cos::PdfString::literal("Bob")));
            if let Some(x) = rect {
                w.set(b"Rect".to_vec(), Object::Array(vec![Object::Real(x), Object::Real(20.0), Object::Real(120.0), Object::Real(40.0)]));
            }
        })
        .unwrap();
        let bytes = pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions { object_streams: false, ..Default::default() }).unwrap();
        Document::open(Arc::new(bytes)).unwrap()
    };
    let filled = save(None);
    let rect = filled.resolve(&Object::Ref(r(5, 0))).as_dict().and_then(|w| w.get(b"Rect").cloned());
    assert_eq!(
        rect,
        Some(Object::Array(vec![Object::Int(20), Object::Int(20), Object::Int(120), Object::Int(40)])),
        "the writer respells whole reals"
    );
    assert_eq!(verdict(&filled, signed.open(), Some(2)), Modification::Allowed(vec![super::kind::FORM_FILL]));
    let moved = save(Some(20.5));
    assert_eq!(verdict(&moved, signed.open(), Some(2)), Modification::Disallowed(vec![super::kind::PAGE_CONTENT]));
}

/// From review: a value many widgets inherit from their field is compared once, not once per
/// widget, so a large value on a field with many rewritten kids costs no more to judge than one
/// kid would. Counted, not timed: each comparison of two values would otherwise read the whole
/// value again.
#[test]
fn a_value_many_widgets_inherit_is_compared_once() {
    const WIDGETS: u32 = 100;
    let widget = |state: &str| format!("<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [20 20 40 40] /P 3 0 R /AS /{state} >>");
    let kids: String = (0..WIDGETS).map(|i| format!("{} 0 R ", 10 + i)).collect();
    let mut rows = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".to_string()),
        (2, PAGES.to_string()),
        (3, page(&format!("/Annots [{kids}]"))),
        (4, page("/Annots []")),
        (5, format!("<< /FT /Tx /T (Name) /V (old) /Kids [{kids}] >>")),
    ];
    rows.extend((0..WIDGETS).map(|i| (10 + i, widget("Off"))));
    let signed = File::new().revision(&rows.iter().map(|(n, o)| (*n, Row::Obj(0, 0, o))).collect::<Vec<_>>());
    let mut rewritten = vec![(5, format!("<< /FT /Tx /T (Name) /V (new) /Kids [{kids}] >>"))];
    rewritten.extend((0..WIDGETS).map(|i| (10 + i, widget("On"))));
    let filled = signed.clone().revision(&rewritten.iter().map(|(n, o)| (*n, Row::Obj(0, 0, o))).collect::<Vec<_>>());
    super::changes::VALUES_COMPARED.with(|n| n.set(0));
    let verdict = classify_changes(&filled.open(), Some(signed.open()), Some(2));
    let compared = super::changes::VALUES_COMPARED.with(std::cell::Cell::get);
    assert_eq!(verdict, Modification::Allowed(vec![super::kind::FORM_FILL]));
    assert!(compared < WIDGETS as usize, "{compared} comparisons for {WIDGETS} widgets sharing one value");
}

/// From review: a signature value that many new widgets name, each listed on the page and in the
/// form, is read once, not once per widget or entry: its `/Contents` can be large. Counted, not
/// timed.
#[test]
fn a_signature_value_many_widgets_name_is_read_once() {
    const WIDGETS: u32 = 100;
    let kids: String = (0..WIDGETS).map(|i| format!("{} 0 R ", 10 + i)).collect();
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots []"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
    ]);
    // The value signs the revision that adds it: its range ends where that revision ends, so
    // every widget naming it gains a signature and none of the checks stops early. The numbers
    // are written ten digits wide, so the file is as long whatever they are.
    let sign = |second_start: usize| {
        let mut rows = vec![
            (1, format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{kids}] /SigFlags 3 >> >>")),
            (3, page(&format!("/Annots [{kids}]"))),
            (9, format!("<< /Type /Sig /Filter /Adobe.PPKLite /ByteRange [0 0000000001 {second_start:010} 0000000010] /Contents <00> >>")),
        ];
        rows.extend(
            (0..WIDGETS).map(|i| (10 + i, format!("<< /Type /Annot /Subtype /Widget /FT /Sig /T (S{i}) /V 9 0 R /Rect [0 0 0 0] /P 3 0 R >>"))),
        );
        signed.clone().revision(&rows.iter().map(|(n, o)| (*n, Row::Obj(0, 0, o))).collect::<Vec<_>>())
    };
    let end = sign(0).bytes.len() - 1;
    let signing = sign(end - 10);
    super::changes::SIGNED_REVISIONS_READ.with(|n| n.set(0));
    let verdict = classify_changes(&signing.open(), Some(signed.open()), Some(2));
    let read = super::changes::SIGNED_REVISIONS_READ.with(std::cell::Cell::get);
    assert_eq!(verdict, Modification::Allowed(vec![super::kind::SIGNATURE]));
    assert!(read < WIDGETS as usize, "{read} reads for {WIDGETS} widgets naming one signature value");
}

/// The cross-reference entries this reader sets aside (here in-use entries at offset 0) are
/// compared with the signed revision's in linear time: each of the document's was searched for
/// among all of the signed revision's, so 200,000 of them took minutes. An entry set aside only
/// after signing is still not a permitted change.
#[test]
fn set_aside_xref_entries_are_compared_in_linear_time() {
    const SET_ASIDE: usize = 200_000;
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for body in ["<< /Type /Catalog /Pages 2 0 R >>".to_owned(), "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(), page("")] {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", offsets.len()).as_bytes());
    }
    let at = bytes.len();
    bytes.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for o in &offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("10 {SET_ASIDE}\n").as_bytes());
    bytes.extend_from_slice("0000000000 00000 n \n".repeat(SET_ASIDE).as_bytes());
    let size = 10 + SET_ASIDE;
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{at}\n%%EOF\n").as_bytes());
    let signed = File { bytes, size: size as u32, xref: Some(at) };
    // A later section that sets aside one more entry, for object 5, and changes nothing else.
    let mut now = signed.clone();
    let later = now.bytes.len();
    now.bytes.extend_from_slice(
        format!("xref\n5 1\n0000000000 00000 n \ntrailer\n<< /Size {size} /Root 1 0 R /Prev {at} >>\nstartxref\n{later}\n%%EOF\n").as_bytes(),
    );
    let (doc, old) = (now.open(), signed.open());
    assert_eq!((old.xref_oddities().len(), doc.xref_oddities().len()), (SET_ASIDE, SET_ASIDE + 1));
    let started = std::time::Instant::now();
    let judged = verdict(&doc, old, Some(2));
    let took = started.elapsed();
    assert_eq!(judged, Modification::Disallowed(vec![super::kind::OTHER]), "the entry set aside after signing");
    assert!(took < std::time::Duration::from_secs(10), "took {took:?}");
    // The entries set aside before signing are not a change: the signed revision judged against
    // itself is allowed, so the verdict above comes from the new entry alone.
    assert_eq!(verdict(&signed.open(), signed.open(), Some(2)), Modification::Allowed(Vec::new()), "the signed revision unchanged");
}
