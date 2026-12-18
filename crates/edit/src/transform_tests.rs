use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full, write_incremental};

use crate::EditError;
use crate::transform_page_content;

/// A document whose objects are given in order, like the PDF bytes they stand for.
fn document(objs: Vec<Vec<u8>>) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).expect("opens")
}

/// Save incrementally and reopen, so every check runs against what a reader would see.
fn reopen(doc: &Document) -> Document {
    let bytes = write_incremental(doc, &SaveOptions::default()).expect("writes");
    Document::open(Arc::new(bytes)).expect("reopens")
}

/// The decoded content streams of a page, in drawing order.
fn streams(doc: &Document, page: usize) -> Vec<String> {
    let p = pdfcraft_model::pages(doc).swap_remove(page);
    let refs: Vec<Object> = match p.dict.get(b"Contents") {
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            other => vec![other.clone()],
        },
        None => Vec::new(),
    };
    refs.iter()
        .filter_map(|o| match &*doc.resolve(o) {
            Object::Stream(s) => s.decoded().ok(),
            _ => None,
        })
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

/// The page's `/Contents` entries: each stream's object and dictionary.
fn content_entries(doc: &Document, page: usize) -> Vec<(ObjRef, Dict)> {
    let p = pdfcraft_model::pages(doc).swap_remove(page);
    let refs: Vec<Object> = match p.dict.get(b"Contents") {
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
        None => Vec::new(),
    };
    refs.iter()
        .filter_map(|o| {
            let r = o.as_ref()?;
            let dict = doc.get(r).as_dict()?.clone();
            Some((r, dict))
        })
        .collect()
}

/// The `/PCAdded` dictionary of the first added item of `page`.
fn added_parameters(doc: &Document, page: usize) -> Dict {
    let (_, dict) =
        content_entries(doc, page).into_iter().find(|(_, d)| d.name(b"PCMark") == Some(&b"Added"[..])).expect("an added item on the page");
    dict.get(b"PCAdded").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()).expect("parameters")
}

/// The numbers under `key` in `dict`, each resolved.
fn numbers_in(doc: &Document, dict: &Dict, key: &[u8]) -> Vec<f64> {
    let array = dict.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).expect("an array");
    array.iter().map(|v| doc.resolve(v).as_f64().expect("a number")).collect()
}

/// The decoded content of `stream`.
fn content_bytes(doc: &Document, stream: ObjRef) -> Vec<u8> {
    match &*doc.get(stream) {
        Object::Stream(s) => s.decoded().expect("decodes"),
        _ => panic!("a content stream"),
    }
}

/// The decoded content stream of the first added item of `page`.
fn added_stream(doc: &Document, page: usize) -> String {
    let (r, _) = content_entries(doc, page).into_iter().find(|(_, d)| d.name(b"PCMark") == Some(&b"Added"[..])).expect("an added item");
    match &*doc.get(r) {
        Object::Stream(s) => String::from_utf8_lossy(&s.decoded().expect("decodes")).into_owned(),
        _ => panic!("an added item is a stream"),
    }
}

/// The box the mixed inventory reports for the first added item of `page`, in user space.
fn added_object_box(doc: &Document, page: usize) -> [f64; 4] {
    crate::editable_objects(doc, page)
        .expect("the page's objects")
        .into_iter()
        .find(|o| o.target.kind == crate::ObjectKind::Added)
        .expect("an added item")
        .rect
}

/// The recorded box of the first added item of `page`, mapped to user space by the page's view
/// matrix: the box the inventory must report for it.
fn recorded_box_in_user_space(doc: &Document, page: usize) -> [f64; 4] {
    let listed = crate::list_added(doc).into_iter().find(|a| a.page == page).expect("an added item").content.rect();
    pdfcraft_content::Matrix(pdfcraft_model::pages(doc).swap_remove(page).view_matrix(doc)).bbox(listed)
}

/// The target of the first added item of `page`, as the mixed inventory lists it.
fn added_target(doc: &Document, page: usize) -> crate::ObjectTarget {
    crate::editable_objects(doc, page)
        .expect("the page's objects")
        .into_iter()
        .find(|o| o.target.kind == crate::ObjectKind::Added)
        .expect("an added item")
        .target
}

/// The box of the added item's drawn line, in user space, as text extraction sees it.
fn line_box(doc: &Document, page: usize, text: &str) -> [f64; 4] {
    crate::text::text_lines(doc, page).expect("the page's text").into_iter().find(|l| l.text == text).expect("the item's line").rect
}

/// `box` moved by `offset`, checked against `got` component by component.
fn assert_moved(got: [f64; 4], box_: [f64; 4], offset: [f64; 2], what: &str) {
    let want = [box_[0] + offset[0], box_[1] + offset[1], box_[2] + offset[0], box_[3] + offset[1]];
    for (got, want) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-6, "{what}: {got:?} is not {box_:?} moved by {offset:?}");
    }
}

/// The `/Rect` of the first annotation on page 0.
fn annotation_rect(doc: &Document) -> Vec<f64> {
    let p = pdfcraft_model::pages(doc).swap_remove(0);
    let list = p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let d = doc.resolve(&list[0]);
    d.as_dict()
        .expect("a dictionary")
        .get(b"Rect")
        .expect("a /Rect")
        .as_array()
        .expect("an array")
        .iter()
        .map(|o| o.as_f64().expect("a number"))
        .collect()
}

/// The `/Matrix` of a pattern dictionary, each number resolved.
fn matrix_of(doc: &Document, object: &Object) -> Vec<f64> {
    let dict = doc.resolve(object).as_dict().cloned().expect("a pattern dictionary");
    let matrix = dict.get(b"Matrix").map(|m| doc.resolve(m)).and_then(|m| m.as_array().cloned()).expect("a matrix");
    matrix.iter().map(|v| doc.resolve(v).as_f64().expect("a number")).collect()
}

/// The `/Matrix` of the page's pattern named `name`, each number resolved.
fn pattern_matrix(doc: &Document, page: &pdfcraft_model::Page, name: &[u8]) -> Vec<f64> {
    let resources = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).expect("resources");
    let patterns = resources.get(b"Pattern").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()).expect("patterns");
    let pattern = patterns.get(name).cloned().expect("the pattern");
    matrix_of(doc, &pattern)
}

/// A one-page document drawing `body` and holding the annotation `annot`.
fn drawing_page(body: &str, annot: &str) -> Document {
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 4 0 R >> >> /Annots [6 0 R] >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
        annot.as_bytes().to_vec(),
    ])
}

/// A one-page document with an empty content stream and a font to add content with.
fn added_page() -> Document {
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 4 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
    ])
}

/// A one-page document with one unfiltered content stream holding `body`.
fn single_content_page(body: &str) -> Document {
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
    ])
}

/// A one-page document whose `/Contents` lists `count` separate small streams, each drawing an
/// empty saved graphics state.
fn page_with_small_content_streams(count: usize) -> Document {
    let body = "q\nQ\n";
    let refs = (4..4 + count).map(|i| format!("{i} 0 R")).collect::<Vec<_>>().join(" ");
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /Contents [{refs}] >>").into_bytes(),
    ];
    for _ in 0..count {
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    }
    document(objs)
}

/// A text item to add, at `rect` in display space.
fn text_item(text: &str, rect: [f64; 4]) -> crate::Content {
    crate::Content::Text(crate::AddedText { rect, text: text.into(), ..Default::default() })
}

/// Two pages listing the same added-content stream: a file can share the reference between pages,
/// as import keeps it.
fn shared_added_pages() -> Document {
    let body = "q 1 0 0 1 0 0 cm 10 10 30 20 re f Q";
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>".to_vec(),
        format!(
            "<< /PCMark /Added /PCAdded << /Kind /Text /Text (Shared) /Size 12 /Rect [10 10 40 30] >> /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        )
        .into_bytes(),
    ])
}

/// Two pages drawing `body` and sharing one `/Resources`, whose `/Pattern /P1` is the tiling
/// pattern object 7 with `matrix`.
fn pattern_page_with(matrix: &str) -> Document {
    let body = "0 0 200 300 re f";
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources 6 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources 6 0 R >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
        b"<< /Pattern << /P1 7 0 R >> >>".to_vec(),
        format!(
            "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 8 8] /XStep 8 /YStep 8 /Matrix {matrix} /Resources << >> /Length 11 >>\nstream\n0 0 8 8 re\nendstream"
        )
        .into_bytes(),
    ])
}

/// [`pattern_page_with`] and the identity matrix.
fn pattern_page() -> Document {
    pattern_page_with("[1 0 0 1 0 0]")
}

/// One page listing the same added-content stream twice.
fn repeated_added_page() -> Document {
    let body = "q 1 0 0 1 0 0 cm 10 10 30 20 re f Q";
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R 4 0 R] >>".to_vec(),
        format!(
            "<< /PCMark /Added /PCAdded << /Kind /Text /Text (Twice) /Size 12 /Rect [10 10 40 30] >> /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        )
        .into_bytes(),
    ])
}

/// One page in units of two points, whose added item was written when the page was in units of
/// one: the recorded coordinates are in the older unit.
fn user_unit_added_page() -> Document {
    // For /UserUnit 2 the `cm` maps display points to user space, so the content draws the
    // recorded display box [20, 20, 80, 60], which is [10, 10, 40, 30] twice.
    let body = "q 0.5 0 0 0.5 0 0 cm 20 20 60 40 re f Q";
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /UserUnit 2 >>".to_vec(),
        format!(
            "<< /PCMark /Added /PCAdded << /Kind /Text /Text (Scaled) /Size 12 /UserUnit 1 /Rect [10 10 40 30] >> /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        )
        .into_bytes(),
    ])
}

#[test]
fn a_quarter_turn_wraps_the_page_and_its_comment() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] /C [1 0 0] >>");
    assert!(transform_page_content(&mut doc, 0, [0.0, 1.0, -1.0, 0.0, 0.0, 0.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s.len(), 3, "{s:?}");
    assert!(s[0].starts_with("q\n0 1 -1 0 0 0 cm\n"), "{:?}", s[0]);
    assert!(s[1].starts_with("BT /F1 24"), "the page's own stream is untouched: {:?}", s[1]);
    assert_eq!(s[2].trim(), "Q", "{:?}", s[2]);
    // What the page displays changes; what it is does not.
    assert_eq!(pdfcraft_model::pages(&doc)[0].crop(&doc), [0.0, 0.0, 200.0, 300.0]);
    assert_eq!(annotation_rect(&doc), [-60.0, 10.0, -10.0, 60.0]);
}

/// A leading `Q` is an unmatched pop: in the original page it restores nothing and leaves the
/// state alone. Keeping it under the wrapper would make it pop the wrapper's saved state and
/// lose the `cm`, so the transform removes it from the stream instead. The matrix then stays in
/// force and the content really moves. The extracted line box is the placement the content
/// parser sees through the wrapper.
#[test]
fn a_leading_q_does_not_pop_the_page_transform() {
    let body = "Q BT /F1 24 Tf 20 150 Td (Lead) Tj ET";
    let mut doc = drawing_page(body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let before = line_box(&doc, 0, "Lead");
    let original = content_entries(&doc, 0)[0].0;
    let (sin, cos) = 3.0_f64.to_radians().sin_cos();
    let m = [cos, sin, -sin, cos, 0.0, 0.0];
    assert!(transform_page_content(&mut doc, 0, m).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s.len(), 3, "{s:?}");
    assert!(s[0].ends_with(" cm\n"), "the opener has no padding q: {:?}", s[0]);
    assert_eq!(s[2], "\nQ\n", "the closer is the plain single Q: {:?}", s[2]);
    assert_eq!(s[1].trim(), "BT /F1 24 Tf 20 150 Td (Lead) Tj ET", "the unmatched Q is removed and the rest of the stream is kept");
    let entries = content_entries(&doc, 0);
    assert_ne!(entries[1].0, original, "the rewritten stream is a new object");
    assert_eq!(content_bytes(&doc, original), body.as_bytes(), "the original stream is left untouched");
    let after = line_box(&doc, 0, "Lead");
    let expected = pdfcraft_content::Matrix(m).bbox(before);
    close_to(&after, &expected, "the text turns with the page instead of staying put");
    assert!(after.iter().zip(before).any(|(a, b)| (a - b).abs() > 1.0), "{after:?} did not move from {before:?}");
}

/// Balanced content needs no rewrite: the wrapper is exactly the opener and closer it has always
/// been, and the page's stream keeps its object and bytes.
#[test]
fn balanced_content_keeps_the_plain_wrapper() {
    let body = "q 1 0 0 1 5 5 cm BT /F1 24 Tf 20 150 Td (Page) Tj ET Q";
    let mut doc = drawing_page(body, "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    let before = content_entries(&doc, 0);
    let original = before[0].0;
    let bytes_before = content_bytes(&doc, original);
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), before.len() + 2, "only the opener and closer are new streams");
    assert_eq!(entries[1], before[0], "balanced content keeps its original stream object and dictionary");
    assert_eq!(content_bytes(&doc, original), bytes_before, "balanced content keeps its original bytes");
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n", "no padding is added to a balanced page");
    assert_eq!(s[2], "\nQ\n", "the closer stays one Q");
    assert_eq!(s[1], body, "the balanced stream is not rewritten");
    assert_eq!(content_entries(&doc, 0)[1].0, original, "the original stream object survives the save");
}

/// `Q q` has no net deficit, but its `Q` still arrives before the matching `q` and would pop the
/// wrapper. That `Q` has nothing saved in the original page, so it is removed from the stream
/// instead of adding a state for it to pop, and both pieces of text are placed by the matrix.
#[test]
fn a_q_q_pair_in_the_middle_keeps_the_wrapper_attached() {
    let body = "BT /F1 12 Tf 20 200 Td (Alpha) Tj ET Q q BT /F1 12 Tf 20 100 Td (Beta) Tj ET";
    let mut doc = drawing_page(body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let alpha = line_box(&doc, 0, "Alpha");
    let beta = line_box(&doc, 0, "Beta");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n", "the wrapper has no padding");
    assert_eq!(s[2], "\nQ\n", "the closer is the plain single Q");
    let tokens: Vec<&str> = s[1].split_whitespace().collect();
    assert!(!tokens.contains(&"Q"), "the unmatched Q is removed: {:?}", s[1]);
    assert_eq!(tokens.iter().filter(|t| **t == "q").count(), 1, "the content's own q remains: {:?}", s[1]);
    assert_moved(line_box(&doc, 0, "Alpha"), alpha, [10.0, 20.0], "the text before the pair");
    assert_moved(line_box(&doc, 0, "Beta"), beta, [10.0, 20.0], "the text after the pair");
}

/// `Q q Q Q` has two unmatched pops: the leading `Q` and the one after the matched pair. Both
/// are removed, leaving the matched `q Q` untouched, so the wrapper stays in force and the text
/// moves with the page.
#[test]
fn unmatched_qs_around_a_matched_pair_are_removed() {
    let body = "Q q Q Q BT /F1 12 Tf 20 150 Td (Center) Tj ET";
    let mut doc = drawing_page(body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let before = line_box(&doc, 0, "Center");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n");
    assert_eq!(s[2], "\nQ\n");
    let tokens: Vec<&str> = s[1].split_whitespace().collect();
    assert_eq!(tokens.iter().filter(|t| **t == "q").count(), 1, "the matched q stays: {:?}", s[1]);
    assert_eq!(tokens.iter().filter(|t| **t == "Q").count(), 1, "only the matched Q stays: {:?}", s[1]);
    assert!(tokens.iter().position(|t| *t == "q") < tokens.iter().position(|t| *t == "Q"), "the matched pair keeps its order");
    assert_moved(line_box(&doc, 0, "Center"), before, [10.0, 20.0], "the text with the unmatched Qs removed");
}

/// Content that only pushes states leaves more open than it closes; it never pops the wrapper,
/// so no rewrite is needed and the closer stays the single `Q` it always had.
#[test]
fn unmatched_qs_in_the_content_need_no_extra_closers() {
    let mut doc = drawing_page("q BT /F1 12 Tf 20 150 Td (Nested) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let before = line_box(&doc, 0, "Nested");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n", "q's with nothing to pop need no rewrite");
    assert_eq!(s[2], "\nQ\n", "an open content q is not compensated in the closer");
    assert_moved(line_box(&doc, 0, "Nested"), before, [10.0, 20.0], "the nested text moves with the page");
}

/// `Q` inside a text string, a comment or an inline image's data is not an operator: the content
/// parser ignores all three, so the page is treated as balanced and its stream is not rewritten.
#[test]
fn q_and_q_inside_strings_and_inline_images_are_not_operators() {
    let body = "% Q Q\nBT /F1 12 Tf 20 150 Td (Q Q Q) Tj ET BI /W 1 /H 1 /CS /G /BPC 8 ID Q EI";
    let mut doc = drawing_page(body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let original = content_entries(&doc, 0)[0].0;
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n", "non-operator Q bytes do not cause padding");
    assert_eq!(s[2], "\nQ\n", "the closer is the plain one");
    assert_eq!(s[1], body, "the stream with only string, comment and inline-image Q bytes is not rewritten");
    assert_eq!(content_entries(&doc, 0)[1].0, original, "and it keeps its original object");
}

/// An unmatched `Q` in the original page with a 2× scale is a no-op: the text keeps the scale.
/// Under the old padding it restored the saved pre-scale state and the text came out at half
/// size. Removing the `Q` preserves the scale while the wrapper's translation still places it.
#[test]
fn an_unmatched_q_does_not_discard_the_original_content_scale() {
    let body = "2 0 0 2 0 0 cm Q BT /F1 12 Tf 20 150 Td (Scaled) Tj ET";
    let mut doc = drawing_page(body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let before = crate::text::text_lines(&doc, 0).unwrap();
    let before = before.iter().find(|l| l.text == "Scaled").expect("the scaled line");
    let m = [1.0, 0.0, 0.0, 1.0, 100.0, 30.0];
    assert!(transform_page_content(&mut doc, 0, m).unwrap());
    let doc = reopen(&doc);
    let lines = crate::text::text_lines(&doc, 0).unwrap();
    let after = lines.iter().find(|l| l.text == "Scaled").expect("the scaled line after the transform");
    assert_eq!(after.size, before.size, "the text keeps its 2× effective size after the unmatched Q is removed");
    close_to(&after.rect, &pdfcraft_content::Matrix(m).bbox(before.rect), "the scaled line keeps its size and is moved by the page translation");
    assert_eq!(streams(&doc, 0)[1].split_whitespace().collect::<Vec<_>>().join(" "), "2 0 0 2 0 0 cm BT /F1 12 Tf 20 150 Td (Scaled) Tj ET");
}

/// A stray `Q` can be the whole of its own stream. Only that stream is rewritten: the streams
/// around it keep their objects and bytes, the rest of the offending stream survives, and the
/// text on the page is still placed by the matrix.
#[test]
fn a_stray_q_in_its_own_stream_is_removed_without_rewriting_the_other_streams() {
    let first = "BT /F1 12 Tf 20 200 Td (Alpha) Tj ET";
    let stray = "Q\n0 0 m 10 10 l S\n";
    let last = "BT /F1 12 Tf 20 100 Td (Beta) Tj ET";
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [5 0 R 6 0 R 7 0 R] /Resources << /Font << /F1 4 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{first}\nendstream", first.len()).into_bytes(),
        format!("<< /Length {} >>\nstream\n{stray}\nendstream", stray.len()).into_bytes(),
        format!("<< /Length {} >>\nstream\n{last}\nendstream", last.len()).into_bytes(),
    ]);
    let alpha = line_box(&doc, 0, "Alpha");
    let beta = line_box(&doc, 0, "Beta");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), 5, "opener, three original entries, closer");
    assert_eq!(entries[1].0, ObjRef::new(5, 0), "the first stream keeps its object");
    assert_ne!(entries[2].0, ObjRef::new(6, 0), "only the stream with the unmatched Q is replaced");
    assert_eq!(entries[3].0, ObjRef::new(7, 0), "the last stream keeps its object");
    assert_eq!(content_bytes(&doc, ObjRef::new(5, 0)), first.as_bytes());
    assert_eq!(content_bytes(&doc, ObjRef::new(6, 0)), stray.as_bytes(), "the original stray-Q stream is left untouched");
    assert_eq!(content_bytes(&doc, ObjRef::new(7, 0)), last.as_bytes());
    let s = streams(&doc, 0);
    assert_eq!(s[2].trim(), "0 0 m 10 10 l S", "the rest of the rewritten stream is kept and only the Q is spliced out");
    assert_moved(line_box(&doc, 0, "Alpha"), alpha, [10.0, 20.0], "the text in the first stream");
    assert_moved(line_box(&doc, 0, "Beta"), beta, [10.0, 20.0], "the text in the last stream");
}

/// A stream shared with another page is copied before its unmatched `Q` is removed, so only the
/// transformed page's copy changes and the other page still draws from the original bytes.
#[test]
fn a_stream_shared_with_another_page_is_copied_before_its_unmatched_q_is_removed() {
    let body = "Q BT /F1 12 Tf 20 150 Td (Shared) Tj ET";
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ]);
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let pages = pdfcraft_model::pages(&doc);
    assert_eq!(pages[1].dict.get(b"Contents").and_then(Object::as_ref), Some(ObjRef::new(5, 0)), "the other page keeps the original stream");
    assert_eq!(content_bytes(&doc, ObjRef::new(5, 0)), body.as_bytes(), "the shared original keeps its Q bytes");
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), 3);
    assert_ne!(entries[1].0, ObjRef::new(5, 0), "the transformed page gets its own rewritten stream");
    assert_eq!(content_bytes(&doc, entries[1].0), b" BT /F1 12 Tf 20 150 Td (Shared) Tj ET");
}

/// A stream whose bytes the parser skips cannot prove where its operators are, so an underflow
/// `Q` could be hidden among them. The transform refuses that page before writing anything.
#[test]
fn a_content_stream_that_cannot_be_parsed_whole_is_refused_without_writing() {
    let mut doc = drawing_page("Q BT /F1 12 Tf 20 150 Td (Broken) Tj ET ) ]", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    let entries_before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    let rect_before = annotation_rect(&doc);
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "{refused:?}");
    assert!(!doc.is_modified(), "a page whose content cannot be proven whole writes nothing");
    assert_eq!(content_entries(&doc, 0), entries_before);
    assert_eq!(streams(&doc, 0), streams_before);
    assert_eq!(annotation_rect(&doc), rect_before);
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no stream or annotation object was added");
}

#[test]
fn a_page_at_the_graphics_state_limit_after_wrapping_is_accepted_and_lists() {
    let body = format!("{}BT /F1 12 Tf 20 150 Td (At Limit) Tj ET {}", "q ".repeat(1023), "Q ".repeat(1023));
    let mut doc = drawing_page(&body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    crate::editable_objects(&doc, 0).expect("balanced content at the limit is listable before the wrapper");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let objects = crate::editable_objects(&doc, 0).expect("the wrapped page stays listable at the limit");
    assert!(
        objects.iter().any(|o| o.target.kind == crate::ObjectKind::Text && o.text.as_deref() == Some("At Limit")),
        "the text is still listed at the limit: {objects:?}"
    );
    let s = streams(&doc, 0);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n");
    assert_eq!(s.last().map(String::as_str), Some("\nQ\n"));
}

/// The same balanced content one save deeper reaches 1025 inside the wrapper, past the inventory's
/// 1024-state limit. The transform refuses it before annotations or content are written.
#[test]
fn a_wrapper_that_would_nest_the_graphics_state_past_the_limit_is_refused() {
    let body = format!("{}BT /F1 12 Tf 20 150 Td (Too Deep) Tj ET {}", "q ".repeat(1024), "Q ".repeat(1024));
    let mut doc = drawing_page(&body, "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    crate::editable_objects(&doc, 0).expect("the content alone is at the inventory limit and lists");
    let entries_before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    let rect_before = annotation_rect(&doc);
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "a wrapper past the limit is refused: {refused:?}");
    assert!(!doc.is_modified(), "a refused wrapper writes nothing");
    assert_eq!(content_entries(&doc, 0), entries_before);
    assert_eq!(streams(&doc, 0), streams_before);
    assert_eq!(annotation_rect(&doc), rect_before, "the annotation is not moved by a refused transform");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no object was added");
}

/// The inventory reads at most 10,000 `/Contents` entries. Wrapping adds its opener and closer,
/// so a page with 9,998 entries still becomes a listable 10,000-stream page.
#[test]
fn a_page_at_the_stream_limit_after_wrapping_is_accepted_and_lists() {
    let mut doc = page_with_small_content_streams(9_998);
    crate::editable_objects(&doc, 0).expect("the page is listable before the wrapper");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), 10_000, "the wrapper's two streams are listed beside the page's own");
    let rewritten = streams(&doc, 0);
    assert_eq!(rewritten.first().map(String::as_str), Some("q\n1 0 0 1 10 20 cm\n"));
    assert_eq!(rewritten.last().map(String::as_str), Some("\nQ\n"));
    crate::editable_objects(&doc, 0).expect("the wrapped page at the stream limit still lists");
}

/// One more original stream is still listable on its own, but the wrapper's two would take it
/// past the inventory's stream limit. The transform refuses it before adding anything.
#[test]
fn a_wrapper_that_would_push_the_stream_count_past_the_limit_is_refused() {
    let mut doc = page_with_small_content_streams(9_999);
    crate::editable_objects(&doc, 0).expect("9,999 content streams are still within the inventory limit");
    let entries_before = content_entries(&doc, 0);
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!doc.is_modified());
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "a wrapper past the stream limit is refused: {refused:?}");
    assert!(!doc.is_modified(), "a refused wrapper writes nothing");
    assert_eq!(content_entries(&doc, 0), entries_before, "no wrapper stream was added or replaced");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no object was added");
}

/// The inventory reads at most 100,000 operations across the wrapped page's streams. The wrapper
/// contributes its `q`, `cm` and `Q`, so 99,997 original operations land exactly on the limit.
#[test]
fn a_page_whose_wrapped_operations_reach_the_limit_is_accepted_and_lists() {
    let body = "0 j\n".repeat(99_997);
    let mut doc = single_content_page(&body);
    crate::editable_objects(&doc, 0).expect("the content is within the inventory limit before wrapping");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    assert_eq!(content_entries(&doc, 0).len(), 3, "the wrapper's two streams surround the content");
    crate::editable_objects(&doc, 0).expect("the wrapped page at exactly 100,000 operations still lists");
}

/// 99,998 operations are listable before the transform, but the wrapper's three would make
/// 100,001. It is refused before wrapping, replacing content or recording anything.
#[test]
fn a_wrapper_that_would_push_the_operation_count_past_the_limit_is_refused() {
    let body = "0 j\n".repeat(99_998);
    let mut doc = single_content_page(&body);
    crate::editable_objects(&doc, 0).expect("99,998 operations are within the inventory limit before wrapping");
    let entries_before = content_entries(&doc, 0);
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!doc.is_modified());
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "a wrapper past the operation limit is refused: {refused:?}");
    assert!(!doc.is_modified(), "a refused wrapper writes nothing");
    assert_eq!(content_entries(&doc, 0), entries_before, "no wrapper stream was added or replaced");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no object was added");
}

/// The joined scan can treat an unterminated comment in one stream as swallowing the start of
/// the next, but the inventory counts each stream separately. The wrapper's budget must use that
/// same stream-by-stream count so it does not accept a page that cannot be listed afterwards.
#[test]
fn a_comment_spanning_streams_does_not_hide_operations_from_the_wrapper_limit() {
    let body = "0 j\n".repeat(99_998);
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R 5 0 R] >>".to_vec(),
        b"<< /Length 18 >>\nstream\n% no newline here!\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
    ]);
    crate::editable_objects(&doc, 0).expect("99,998 operations counted per stream are within the inventory limit");
    let entries_before = content_entries(&doc, 0);
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!doc.is_modified());
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "the wrapper's three operations exceed the limit: {refused:?}");
    assert!(!doc.is_modified(), "a refused wrapper writes nothing");
    assert_eq!(content_entries(&doc, 0), entries_before, "no wrapper stream was added or replaced");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no object was added");
}

/// A page can have many unmatched `Q`s without ever saving a state: they are no-ops in the
/// original, and the rewrite deletes them before the wrapper's single `q` is added. If they were
/// padded instead, the wrapper would exceed the inventory's limit; removing them keeps the page
/// accepted and listable, and the text really moves.
#[test]
fn a_page_with_1024_unmatched_qs_is_rewritten_and_listed() {
    let body = format!("{}BT /F1 12 Tf 20 150 Td (Unmatched) Tj ET", "Q ".repeat(1024));
    let mut doc = drawing_page(&body, "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>");
    let before = line_box(&doc, 0, "Unmatched");
    crate::editable_objects(&doc, 0).expect("the unmatched Qs are no-ops and the page lists before the transform");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s.len(), 3);
    assert_eq!(s[0], "q\n1 0 0 1 10 20 cm\n");
    assert_eq!(s[2], "\nQ\n");
    let tokens: Vec<&str> = s[1].split_whitespace().collect();
    assert!(!tokens.contains(&"Q"), "all 1024 unmatched Qs are removed: {:?}", s[1]);
    assert!(tokens.contains(&"BT"), "the rest of the content is kept: {:?}", s[1]);
    assert_moved(line_box(&doc, 0, "Unmatched"), before, [10.0, 20.0], "the text after the removed Qs");
    let objects = crate::editable_objects(&doc, 0).expect("the wrapped page lists after the Qs are removed");
    assert!(
        objects.iter().any(|o| o.target.kind == crate::ObjectKind::Text && o.text.as_deref() == Some("Unmatched")),
        "the text is listable after the rewrite: {objects:?}"
    );
}

/// The same 1024 unmatched `Q`s before a balanced added-item stream: the inventory accepts the
/// page before the transform (the `Q`s never raise the depth until the item saves its state), and
/// after the rewrite the wrapper only adds its own save. The added item stays listed at its moved
/// box and its stream keeps the balanced inside.
#[test]
fn a_page_with_1024_unmatched_qs_and_an_added_item_is_rewritten_and_listed() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("Item", [20.0, 200.0, 120.0, 260.0])).unwrap();
    let prefix = "Q ".repeat(1024);
    let prefix_ref = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(Dict::new(), prefix.as_bytes())));
    let p = pdfcraft_model::pages(&doc).swap_remove(0);
    let mut contents: Vec<Object> = content_entries(&doc, 0).iter().map(|(r, _)| Object::Ref(*r)).collect();
    contents.insert(0, Object::Ref(prefix_ref));
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(contents))).unwrap();
    let before_objects = crate::editable_objects(&doc, 0).expect("the page with unmatched Qs and an added item lists before the transform");
    let before_added = before_objects.iter().find(|o| o.target.kind == crate::ObjectKind::Added).expect("the added item").rect;
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let objects = crate::editable_objects(&doc, 0).expect("the wrapped page with its added item stays listable");
    let added = objects.iter().find(|o| o.target.kind == crate::ObjectKind::Added).expect("the added item is still listed");
    close_to(
        &added.rect,
        &[before_added[0] + 10.0, before_added[1] + 20.0, before_added[2] + 10.0, before_added[3] + 20.0],
        "the added item's box moved with the page",
    );
    let entries = content_entries(&doc, 0);
    let rewritten = String::from_utf8(content_bytes(&doc, entries[1].0)).expect("the rewritten prefix is UTF-8");
    assert!(!rewritten.split_whitespace().any(|t| t == "Q"), "the prefix's unmatched Qs are removed: {rewritten:?}");
}

#[test]
fn a_page_with_nothing_to_wrap_is_left_alone() {
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R >>".to_vec(),
    ]);
    assert!(!doc.is_modified());
    assert!(!transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).unwrap());
    assert!(!doc.is_modified(), "the page has no content, so nothing is written");
}

#[test]
fn the_wrapper_gets_two_streams_of_its_own() {
    let body = ["BT /F1 18 Tf 20 220 Td (One) Tj ET", "BT /F1 18 Tf 20 40 Td (Two) Tj ET"];
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [5 0 R 6 0 R] /Resources << /Font << /F1 4 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", body[0].len(), body[0]).into_bytes(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", body[1].len(), body[1]).into_bytes(),
    ]);
    let before = content_entries(&doc, 0);
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let after = content_entries(&doc, 0);
    assert_eq!(after.len(), before.len() + 2, "{after:?}");
    assert_eq!(&after[1..after.len() - 1], &before[..], "the page's own streams keep their objects and dictionaries");
    let (open, close) = (after[0].0, after[after.len() - 1].0);
    assert!(!before.iter().any(|(r, _)| *r == open || *r == close), "the wrapper's streams are new objects");
}

#[test]
fn a_matrix_that_places_nothing_is_refused() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    for m in [[0.0; 6], [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0, f64::INFINITY, 0.0, 0.0]] {
        assert!(matches!(transform_page_content(&mut doc, 0, m), Err(EditError::Invalid(_))), "{m:?}");
    }
    assert!(!doc.is_modified(), "a refused matrix writes nothing");
}

#[test]
fn a_matrix_the_annotations_would_refuse_is_refused_before_anything_is_written() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    let before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    // `pdfcraft_annot` refuses a component of 1e7 or more: the content must not be wrapped first.
    assert!(matches!(transform_page_content(&mut doc, 0, [1.0e7, 0.0, 0.0, 1.0, 0.0, 0.0]), Err(EditError::Invalid(_))));
    assert!(!doc.is_modified(), "a refused matrix writes nothing");
    assert_eq!(content_entries(&doc, 0), before);
    assert_eq!(streams(&doc, 0), streams_before);
}

#[test]
fn a_transform_the_annotation_layer_cannot_place_writes_nothing() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [20 20 60 60] >>");
    let entries_before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    let rect_before = annotation_rect(&doc);
    assert!(!doc.is_modified());
    // Every component is under 1e7, but the mapped rectangle reaches 10_000_010: the annotation
    // layer refuses it, and the page content must not be wrapped without it.
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 9_999_990.0, 0.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "{refused:?}");
    assert!(!doc.is_modified(), "a refused transform writes neither layer");
    assert_eq!(content_entries(&doc, 0), entries_before);
    assert_eq!(streams(&doc, 0), streams_before);
    assert_eq!(annotation_rect(&doc), rect_before);
    // An ordinary translation of the same page commits both layers.
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    assert_eq!(streams(&doc, 0).len(), streams_before.len() + 2, "the content is wrapped");
    assert!(streams(&doc, 0)[0].starts_with("q\n1 0 0 1 10 20 cm\n"), "{:?}", streams(&doc, 0)[0]);
    assert_eq!(annotation_rect(&doc), [30.0, 40.0, 70.0, 80.0], "the annotation moved with the content");
}

#[test]
fn a_locked_annotation_refuses_the_page_transform_without_moving_the_content() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [20 20 60 60] /F 128 >>");
    let entries_before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    let rect_before = annotation_rect(&doc);
    assert!(!doc.is_modified());
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert!(matches!(refused, Err(EditError::Invalid(ref m)) if m.contains("locked")), "{refused:?}");
    assert!(!doc.is_modified(), "a refused transform writes neither layer");
    assert_eq!(content_entries(&doc, 0), entries_before);
    assert_eq!(streams(&doc, 0), streams_before);
    assert_eq!(annotation_rect(&doc), rect_before);
}

#[test]
fn a_singular_matrix_is_refused_on_a_page_with_an_added_image() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let entries_before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    let params_before = added_parameters(&doc, 0);
    let saved_before = pdfcraft_cos::write_incremental(&doc, &SaveOptions::default()).unwrap();
    assert!(!params_before.contains(b"PCPlacement"));
    // `[1 0 0 0 0 0]` has a zero determinant: its recorded box would have zero height and the
    // placement it writes could not be inverted to regenerate the image.
    let refused = transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "{refused:?}");
    assert_eq!(content_entries(&doc, 0), entries_before, "no wrapper or copy was added");
    assert_eq!(streams(&doc, 0), streams_before, "the item's stream still draws the same bytes");
    assert_eq!(added_parameters(&doc, 0), params_before, "nothing was recorded in /PCAdded");
    assert_eq!(
        pdfcraft_cos::write_incremental(&doc, &SaveOptions::default()).unwrap(),
        saved_before,
        "the refused placement changed no object at all"
    );
    // The same page still accepts an invertible placement, and its item keeps its box.
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), [30.0, 40.0, 70.0, 60.0]);
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"PCPlacement"), [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
}

/// A matrix every annotation accepts can still map an added item's recorded box past the 1e9
/// coordinate bound the mixed-object inventory reads with. The transform refuses the whole page
/// before writing anything, and a smaller placement of the same page succeeds with its item
/// still listed at its moved box.
#[test]
fn a_transform_that_pushes_an_added_box_past_the_inventory_bound_is_refused() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [1000.0, 20.0, 1040.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let mut doc = reopen(&doc);
    let entries_before = content_entries(&doc, 0);
    let streams_before = streams(&doc, 0);
    let params_before = added_parameters(&doc, 0);
    let saved_before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!doc.is_modified());
    // The scale maps the item's right edge to 1_040_000_500 and the translation moves it past
    // 1e9; every matrix component is still under the 1e7 limit the annotations share.
    let refused = transform_page_content(&mut doc, 0, [1_000_000.0, 0.0, 0.0, 1.0, 500.0, 25.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "{refused:?}");
    assert!(!doc.is_modified(), "a refused placement writes nothing");
    assert_eq!(content_entries(&doc, 0), entries_before, "no opener, closer or copied stream was added");
    assert_eq!(streams(&doc, 0), streams_before, "the page's streams are byte-for-byte as they were");
    assert_eq!(added_parameters(&doc, 0), params_before, "nothing was recorded in /PCAdded");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved_before, "no object was added");
    // A placement whose mapped box stays inside the inventory's bound succeeds, and the item is
    // still selectable there.
    assert!(transform_page_content(&mut doc, 0, [1000.0, 0.0, 0.0, 1.0, 500.0, 25.0]).unwrap());
    let doc = reopen(&doc);
    let objects = crate::editable_objects(&doc, 0).expect("a transformed page's objects stay listable");
    let listed = objects.iter().find(|o| o.target.kind == crate::ObjectKind::Added).expect("the added item is still listed");
    close_to(&listed.rect, &[1_000_500.0, 45.0, 1_040_500.0, 65.0], "the listed item at its mapped box");
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[1_000_500.0, 45.0, 1_040_500.0, 65.0], "the recorded mapped box");
}

#[test]
fn a_singular_matrix_still_flattens_a_page_without_added_items() {
    // The stated policy: a page with no added items has no recorded placement to keep invertible,
    // so a singular matrix places its plain content and comments like any other matrix.
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap());
    let doc = reopen(&doc);
    assert!(streams(&doc, 0)[0].starts_with("q\n1 0 0 0 0 0 cm\n"), "{:?}", streams(&doc, 0)[0]);
    assert_eq!(annotation_rect(&doc), [10.0, 0.0, 60.0, 0.0]);
}

#[test]
fn wrapping_a_page_copies_only_the_streams_of_its_added_items() {
    let large = format!("% {}\n0 0 m 1 1 l S\n", "x".repeat(100_000));
    let marked = "q 1 0 0 1 0 0 cm 10 10 30 20 re f Q";
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R 5 0 R 6 0 R 7 0 R] >>".to_vec(),
    ];
    for _ in 0..3 {
        objs.push(format!("<< /Length {} >>\nstream\n{large}\nendstream", large.len()).into_bytes());
    }
    objs.push(
        format!(
            "<< /PCMark /Added /PCAdded << /Kind /Text /Text (Marked) /Size 12 /Rect [10 10 40 30] >> /Length {} >>\nstream\n{marked}\nendstream",
            marked.len()
        )
        .into_bytes(),
    );
    let mut doc = document(objs);
    crate::page_streams::STREAMS_DECODED.with(|n| n.set(0));
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let decoded = crate::page_streams::STREAMS_DECODED.with(|n| n.get());
    assert_eq!(decoded, 1, "only the marked added-item stream takes the copying decode path; plain streams are copied by reference");
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), 6, "opener, three plain streams, the item's copy and closer");
    assert_eq!(entries[1].0, ObjRef::new(4, 0));
    assert_eq!(entries[2].0, ObjRef::new(5, 0));
    assert_eq!(entries[3].0, ObjRef::new(6, 0));
    assert_ne!(entries[4].0, ObjRef::new(7, 0), "the marked stream is copied for this page");
    assert_eq!(entries[4].1.name(b"PCMark"), Some(&b"Added"[..]));
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    assert_eq!(numbers_in(&doc, &params, b"PCPlacement"), [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    assert_eq!(numbers_in(&doc, &params, b"Rect"), [20.0, 30.0, 50.0, 50.0]);
    assert_eq!(content_bytes(&doc, ObjRef::new(4, 0)), large.as_bytes(), "a plain stream is still passed through by reference");
}

#[test]
fn deleting_an_added_item_leaves_the_others_placed_by_the_matrix() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    crate::add_content(&mut doc, 0, &text_item("Two", [20.0, 80.0, 120.0, 140.0])).unwrap();
    let recorded = crate::list_added(&doc).iter().map(|a| a.content.rect()).collect::<Vec<_>>();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    // The item's stream used to hold the matrix's `Q`, so deleting it took the restore with it.
    crate::delete_content(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert!(s[0].starts_with("q\n1 0 0 1 10 20 cm\n"), "the matrix is still opened: {:?}", s[0]);
    assert_eq!(s.last().map(|s| s.trim()), Some("Q"), "and still closed: {s:?}");
    let added = crate::list_added(&doc);
    assert_eq!(added.len(), 1, "the second item is still listed");
    let rect = added[0].content.rect();
    let [x0, y0, x1, y1] = recorded[1];
    for (got, want) in rect.iter().zip([x0 + 10.0, y0 + 20.0, x1 + 10.0, y1 + 20.0]) {
        assert!((got - want).abs() < 1e-6, "{rect:?} is not the moved box of {recorded:?}");
    }
}

#[test]
fn an_added_items_recorded_box_is_moved_with_the_page() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    let before = crate::list_added(&doc)[0].content.rect();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    let after = crate::list_added(&doc)[0].content.rect();
    let expected = [before[0] + 10.0, before[1] + 20.0, before[2] + 10.0, before[3] + 20.0];
    for (got, want) in after.iter().zip(expected) {
        assert!((got - want).abs() < 1e-6, "{after:?} is not the moved box {expected:?}");
    }
    assert_eq!(crate::list_added(&doc)[0].content.rect(), after, "the box survives the save");
}

#[test]
fn a_turn_keeps_an_items_recorded_box_and_records_its_placement() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    let before = crate::list_added(&doc)[0].content.rect();
    // A two-degree turn is not a quarter turn: the box is the axis-aligned box around the turned
    // one, which the item can hold.
    let m = [0.999_39, 0.034_90, -0.034_90, 0.999_39, 0.0, 0.0];
    transform_page_content(&mut doc, 0, m).unwrap();
    let doc = reopen(&doc);
    let added = crate::list_added(&doc);
    assert_eq!(added.len(), 1, "a turn keeps the item editable");
    let corners: Vec<(f64, f64)> = [(before[0], before[1]), (before[2], before[1]), (before[0], before[3]), (before[2], before[3])]
        .iter()
        .map(|&(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]))
        .collect();
    let expected = [
        corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min),
        corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min),
        corners.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max),
        corners.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max),
    ];
    for (got, want) in added[0].content.rect().iter().zip(expected) {
        assert!((got - want).abs() < 1e-6, "{:?} is not the mapped box {expected:?}", added[0].content.rect());
    }
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"PCPlacement"), m, "the wrapper's matrix is recorded for regeneration");
    assert_eq!(streams(&doc, 0).len(), 4, "the item's stream is still drawn exactly once");
}

#[test]
fn a_stream_shared_with_another_page_is_copied_before_it_is_changed() {
    let mut doc = shared_added_pages();
    let shared = ObjRef::new(5, 0);
    let drawing = content_bytes(&doc, shared);
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    // The page that was not transformed keeps the object, its parameters and its drawing.
    let pages = pdfcraft_model::pages(&doc);
    assert_eq!(pages[1].dict.get(b"Contents").and_then(Object::as_ref), Some(shared));
    let params = added_parameters(&doc, 1);
    assert_eq!(numbers_in(&doc, &params, b"Rect"), [10.0, 10.0, 40.0, 30.0]);
    assert!(!params.contains(b"PCPlacement"), "the other page's item is not marked as moved");
    assert_eq!(content_bytes(&doc, shared), drawing);
    // The transformed page draws the same bytes from a stream of its own.
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), 3);
    let copy = entries[1].0;
    assert_ne!(copy, shared, "the page has its own stream object");
    assert_eq!(content_bytes(&doc, copy), drawing);
    let params = added_parameters(&doc, 0);
    assert_eq!(numbers_in(&doc, &params, b"Rect"), [20.0, 30.0, 50.0, 50.0]);
    assert_eq!(numbers_in(&doc, &params, b"PCPlacement"), [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
}

#[test]
fn regenerating_an_item_cancels_its_recorded_placement() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]).unwrap();
    let mut doc = reopen(&doc);
    let placed = crate::list_added(&doc).into_iter().next().expect("the item").content;
    let crate::Content::Text(text) = placed.clone() else { panic!("a text item was added") };
    crate::update_content(&mut doc, 0, 0, &crate::Content::Text(crate::AddedText { text: "Two".into(), ..text })).unwrap();
    let doc = reopen(&doc);
    let added = crate::list_added(&doc);
    assert_eq!(added.len(), 1, "the item is still editable");
    for (got, want) in added[0].content.rect().iter().zip(placed.rect()) {
        assert!((got - want).abs() < 1e-9, "{:?} is not the recorded box {:?}", added[0].content.rect(), placed.rect());
    }
    let s = added_stream(&doc, 0);
    assert_eq!(s.matches(" cm\n").count(), 1, "the stream carries one placement, not two: {s:?}");
    // The page wrapper translates by (36, -36); the stream cancels it, so the fresh drawing lands
    // at the box the item records rather than one translation further on.
    assert!(s.starts_with("q 1 0 0 1 -36 36 cm\n"), "the placement cancels the page wrapper: {s:?}");
    assert_eq!(
        numbers_in(&doc, &added_parameters(&doc, 0), b"PCPlacement"),
        [1.0, 0.0, 0.0, 1.0, 36.0, -36.0],
        "the record stays, so a later edit cancels the same wrapper again"
    );
}

#[test]
fn a_stream_listed_twice_moves_once() {
    let mut doc = repeated_added_page();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    let entries = content_entries(&doc, 0);
    assert_eq!(entries.len(), 4, "the opener, both entries and the closer");
    assert_eq!(entries[1].0, entries[2].0, "the duplicate entry stays, pointing at the one copy");
    assert_ne!(entries[1].0, ObjRef::new(4, 0), "the page has its own copy of the stream");
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), [20.0, 30.0, 50.0, 50.0], "the box moved by one translation, not two");
}

#[test]
fn a_box_is_moved_in_the_unit_it_was_recorded_in() {
    let mut doc = user_unit_added_page();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    // The record stays in its own unit, so a move of 10, 20 user units moves it by that much.
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), [20.0, 30.0, 50.0, 50.0]);
    // The page shows the box at twice those numbers, which is where the drawing is.
    let added = crate::list_added(&doc);
    assert_eq!(added.len(), 1);
    for (got, want) in added[0].content.rect().iter().zip([40.0, 60.0, 100.0, 100.0]) {
        assert!((got - want).abs() < 1e-9, "{:?} is not where the drawing is", added[0].content.rect());
    }
}

#[test]
fn a_translation_moves_the_page_pattern_and_leaves_the_original_pattern_alone() {
    let mut doc = pattern_page();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]).unwrap();
    let doc = reopen(&doc);
    let pages = pdfcraft_model::pages(&doc);
    assert_eq!(pattern_matrix(&doc, &pages[0], b"P1"), [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]);
    let original = Object::Ref(ObjRef::new(7, 0));
    assert_eq!(matrix_of(&doc, &original), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "the pattern object the file had is untouched");
}

#[test]
fn a_pattern_matrix_is_composed_before_the_page_matrix() {
    let mut doc = pattern_page_with("[50 0 0 50 50 50]");
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]).unwrap();
    let doc = reopen(&doc);
    let pages = pdfcraft_model::pages(&doc);
    // A pattern-space point is placed by the pattern's matrix and then by the page's `cm`: the
    // pattern origin (0,0) goes to (50,50), and the page's translation moves it to (86,14), so a
    // matrix composed the other way round, or with the translation unrotated, is caught here.
    assert_eq!(pattern_matrix(&doc, &pages[0], b"P1"), [50.0, 0.0, 0.0, 50.0, 86.0, 14.0]);
}

#[test]
fn a_page_that_shares_its_resources_keeps_its_pattern_where_it_was() {
    let mut doc = pattern_page();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]).unwrap();
    let doc = reopen(&doc);
    let pages = pdfcraft_model::pages(&doc);
    assert_eq!(pattern_matrix(&doc, &pages[1], b"P1"), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "the other page's pattern did not move");
}

/// The mixed inventory must report where an item draws: on a page a transform has placed, the
/// wrapper's matrix is already in the recorded box, so multiplying the page's CTM into it would
/// place the box a second time.
#[test]
fn a_transformed_page_reports_the_box_its_item_records() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    let before = crate::list_added(&doc)[0].content.rect();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    let listed = crate::list_added(&doc)[0].content.rect();
    let moved = [before[0] + 10.0, before[1] + 20.0, before[2] + 10.0, before[3] + 20.0];
    for (got, want) in listed.iter().zip(moved) {
        assert!((got - want).abs() < 1e-6, "{listed:?} is not the box moved by (10, 20)");
    }
    // No `update_content` has cancelled the placement: this is the case the page transform broke.
    assert_eq!(added_object_box(&doc, 0), listed, "the inventory reports the recorded box, not one placed twice");
}

/// A regenerated stream lands at the box the item records, so the inventory still reports that
/// box: the record is not re-interpreted once the wrapper's placement has been cancelled.
#[test]
fn a_regenerated_item_still_reports_the_box_it_records() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]).unwrap();
    let mut doc = reopen(&doc);
    let placed = crate::list_added(&doc)[0].content.rect();
    let crate::Content::Text(text) = crate::list_added(&doc)[0].content.clone() else { panic!("a text item was added") };
    crate::update_content(&mut doc, 0, 0, &crate::Content::Text(crate::AddedText { text: "Two".into(), ..text })).unwrap();
    let doc = reopen(&doc);
    assert_eq!(crate::list_added(&doc)[0].content.rect(), placed, "the fresh stream draws at the recorded box");
    assert_eq!(added_object_box(&doc, 0), placed, "and the inventory reports it");
}

/// An item written while the page was in another unit keeps its box: the record is read in its own
/// unit and only then converted to the user points the inventory reports.
#[test]
fn a_box_written_in_an_older_unit_keeps_its_size_in_the_inventory() {
    let mut doc = user_unit_added_page();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    // The record stays in unit 1, where the page shows it at twice those numbers.
    let listed = crate::list_added(&doc)[0].content.rect();
    assert_eq!(listed, [40.0, 60.0, 100.0, 100.0], "the record in its own unit");
    // The inventory reports user points, so the /UserUnit 2 view halves the display box; dropping
    // the record's unit would halve it twice, giving [10, 15, 25, 25].
    let box_ = added_object_box(&doc, 0);
    for (got, want) in box_.iter().zip([20.0, 30.0, 50.0, 50.0]) {
        assert!((got - want).abs() < 1e-9, "{box_:?} is not the item's user-space box");
    }
}

/// On a turned page the inventory's box is the recorded box read in display space and converted
/// to user space: it stays on the drawing the transform moved, not one transform further on.
#[test]
fn a_transformed_turned_page_keeps_its_items_box_on_its_drawing() {
    let mut doc = added_page();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    let glyphs = |doc: &Document| {
        crate::text::text_lines(doc, 0).expect("the page's text").into_iter().find(|l| l.text.contains("One")).expect("the item's text").rect
    };
    let before = glyphs(&doc);
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    // The page transform is a user-space move, so the glyphs went with it.
    let after = glyphs(&doc);
    for (i, got) in after.iter().enumerate() {
        let by = if i % 2 == 0 { 10.0 } else { 20.0 };
        assert!((got - before[i] - by).abs() < 1e-6, "{after:?} is not {before:?} moved by (10, 20)");
    }
    let expected = recorded_box_in_user_space(&doc, 0);
    let box_ = added_object_box(&doc, 0);
    for (got, want) in box_.iter().zip(expected) {
        assert!((got - want).abs() < 1e-6, "{box_:?} is not the recorded box {expected:?} in user space");
    }
    assert!(
        box_[0] <= after[0] + 0.5 && box_[2] >= after[2] - 0.5 && box_[1] <= after[1] + 0.5 && box_[3] >= after[3] - 0.5,
        "{box_:?} does not hold the drawing {after:?}"
    );
}

/// A transforming page scales the record and the drawing together. A move after it must move both
/// by the display distance the caller asked for: the record is display points, so adding the
/// local (inverse-CTM) delta to it left the record at 45 while the drawing went to 50, and the
/// next `update_content` redrew from the wrong box.
#[test]
fn moving_an_item_of_a_scaled_page_moves_its_record_by_the_display_distance() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 20.0, 120.0, 60.0])).unwrap();
    transform_page_content(&mut doc, 0, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let placed = numbers_in(&doc, &added_parameters(&doc, 0), b"Rect");
    assert!((placed[0] - 40.0).abs() < 1e-9, "the page transform doubled the record: {placed:?}");
    let record = crate::list_added(&doc)[0].content.rect();
    let drawn = line_box(&doc, 0, "One");
    // The item draws where its record says before the move, so the move starts from one box.
    assert!(
        placed[0] <= drawn[0] + 0.01 && placed[2] >= drawn[2] - 0.01 && placed[1] <= drawn[1] + 0.01 && placed[3] >= drawn[3] - 0.01,
        "the record {placed:?} does not hold the drawing {drawn:?}"
    );
    let target = added_target(&doc, 0);
    crate::move_objects(&mut doc, 0, &[target], [10.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    // The record is display points, so it takes the 10 the caller asked for, not 10/2.
    let rect = numbers_in(&doc, &added_parameters(&doc, 0), b"Rect");
    assert!((rect[0] - 50.0).abs() < 1e-9, "the record must take the display delta, not the inverse-CTM one: {rect:?}");
    assert_moved(crate::list_added(&doc)[0].content.rect(), record, [10.0, 0.0], "the recorded box");
    // The drawing moved by the same 10, and the inventory reports the box it is on.
    assert_moved(line_box(&doc, 0, "One"), drawn, [10.0, 0.0], "the drawing");
    assert_moved(added_object_box(&doc, 0), record, [10.0, 0.0], "the inventory's box");
    // A later redraw starts from the record, so the item keeps its place and its text.
    let content = crate::list_added(&doc)[0].content.clone();
    crate::update_content(&mut doc, 0, 0, &content).unwrap();
    let doc = reopen(&doc);
    let rect = numbers_in(&doc, &added_parameters(&doc, 0), b"Rect");
    assert!((rect[0] - 50.0).abs() < 1e-9, "the redrawn record is still where the item draws: {rect:?}");
    // The redraw lays the text out in the box it records, which keeps one line's height, so only
    // the horizontal position stays comparable: it is the drawing's 50, not the record's old 45.
    let line = line_box(&doc, 0, "One");
    assert!((line[0] - drawn[0] - 10.0).abs() < 1e-6, "the redrawn item is 10 right of where it was: {line:?}");
    assert!((rect[2] - rect[0] - 200.0).abs() < 1e-9, "the redrawn box keeps its width: {rect:?}");
    let crate::Content::Text(text) = crate::list_added(&doc)[0].content.clone() else { panic!("a text item was added") };
    assert_eq!(text.text, "One", "the text survives the move and the redraw");
}

/// A page moved without scaling has no inverse-CTM delta to confuse with the display one, so the
/// old local delta and the display one are the same move: the record and the drawing still agree.
#[test]
fn a_translation_only_page_moves_an_item_by_the_same_delta_on_both_paths() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 260.0])).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let mut doc = reopen(&doc);
    let record = crate::list_added(&doc)[0].content.rect();
    let drawn = line_box(&doc, 0, "One");
    let target = added_target(&doc, 0);
    crate::move_objects(&mut doc, 0, &[target], [5.0, -5.0]).unwrap();
    let doc = reopen(&doc);
    assert_moved(crate::list_added(&doc)[0].content.rect(), record, [5.0, -5.0], "the recorded box");
    assert_moved(line_box(&doc, 0, "One"), drawn, [5.0, -5.0], "the drawing");
    assert_moved(added_object_box(&doc, 0), record, [5.0, -5.0], "the inventory's box");
}

/// A page in units of two points whose item was recorded in units of one: a move of ten display
/// points is five user units, and the record moves by five in its own unit while the box the page
/// shows moves by ten.
#[test]
fn moving_an_item_recorded_in_an_older_unit_by_ten_display_points_moves_its_record_by_five() {
    let mut doc = user_unit_added_page();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
    let mut doc = reopen(&doc);
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), [20.0, 30.0, 50.0, 50.0]);
    let shown = crate::list_added(&doc)[0].content.rect();
    // One display point is half a user unit on this page: ten display points are five user units.
    let target = added_target(&doc, 0);
    crate::move_objects(&mut doc, 0, &[target], [5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    assert_eq!(
        numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"),
        [25.0, 30.0, 55.0, 50.0],
        "the record keeps its own unit, so ten display points are five there"
    );
    assert_moved(crate::list_added(&doc)[0].content.rect(), shown, [10.0, 0.0], "the displayed box");
    // The drawing moved the same ten display points: the stream's `cm` took five user units.
    let ops = pdfcraft_content::parse(added_stream(&doc, 0).as_bytes()).ops;
    let cm = ops.iter().find(|op| op.is("cm")).and_then(|op| op.nums::<6>()).expect("the item's placement");
    assert!((cm[4] - 5.0).abs() < 1e-9, "the drawing must move by the requested display distance: {cm:?}");
}

/// The `cm` operands of an item's decoded stream, in drawing order.
fn stream_cms(s: &str) -> Vec<[f64; 6]> {
    pdfcraft_content::parse(s.as_bytes()).ops.iter().filter(|op| op.is("cm")).map(|op| op.nums::<6>().expect("a cm has six operands")).collect()
}

/// A one-by-one gray image in `doc`, as an item positioned at `rect`.
fn image_item(doc: &mut Document, rect: [f64; 4]) -> crate::Content {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"Width".to_vec(), Object::Int(1));
    d.set(b"Height".to_vec(), Object::Int(1));
    d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    let image = doc.add(Object::Stream(pdfcraft_cos::Stream::from_raw(d, vec![128])));
    crate::Content::Image(crate::AddedImage::new(rect, image))
}

fn close_to(got: &[f64], want: &[f64], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: {got:?} vs {want:?}");
    for (got, want) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-6, "{what}: {got:?} is not {want:?}");
    }
}

/// CodeRabbit finding: a regenerated image under a quarter-turn page placement must keep the
/// turn. Cancelling the whole placement drew it upright in the mapped box.
#[test]
fn replacing_an_image_under_a_quarter_turn_keeps_the_turn() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let original = stream_cms(&added_stream(&doc, 0));
    let original_image = *original.last().expect("the image's own cm");
    let turn = [0.0, 1.0, -1.0, 0.0, 200.0, 0.0];
    transform_page_content(&mut doc, 0, turn).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    close_to(&old.rect, &[160.0, 20.0, 180.0, 60.0], "the mapped box");
    let rotated = crate::Content::Image(crate::AddedImage { image: old.image, ..old.clone() });
    // A same-kind edit through `update_content` is what ReplaceImage does with a new XObject.
    crate::update_content(&mut doc, 0, 0, &rotated).unwrap();
    let doc = reopen(&doc);
    let added = crate::list_added(&doc);
    assert_eq!(added.len(), 1);
    let crate::Content::Image(ai) = &added[0].content else { panic!("an image item") };
    assert_eq!(ai.rotation, 0, "the record still turns the picture through its placement");
    close_to(&ai.rect, &[160.0, 20.0, 180.0, 60.0], "the record's box");
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[160.0, 20.0, 180.0, 60.0], "stored /Rect");
    let placement: [f64; 6] = numbers_in(&doc, &params, b"PCPlacement").try_into().expect("six numbers");
    assert_eq!(placement, turn, "the wrapper stays recorded");
    let cms = stream_cms(&added_stream(&doc, 0));
    let leading = cms[0];
    let image = *cms.last().expect("the image's own cm");
    // The stream keeps the item's display basis and the image's original box matrix; the page
    // wrapper supplies the turn, so the effective linear part is the turn composed with the
    // original image matrix.
    assert_eq!(leading, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "the stream stays in the item's display basis");
    let effective = crate::transform::followed(image, placement);
    let expected = crate::transform::followed(original_image, turn);
    close_to(&effective, &expected, "the effective image matrix");
    let corners = pdfcraft_content::Matrix(effective).bbox([0.0, 0.0, 1.0, 1.0]);
    close_to(&corners, &ai.rect, "the drawn box");
    let cell = crate::transform::followed(leading, placement);
    assert_eq!([cell[0], cell[1], cell[2], cell[3]], [0.0, 1.0, -1.0, 0.0], "the effective linear part is the quarter turn");
}

/// A shear is not representable by the record's box either, but the regenerated picture keeps
/// the sheared drawing through the retained basis and fills the recorded box.
#[test]
fn replacing_a_sheared_image_keeps_the_shear_and_its_box() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let original_image = *stream_cms(&added_stream(&doc, 0)).last().expect("the image's own cm");
    let shear = [1.0, 0.0, 0.5, 1.0, 0.0, 0.0];
    transform_page_content(&mut doc, 0, shear).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    close_to(&old.rect, &[30.0, 20.0, 80.0, 40.0], "the sheared box");
    crate::update_content(&mut doc, 0, 0, &crate::Content::Image(old.clone())).unwrap();
    let doc = reopen(&doc);
    let added = crate::list_added(&doc);
    let crate::Content::Image(ai) = &added[0].content else { panic!("an image item") };
    close_to(&ai.rect, &[30.0, 20.0, 80.0, 40.0], "the recorded box after regeneration");
    let cms = stream_cms(&added_stream(&doc, 0));
    let effective = crate::transform::followed(*cms.last().expect("the image's cm"), shear);
    let expected = crate::transform::followed(original_image, shear);
    close_to(&effective, &expected, "the effective sheared image matrix");
    assert_ne!(effective[2], 0.0, "the picture is still sheared");
    let drawn = pdfcraft_content::Matrix(effective).bbox([0.0, 0.0, 1.0, 1.0]);
    close_to(&drawn, &[30.0, 20.0, 80.0, 40.0], "the drawn box fills the record");
}

/// CodeRabbit finding: a regenerated 12 pt text item under a scale of two must draw at 24 pt,
/// not lose the scale with the cancelled placement.
#[test]
fn restyling_text_under_a_scale_draws_it_through_the_scale() {
    let mut doc = added_page();
    let text = crate::Content::Text(crate::AddedText { rect: [20.0, 200.0, 120.0, 230.0], text: "One".into(), size: 12.0, ..Default::default() });
    crate::add_content(&mut doc, 0, &text).unwrap();
    let before = crate::list_added(&doc)[0].content.rect();
    let scaled = before.map(|v| v * 2.0);
    let scale = [2.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    transform_page_content(&mut doc, 0, scale).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Text(old) = crate::list_added(&doc)[0].content.clone() else { panic!("a text item") };
    close_to(&old.rect, &scaled, "the scaled box");
    assert_eq!(old.size, 12.0, "the record keeps the size the edit gave");
    let restyled = crate::Content::Text(crate::AddedText { text: "Two".into(), ..old.clone() });
    crate::update_content(&mut doc, 0, 0, &restyled).unwrap();
    let doc = reopen(&doc);
    let added = crate::list_added(&doc);
    let crate::Content::Text(t) = &added[0].content else { panic!("a text item") };
    assert_eq!(t.text, "Two", "the restyle was applied");
    assert_eq!(t.size, 12.0, "the record still holds the size the edit gave");
    close_to(&t.rect, &scaled, "the recorded box");
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &scaled, "stored /Rect");
    let placement: [f64; 6] = numbers_in(&doc, &params, b"PCPlacement").try_into().expect("six numbers");
    assert_eq!(placement, scale);
    let cms = stream_cms(&added_stream(&doc, 0));
    assert_eq!(cms[0], [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "the stream stays in the item's display basis");
    let ops = pdfcraft_content::parse(added_stream(&doc, 0).as_bytes()).ops;
    let size = ops.iter().find(|op| op.is("Tf")).and_then(|op| op.num(1)).expect("the text's Tf size");
    let effective = crate::transform::followed(cms[0], placement);
    let drawn_scale = (effective[0] * effective[3] - effective[1] * effective[2]).abs().sqrt();
    assert!((size * drawn_scale - 24.0).abs() < 1e-6, "the drawn size is {size} * {drawn_scale}, not 24");
    // The glyphs still lie inside the recorded box.
    let line = line_box(&doc, 0, "Two");
    assert!(
        t.rect[0] <= line[0] + 1e-6 && t.rect[2] >= line[2] - 1e-6 && t.rect[1] <= line[1] + 1e-6 && t.rect[3] >= line[3] - 1e-6,
        "the drawing {line:?} is not in the record {:?}",
        t.rect
    );
}

/// A placement whose affine part cannot be inverted cannot carry a fresh edit through its basis:
/// refuse it and leave the document exactly as it was.
#[test]
fn a_regeneration_through_a_singular_placement_is_refused_without_changing_the_document() {
    let body = "q 1 0 0 1 0 0 cm BT /F1 12 Tf 10 20 Td (Old) Tj ET Q";
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 4 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!(
            "<< /PCMark /Added /PCAdded << /Kind /Text /Text (Old) /Size 12 /Rect [10 10 40 30] /DrawBasis [1 0 0 1 0 0] /PCPlacement [1 0 1 0 0 0] >> /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        )
        .into_bytes(),
    ]);
    let before_entries = content_entries(&doc, 0);
    let before_params = added_parameters(&doc, 0);
    let before_stream = added_stream(&doc, 0);
    assert!(!doc.is_modified());
    let fresh = crate::Content::Text(crate::AddedText { rect: [10.0, 10.0, 40.0, 30.0], text: "New".into(), size: 12.0, ..Default::default() });
    let refused = crate::update_content(&mut doc, 0, 0, &fresh);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "{refused:?}");
    assert!(!doc.is_modified(), "a refused regeneration writes nothing");
    assert_eq!(content_entries(&doc, 0), before_entries);
    assert_eq!(added_parameters(&doc, 0), before_params);
    assert_eq!(added_stream(&doc, 0), before_stream);
}

/// CodeRabbit finding: after a page is turned since its item was added, the record is in the
/// item's recorded view, not the page's current view. A later page translation must move it in
/// that view, so the stored and reported boxes stay on the drawing.
#[test]
fn a_placed_item_from_a_recorded_basis_moves_in_that_basis() {
    let mut doc = added_page();
    let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &image).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[25.0, 20.0, 65.0, 40.0], "the stored box in its recorded view");
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the reported box in user space");
    let view = pdfcraft_model::pages(&doc)[0].view_matrix(&doc);
    let drawn = pdfcraft_content::Matrix([1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).bbox([20.0, 20.0, 60.0, 40.0]);
    close_to(&drawn, &[25.0, 20.0, 65.0, 40.0], "the user-space box the drawing occupies");
    let shown = crate::list_added(&doc)[0].content.rect();
    let displayed = pdfcraft_content::Matrix(view).invert().expect("the view inverts").bbox(drawn);
    close_to(&shown, &displayed, "the box listed as the turned page shows it");
    assert_eq!(numbers_in(&doc, &params, b"DrawBasis"), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    assert_eq!(numbers_in(&doc, &params, b"PCPlacement"), [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]);
    // A later byte-preserving move is a user-space vector; the box is in the recorded view, so
    // the move has to be read in that view rather than in the page's current one.
    let target = added_target(&doc, 0);
    let mut doc = doc;
    crate::move_objects(&mut doc, 0, &[target], [5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[30.0, 20.0, 70.0, 40.0], "the moved box in the recorded view");
    close_to(&added_object_box(&doc, 0), &[30.0, 20.0, 70.0, 40.0], "the moved box reported in user space");
}

/// `/MoveOrigin` and `/DrawBasis` are both the item's recorded view. An item written before those
/// keys were recorded reads the view from its stream's leading `cm`, which still describes the
/// frame its box was written in after the page is turned.
#[test]
fn a_basis_recorded_by_a_move_or_by_write_is_used_for_the_box() {
    for (key, basis) in [(b"MoveOrigin".as_slice(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), (b"DrawBasis".as_slice(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0])] {
        let mut doc = added_page();
        let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
        crate::add_content(&mut doc, 0, &image).unwrap();
        let page = pdfcraft_model::pages(&doc)[0].obj;
        doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
        // Keep only the key under test at `basis`.
        let item = crate::list_added(&doc)[0].obj;
        let Object::Stream(s) = &*doc.get(item) else { panic!("a stream") };
        let mut dict = s.dict.clone();
        let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
        params.remove(b"MoveOrigin");
        params.remove(b"DrawBasis");
        params.set(key.to_vec(), Object::Array(basis.map(Object::Real).to_vec()));
        dict.set(b"PCAdded".to_vec(), Object::Dict(params));
        doc.set(item, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
        transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
        let doc = reopen(&doc);
        close_to(
            &numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"),
            &[25.0, 20.0, 65.0, 40.0],
            &format!("the box recorded through {}", String::from_utf8_lossy(key)),
        );
    }
    // Neither key: the stream's leading `cm` (identity, as it was drawn upright) is the basis, so
    // the user-space translation still moves the record by its own (5, 0) after the page turns.
    let mut doc = added_page();
    let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &image).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    let item = crate::list_added(&doc)[0].obj;
    let Object::Stream(s) = &*doc.get(item) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    params.remove(b"MoveOrigin");
    params.remove(b"DrawBasis");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(item, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[25.0, 20.0, 65.0, 40.0], "the box moved in its recorded view");
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the reported box in user space");
}

/// CodeRabbit finding: an added item written before `/DrawBasis` existed has no recorded view in
/// its metadata. After the page is turned, its stream's leading `cm` still tells the frame its box
/// was written in, so a page translation and a later move keep its record on the drawing.
#[test]
fn a_legacy_item_uses_its_stream_basis_after_the_page_is_turned() {
    let mut doc = added_page();
    let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &image).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    let item = crate::list_added(&doc)[0].obj;
    let Object::Stream(s) = &*doc.get(item) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    params.remove(b"MoveOrigin");
    params.remove(b"DrawBasis");
    params.remove(b"SourceRect");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(item, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[25.0, 20.0, 65.0, 40.0], "the stored box");
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the reported box in user space");
    let target = added_target(&doc, 0);
    crate::move_objects(&mut doc, 0, &[target], [3.0, 4.0]).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[28.0, 24.0, 68.0, 44.0], "the moved stored box");
    close_to(&added_object_box(&doc, 0), &[28.0, 24.0, 68.0, 44.0], "the moved reported box");
}

/// An item already placed by one transform maps its record in its recorded view again, and the
/// new wrapper composes after the existing placement.
#[test]
fn a_placed_item_from_a_recorded_basis_composes_another_transform() {
    let mut doc = added_page();
    let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &image).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    let first = [1.0, 0.0, 0.0, 1.0, 5.0, 0.0];
    let second = [1.0, 0.0, 0.0, 1.0, 0.0, 3.0];
    transform_page_content(&mut doc, 0, first).unwrap();
    transform_page_content(&mut doc, 0, second).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[25.0, 23.0, 65.0, 43.0], "the twice moved box");
    close_to(&numbers_in(&doc, &params, b"PCPlacement"), &crate::transform::followed(first, second), "the wrapper placements composed in order");
    close_to(&added_object_box(&doc, 0), &[25.0, 23.0, 65.0, 43.0], "the reported user-space box");
}

/// Two invertible shears can compose to a matrix whose determinant is zero in f64. Once the item
/// records the first shear, applying it again would leave a placement later edits cannot invert.
/// The second transform refuses before writing and leaves the first placement and box intact.
#[test]
fn a_second_transform_with_a_singular_composed_placement_is_refused() {
    let mut doc = added_page();
    let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &image).unwrap();
    let near_singular = [1.0, 1.0, 1.0, 1.00000001, 0.0, 0.0];
    assert!(transform_page_content(&mut doc, 0, near_singular).unwrap());
    let mut doc = reopen(&doc);
    let before_entries = content_entries(&doc, 0);
    let before_params = added_parameters(&doc, 0);
    let before_placement = numbers_in(&doc, &before_params, b"PCPlacement");
    let before_rect = numbers_in(&doc, &before_params, b"Rect");
    close_to(&before_placement, &near_singular, "the placement recorded by the first transform");
    let before_box = added_object_box(&doc, 0);
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!doc.is_modified());
    let refused = transform_page_content(&mut doc, 0, near_singular);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "a singular composed placement is refused: {refused:?}");
    assert!(!doc.is_modified(), "a refused composed placement writes nothing");
    assert_eq!(content_entries(&doc, 0), before_entries, "no wrapper or copied stream was added");
    let after_params = added_parameters(&doc, 0);
    assert_eq!(after_params, before_params, "the recorded parameters are unchanged");
    assert_eq!(numbers_in(&doc, &after_params, b"PCPlacement"), before_placement, "the previous placement is intact");
    assert_eq!(numbers_in(&doc, &after_params, b"Rect"), before_rect, "the previous box is intact");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no object was added");
    assert_eq!(added_object_box(&doc, 0), before_box, "the item is still listed at its previous box");
}

/// An ordinary shear composed with itself stays invertible, so repeated transforms still succeed
/// and the recorded placement picks up the second shear.
#[test]
fn an_ordinary_repeated_shear_evolves_the_recorded_placement() {
    let mut doc = added_page();
    let image = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &image).unwrap();
    let shear = [1.0, 0.1, 0.0, 1.0, 0.0, 0.0];
    assert!(transform_page_content(&mut doc, 0, shear).unwrap());
    assert!(transform_page_content(&mut doc, 0, shear).unwrap());
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    let placement = numbers_in(&doc, &params, b"PCPlacement");
    close_to(&placement, &[1.0, 0.2, 0.0, 1.0, 0.0, 0.0], "the two shears composed in order");
    assert_ne!(placement, shear, "the placement evolved with the second transform");
    close_to(&numbers_in(&doc, &params, b"Rect"), &[20.0, 24.0, 60.0, 52.0], "the twice sheared box");
    close_to(&added_object_box(&doc, 0), &[20.0, 24.0, 60.0, 52.0], "the listed item after both shears");
}

/// A translation-only placement keeps cancelling in the stream exactly as before.
#[test]
fn a_translation_only_regeneration_keeps_the_cancelling_matrix() {
    let mut doc = added_page();
    crate::add_content(&mut doc, 0, &text_item("One", [20.0, 200.0, 120.0, 230.0])).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Text(old) = crate::list_added(&doc)[0].content.clone() else { panic!("a text item") };
    let restyled = crate::Content::Text(crate::AddedText { text: "Two".into(), ..old });
    crate::update_content(&mut doc, 0, 0, &restyled).unwrap();
    let doc = reopen(&doc);
    assert!(added_stream(&doc, 0).starts_with("q 1 0 0 1 -36 36 cm\n"), "the translation is cancelled in the stream");
    assert_eq!(numbers_in(&doc, &added_parameters(&doc, 0), b"PCPlacement"), [1.0, 0.0, 0.0, 1.0, 36.0, -36.0]);
    // Moving the regenerated item afterwards keeps its record in the same view: the stream's
    // cancelled origin is `/MoveOrigin`, but the record is still in `/DrawBasis`'s view.
    let record = crate::list_added(&doc)[0].content.rect();
    let drawn = line_box(&doc, 0, "Two");
    let target = added_target(&doc, 0);
    let mut doc = doc;
    crate::move_objects(&mut doc, 0, &[target], [5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    assert_moved(crate::list_added(&doc)[0].content.rect(), record, [5.0, 0.0], "the record after a move");
    assert_moved(line_box(&doc, 0, "Two"), drawn, [5.0, 0.0], "the drawing after a move");
    assert_moved(added_object_box(&doc, 0), record, [5.0, 0.0], "the reported box after a move");
}

/// CodeRabbit finding: a placed record keeps the frame it was drawn in when the page's
/// `/UserUnit` and `/Rotate` both change. The box and the drawing stay at the same user-space
/// place, and a later page transform still moves the record in that recorded frame.
#[test]
fn a_placed_item_keeps_its_recorded_frame_when_unit_and_rotation_both_change() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| {
        d.set(b"UserUnit".to_vec(), Object::Real(2.0));
        d.set(b"Rotate".to_vec(), Object::Int(90));
    })
    .unwrap();
    let mut doc = reopen(&doc);
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the reported user-space box");
    let view = pdfcraft_model::pages(&doc)[0].view_matrix(&doc);
    let shown = pdfcraft_content::Matrix(view).invert().expect("the view inverts").bbox([25.0, 20.0, 65.0, 40.0]);
    close_to(&crate::list_added(&doc)[0].content.rect(), &shown, "the box shown on the current page");
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 0.0, 5.0]).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    assert_eq!(numbers_in(&doc, &params, b"DrawBasis"), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "the recorded frame stays");
    close_to(&numbers_in(&doc, &params, b"Rect"), &[25.0, 25.0, 65.0, 45.0], "the record moved in its frame");
    close_to(&added_object_box(&doc, 0), &[25.0, 25.0, 65.0, 45.0], "the reported box after the transform");
}

/// A unit-only change keeps the placed box in the same user-space place, and regenerating the
/// item applies the unit ratio once: the displayed box is still the old display box scaled to the
/// new point size, not doubled twice.
#[test]
fn a_unit_only_change_keeps_a_placed_box_consistent_through_a_redraw() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"UserUnit".to_vec(), Object::Real(2.0))).unwrap();
    let mut doc = reopen(&doc);
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the reported box after the unit change");
    let listed = crate::list_added(&doc)[0].content.clone();
    close_to(&listed.rect(), &[50.0, 40.0, 130.0, 80.0], "the box shown at the new unit");
    crate::update_content(&mut doc, 0, 0, &listed).unwrap();
    let doc = reopen(&doc);
    close_to(&crate::list_added(&doc)[0].content.rect(), &[50.0, 40.0, 130.0, 80.0], "the redrawn box shown at the new unit");
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the redrawn reported box");
}

/// A rotation-only change is unchanged from before: the recorded upright frame still maps the
/// user-space box the drawing occupies.
#[test]
fn a_rotation_only_change_keeps_a_placed_item_box() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    let doc = reopen(&doc);
    close_to(&added_object_box(&doc, 0), &[25.0, 20.0, 65.0, 40.0], "the reported box after the turn");
    let view = pdfcraft_model::pages(&doc)[0].view_matrix(&doc);
    let shown = pdfcraft_content::Matrix(view).invert().expect("the view inverts").bbox([25.0, 20.0, 65.0, 40.0]);
    close_to(&crate::list_added(&doc)[0].content.rect(), &shown, "the box shown on the turned page");
}

/// CodeRabbit finding: under a 45° placement the placed bounding box does not determine the
/// image's own width and height. Replacing the picture with the listed box unchanged reuses the
/// pre-placement source box and keeps the picture's effective size, instead of drawing from the
/// 60×60 inverse bounding box.
#[test]
fn replacing_an_image_under_a_45_degree_placement_keeps_its_source_size() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let original_image = *stream_cms(&added_stream(&doc, 0)).last().expect("the image's own cm");
    let turn = [1.0, 1.0, -1.0, 1.0, 100.0, 0.0];
    transform_page_content(&mut doc, 0, turn).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    close_to(&old.rect, &[80.0, 40.0, 140.0, 100.0], "the placed box");
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the recorded source box");
    crate::update_content(&mut doc, 0, 0, &crate::Content::Image(old.clone())).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[80.0, 40.0, 140.0, 100.0], "the stored box after the replacement");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the source box survives the replacement");
    let crate::Content::Image(ai) = &crate::list_added(&doc)[0].content else { panic!("an image item") };
    close_to(&ai.rect, &[80.0, 40.0, 140.0, 100.0], "the listed box after the replacement");
    let cms = stream_cms(&added_stream(&doc, 0));
    close_to(&cms.last().copied().expect("the image's own cm"), &original_image, "the image still draws its own 40×20 source box");
}

/// A resize under the same 45° placement still changes the box to the size the caller asked
/// for; only the unchanged-geometry case reuses the source box.
#[test]
fn resizing_an_image_under_a_45_degree_placement_changes_the_box() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let turn = [1.0, 1.0, -1.0, 1.0, 100.0, 0.0];
    transform_page_content(&mut doc, 0, turn).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    let resized = crate::Content::Image(crate::AddedImage { rect: [65.0, 25.0, 155.0, 115.0], ..old.clone() });
    crate::update_content(&mut doc, 0, 0, &resized).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[65.0, 25.0, 155.0, 115.0], "the stored resized box");
    // The 45° system is singular but consistent for this square box: the source keeps its 2:1
    // aspect and grows so that width + height is the requested side.
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[10.0, 15.0, 70.0, 45.0], "the new source box");
    let crate::Content::Image(ai) = &crate::list_added(&doc)[0].content else { panic!("an image item") };
    close_to(&ai.rect, &[65.0, 25.0, 155.0, 115.0], "the listed resized box");
    let placement: [f64; 6] = numbers_in(&doc, &params, b"PCPlacement").try_into().expect("six numbers");
    let cms = stream_cms(&added_stream(&doc, 0));
    let effective = crate::transform::followed(*cms.last().expect("the image's cm"), placement);
    let drawn = pdfcraft_content::Matrix(effective).bbox([0.0, 0.0, 1.0, 1.0]);
    close_to(&drawn, &[65.0, 25.0, 155.0, 115.0], "the drawn resized box");
}

/// A resize whose solved source box lies outside the bound `source_rect` reads back used to be
/// stored, then discarded by the next unchanged replacement, which enlarged the picture from its
/// inverse bounding box. The regeneration is refused before writing anything instead, and an
/// unchanged replacement afterwards keeps both the box and the readable source box in step.
#[test]
fn a_regeneration_whose_source_box_exceeds_the_reader_bound_is_refused() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let tiny = [1e-8, 1e-8, -1e-8, 1e-8, 0.0, 0.0];
    transform_page_content(&mut doc, 0, tiny).unwrap();
    let mut doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the source box the transform recorded");
    assert_eq!(crate::added::source_rect(&doc, &params), Some([20.0, 20.0, 60.0, 40.0]));
    let before_rect = numbers_in(&doc, &params, b"Rect");
    let before_params = params.clone();
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    // Solving this displayed box through the tiny placement gives a source of about
    // [3e9, -1e9, 7e9, 1e9], past the 1e9 bound `source_rect` accepts.
    let resized = crate::Content::Image(crate::AddedImage { rect: [20.0, 20.0, 80.0, 80.0], ..old.clone() });
    let refused = crate::update_content(&mut doc, 0, 0, &resized);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "the oversized source box is refused: {refused:?}");
    assert!(!doc.is_modified(), "a refused regeneration writes nothing");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "no staged drawing or font was kept");
    assert_eq!(added_parameters(&doc, 0), before_params, "the stored record is unchanged");
    assert_eq!(
        crate::added::source_rect(&doc, &added_parameters(&doc, 0)),
        Some([20.0, 20.0, 60.0, 40.0]),
        "the readable source box is still the one that was recorded"
    );
    // Replacing the picture with its listed box unchanged draws from the same source, so neither
    // the displayed box nor the source box grows, and the stored source still reads back.
    let listed = crate::list_added(&doc)[0].content.clone();
    crate::update_content(&mut doc, 0, 0, &listed).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &before_rect, "the unchanged replacement keeps its box");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the source box stays readable");
    assert_eq!(crate::added::source_rect(&doc, &params), Some([20.0, 20.0, 60.0, 40.0]));
    let crate::Content::Image(kept) = &crate::list_added(&doc)[0].content else { panic!("an image item") };
    close_to(&kept.rect, &before_rect, "the listed box did not become the inverse bounding box");
}

/// After a page is scaled by two, a resize can solve a source box inside the source bound while
/// the `/Rect` regenerated from it has a right edge past the inventory's 1e9 coordinate bound.
/// The regeneration is refused before committing the staged drawing, leaving the original rect,
/// source and listing intact.
#[test]
fn a_regeneration_whose_rect_exceeds_the_inventory_bound_is_refused() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [2.0, 0.0, 0.0, 1.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    let before_rect = numbers_in(&doc, &params, b"Rect");
    let before_source = numbers_in(&doc, &params, b"SourceRect");
    let before_params = params.clone();
    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!doc.is_modified());
    crate::editable_objects(&doc, 0).expect("the scaled page lists before the oversized edit");
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    // The source for this displayed box is half as wide and stays inside the source bound; the
    // `/Rect` the writer would record from it has a right edge past 1e9.
    let resized = crate::Content::Image(crate::AddedImage { rect: [20.0, 40.0, 1_200_000_000.0, 80.0], ..old.clone() });
    let refused = crate::update_content(&mut doc, 0, 0, &resized);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "the out-of-range regenerated rect is refused: {refused:?}");
    assert!(!doc.is_modified(), "a refused regeneration writes nothing");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), saved, "the staged drawing and resources are discarded");
    let after = added_parameters(&doc, 0);
    assert_eq!(after, before_params, "the stored record is unchanged");
    assert_eq!(numbers_in(&doc, &after, b"Rect"), before_rect, "the original rect stays intact");
    assert_eq!(numbers_in(&doc, &after, b"SourceRect"), before_source, "the original source stays intact");
    assert!(
        crate::editable_objects(&doc, 0).expect("the page is still listable").iter().any(|o| o.target.kind == crate::ObjectKind::Added),
        "the item is still listed at its original box"
    );
}

/// An ordinary resize under a scale still solves and stores its source box normally, and what is
/// stored is what `source_rect` reads back.
#[test]
fn an_ordinary_resize_stores_its_source_box() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    let resized = crate::Content::Image(crate::AddedImage { rect: [60.0, 60.0, 180.0, 120.0], ..old.clone() });
    crate::update_content(&mut doc, 0, 0, &resized).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[60.0, 60.0, 180.0, 120.0], "the resized displayed box");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[30.0, 30.0, 90.0, 60.0], "the solved source box is stored");
    assert_eq!(crate::added::source_rect(&doc, &params), Some([30.0, 30.0, 90.0, 60.0]), "the reader reads the stored source back");
}

/// CodeRabbit finding: a shear and its undo must restore the item's own box instead of keeping
/// the axis-aligned bounds the first edit grew it to. The composed placement is the identity and
/// the picture is back at its original place, so the stored box is too.
#[test]
fn a_shear_and_its_undo_restore_the_items_source_box() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 1.0, 1.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[40.0, 20.0, 100.0, 40.0], "the sheared box");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the source box after the shear");
    transform_page_content(&mut doc, 0, [1.0, 0.0, -1.0, 1.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[20.0, 20.0, 60.0, 40.0], "the restored box");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the source box after the undo");
    close_to(&numbers_in(&doc, &params, b"PCPlacement"), &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "the composed placement is the identity");
    close_to(&added_object_box(&doc, 0), &[20.0, 20.0, 60.0, 40.0], "the reported box after the undo");
    let crate::Content::Image(old) = crate::list_added(&doc)[0].content.clone() else { panic!("an image item") };
    crate::update_content(&mut doc, 0, 0, &crate::Content::Image(old)).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[20.0, 20.0, 60.0, 40.0], "the box after a redraw at the identity");
}

/// A placed item from a file written before `/SourceRect` existed still transforms: its source box
/// is recovered from its recorded box and previous placement, and a new step composes normally.
#[test]
fn an_older_placed_file_without_a_source_box_keeps_working() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [0.0, 1.0, -1.0, 0.0, 200.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let obj = crate::list_added(&doc)[0].obj;
    let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    assert!(params.remove(b"SourceRect").is_some(), "the new record has a source box to drop");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(obj, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[165.0, 20.0, 185.0, 60.0], "the moved box after the legacy record");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the recovered source box");
}

/// An older item with no source box at all (unplaced) still takes its current box as the source
/// on its first transform and gets the exact undo from there.
#[test]
fn an_older_unplaced_item_without_a_source_box_keeps_working() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    let obj = crate::list_added(&doc)[0].obj;
    let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    assert!(params.remove(b"SourceRect").is_some(), "the new record has a source box to drop");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(obj, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    transform_page_content(&mut doc, 0, [1.0, 0.0, 1.0, 1.0, 0.0, 0.0]).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, -1.0, 1.0, 0.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[20.0, 20.0, 60.0, 40.0], "the restored older box");
}

/// Moving a placed item also moves its source box, so a later page transform (here the undo of
/// the placement) still lands the stored box on the drawing that was moved.
#[test]
fn moving_a_placed_item_moves_its_source_box() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let target = added_target(&doc, 0);
    crate::move_objects(&mut doc, 0, &[target], [3.0, 4.0]).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"SourceRect"), &[23.0, 24.0, 63.0, 44.0], "the moved source box");
    let mut doc = doc;
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, -5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    close_to(&numbers_in(&doc, &added_parameters(&doc, 0), b"Rect"), &[23.0, 24.0, 63.0, 44.0], "the box after the undo");
    close_to(&added_object_box(&doc, 0), &[23.0, 24.0, 63.0, 44.0], "the reported box after the undo");
}

/// A move whose shifted source box would exceed the coordinate bound is refused before anything
/// is written, instead of committing a moved `/Rect` with the old `/SourceRect` left behind. A
/// smaller move still updates both boxes.
#[test]
fn a_move_that_cannot_update_the_source_box_is_refused() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [0.01, 0.0, 0.0, 0.01, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    assert!(!doc.is_modified());
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let target = added_target(&doc, 0);
    let refused = crate::move_objects(&mut doc, 0, &[target], [10_000_000.0, 0.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "{refused:?}");
    assert!(!doc.is_modified(), "a refused move writes nothing");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before, "the bytes are unchanged");
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[0.2, 0.2, 0.6, 0.4], "the unchanged displayed box");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the unchanged source box");

    crate::move_objects(&mut doc, 0, &[target], [2.0, 0.0]).unwrap();
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[2.2, 0.2, 2.6, 0.4], "the moved displayed box");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[220.0, 20.0, 260.0, 40.0], "the moved source box");
}

/// A resolved `/Contents null`, direct or indirect, is a blank page like a missing key: the
/// transform reports that it wrapped nothing and leaves the document alone. A non-null value that
/// is not a stream or array is still refused.
#[test]
fn a_null_contents_page_is_blank() {
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents null >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>".to_vec(),
        b"null".to_vec(),
        b"42".to_vec(),
    ]);
    for page in [0, 1] {
        let changed = transform_page_content(&mut doc, page, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]);
        assert!(matches!(changed, Ok(false)), "page {page}: {changed:?}");
        assert!(!doc.is_modified(), "a blank page transform writes nothing");
    }
    let refused = transform_page_content(&mut doc, 2, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]);
    assert!(matches!(refused, Err(EditError::Invalid(_))), "a non-null non-stream is still refused: {refused:?}");
}

/// Reviewer finding: a legacy item without `/SourceRect` under a shear cannot recover its source
/// box by undoing the placement on the axis-aligned box. The inverse bounding box would be
/// inflated, so no estimated source is saved: the box is mapped by the new step as before.
#[test]
fn an_older_sheared_item_without_a_source_box_does_not_save_an_inflated_source() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [1.0, 0.0, 1.0, 1.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let obj = crate::list_added(&doc)[0].obj;
    let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    assert!(params.remove(b"SourceRect").is_some(), "the new record has a source box to drop");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(obj, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[45.0, 20.0, 105.0, 40.0], "the box mapped by this step");
    assert!(params.get(b"SourceRect").is_none(), "no estimated source box is persisted");
    let placement: [f64; 6] = numbers_in(&doc, &params, b"PCPlacement").try_into().expect("six numbers");
    let cms = stream_cms(&added_stream(&doc, 0));
    let effective = crate::transform::followed(*cms.last().expect("the image's cm"), placement);
    let drawn = pdfcraft_content::Matrix(effective).bbox([0.0, 0.0, 1.0, 1.0]);
    close_to(&drawn, &[45.0, 20.0, 105.0, 40.0], "the drawing the record now describes");
}

/// A reliable legacy placement (an axis-aligned scale) still recovers the exact source box, so a
/// later translation keeps the record on the drawing.
#[test]
fn an_older_scaled_item_without_a_source_box_recovers_the_exact_source() {
    let mut doc = added_page();
    let item = image_item(&mut doc, [20.0, 20.0, 60.0, 40.0]);
    crate::add_content(&mut doc, 0, &item).unwrap();
    transform_page_content(&mut doc, 0, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let obj = crate::list_added(&doc)[0].obj;
    let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    assert!(params.remove(b"SourceRect").is_some(), "the new record has a source box to drop");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(obj, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &[45.0, 40.0, 125.0, 80.0], "the box after a translation");
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 20.0, 60.0, 40.0], "the exact recovered source box");
}

/// Reviewer finding: a page transform may shrink an item's displayed box below one point while
/// its source box stays valid. Regeneration validates the source box it draws in, so a later
/// same-box text edit still succeeds and the item stays listed at the same tiny box.
#[test]
fn a_text_item_scaled_below_one_point_stays_editable() {
    let mut doc = added_page();
    let text = crate::Content::Text(crate::AddedText { rect: [20.0, 200.0, 120.0, 230.0], text: "One".into(), size: 12.0, ..Default::default() });
    crate::add_content(&mut doc, 0, &text).unwrap();
    transform_page_content(&mut doc, 0, [0.005, 0.0, 0.0, 0.005, 0.0, 0.0]).unwrap();
    let mut doc = reopen(&doc);
    let crate::Content::Text(old) = crate::list_added(&doc)[0].content.clone() else { panic!("a text item") };
    assert!(old.rect[2] - old.rect[0] < 1.0, "the displayed box is under one point wide: {:?}", old.rect);
    let restyled = crate::Content::Text(crate::AddedText { text: "Two".into(), ..old.clone() });
    crate::update_content(&mut doc, 0, 0, &restyled).unwrap_or_else(|e| panic!("a tiny displayed box with a valid source stays editable: {e}"));
    let doc = reopen(&doc);
    let added = crate::list_added(&doc);
    assert_eq!(added.len(), 1, "the item stays listed");
    let crate::Content::Text(t) = &added[0].content else { panic!("a text item") };
    assert_eq!(t.text, "Two", "the edit was applied");
    close_to(&t.rect, &old.rect, "the item stays listed at the same displayed box");
    let params = added_parameters(&doc, 0);
    close_to(&numbers_in(&doc, &params, b"Rect"), &old.rect, "the stored box is unchanged");
    // A text item's source box is one line high: 1.2 × the 12 pt size, anchored at the box top.
    close_to(&numbers_in(&doc, &params, b"SourceRect"), &[20.0, 215.6, 120.0, 230.0], "the source box is kept");
}
