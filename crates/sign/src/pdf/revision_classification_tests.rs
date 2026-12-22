//! Changes made after signing are judged against what a reader resolves and by the role each
//! object held when signed: a newer generation, a repaired generation alias, or a widget
//! replaced, removed or moved never passes as a permitted change.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object};

use super::Modification;
use super::locks::LockScope;
use super::operations::judge_changes;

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
    let verdict = judge_changes(doc, Some(old), Some(p), &LockScope::none());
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
    judge_changes(doc, Some(old), p, &LockScope::none())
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
    // A /DA that now says something else is a form change, however it is spelled: it redraws
    // every field that has no appearance of its own, which no fill or signature does (#7032).
    let restyled = now("<656E2D5553>", "<2F48656C7620313220546620302067>");
    assert_eq!(verdict(&restyled.open(), signed.open(), None), Modification::Disallowed(vec![super::kind::OTHER]));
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

/// `f` with its newest trailer naming object `info` as the document information. The trailer
/// follows the cross-reference table, so no offset moves.
fn with_info(mut f: File, info: u32) -> File {
    let at = f.xref.unwrap();
    let tail = String::from_utf8(f.bytes.split_off(at)).unwrap();
    f.bytes.extend_from_slice(tail.replacen("/Root 1 0 R", &format!("/Root 1 0 R /Info {info} 0 R"), 1).as_bytes());
    f
}

/// From review on #7041: a list box shown by one widget is filled by changing its value and the
/// selected indices together. That is a form fill, as it is for a field whose widgets are
/// objects of their own; the indices changed without a new value are not.
#[test]
fn a_list_box_widget_filled_with_its_indices_is_a_form_fill() {
    let list = |v: &str, i: u8| {
        format!("<< /Type /Annot /Subtype /Widget /FT /Ch /T (Pick) /Opt [(a) (b)] /V ({v}) /I [{i}] /Rect [20 20 120 40] /P 3 0 R >>")
    };
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, &list("a", 0))),
    ]);
    let filled = signed.clone().revision(&[(5, Row::Obj(0, 0, &list("b", 1)))]);
    assert_eq!(verdict(&filled.open(), signed.open(), Some(2)), Modification::Allowed(vec![super::kind::FORM_FILL]));
    let indices_only = signed.clone().revision(&[(5, Row::Obj(0, 0, &list("a", 1)))]);
    assert!(matches!(verdict(&indices_only.open(), signed.open(), Some(2)), Modification::Disallowed(_)));
}

/// From review on #7041: a signature value the trailer also names as `/Info` is still the
/// signature. Its `/Reason` rewritten is no change to the document information.
#[test]
fn a_signature_value_named_as_info_is_not_rewritten_as_metadata() {
    let sig = |reason: &str| {
        format!("<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 10] /Contents <00> /Reason ({reason}) >>")
    };
    let signed = with_info(
        File::new().revision(&[
            (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /SigFlags 3 >> >>")),
            (2, Row::Obj(0, 0, PAGES)),
            (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
            (4, Row::Obj(0, 0, &page("/Annots []"))),
            (5, Row::Obj(0, 0, "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Approval) /V 6 0 R /Rect [150 20 280 70] /P 3 0 R >>")),
            (6, Row::Obj(0, 0, &sig("Approved"))),
        ]),
        6,
    );
    let forged = with_info(signed.clone().revision(&[(6, Row::Obj(0, 0, &sig("Forged")))]), 6);
    for p in [Some(1), Some(2), Some(3), None] {
        let v = verdict(&forged.open(), signed.open(), p);
        assert!(matches!(v, Modification::Disallowed(_)), "P={p:?}: {v:?}");
    }
}

/// From review on #7041: a signature value that also carries an annotation's `/Subtype` and
/// `/Rect`, and that a signed page lists, is still the signature. Its `/Reason` rewritten is no
/// comment change, which a P=3 or approval signature would permit.
#[test]
fn a_signature_value_shaped_as_a_comment_is_not_rewritten_as_one() {
    let sig = |reason: &str| {
        format!(
            "<< /Type /Sig /Subtype /Text /Rect [20 20 40 40] /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 10] /Contents <00> /Reason ({reason}) >>"
        )
    };
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /SigFlags 3 >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R 6 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Approval) /V 6 0 R /Rect [150 20 280 70] /P 3 0 R >>")),
        (6, Row::Obj(0, 0, &sig("Approved"))),
    ]);
    let forged = signed.clone().revision(&[(6, Row::Obj(0, 0, &sig("Forged")))]);
    for p in [Some(1), Some(2), Some(3), None] {
        let v = verdict(&forged.open(), signed.open(), p);
        assert!(matches!(v, Modification::Disallowed(_)), "P={p:?}: {v:?}");
    }
}

/// From review on #7041: a signature value that is also the catalog's `/AcroForm` is still the
/// signature. Resources added to it are no form fill, which P=2, P=3 or an approval signature
/// would permit.
#[test]
fn a_signature_value_named_as_the_form_is_not_filled_as_one() {
    let sig = |extra: &str| {
        format!(
            "<< /Type /Sig /Fields [5 0 R] /SigFlags 3 /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 10] /Contents <00> /Reason (Approved) {extra} >>"
        )
    };
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm 6 0 R >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Approval) /V 6 0 R /Rect [150 20 280 70] /P 3 0 R >>")),
        (6, Row::Obj(0, 0, &sig(""))),
    ]);
    let resourced = signed.clone().revision(&[(6, Row::Obj(0, 0, &sig("/DR << /Font << >> >>")))]);
    for p in [Some(1), Some(2), Some(3), None] {
        let v = verdict(&resourced.open(), signed.open(), p);
        assert!(matches!(v, Modification::Disallowed(_)), "P={p:?}: {v:?}");
    }
}

/// From review on #7041: the signed catalog's `/Perms`, also named as `/Info`, rewritten in place
/// to name another signature as the certification, is no document information at any level.
#[test]
fn the_catalogs_perms_named_as_info_is_not_rewritten_as_metadata() {
    let sig = "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 10] /Contents <00> >>";
    let signed = with_info(
        File::new().revision(&[
            (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /Perms 7 0 R >>")),
            (2, Row::Obj(0, 0, PAGES)),
            (3, Row::Obj(0, 0, &page("/Annots []"))),
            (4, Row::Obj(0, 0, &page("/Annots []"))),
            (5, Row::Obj(0, 0, sig)),
            (6, Row::Obj(0, 0, sig)),
            (7, Row::Obj(0, 0, "<< /DocMDP 5 0 R >>")),
        ]),
        7,
    );
    let redirected = with_info(signed.clone().revision(&[(7, Row::Obj(0, 0, "<< /DocMDP 6 0 R >>"))]), 7);
    for p in [Some(1), Some(2), Some(3), None] {
        let v = verdict(&redirected.open(), signed.open(), p);
        assert!(matches!(v, Modification::Disallowed(_)), "P={p:?}: {v:?}");
    }
}

/// From review on #7041: an entry of a signed page's `/Annots` that led nowhere when signed,
/// filled later with a widget the trailer names as `/Info`, puts a widget on the signed page. A
/// dictionary with a role of its own is not document information because the trailer names it.
#[test]
fn a_widget_named_as_new_info_is_not_document_information() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
    ]);
    let widget = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Pay) /V (1000) /Rect [20 20 120 40] /P 3 0 R /F 4 >>";
    let filled = with_info(signed.clone().revision(&[(5, Row::Obj(0, 0, widget))]), 5);
    for p in [Some(2), Some(3), None] {
        let v = verdict(&filled.open(), signed.open(), p);
        assert!(matches!(v, Modification::Disallowed(_)), "P={p:?}: {v:?}");
    }
    // A plain information dictionary written as a new object is still housekeeping.
    let info = with_info(signed.clone().revision(&[(6, Row::Obj(0, 0, "<< /Producer (Writer) >>"))]), 6);
    assert_eq!(verdict(&info.open(), signed.open(), Some(2)), Modification::Allowed(vec![super::kind::METADATA]));
}

/// From review on #7041: a signed page's comment moved to another page is a comment change, as
/// it was before the recogniser, and a widget moved so is still refused (`widget_moved_between_pages`).
#[test]
fn a_comment_moved_to_another_page_is_a_comment_change() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, COMMENT)),
    ]);
    let moved = signed.clone().revision(&[(3, Row::Obj(0, 0, &page("/Annots []"))), (4, Row::Obj(0, 0, &page("/Annots [5 0 R]")))]);
    assert_eq!(verdict(&moved.open(), signed.open(), Some(3)), Modification::Allowed(vec![super::kind::COMMENTS]));
    assert_eq!(verdict(&moved.open(), signed.open(), Some(2)), Modification::Disallowed(vec![super::kind::COMMENTS]));
}

/// From review on #7041: a link taken off a signed page changes where a click goes, as adding or
/// changing one does, so it is no comment change at any level.
#[test]
fn a_link_removed_from_a_signed_page_is_no_comment_change() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, "<< /Type /Annot /Subtype /Link /Rect [0 0 50 50] /A << /S /URI /URI (https://example.com) >> >>")),
    ]);
    let removed = signed.clone().revision(&[(3, Row::Obj(0, 0, &page("/Annots []")))]);
    for p in [Some(3), None] {
        assert_eq!(verdict(&removed.open(), signed.open(), p), Modification::Disallowed(vec![super::kind::LINKS]), "P={p:?}");
    }
}

/// From review on #7041: validation data is only added. A later revision that drops the signed
/// document security store, or points the catalog at one that lost its entries, adds nothing;
/// one that keeps them and adds more does.
#[test]
fn the_signed_document_security_store_is_not_dropped_or_swapped() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /DSS 5 0 R >>")),
        (2, Row::Obj(0, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (3, Row::Obj(0, 0, &page(""))),
        (5, Row::Obj(0, 0, "<< /Certs [6 0 R] >>")),
        (
            6,
            Row::Obj(
                0,
                0,
                "<< /Length 3 >>
stream
abc
endstream",
            ),
        ),
    ]);
    let catalog = |dss: &str| format!("<< /Type /Catalog /Pages 2 0 R {dss} >>");
    let dropped = signed.clone().revision(&[(1, Row::Obj(0, 0, &catalog("")))]);
    let swapped = signed.clone().revision(&[(1, Row::Obj(0, 0, &catalog("/DSS 7 0 R"))), (7, Row::Obj(0, 0, "<< /Certs [] >>"))]);
    for (what, f) in [("dropped", &dropped), ("swapped", &swapped)] {
        for p in [Some(1), Some(2), Some(3), None] {
            let v = verdict(&f.open(), signed.open(), p);
            assert!(matches!(v, Modification::Disallowed(_)), "{what} P={p:?}: {v:?}");
        }
    }
    let grown = signed.clone().revision(&[
        (1, Row::Obj(0, 0, &catalog("/DSS 7 0 R"))),
        (7, Row::Obj(0, 0, "<< /Certs [6 0 R 8 0 R] >>")),
        (
            8,
            Row::Obj(
                0,
                0,
                "<< /Length 3 >>
stream
def
endstream",
            ),
        ),
    ]);
    assert_eq!(verdict(&grown.open(), signed.open(), Some(1)), Modification::Allowed(vec![super::kind::SECURITY_STORE]));
}

/// From review on #7041: a form whose `/Fields` is an array of its own gains a signature field in
/// that array, the form dictionary and its reference unchanged. That is signing, as it is for an
/// inline array; the same array gaining a text field, or losing the signed one, is not.
#[test]
fn a_signature_field_added_to_an_indirect_fields_array_is_signing() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields 8 0 R >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
        (8, Row::Obj(0, 0, "[5 0 R]")),
    ]);
    let sig = "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig1) /V 7 0 R /Rect [0 0 0 0] /P 4 0 R >>";
    let with_range = |fields: &str, a: usize, b: usize, c: usize| {
        let value =
            format!("<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>");
        signed.clone().revision(&[
            (4, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
            (6, Row::Obj(0, 0, sig)),
            (7, Row::Obj(0, 0, &value)),
            (8, Row::Obj(0, 0, fields)),
        ])
    };
    let signing = |fields: &str| {
        let end = with_range(fields, 0, 0, 0).bytes.len();
        with_range(fields, 1, 2, end - 2)
    };
    for p in [Some(2), Some(3), None] {
        assert_eq!(verdict(&signing("[5 0 R 6 0 R]").open(), signed.open(), p), Modification::Allowed(vec![super::kind::SIGNATURE]), "P={p:?}");
    }
    // The signed field dropped while the signature is added.
    assert!(matches!(verdict(&signing("[6 0 R]").open(), signed.open(), Some(2)), Modification::Disallowed(_)));
    // A later save that changes only /SigFlags is judged against each signature by what changed
    // since it: for the certification the signature and the flags together are what one signing
    // save writes; the approval signature that save follows did not set them, and refuses it.
    let approved = signing("[5 0 R 6 0 R]");
    let flagged = approved.clone().revision(&[(1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields 8 0 R /SigFlags 1 >> >>"))]);
    assert_eq!(verdict(&flagged.open(), signed.open(), Some(2)), Modification::Allowed(vec![super::kind::SIGNATURE]));
    assert!(matches!(verdict(&flagged.open(), approved.open(), None), Modification::Disallowed(_)));
    // A text field added to the array signs nothing.
    let text = TEXT_FIELD.replace("(Name)", "(Other)").replace("3 0 R", "4 0 R");
    let added =
        signed.clone().revision(&[(4, Row::Obj(0, 0, &page("/Annots [9 0 R]"))), (8, Row::Obj(0, 0, "[5 0 R 9 0 R]")), (9, Row::Obj(0, 0, &text))]);
    for p in [Some(2), Some(3), None] {
        assert!(matches!(verdict(&added.open(), signed.open(), p), Modification::Disallowed(_)), "P={p:?}");
    }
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
    let judged = verdict(&filled.open(), signed.open(), Some(2));
    let compared = super::changes::VALUES_COMPARED.with(std::cell::Cell::get);
    assert_eq!(judged, Modification::Allowed(vec![super::kind::FORM_FILL]));
    assert!(compared < WIDGETS as usize, "{compared} comparisons for {WIDGETS} widgets sharing one value");
}

/// From review on #7041: a document timestamp draws nothing. A new signature field holding one
/// whose annotation shows on the page (an area and an appearance) is no timestamp, whatever its
/// `/Subtype` says: none, another kind of annotation, or `/Widget` written as a reference. A
/// no-changes certification refuses each; the same field with no area is a timestamp it permits.
/// A timestamp standing alone is no annotation or field either: one that is also a visible stamp,
/// an attachment or a text field, or that a page or the form lists, is no timestamp, so P=1 and
/// P=2 refuse what lists it.
#[test]
fn a_visible_timestamp_field_breaks_a_no_changes_certification_whatever_its_subtype() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
    ]);
    let ink = "0 0 0 rg 0 0 300 300 re f";
    let appearance = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 300 300] /Length {} >>\nstream\n{ink}\nendstream", ink.len());
    // The field and its timestamp, written in one revision that the timestamp's range ends.
    let stamped = |subtype: &str, rect: &str| {
        let field = format!("<< /FT /Sig /T (Stamp) /V 7 0 R {subtype} /Rect {rect} /AP << /N 8 0 R >> /P 4 0 R >>");
        let with_range = |a: usize, b: usize, c: usize| {
            let value = format!("<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>");
            signed.clone().revision(&[
                (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] /SigFlags 3 >> >>")),
                (4, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
                (6, Row::Obj(0, 0, &field)),
                (7, Row::Obj(0, 0, &value)),
                (8, Row::Obj(0, 0, &appearance)),
                (9, Row::Obj(0, 0, "/Widget")),
            ])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    let visible = "[0 0 300 300]";
    for (what, subtype) in
        [("no /Subtype", ""), ("a /Stamp", "/Subtype /Stamp"), ("an indirect /Widget", "/Subtype 9 0 R"), ("a /Widget", "/Subtype /Widget")]
    {
        let verdict = verdict(&stamped(subtype, visible).open(), signed.open(), Some(1));
        assert!(matches!(verdict, Modification::Disallowed(_)), "{what} shown: {verdict:?}");
    }
    // Drawing nothing, the same fields are timestamps.
    for subtype in ["", "/Subtype /Widget"] {
        let verdict = verdict(&stamped(subtype, "[0 0 0 0]").open(), signed.open(), Some(1));
        assert_eq!(verdict, Modification::Allowed(vec![super::kind::SIGNATURE]), "{subtype:?} hidden");
    }
    // The timestamp alone (6), with `extra` keys, listed by page 4 and the form as given.
    let standalone = |extra: &str, annots: &str, fields: &str| {
        let with_range = |a: usize, b: usize, c: usize| {
            let stamp = format!("<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> {extra} >>");
            let catalog = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{fields}] >> >>");
            signed.clone().revision(&[
                (1, Row::Obj(0, 0, &catalog)),
                (4, Row::Obj(0, 0, &page(annots))),
                (6, Row::Obj(0, 0, &stamp)),
                (8, Row::Obj(0, 0, &appearance)),
                (10, Row::Obj(0, 0, "<< /Type /EmbeddedFile /Length 5 >>\nstream\nhello\nendstream")),
            ])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    let (listed, unlisted) = ("/Annots [6 0 R]", "/Annots []");
    let attachment = "/Subtype /FileAttachment /Rect [0 0 20 20] /P 4 0 R /FS << /Type /Filespec /F (a.txt) /EF << /F 10 0 R >> >>";
    let text = "/Subtype /Widget /FT /Tx /T (Text) /V (Eve) /Rect [0 0 300 300] /AP << /N 8 0 R >> /P 4 0 R";
    for (what, extra, annots, fields, p) in [
        ("a visible stamp", "/Subtype /Stamp /Rect [0 0 300 300] /AP << /N 8 0 R >> /P 4 0 R", listed, "5 0 R", 1),
        ("a visible stamp listed nowhere", "/Subtype /Stamp /Rect [0 0 300 300] /AP << /N 8 0 R >> /P 4 0 R", unlisted, "5 0 R", 1),
        ("an attachment", attachment, listed, "5 0 R", 2),
        ("a text field", text, listed, "5 0 R 6 0 R", 2),
        ("a bare timestamp a page lists", "", listed, "5 0 R", 1),
        ("a bare timestamp the form lists", "", unlisted, "5 0 R 6 0 R", 1),
    ] {
        let verdict = verdict(&standalone(extra, annots, fields).open(), signed.open(), Some(p));
        assert!(matches!(verdict, Modification::Disallowed(_)), "{what}, P={p}: {verdict:?}");
    }
    // Listed nowhere, it is a timestamp.
    let verdict = verdict(&standalone("", unlisted, "5 0 R").open(), signed.open(), Some(1));
    assert!(matches!(verdict, Modification::Allowed(_)), "a bare timestamp: {verdict:?}");
}

/// From review on #7041: a signature field's annotation is a widget. A field that gains a
/// signature but is an attachment or a screen annotation brings content no signature widget can
/// carry, so a P=2 certification refuses it; the same field as a widget is signing.
#[test]
fn a_signature_field_of_another_annotation_kind_is_not_signing() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
    ]);
    let signing = |kind: &str| {
        let field = format!("<< /Type /Annot {kind} /FT /Sig /T (S2) /V 7 0 R /Rect [20 60 40 80] /P 4 0 R >>");
        let with_range = |a: usize, b: usize, c: usize| {
            let value = format!(
                "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>"
            );
            signed.clone().revision(&[
                (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] /SigFlags 3 >> >>")),
                (4, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
                (6, Row::Obj(0, 0, &field)),
                (7, Row::Obj(0, 0, &value)),
                (10, Row::Obj(0, 0, "<< /Type /EmbeddedFile /Length 5 >>\nstream\nhello\nendstream")),
            ])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    let widget = verdict(&signing("/Subtype /Widget").open(), signed.open(), Some(2));
    assert_eq!(widget, Modification::Allowed(vec![super::kind::SIGNATURE]));
    for (what, kind) in [
        ("an attachment", "/Subtype /FileAttachment /FS << /Type /Filespec /F (a.txt) /EF << /F 10 0 R >> >>"),
        ("a screen", "/Subtype /Screen"),
        ("no /Subtype, with a rectangle", ""),
    ] {
        let verdict = verdict(&signing(kind).open(), signed.open(), Some(2));
        assert!(matches!(verdict, Modification::Disallowed(_)), "{what}: {verdict:?}");
    }
}

/// From review on #7041: Prepare Form can add a signature field under an existing field, which
/// grows that field's `/Kids`. Signing the new field is signing at P=2, P=3 and after an approval
/// signature, the parent's growth with it. The parent also gaining another kid, or changing in
/// another way, is not, nor is a parent a field lock covers.
#[test]
fn a_signature_field_added_under_an_existing_field_is_signing() {
    let text = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /Parent 5 0 R /V (Ann) /Rect [20 20 120 40] /P 3 0 R >>";
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, "<< /T (Group) /Kids [6 0 R] >>")),
        (6, Row::Obj(0, 0, text)),
    ]);
    let other = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Other) /Parent 5 0 R /Rect [20 60 120 80] /P 4 0 R >>";
    let sig = "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig) /Parent 5 0 R /V 8 0 R /Rect [0 0 0 0] /P 4 0 R >>";
    let grown = |parent: &str, annots: &str| {
        let with_range = |a: usize, b: usize, c: usize| {
            let value = format!(
                "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>"
            );
            let page4 = page(annots);
            let mut rows = vec![
                (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /SigFlags 3 >> >>")),
                (4, Row::Obj(0, 0, &page4)),
                (5, Row::Obj(0, 0, parent)),
                (7, Row::Obj(0, 0, sig)),
                (8, Row::Obj(0, 0, &value)),
            ];
            // The text field, only where the parent lists it.
            if parent.contains("9 0 R") {
                rows.push((9, Row::Obj(0, 0, other)));
            }
            signed.clone().revision(&rows)
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    let signing = grown("<< /T (Group) /Kids [6 0 R 7 0 R] >>", "/Annots [7 0 R]");
    for p in [Some(2), Some(3), None] {
        assert_eq!(verdict(&signing.open(), signed.open(), p), Modification::Allowed(vec![super::kind::SIGNATURE]), "P={p:?}");
    }
    for (what, parent, annots) in [
        ("a text field added beside it", "<< /T (Group) /Kids [6 0 R 7 0 R 9 0 R] >>", "/Annots [7 0 R 9 0 R]"),
        ("the parent restyled", "<< /T (Group) /DA (/Helv 30 Tf 0 g) /Kids [6 0 R 7 0 R] >>", "/Annots [7 0 R]"),
        ("the signed kid dropped", "<< /T (Group) /Kids [7 0 R] >>", "/Annots [7 0 R]"),
    ] {
        for p in [Some(2), Some(3), None] {
            let verdict = verdict(&grown(parent, annots).open(), signed.open(), p);
            assert!(matches!(verdict, Modification::Disallowed(_)), "{what}, P={p:?}: {verdict:?}");
        }
    }
    // A field lock on the text field covers the parent above it: no signing may change it, a new
    // kid included (review of #7041).
    let locked = LockScope { state: super::locks::Locked::Kept, objects: [5, 6].into_iter().collect() };
    for p in [Some(2), Some(3), None] {
        let verdict = judge_changes(&signing.open(), Some(signed.open()), p, &locked);
        assert_eq!(verdict, Modification::Disallowed(vec![super::kind::LOCKED_FIELD]), "locked, P={p:?}");
    }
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
    let judged = verdict(&signing.open(), signed.open(), Some(2));
    let read = super::changes::SIGNED_REVISIONS_READ.with(std::cell::Cell::get);
    assert_eq!(judged, Modification::Allowed(vec![super::kind::SIGNATURE]));
    assert!(read < WIDGETS as usize, "{read} reads for {WIDGETS} widgets naming one signature value");
}

/// From review of #7041: a signed link's action, object 40, is missing when signed. A document
/// timestamp, which a no-changes certification permits, that also names 40 must not make an
/// action written there its own, standing alone or held in a field that draws nothing: the link
/// would run what the timestamp brought. The same timestamp naming a new number is a timestamp.
#[test]
fn a_document_timestamp_cannot_fill_a_signed_reference() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R 7 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
        (7, Row::Obj(0, 0, "<< /Type /Annot /Subtype /Link /Rect [10 10 290 200] /A 40 0 R >>")),
    ]);
    let action = "<< /S /URI /URI (https://forged.invalid/) >>";
    // The timestamp alone (6), naming `target`, which holds the action.
    let standalone = |target: u32| {
        let with_range = |a: usize, b: usize, c: usize| {
            let stamp =
                format!("<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> /Foo {target} 0 R >>");
            signed.clone().revision(&[(6, Row::Obj(0, 0, &stamp)), (target, Row::Obj(0, 0, action))])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    // The timestamp (8) in a field (6) that draws nothing, the field naming `target`.
    let in_field = |target: u32| {
        let with_range = |a: usize, b: usize, c: usize| {
            let value = format!("<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>");
            let field = format!("<< /Type /Annot /Subtype /Widget /FT /Sig /T (Stamp) /V 8 0 R /Rect [0 0 0 0] /P 4 0 R /Foo {target} 0 R >>");
            signed.clone().revision(&[
                (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] /SigFlags 3 >> >>")),
                (4, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
                (6, Row::Obj(0, 0, &field)),
                (8, Row::Obj(0, 0, &value)),
                (target, Row::Obj(0, 0, action)),
            ])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    for (what, file) in [("standing alone", &standalone as &dyn Fn(u32) -> File), ("in a field", &in_field)] {
        for p in [Some(1), Some(2), Some(3), None] {
            let verdict = verdict(&file(40).open(), signed.open(), p);
            assert!(matches!(verdict, Modification::Disallowed(_)), "{what}, P={p:?}: {verdict:?}");
        }
        // The control: at a number nothing signed named, the timestamp's own data.
        let verdict = verdict(&file(41).open(), signed.open(), Some(1));
        assert!(matches!(verdict, Modification::Allowed(_)), "{what}, a new number: {verdict:?}");
    }
}

/// From review of #7041: signing may drop the form's `/NeedAppearances`, as the first signature
/// of a form does. Written as null, or as a reference to null, the flag reads as absent, so that
/// is dropping it too.
#[test]
fn need_appearances_written_as_null_by_a_signing_is_dropped() {
    let signed = File::new().revision(&[
        (1, Row::Obj(0, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /NeedAppearances true >> >>")),
        (2, Row::Obj(0, 0, PAGES)),
        (3, Row::Obj(0, 0, &page("/Annots [5 0 R]"))),
        (4, Row::Obj(0, 0, &page("/Annots []"))),
        (5, Row::Obj(0, 0, TEXT_FIELD)),
    ]);
    let sig = "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig) /V 7 0 R /Rect [0 0 0 0] /P 4 0 R >>";
    let signing = |flag: &str| {
        let with_range = |a: usize, b: usize, c: usize| {
            let value = format!(
                "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 {a:010} {b:010} {c:010}] /Contents <00> >>"
            );
            let catalog = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] /SigFlags 3 {flag} >> >>");
            signed.clone().revision(&[
                (1, Row::Obj(0, 0, &catalog)),
                (4, Row::Obj(0, 0, &page("/Annots [6 0 R]"))),
                (6, Row::Obj(0, 0, sig)),
                (7, Row::Obj(0, 0, &value)),
                (8, Row::Obj(0, 0, "null")),
            ])
        };
        let end = with_range(0, 0, 0).bytes.len();
        with_range(1, 2, end - 2)
    };
    for (what, flag) in [
        ("removed", ""),
        ("written as null", "/NeedAppearances null"),
        ("naming a new null object", "/NeedAppearances 8 0 R"),
        ("naming no object", "/NeedAppearances 99 0 R"),
    ] {
        let verdict = verdict(&signing(flag).open(), signed.open(), Some(2));
        assert_eq!(verdict, Modification::Allowed(vec![super::kind::SIGNATURE]), "the flag {what}");
    }
}
