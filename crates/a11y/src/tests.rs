use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use super::*;

/// A PDF from object bodies (object n = bodies[n - 1]) and extra trailer entries.
pub(crate) fn pdf(bodies: &[String], trailer: &str) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R {trailer} >>\nstartxref\n{xref}\n%%EOF\n", bodies.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

pub(crate) fn stream(data: &str) -> String {
    format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len())
}

fn status(r: &Report, rule: Rule) -> Status {
    r.result(rule).unwrap().status
}

fn failed(r: &Report) -> Vec<Rule> {
    r.results.iter().filter(|x| x.status == Status::Failed).map(|x| x.rule).collect()
}

const FONT: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

#[test]
fn autotag_text_writes_marked_content_and_parent_tree_across_pages() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream("BT /F1 18 Tf 20 160 Td (Heading) Tj ET BT /F1 12 Tf 20 120 Td (Body) Tj ET"),
            FONT.into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 7 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream("BT /F1 12 Tf 20 120 Td (Second page) Tj ET"),
        ],
        "",
    );
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!(result, AutoTagResult { pages: 2, paragraphs: 2, headings: 1, headers: 0, footers: 0 });
    let catalog = doc.get(doc.root().unwrap());
    let root = catalog.as_dict().unwrap().reference(b"StructTreeRoot").unwrap();
    let tree = doc.get(root);
    let parent_tree = tree.as_dict().unwrap().reference(b"ParentTree").unwrap();
    let numbers = doc.get(parent_tree);
    let entries = numbers.as_dict().unwrap().get(b"Nums").unwrap().as_array().unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].as_int(), Some(0));
    assert_eq!(entries[2].as_int(), Some(1));
    assert_eq!(entries[1].as_array().unwrap().len(), 2);
    assert_eq!(entries[3].as_array().unwrap().len(), 1);
    // The 18 pt line stands out from the 12 pt body: a heading, the rest paragraphs.
    let first_marks = ["/H1 <</MCID 0>> BDC", "/P <</MCID 0>> BDC"];
    for (page, first) in pdfcraft_model::pages(&doc).iter().zip(first_marks) {
        let content = page.dict.get(b"Contents").unwrap();
        let stream = doc.resolve(content);
        let Object::Stream(stream) = &*stream else { panic!("marked page content") };
        let text = String::from_utf8(stream.decoded_strict().unwrap()).unwrap();
        assert!(text.contains(first), "{text}");
        assert!(text.contains("EMC"), "{text}");
    }
    let kinds: Vec<String> = tags(&doc).iter().map(|t| t.kind.clone()).collect();
    assert_eq!(kinds, ["Document", "H1", "P", "P"]);
    let report = check(&doc, &Options::default());
    assert_eq!(status(&report, Rule::TaggedPdf), Status::Passed);
    assert_eq!(status(&report, Rule::TaggedContent), Status::Passed);
    let bytes = pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(tags(&reopened).len(), 4);
    assert_eq!(status(&check(&reopened, &Options::default()), Rule::TaggedContent), Status::Passed);
}

/// Three pages with a running header, a numbered footer and a body line repeated mid-page
/// (#7065): the header and footer become pagination artifacts without MCIDs, the rest is tagged.
fn running_text_pdf() -> Document {
    let page = |n: usize| {
        stream(&format!(
            "BT /F1 9 Tf 72 760 Td (Annual report) Tj ET BT /F1 12 Tf 72 640 Td (Body text on page {n} that is long enough to set the body size) Tj ET \
             BT /F1 12 Tf 72 400 Td (A body line repeated on every page) Tj ET BT /F1 9 Tf 300 30 Td (Page {n}) Tj ET"
        ))
    };
    let leaf = |contents: usize| format!("<< /Type /Page /Parent 2 0 R /Contents {contents} 0 R >>");
    pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 612 792] /Resources << /Font << /F1 9 0 R >> >> >>".into(),
            leaf(6),
            leaf(7),
            leaf(8),
            page(1),
            page(2),
            page(3),
            FONT.into(),
        ],
        "",
    )
}

#[test]
fn autotag_text_marks_running_headers_and_footers_as_pagination_artifacts() {
    let mut doc = running_text_pdf();
    let found = running_text(&doc).unwrap();
    let listed: Vec<(usize, &str, &str)> = found.iter().map(|r| (r.page, r.subtype, r.text.as_str())).collect();
    assert_eq!(
        listed,
        [
            (0, "Header", "Annual report"),
            (0, "Footer", "Page 1"),
            (1, "Header", "Annual report"),
            (1, "Footer", "Page 2"),
            (2, "Header", "Annual report"),
            (2, "Footer", "Page 3")
        ]
    );
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!(result, AutoTagResult { pages: 3, paragraphs: 6, headings: 0, headers: 3, footers: 3 });
    for page in pdfcraft_model::pages(&doc) {
        let content = doc.resolve(page.dict.get(b"Contents").unwrap());
        let Object::Stream(stream) = &*content else { panic!("marked page content") };
        let text = String::from_utf8(stream.decoded_strict().unwrap()).unwrap();
        // Each BDC in order: the artifact subtype, or the tag and its MCID.
        let marks: Vec<String> = pdfcraft_content::parse(text.as_bytes())
            .ops
            .iter()
            .filter(|op| op.op == b"BDC")
            .map(|op| {
                let d = op.operands.get(1).and_then(Object::as_dict).unwrap();
                match op.name(0).unwrap() {
                    b"Artifact" => {
                        assert_eq!(d.name(b"Type"), Some(&b"Pagination"[..]));
                        assert!(!d.contains(b"MCID"), "an artifact has no MCID");
                        String::from_utf8(d.name(b"Subtype").unwrap().to_vec()).unwrap()
                    }
                    tag => format!("{} {}", String::from_utf8_lossy(tag), d.get(b"MCID").and_then(Object::as_int).unwrap()),
                }
            })
            .collect();
        assert_eq!(marks, ["Header", "P 0", "P 1", "Footer"], "{text}");
    }
    let kinds: Vec<String> = tags(&doc).iter().map(|t| t.kind.clone()).collect();
    assert_eq!(kinds, ["Document", "P", "P", "P", "P", "P", "P"]);
    assert_eq!(status(&check(&doc, &Options::default()), Rule::TaggedContent), Status::Passed);
}

/// Roles are assigned over the tagged text only: a running header before a heading does not
/// shift the heading's role onto the next object.
#[test]
fn autotag_text_assigns_roles_past_running_headers() {
    let body = "BT /F1 12 Tf 72 640 Td (Body text that is long enough to set the body size of the document) Tj ET";
    let page = |extra: &str| stream(&format!("BT /F1 9 Tf 72 760 Td (Annual report) Tj ET {extra} {body}"));
    let leaf = |contents: usize| format!("<< /Type /Page /Parent 2 0 R /Contents {contents} 0 R >>");
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> >>".into(),
            leaf(5),
            leaf(6),
            page("BT /F1 18 Tf 72 700 Td (Introduction) Tj ET"),
            page(""),
            FONT.into(),
        ],
        "",
    );
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!((result.headers, result.headings, result.paragraphs), (2, 1, 2));
    let kinds: Vec<String> = tags(&doc).iter().map(|t| t.kind.clone()).collect();
    assert_eq!(kinds, ["Document", "H1", "P", "P"]);
}

/// A page whose only text is running text has nothing in the parent tree and gets no
/// `StructParents`; the next tagged page takes the next key.
#[test]
fn autotag_text_gives_a_page_of_running_text_alone_no_struct_parents() {
    let header = "BT /F1 9 Tf 72 760 Td (Annual report) Tj ET";
    let leaf = |contents: usize| format!("<< /Type /Page /Parent 2 0 R /Contents {contents} 0 R >>");
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> >>".into(),
            leaf(5),
            leaf(6),
            stream(header),
            stream(&format!("{header} BT /F1 12 Tf 72 640 Td (Body) Tj ET")),
            FONT.into(),
        ],
        "",
    );
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!(result, AutoTagResult { pages: 1, paragraphs: 1, headings: 0, headers: 2, footers: 0 });
    let keys: Vec<Option<i64>> = pdfcraft_model::pages(&doc).iter().map(|p| p.dict.get(b"StructParents").and_then(Object::as_int)).collect();
    assert_eq!(keys, [None, Some(0)]);
    assert_eq!(status(&check(&doc, &Options::default()), Rule::TaggedContent), Status::Passed);
}

/// A body line turned to run down from the top of each page starts in the header band but does
/// not lie inside it: it is not running text.
#[test]
fn autotag_text_leaves_turned_text_that_runs_out_of_the_band_tagged() {
    let body = "BT /F1 12 Tf 0 -1 1 0 72 760 Tm (A body line set turned so that it runs down the page) Tj ET";
    let leaf = |contents: usize| format!("<< /Type /Page /Parent 2 0 R /Contents {contents} 0 R >>");
    let doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> >>".into(),
            leaf(5),
            leaf(6),
            stream(body),
            stream(body),
            FONT.into(),
        ],
        "",
    );
    assert_eq!(running_text(&doc).unwrap(), []);
}

/// Turned body text whose negative character spacing brings each line's advance back to zero
/// still has glyphs running down the page from the header band: it is not running text.
#[test]
fn autotag_text_leaves_turned_text_pulled_back_by_negative_spacing_tagged() {
    // A is 12 units wide and advances 6 at Tc -6; B is 0 wide and advances -6. Thirty of each
    // end where they began, but the A glyphs reach 186 units down from y 760.
    let body = format!("BT /F1 12 Tf -6 Tc 0 -1 1 0 72 760 Tm ({}{}) Tj ET", "A".repeat(30), "B".repeat(30));
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /HouseFont /FirstChar 65 /LastChar 66 /Widths [1000 0] >>";
    let leaf = |contents: usize| format!("<< /Type /Page /Parent 2 0 R /Contents {contents} 0 R >>");
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> >>".into(),
            leaf(5),
            leaf(6),
            stream(&body),
            stream(&body),
            font.into(),
        ],
        "",
    );
    assert_eq!(running_text(&doc).unwrap(), []);
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!((result.headers, result.footers, result.paragraphs), (0, 0, 2));
}

#[test]
fn autotag_text_leaves_a_single_page_header_tagged() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream(
                "BT /F1 9 Tf 72 760 Td (Annual report) Tj ET BT /F1 12 Tf 72 640 Td (Body text long enough to set the body size) Tj ET BT /F1 9 Tf 300 30 Td (1) Tj ET",
            ),
            FONT.into(),
        ],
        "",
    );
    assert_eq!(running_text(&doc).unwrap(), []);
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!((result.headers, result.footers, result.paragraphs), (0, 0, 3));
}

/// Page content behind a predictor whose `/DecodeParms` are given by reference is read through
/// them: autotagging writes the text back as it was, marked, not with the predictor's tag bytes in
/// it (a `\0` every eight bytes, which split `24` into `2 4`).
#[test]
fn autotag_text_reads_content_with_parameters_given_by_reference() {
    use pdfcraft_cos::{Dict, ObjRef};
    let mut content = b"BT /F1 24 Tf 72 700 Td (Hello World) Tj ET".to_vec();
    content.resize(content.len().div_ceil(8) * 8, b' ');
    // PNG rows of eight bytes, each tagged 0 (no prediction).
    let rows: Vec<u8> = content.chunks(8).flat_map(|row| std::iter::once(0).chain(row.iter().copied())).collect();
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream(""),
            FONT.into(),
        ],
        "",
    );
    let parms: Dict = [(b"Predictor".to_vec(), Object::Int(12)), (b"Columns".to_vec(), Object::Int(8))].into_iter().collect();
    let parms = doc.add(Object::Dict(parms));
    let mut predicted = pdfcraft_cos::Stream::flate(Dict::new(), &rows);
    predicted.dict.set(b"DecodeParms".to_vec(), Object::Ref(parms));
    doc.set(ObjRef::new(4, 0), predicted);
    assert_eq!(autotag_text(&mut doc).unwrap(), AutoTagResult { pages: 1, paragraphs: 1, headings: 0, headers: 0, footers: 0 });
    let page = &pdfcraft_model::pages(&doc)[0];
    let written = doc.resolve(page.dict.get(b"Contents").unwrap());
    let Object::Stream(written) = &*written else { panic!("page content") };
    let text = String::from_utf8_lossy(&written.decoded_strict().unwrap()).into_owned();
    assert!(text.contains("/F1 24 Tf") && text.contains("(Hello World) Tj"), "{text}");
}

/// Autotagging refuses a page whose content it can't read whole, and says why: content past
/// 16 MiB, or content that doesn't decode strictly, with the decoder's reason right after.
#[test]
fn autotag_text_says_why_it_cannot_read_a_page() {
    use pdfcraft_cos::{Dict, ObjRef, Stream};
    let reason = |content: Stream| {
        let mut doc = pdf(
            &[
                "<< /Type /Catalog /Pages 2 0 R >>".into(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
                stream(""),
                FONT.into(),
            ],
            "",
        );
        doc.set(ObjRef::new(4, 0), content);
        match autotag_text(&mut doc) {
            Err(AutoTagError::Unsupported { reason, .. }) => reason,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(reason(Stream::from_raw(Dict::new(), vec![b' '; 17 << 20])), "decoding the content takes more than 16 MiB");
    let mut corrupt = Stream::from_raw(Dict::new(), b"not zlib data".to_vec());
    corrupt.dict.set(b"Filter".to_vec(), Object::name("FlateDecode"));
    let why = reason(corrupt);
    assert!(why.starts_with("content cannot be decoded strictly: FlateDecode: "), "{why}");
}

#[test]
fn autotag_text_marks_vector_graphics_and_images_as_artifacts() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R >> >> >>".into(),
            stream("0 0 200 200 m 200 0 l 200 200 l 0 200 l h f 10 10 50 50 re B BT /F1 12 Tf 20 100 Td (Hello) Tj ET q 20 0 0 20 80 80 cm /Im1 Do Q"),
            FONT.into(),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 8 0 R >>".into(),
            stream("0 0 100 100 re S"),
        ],
        "",
    );
    let result = autotag_text(&mut doc).unwrap();
    assert_eq!(result, AutoTagResult { pages: 1, paragraphs: 1, headings: 0, headers: 0, footers: 0 });
    let report = check(&doc, &Options { rules: [Rule::TaggedPdf, Rule::TaggedContent].into(), pages: None });
    assert_eq!(status(&report, Rule::TaggedPdf), Status::Passed);
    assert_eq!(status(&report, Rule::TaggedContent), Status::Passed);
    let bytes = pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(bytes)).unwrap();
    let reopened_report = check(&reopened, &Options { rules: [Rule::TaggedPdf, Rule::TaggedContent].into(), pages: None });
    assert_eq!(status(&reopened_report, Rule::TaggedPdf), Status::Passed);
    assert_eq!(status(&reopened_report, Rule::TaggedContent), Status::Passed);
}

#[test]
fn autotag_artifacts_wrap_complete_paths_and_leave_unpainted_clips_outside() {
    let content = "0 0 m 10 0 l 10 10 l h f 0 0 20 20 re W B 0 0 50 50 re W* n /Shade sh BT /F1 12 Tf (Text) Tj ET 3 3 5 5 re S";
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream(content),
            FONT.into(),
        ],
        "",
    );
    autotag_text(&mut doc).unwrap();
    let bytes = pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    let doc = Document::open(Arc::new(bytes)).unwrap();
    let page = pdfcraft_model::pages(&doc).remove(0);
    let content = doc.resolve(page.dict.get(b"Contents").unwrap());
    let Object::Stream(content) = &*content else { panic!("page stream") };
    let ops = pdfcraft_content::parse(&content.decoded_strict().unwrap()).ops;
    let names: Vec<&[u8]> = ops.iter().map(|op| op.op.as_slice()).collect();
    assert_eq!(
        names,
        vec![
            b"BMC".as_slice(),
            b"m",
            b"l",
            b"l",
            b"h",
            b"f",
            b"EMC",
            b"BMC",
            b"re",
            b"W",
            b"B",
            b"EMC",
            b"re",
            b"W*",
            b"n",
            b"BMC",
            b"sh",
            b"EMC",
            b"BDC",
            b"BT",
            b"Tf",
            b"Tj",
            b"ET",
            b"EMC",
            b"BMC",
            b"re",
            b"S",
            b"EMC",
        ]
    );
}

#[test]
fn autotag_rejects_text_interleaved_with_an_unfinished_path_atomically() {
    for tail in ["10 10 l S", "n"] {
        let mut doc = pdf(
            &[
                "<< /Type /Catalog /Pages 2 0 R >>".into(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
                stream(&format!("0 0 m BT /F1 12 Tf (Text) Tj ET {tail}")),
                FONT.into(),
            ],
            "",
        );
        let before = pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
        assert!(matches!(autotag_text(&mut doc), Err(AutoTagError::Unsupported { .. })));
        assert_eq!(pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap(), before);
    }
}

#[test]
fn autotag_text_refuses_form_xobjects_and_does_not_modify_the_document() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Fm1 6 0 R >> >> >>".into(),
            stream("BT /F1 12 Tf 20 100 Td (Hello) Tj ET /Fm1 Do"),
            FONT.into(),
            "<< /Type /XObject /Subtype /Form /BBox [0 0 50 50] /Length 12 >>\nstream\n0 0 10 10 re f\nendstream".into(),
        ],
        "",
    );
    assert!(matches!(autotag_text(&mut doc), Err(AutoTagError::Unsupported { .. })));
    assert!(!doc.get(doc.root().unwrap()).as_dict().unwrap().contains(b"StructTreeRoot"));
    assert_eq!(autotag_text(&mut pdf(&good(), "")), Err(AutoTagError::AlreadyTagged));
}

#[test]
fn autotag_form_fields_writes_widget_structure_and_parent_tree() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R 6 0 R] >>".into(),
            "<< /Length 0 >>\nstream\n\nendstream".into(),
            "<< /FT /Tx /T (name) /Kids [6 0 R] >>".into(),
            "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [20 60 120 80] >>".into(),
        ],
        "",
    );
    assert_eq!(tag_form_fields(&mut doc).unwrap(), 1);
    let report = check(&doc, &Options { rules: [Rule::TaggedPdf, Rule::TaggedFormFields].into(), pages: None });
    assert_eq!(status(&report, Rule::TaggedPdf), Status::Passed);
    assert_eq!(status(&report, Rule::TaggedFormFields), Status::Passed);
    let tree = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"StructTreeRoot").unwrap();
    assert!(doc.get(tree).as_dict().unwrap().contains(b"ParentTree"));
    let widget = pdfcraft_model::pages(&doc)[0].dict.get(b"Annots").and_then(|a| doc.resolve(a).as_array().cloned()).unwrap()[1].as_ref().unwrap();
    assert_eq!(doc.get(widget).as_dict().unwrap().get(b"StructParent").and_then(Object::as_int), Some(0));
    let written = pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(written)).unwrap();
    assert_eq!(status(&check(&reopened, &Options { rules: [Rule::TaggedFormFields].into(), pages: None }), Rule::TaggedFormFields), Status::Passed);
}

#[test]
fn autotag_form_fields_tags_a_widget_listed_on_two_pages_once() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] >>".into(),
            "<< /Length 0 >>\nstream\n\nendstream".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [20 60 120 80] >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] >>".into(),
        ],
        "",
    );
    assert_eq!(tag_form_fields(&mut doc).unwrap(), 1);
    let tree = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"StructTreeRoot").unwrap();
    let parent_tree = doc.get(tree).as_dict().unwrap().reference(b"ParentTree").unwrap();
    let nums = doc.get(parent_tree).as_dict().unwrap().get(b"Nums").and_then(|n| n.as_array().cloned()).unwrap();
    assert_eq!(nums.len(), 2, "one key and one /Form element for the shared widget");
}

#[test]
fn autotag_form_fields_extends_a_direct_existing_structure_tree() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] /StructParents 0 >>".into(),
            "<< /Length 0 >>\nstream\n\nendstream".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [20 60 120 80] >>".into(),
            "<< /Type /StructTreeRoot /K 7 0 R /ParentTree 8 0 R >>".into(),
            "<< /S /Document /P 6 0 R /K 9 0 R >>".into(),
            "<< /Nums [0 [9 0 R]] >>".into(),
            "<< /S /P /P 7 0 R /Pg 3 0 R /K 0 >>".into(),
        ],
        "",
    );
    assert_eq!(tag_form_fields(&mut doc).unwrap(), 1);
    let widget = pdfcraft_model::pages(&doc)[0].dict.get(b"Annots").and_then(|a| doc.resolve(a).as_array().cloned()).unwrap()[0].as_ref().unwrap();
    assert_eq!(doc.get(widget).as_dict().unwrap().get(b"StructParent").and_then(Object::as_int), Some(1));
    let report = check(&doc, &Options { rules: [Rule::TaggedFormFields].into(), pages: None });
    assert_eq!(status(&report, Rule::TaggedFormFields), Status::Passed);
    let document_object = doc.get(pdfcraft_cos::ObjRef::new(7, 0));
    let document = document_object.as_dict().unwrap();
    assert_eq!(document.get(b"K").and_then(Object::as_array).unwrap().len(), 2, "the existing paragraph and new form remain siblings");
}

#[test]
fn an_untagged_document_fails_the_document_rules() {
    let doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream("BT /F1 12 Tf 20 100 Td (Hello) Tj ET 0 0 50 50 re f"),
            FONT.into(),
        ],
        "",
    );
    let r = check(&doc, &Options::default());
    assert_eq!(r.results.len(), 32);
    assert_eq!(failed(&r), [Rule::TaggedPdf, Rule::PrimaryLanguage, Rule::Title, Rule::TaggedContent]);
    assert_eq!(status(&r, Rule::ColorContrast), Status::Skipped, "off by default");
    assert_eq!(status(&r, Rule::LogicalReadingOrder), Status::Manual);
    assert_eq!(status(&r, Rule::ImageOnly), Status::Passed);
    assert_eq!(r.result(Rule::TaggedPdf).unwrap().findings.len(), 2);
    // Only the chosen rules run.
    let only = check(&doc, &Options { rules: [Rule::Title].into(), pages: None });
    assert_eq!((only.count(Status::Failed), only.count(Status::Skipped)), (1, 31));
}

/// `/MarkInfo /Marked` may be written as an indirect reference, like any value. The rule read the
/// reference itself and so reported a tagged document as untagged (#3671).
#[test]
fn marked_as_an_indirect_reference_still_counts_as_tagged() {
    let mut bodies = good();
    // The catalog is object 1; point /Marked at a new object holding `true`.
    let last = bodies.len() + 1;
    bodies[0] = bodies[0].replace("/MarkInfo << /Marked true >>", &format!("/MarkInfo << /Marked {last} 0 R >>"));
    bodies.push("true".into());
    let doc = pdf(&bodies, "");
    let report = check(&doc, &Options { rules: [Rule::TaggedPdf].into(), pages: None });
    assert_eq!(status(&report, Rule::TaggedPdf), Status::Passed, "{:?}", failed(&report));

    // A reference to a reference is followed too: the render inspector follows chains, so the
    // two readers of the flag would otherwise disagree about one file.
    let mut chain = good();
    let first = chain.len() + 1;
    chain[0] = chain[0].replace("/MarkInfo << /Marked true >>", &format!("/MarkInfo << /Marked {first} 0 R >>"));
    chain.push(format!("{} 0 R", first + 1));
    chain.push("true".into());
    let report = check(&pdf(&chain, ""), &Options { rules: [Rule::TaggedPdf].into(), pages: None });
    assert_eq!(status(&report, Rule::TaggedPdf), Status::Passed, "{:?}", failed(&report));

    // A reference that points at itself is no value, not a hang.
    let mut loops = good();
    let at = loops.len() + 1;
    loops[0] = loops[0].replace("/MarkInfo << /Marked true >>", &format!("/MarkInfo << /Marked {at} 0 R >>"));
    loops.push(format!("{at} 0 R"));
    let report = check(&pdf(&loops, ""), &Options { rules: [Rule::TaggedPdf].into(), pages: None });
    assert_eq!(status(&report, Rule::TaggedPdf), Status::Failed);

    // The direct form is unchanged, and a document with no flag at all still fails.
    assert_eq!(status(&check(&pdf(&good(), ""), &Options { rules: [Rule::TaggedPdf].into(), pages: None }), Rule::TaggedPdf), Status::Passed);
    let mut none = good();
    none[0] = none[0].replace("/MarkInfo << /Marked true >>", "");
    assert_eq!(status(&check(&pdf(&none, ""), &Options { rules: [Rule::TaggedPdf].into(), pages: None }), Rule::TaggedPdf), Status::Failed);
}

/// A tagged document that passes every automatic rule.
fn good() -> Vec<String> {
    vec![
        // 1 catalog, 2 pages, 3 page, 4 content, 5 font
        "<< /Type /Catalog /Pages 2 0 R /Lang (en-US) /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R /ViewerPreferences << /DisplayDocTitle true >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Tabs /S /Annots [9 0 R 10 0 R] /StructParents 0 \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Im 11 0 R >> >> >>"
            .into(),
        stream(
            "/H1 << /MCID 0 >> BDC BT /F1 12 Tf 20 180 Td (Title) Tj ET EMC \
             /Figure << /MCID 1 >> BDC q 10 0 0 10 20 120 cm /Im Do Q EMC \
             /Artifact BMC 0 0 200 2 re f EMC \
             /TH << /MCID 2 >> BDC BT (A) Tj ET EMC /TH << /MCID 3 >> BDC BT (B) Tj ET EMC \
             /TD << /MCID 4 >> BDC BT (1) Tj ET EMC /TD << /MCID 5 >> BDC BT (2) Tj ET EMC \
             /Lbl << /MCID 6 >> BDC BT (1.) Tj ET EMC /LBody << /MCID 7 >> BDC BT (Item) Tj ET EMC",
        ),
        FONT.into(),
        // 6 struct tree root, 7 Document element, 8 info
        "<< /Type /StructTreeRoot /K 7 0 R /RoleMap << /Heading1 /H1 >> >>".into(),
        "<< /S /Document /P 6 0 R /Pg 3 0 R /K [\
         << /S /Heading1 /Pg 3 0 R /K 0 >> \
         << /S /Figure /Pg 3 0 R /Alt (A red square) /K 1 >> \
         << /S /Table /Pg 3 0 R /A << /O /Table /Summary (Two columns) >> /K [\
            << /S /TR /K [ << /S /TH /K 2 >> << /S /TH /K 3 >> ] >> \
            << /S /TR /K [ << /S /TD /K 4 >> << /S /TD /K 5 >> ] >> ] >> \
         << /S /L /K [ << /S /LI /K [ << /S /Lbl /K 6 >> << /S /LBody /K 7 >> ] >> ] >> \
         << /S /Link /K << /Type /OBJR /Obj 9 0 R >> >> \
         << /S /Form /K << /Type /OBJR /Obj 10 0 R >> >> ] >>"
            .into(),
        "<< /Title (Quarterly report) >>".into(),
        // 9 link, 10 field, 11 image
        "<< /Type /Annot /Subtype /Link /Rect [20 20 80 40] /StructParent 1 >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /TU (Your name) /Rect [20 60 120 80] /StructParent 2 >>".into(),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
            .into(),
    ]
}

#[test]
fn a_well_tagged_document_passes() {
    let doc = pdf(&good(), "/Info 8 0 R");
    let r = check(&doc, &Options::default());
    assert!(failed(&r).is_empty(), "{:?}", r.results.iter().filter(|x| x.status == Status::Failed).collect::<Vec<_>>());
    assert_eq!((r.count(Status::Manual), r.count(Status::Skipped), r.count(Status::Passed)), (5, 1, 26));
}

#[test]
fn structure_problems_are_found() {
    let mut objs = good();
    objs[6] = "<< /S /Document /P 6 0 R /Pg 3 0 R /K [\
         << /S /H1 /K 0 >> << /S /H3 /K 2 >> \
         << /S /Figure /K 1 >> \
         << /S /Sect /Alt (Outer) /K [ << /S /P /Alt (Inner) /K 3 >> ] >> \
         << /S /Div /Alt (Nothing) >> \
         << /S /P /Alt (Over a link) /K << /Type /OBJR /Obj 9 0 R >> >> \
         << /S /Formula /K 4 >> \
         << /S /Table /K [ << /S /TR /K [ << /S /TD /K 5 >> << /S /TD >> ] >> << /S /TR /K [ << /S /TD /K 6 >> ] >> ] >> \
         << /S /TD /K 7 >> << /S /LI >> << /S /LBody >> << /S /TR >> ] >>"
        .into();
    let doc = pdf(&objs, "/Info 8 0 R");
    let r = check(&doc, &Options::default());
    let mut want = vec![
        Rule::FiguresAltText,
        Rule::NestedAltText,
        Rule::AltTextAssociated,
        Rule::AltTextHidesAnnotation,
        Rule::OtherElementsAltText,
        Rule::TableRows,
        Rule::TableCells,
        Rule::TableHeaders,
        Rule::TableRegularity,
        Rule::TableSummary,
        Rule::ListItems,
        Rule::LblLBody,
        Rule::HeadingNesting,
    ];
    want.sort();
    let mut got = failed(&r);
    got.sort();
    assert_eq!(got, want);
    let h = &r.result(Rule::HeadingNesting).unwrap().findings[0].message;
    assert!(h.contains("H3") && h.contains("H1"), "{h}");
    assert!(r.result(Rule::TableRegularity).unwrap().findings[0].message.contains("between 1 and 2"));
}

#[test]
fn row_and_column_spans_keep_a_table_regular() {
    let mut objs = good();
    // Row 1: a cell spanning two rows and one spanning two columns; row 2 then has one cell.
    objs[6] = "<< /S /Document /P 6 0 R /K [ << /S /Table /A << /O /Table /Summary (s) >> /K [\
         << /S /TR /K [ << /S /TH /A << /O /Table /RowSpan 2 >> /K 0 >> << /S /TH /A [ << /O /Table /ColSpan 2 >> ] /K 1 >> ] >> \
         << /S /TR /K [ << /S /TD /K 2 >> << /S /TD /K 3 >> ] >> ] >> ] >>"
        .into();
    let r = check(&pdf(&objs, "/Info 8 0 R"), &Options { rules: [Rule::TableRegularity].into(), pages: None });
    assert_eq!(status(&r, Rule::TableRegularity), Status::Passed, "{:?}", r.result(Rule::TableRegularity));
}

/// A tagged document whose structure tree is the Document element `document` (object 3).
fn structure_doc(objects: &[String]) -> Document {
    let mut objs = vec!["<< /Type /Catalog /StructTreeRoot 2 0 R >>".to_string(), "<< /Type /StructTreeRoot /K 3 0 R >>".to_string()];
    objs.extend_from_slice(objects);
    pdf(&objs, "")
}

#[test]
fn reachable_tag_properties_round_trip_and_reject_unrelated_objects() {
    let mut doc =
        structure_doc(&["<< /S /Document /K [4 0 R] >>".into(), "<< /S /Figure /T (Old) /Alt (A chart) >>".into(), "<< /S /Figure >>".into()]);
    let tag = pdfcraft_cos::ObjRef::new(4, 0);
    let listed = tags(&doc);
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].object, tag);
    assert_eq!(listed[1].title.as_deref(), Some("Old"));
    for (property, value) in [
        (TagProperty::Type, "P"),
        (TagProperty::Title, "Figure title"),
        (TagProperty::ActualText, " Revenue increased "),
        (TagProperty::AlternateText, "A rising chart"),
        (TagProperty::Language, "en-GB"),
    ] {
        set_tag_property(&mut doc, tag, property, Some(value)).unwrap();
    }
    let edited = &tags(&doc)[1];
    assert_eq!(edited.kind, "P");
    assert_eq!(edited.title.as_deref(), Some("Figure title"));
    assert_eq!(edited.actual_text.as_deref(), Some(" Revenue increased "));
    assert_eq!(edited.alt.as_deref(), Some("A rising chart"));
    assert_eq!(edited.language.as_deref(), Some("en-GB"));
    set_tag_property(&mut doc, tag, TagProperty::Title, None).unwrap();
    assert_eq!(tags(&doc)[1].title, None);
    assert!(matches!(set_tag_property(&mut doc, tag, TagProperty::Type, None), Err(TagError::InvalidType)));
    assert!(matches!(set_tag_property(&mut doc, tag, TagProperty::Type, Some("bad type")), Err(TagError::InvalidType)));
    assert!(matches!(set_tag_property(&mut doc, pdfcraft_cos::ObjRef::new(5, 0), TagProperty::Title, Some("No")), Err(TagError::NotATag(_))));
    assert!(matches!(set_tag_property(&mut doc, pdfcraft_cos::ObjRef::new(4, 1), TagProperty::Title, Some("No")), Err(TagError::NotATag(_))));
}

/// A table (object 4) with a header cell (6) and a data cell (7); `th` is the header cell's
/// dictionary and `extra` more objects from 8 on, of which the Document element (3) lists `kids`
/// after the table. The role map maps /MyTable to /Table.
fn table_doc(th: &str, extra: &[&str], kids: &str) -> Document {
    let mut objs = vec![
        "<< /Type /Catalog /StructTreeRoot 2 0 R >>".to_string(),
        "<< /Type /StructTreeRoot /K 3 0 R /RoleMap << /MyTable /Table >> >>".to_string(),
        format!("<< /S /Document /K [4 0 R {kids}] >>"),
        "<< /S /Table /K [5 0 R] >>".to_string(),
        "<< /S /TR /K [6 0 R 7 0 R] >>".to_string(),
        th.to_string(),
        "<< /S /TD >>".to_string(),
    ];
    objs.extend(extra.iter().map(ToString::to_string));
    pdf(&objs, "")
}

/// The attribute objects of tag `r`'s /A entry as written (one object or an array).
fn attributes(doc: &Document, r: pdfcraft_cos::ObjRef) -> Option<pdfcraft_cos::Object> {
    doc.get(r).as_dict()?.get(b"A").cloned()
}

#[test]
fn a_table_summary_is_a_table_attribute() {
    let mut doc = table_doc("<< /S /TH >>", &["<< /S /MyTable >>"], "8 0 R");
    let (table, th) = (pdfcraft_cos::ObjRef::new(4, 0), pdfcraft_cos::ObjRef::new(6, 0));
    set_tag_property(&mut doc, table, TagProperty::Summary, Some("Opening hours by day")).unwrap();
    let a = attributes(&doc, table).unwrap();
    let a = a.as_dict().unwrap();
    assert_eq!(a.name(b"O"), Some(&b"Table"[..]));
    assert_eq!(
        a.get(b"Summary").and_then(pdfcraft_cos::Object::as_string).map(pdfcraft_cos::PdfString::to_text).as_deref(),
        Some("Opening hours by day")
    );
    assert_eq!(tags(&doc).iter().find(|t| t.object == table).unwrap().summary.as_deref(), Some("Opening hours by day"));
    // Only a table takes one (after the role map: /MyTable is a table).
    assert!(matches!(set_tag_property(&mut doc, th, TagProperty::Summary, Some("No")), Err(TagError::WrongTagType(..))));
    set_tag_property(&mut doc, pdfcraft_cos::ObjRef::new(8, 0), TagProperty::Summary, Some("Mapped")).unwrap();
    // Cleared, the attribute object has nothing left and goes.
    set_tag_property(&mut doc, table, TagProperty::Summary, None).unwrap();
    assert_eq!(attributes(&doc, table), None);
}

#[test]
fn a_header_cell_scope_keeps_its_other_attributes() {
    // The cell's /A holds a layout attribute object, then a table one with a revision number.
    let mut doc = table_doc("<< /S /TH /A [ << /O /Layout /Placement /Block >> << /O /Table /ColSpan 2 >> 1 ] >>", &[], "");
    let th = pdfcraft_cos::ObjRef::new(6, 0);
    set_tag_property(&mut doc, th, TagProperty::Scope, Some("Column")).unwrap();
    let Some(pdfcraft_cos::Object::Array(items)) = attributes(&doc, th) else { panic!("{:?}", attributes(&doc, th)) };
    assert_eq!(items.len(), 3, "{items:?}");
    assert_eq!(items[0].as_dict().and_then(|d| d.name(b"O")), Some(&b"Layout"[..]));
    let table = items[1].as_dict().unwrap();
    assert_eq!((table.int(b"ColSpan"), table.name(b"Scope")), (Some(2), Some(&b"Column"[..])));
    assert_eq!(items[2].as_int(), Some(1), "the revision number stays with its object");
    assert_eq!(tags(&doc).iter().find(|t| t.object == th).unwrap().scope.as_deref(), Some("Column"));
    // Cleared, the span stays.
    set_tag_property(&mut doc, th, TagProperty::Scope, None).unwrap();
    let Some(pdfcraft_cos::Object::Array(items)) = attributes(&doc, th) else { panic!() };
    assert_eq!(items[1].as_dict().map(|d| (d.int(b"ColSpan"), d.contains(b"Scope"))), Some((Some(2), false)));
    // A scope is Row, Column or Both, and only header cells have one.
    for bad in ["row", "Sideways", " Both"] {
        assert!(matches!(set_tag_property(&mut doc, th, TagProperty::Scope, Some(bad)), Err(TagError::InvalidScope)), "{bad}");
    }
    assert!(matches!(set_tag_property(&mut doc, pdfcraft_cos::ObjRef::new(7, 0), TagProperty::Scope, Some("Row")), Err(TagError::WrongTagType(..))));
}

/// With two Table attribute objects, the one holding the value is the one set and cleared
/// (#4130 review): a value in the second isn't left behind or shadowed.
#[test]
fn the_table_attribute_object_holding_a_value_is_the_one_edited() {
    let mut doc = table_doc("<< /S /TH /A [ << /O /Table /ColSpan 2 >> << /O /Table /Scope /Row >> ] >>", &[], "");
    let th = pdfcraft_cos::ObjRef::new(6, 0);
    let scopes = |doc: &Document| -> Vec<Option<Vec<u8>>> {
        let Some(pdfcraft_cos::Object::Array(items)) = attributes(doc, th) else { return vec![] };
        items.iter().map(|i| i.as_dict().and_then(|d| d.name(b"Scope")).map(<[u8]>::to_vec)).collect()
    };
    set_tag_property(&mut doc, th, TagProperty::Scope, Some("Column")).unwrap();
    assert_eq!(scopes(&doc), [None, Some(b"Column".to_vec())]);
    assert_eq!(tags(&doc).iter().find(|t| t.object == th).unwrap().scope.as_deref(), Some("Column"));
    set_tag_property(&mut doc, th, TagProperty::Scope, None).unwrap();
    assert_eq!(scopes(&doc), [None], "the second object had only the scope: {:?}", attributes(&doc, th));
    assert_eq!(tags(&doc).iter().find(|t| t.object == th).unwrap().scope, None);
}

#[test]
fn a_shared_attribute_object_is_not_changed_for_other_tags() {
    // Both cells point at attribute object 8.
    let mut doc = table_doc("<< /S /TH /A 8 0 R >>", &["<< /O /Table /Scope /Row >>"], "");
    doc.update_dict(pdfcraft_cos::ObjRef::new(7, 0), |d| d.set(b"A".to_vec(), pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(8, 0)))).unwrap();
    set_tag_property(&mut doc, pdfcraft_cos::ObjRef::new(6, 0), TagProperty::Scope, Some("Both")).unwrap();
    assert_eq!(doc.get(pdfcraft_cos::ObjRef::new(8, 0)).as_dict().and_then(|d| d.name(b"Scope")), Some(&b"Row"[..]));
    let a = attributes(&doc, pdfcraft_cos::ObjRef::new(6, 0)).unwrap();
    assert_eq!(a.as_dict().and_then(|d| d.name(b"Scope")), Some(&b"Both"[..]), "the cell's own copy: {a:?}");
    assert_eq!(attributes(&doc, pdfcraft_cos::ObjRef::new(7, 0)), Some(pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(8, 0))));
}

#[test]
fn tag_hierarchy_keeps_indirect_parent_through_inline_tags() {
    let doc = structure_doc(&["<< /S /Document /K 4 0 R >>".into(), "<< /S /Sect /K << /S /Div /K 5 0 R >> >>".into(), "<< /S /Figure >>".into()]);
    let listed = tags(&doc);
    assert_eq!(
        listed.iter().map(|t| (t.object.num, t.parent.map(|p| p.num), t.depth)).collect::<Vec<_>>(),
        [(3, None, 0), (4, Some(3), 1), (5, Some(4), 2)]
    );
}

fn checked(doc: &Document, rules: &[Rule]) -> Report {
    check(doc, &Options { rules: rules.iter().copied().collect(), pages: None })
}

#[test]
fn figures_and_tables_past_the_old_element_cut_off_are_checked() {
    // Five thousand paragraphs, then a figure without alternate text and a table whose second row
    // is narrower than its first.
    let mut kids = vec!["<< /S /P >>".to_string(); 5_000];
    kids.push("<< /S /Figure >>".into());
    kids.push(
        "<< /S /Table /A << /O /Table /Summary (s) >> /K [ << /S /TR /K [ << /S /TD >> << /S /TD >> ] >> << /S /TR /K [ << /S /TD >> ] >> ] >>"
            .into(),
    );
    let doc = structure_doc(&[format!("<< /S /Document /K [{}] >>", kids.join(" "))]);
    let r = checked(&doc, &[Rule::FiguresAltText, Rule::TableRegularity]);
    assert_eq!(r.result(Rule::FiguresAltText).unwrap().findings.len(), 1);
    assert!(r.result(Rule::TableRegularity).unwrap().findings[0].message.contains("between 1 and 2"));
}

#[test]
fn findings_are_listed_in_document_order_not_in_the_order_they_close() {
    // Each element has alternate text but no content. The outer ones close last.
    let doc = structure_doc(&["<< /S /Document /K [ << /S /Sect /Alt (a) /K [ << /S /P /Alt (b) /K [ << /S /Div /Alt (c) >> ] >> ] >> ] >>".into()]);
    let r = checked(&doc, &[Rule::AltTextAssociated]);
    let kinds: Vec<&str> = r.result(Rule::AltTextAssociated).unwrap().findings.iter().map(|f| f.message.split(' ').next().unwrap_or("")).collect();
    assert_eq!(kinds, ["Sect", "P", "Div"]);
}

#[test]
fn a_rule_lists_its_first_findings_and_counts_the_rest() {
    let figures = vec!["<< /S /Figure >>".to_string(); 300].join(" ");
    let doc = structure_doc(&[format!("<< /S /Document /K [{figures}] >>")]);
    let r = checked(&doc, &[Rule::FiguresAltText]);
    let found = &r.result(Rule::FiguresAltText).unwrap().findings;
    assert_eq!(found.len(), 201);
    assert_eq!(found[200].message, "… and 100 more");
    assert!(found[..200].iter().all(|f| f.message == "Figure element: no alternate text"));
}

#[test]
fn cycles_shared_kids_and_missing_kids_are_read_once() {
    // Object 4 holds itself, a figure twice, and a missing object is listed too.
    let doc = structure_doc(&[
        "<< /S /Document /K [4 0 R 4 0 R 99 0 R] >>".into(),
        "<< /S /Sect /K [4 0 R 5 0 R 5 0 R] >>".into(),
        "<< /S /Figure >>".into(),
    ]);
    let r = checked(&doc, &[Rule::FiguresAltText]);
    assert_eq!(r.result(Rule::FiguresAltText).unwrap().findings.len(), 1);
}

#[test]
fn structure_findings_identify_indirect_elements_without_guessing_inline_objects() {
    let doc = structure_doc(&["<< /S /Document /K [4 0 R << /S /Figure >>] >>".into(), "<< /S /Figure >>".into()]);
    let r = checked(&doc, &[Rule::FiguresAltText]);
    let found = &r.result(Rule::FiguresAltText).unwrap().findings;
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].object.map(|r| r.num), Some(4));
    assert_eq!(found[1].object, None);
}

#[test]
fn nesting_is_read_to_the_depth_limit_and_no_further() {
    // Sections, each the kid of the one before, ending in a figure without alternate text. The
    // figure is at depth `sections`; the walk reads depths up to 256.
    let figure_within = |sections: usize| {
        let mut objs: Vec<String> = (0..sections).map(|i| format!("<< /S /Sect /K {} 0 R >>", 4 + i)).collect();
        objs.push("<< /S /Figure >>".into());
        let r = checked(&structure_doc(&objs), &[Rule::FiguresAltText]);
        r.result(Rule::FiguresAltText).unwrap().findings.len()
    };
    assert_eq!(figure_within(250), 1, "within the depth limit");
    assert_eq!(figure_within(300), 0, "past the depth limit");
}

#[test]
fn arrays_nested_deeper_than_the_limit_are_not_read() {
    let nested = |n: usize| format!("<< /S /Document /K {}<< /S /Figure >>{} >>", "[".repeat(n), "]".repeat(n));
    let shallow = checked(&structure_doc(&[nested(100)]), &[Rule::FiguresAltText]);
    assert_eq!(shallow.result(Rule::FiguresAltText).unwrap().findings.len(), 1);
    let deep = checked(&structure_doc(&[nested(300)]), &[Rule::FiguresAltText]);
    assert_eq!(deep.result(Rule::FiguresAltText).unwrap().findings.len(), 0);
}

#[test]
fn a_long_list_of_marked_content_counts_as_content() {
    // The first paragraph holds 20,000 marked-content items, so its alternate text has content.
    let items = (0..20_000).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let doc = structure_doc(&[format!("<< /S /Document /K [ << /S /P /Alt (a) /K [{items}] >> << /S /P /Alt (b) >> ] >>")]);
    let r = checked(&doc, &[Rule::AltTextAssociated]);
    assert_eq!(r.result(Rule::AltTextAssociated).unwrap().findings.len(), 1);
}

#[test]
fn huge_spans_do_not_size_the_table() {
    // A row of 2,000 cells, each spanning 10,000 columns, then a row of one cell.
    let wide = vec!["<< /S /TD /A << /O /Table /ColSpan 10000 >> >>".to_string(); 2_000].join(" ");
    let doc = structure_doc(&[format!(
        "<< /S /Document /K [ << /S /Table /A << /O /Table /Summary (s) >> /K [ << /S /TR /K [{wide}] >> << /S /TR /K [ << /S /TD >> ] >> ] >> ] >>"
    )]);
    let r = checked(&doc, &[Rule::TableRegularity]);
    let found = &r.result(Rule::TableRegularity).unwrap().findings;
    assert_eq!(found[0].message, "Table element: rows have between 1 and 20000000 columns");
}

#[test]
fn row_spans_carry_past_their_row() {
    // Row 1: 3,000 cells, each spanning 10,000 rows. Row 2: 3,000 cells, which start after them.
    let row1 = vec!["<< /S /TD /A << /O /Table /RowSpan 10000 >> >>".to_string(); 3_000].join(" ");
    let row2 = vec!["<< /S /TD >>".to_string(); 3_000].join(" ");
    let doc = structure_doc(&[format!(
        "<< /S /Document /K [ << /S /Table /A << /O /Table /Summary (s) >> /K [ << /S /TR /K [{row1}] >> << /S /TR /K [{row2}] >> ] >> ] >>"
    )]);
    let r = checked(&doc, &[Rule::TableRegularity]);
    let found = &r.result(Rule::TableRegularity).unwrap().findings;
    assert_eq!(found[0].message, "Table element: rows have between 3000 and 6000 columns");
}

#[test]
fn spans_that_are_not_positive_integers_read_as_one() {
    // ColSpan -3 and 0 read as 1, and 2.0 reads as 2; the first row is 4 columns wide, the second 5.
    let doc = structure_doc(&[
        "<< /S /Document /K [ << /S /Table /A << /O /Table /Summary (s) >> /K [ \
         << /S /TR /K [ << /S /TD /A << /O /Table /ColSpan -3 >> >> << /S /TD /A << /O /Table /ColSpan 0 >> >> << /S /TD /A << /O /Table /ColSpan 2.0 >> >> ] >> \
         << /S /TR /K [ << /S /TD >> << /S /TD >> << /S /TD >> << /S /TD >> << /S /TD >> ] >> ] >> ] >>"
            .into(),
    ]);
    let r = checked(&doc, &[Rule::TableRegularity]);
    assert_eq!(r.result(Rule::TableRegularity).unwrap().findings[0].message, "Table element: rows have between 4 and 5 columns");
}

#[test]
fn page_content_and_annotation_problems_are_found() {
    let mut objs = good();
    // Untagged text, no tab order, an untagged link and a field without a tooltip.
    objs[2] = objs[2].replace("/Tabs /S ", "");
    objs[3] = stream("BT /F1 12 Tf (stray) Tj ET /P << /MCID 0 >> BDC BT (ok) Tj ET EMC");
    objs[8] = "<< /Type /Annot /Subtype /Link /Rect [20 20 80 40] >>".into();
    objs[9] = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [20 60 120 80] /StructParent 2 >>".into();
    let r = check(&pdf(&objs, "/Info 8 0 R"), &Options::default());
    let mut got = failed(&r);
    got.sort();
    assert_eq!(got, [Rule::TaggedContent, Rule::TaggedAnnotations, Rule::TabOrder, Rule::FieldDescriptions]);
    assert_eq!(r.result(Rule::TaggedContent).unwrap().findings[0].message, "Page 1: 1 untagged content item");
    assert!(r.result(Rule::FieldDescriptions).unwrap().findings[0].message.contains("\"name\""));
    assert_eq!(r.result(Rule::TaggedAnnotations).unwrap().findings[0].bbox, Some([20.0, 20.0, 80.0, 40.0]));
    assert_eq!(r.result(Rule::FieldDescriptions).unwrap().findings[0].bbox, Some([20.0, 60.0, 120.0, 80.0]));
}

#[test]
fn annotation_findings_only_locate_valid_rectangles() {
    let cases = [("[80 40 20 20]", Some([20.0, 20.0, 80.0, 40.0])), ("[20 20 20 40]", None), ("[20 20 80]", None), ("[20 20 80 (bad)]", None)];
    for (rect, expected) in cases {
        let mut objs = good();
        objs[8] = format!("<< /Type /Annot /Subtype /Link /Rect {rect} >>");
        let r = checked(&pdf(&objs, "/Info 8 0 R"), &[Rule::TaggedAnnotations]);
        assert_eq!(r.result(Rule::TaggedAnnotations).unwrap().findings[0].bbox, expected, "{rect}");
    }
}

#[test]
fn scans_identity_fonts_and_long_documents() {
    // An image-only page.
    let doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> >> >>".into(),
            stream("q 200 0 0 200 0 0 cm /Im Do Q"),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
                .into(),
        ],
        "",
    );
    assert_eq!(status(&check(&doc, &Options::default()), Rule::ImageOnly), Status::Failed);
    // An Identity-H font without ToUnicode; 21 pages without bookmarks.
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count 21 >>", (0..21).map(|i| format!("{} 0 R", 6 + i)).collect::<Vec<_>>().join(" ")),
        stream("BT /F1 12 Tf <0001> Tj ET"),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Custom /Encoding /Identity-H /DescendantFonts [5 0 R] >>".into(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Custom /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>".into(),
    ];
    for _ in 0..21 {
        objs.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 3 0 R /Resources << /Font << /F1 4 0 R >> >> >>".into());
    }
    let r = check(&pdf(&objs, ""), &Options::default());
    assert_eq!(status(&r, Rule::Bookmarks), Status::Failed);
    let enc = r.result(Rule::CharacterEncoding).unwrap();
    assert_eq!((enc.status, enc.findings.len()), (Status::Failed, 1), "each font once");
    assert!(enc.findings[0].message.contains("Custom"));
    // A page range limits the page rules.
    let some = check(&pdf(&objs, ""), &Options { pages: Some(vec![3]), ..Options::default() });
    assert_eq!(some.result(Rule::CharacterEncoding).unwrap().findings[0].page, Some(3));
}

fn cid_encoding_pdf(encoding: &str, system: &str, to_unicode: bool) -> Document {
    let unicode = if to_unicode { "/ToUnicode 7 0 R" } else { "" };
    pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            stream("/P << /MCID 0 >> BDC BT /F1 12 Tf <002200230024> Tj ET EMC"),
            format!("<< /Type /Font /Subtype /Type0 /BaseFont /SyntheticCID /Encoding {encoding} /DescendantFonts [6 0 R] {unicode} >>"),
            format!("<< /Type /Font /Subtype /CIDFontType0 /BaseFont /SyntheticCID /CIDSystemInfo {system} >>"),
            stream(
                "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /SyntheticUnicode def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange 3 beginbfchar <0022> <0041> <0023> <0042> <0024> <0043> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end",
            ),
        ],
        "",
    )
}

#[test]
fn character_encoding_accepts_identity_cjk_collections() {
    for encoding in ["/Identity-H", "/Identity-V"] {
        for ordering in ["Japan1", "GB1", "CNS1", "Korea1", "KR"] {
            let system = format!("<< /Registry (Adobe) /Ordering ({ordering}) /Supplement 0 >>");
            let doc = cid_encoding_pdf(encoding, &system, false);
            let report = checked(&doc, &[Rule::CharacterEncoding]);
            let result = report.result(Rule::CharacterEncoding).unwrap();
            assert_eq!(result.status, Status::Passed, "{encoding}, Adobe-{ordering}: {:?}", result.findings);
            assert!(result.findings.is_empty());
        }
    }
}

#[test]
fn character_encoding_accepts_predefined_cmaps_without_a_known_collection() {
    // The predefined CMap and the descendant's character collection are alternative routes.
    let system = "<< /Registry (Private) /Ordering (Custom) /Supplement 0 >>";
    for name in [
        "GB-EUC-H",
        "GB-EUC-V",
        "GBK2K-H",
        "GBK2K-V",
        "UniGB-UTF16-H",
        "UniGB-UTF16-V",
        "B5pc-H",
        "B5pc-V",
        "UniCNS-UCS2-H",
        "UniCNS-UCS2-V",
        "83pv-RKSJ-H",
        "90pv-RKSJ-H",
        "90ms-RKSJ-H",
        "90ms-RKSJ-V",
        "H",
        "V",
        "UniJIS-UCS2-HW-H",
        "UniJIS-UCS2-HW-V",
        "KSCpc-EUC-H",
        "KSC-EUC-V",
        "KSCms-UHC-HW-H",
        "KSCms-UHC-HW-V",
        "UniKS-UTF16-H",
        "UniKS-UTF16-V",
        "UniAKR-UTF8-H",
        "UniAKR-UTF16-H",
        "UniAKR-UTF32-H",
    ] {
        let doc = cid_encoding_pdf(&format!("/{name}"), system, false);
        let report = checked(&doc, &[Rule::CharacterEncoding]);
        assert_eq!(status(&report, Rule::CharacterEncoding), Status::Passed, "{name}");
    }
}

#[test]
fn character_encoding_rejects_unknown_cmaps_and_foreign_collections() {
    for encoding in
        ["/Identity-H", "/Identity-V", "/Custom-H", "/UniCustom-UTF16-H", "/UniJIS-UCS2-HW-extra-H", "/83pv-RKSJ-V", "/KSCpc-EUC-V", "null"]
    {
        for system in [
            "<< /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>",
            "<< /Registry (Adobe) /Ordering (Custom) /Supplement 0 >>",
            "<< /Registry (Private) /Ordering (Japan1) /Supplement 0 >>",
            "<< /Registry (adobe) /Ordering (Japan1) /Supplement 0 >>",
            "<< /Ordering (Japan1) /Supplement 0 >>",
            "<< /Registry /Adobe /Ordering /Japan1 /Supplement 0 >>",
            "null",
        ] {
            let doc = cid_encoding_pdf(encoding, system, false);
            let report = checked(&doc, &[Rule::CharacterEncoding]);
            let result = report.result(Rule::CharacterEncoding).unwrap();
            assert_eq!(result.status, Status::Failed, "{encoding}, {system}");
            assert_eq!(result.findings.len(), 1);
            assert_eq!(result.findings[0].page, Some(0));
            assert!(result.findings[0].message.contains("SyntheticCID"));
        }
    }
    let doc = cid_encoding_pdf("/Identity-H", "<< /Registry (Private) /Ordering (Custom) /Supplement 0 >>", true);
    assert_eq!(status(&checked(&doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding), Status::Passed, "ToUnicode is still sufficient");
}

#[test]
fn character_encoding_resolves_indirect_cid_metadata() {
    use pdfcraft_cos::{Dict, ObjRef, PdfString};
    let mut doc = cid_encoding_pdf("/Identity-H", "null", false);
    let registry = doc.add(Object::String(PdfString::literal(b"Adobe".to_vec())));
    let ordering = doc.add(Object::String(PdfString::literal(b"Japan1".to_vec())));
    let mut system = Dict::new();
    system.set(b"Registry".to_vec(), Object::Ref(registry));
    system.set(b"Ordering".to_vec(), Object::Ref(ordering));
    let system = doc.add(Object::Dict(system));
    doc.update_dict(ObjRef::new(6, 0), |d| d.set(b"CIDSystemInfo".to_vec(), Object::Ref(system))).unwrap();
    let descendants = doc.add(Object::Array(vec![Object::Ref(ObjRef::new(6, 0))]));
    let encoding = doc.add(Object::Name(b"Identity-V".to_vec()));
    doc.update_dict(ObjRef::new(5, 0), |d| {
        d.set(b"DescendantFonts".to_vec(), Object::Ref(descendants));
        d.set(b"Encoding".to_vec(), Object::Ref(encoding));
    })
    .unwrap();
    let report = checked(&doc, &[Rule::CharacterEncoding]);
    assert_eq!(status(&report, Rule::CharacterEncoding), Status::Passed);
}

/// A tagged one-page document whose content shows text in Helvetica, with `annots` on its page
/// and `extra` objects from number 6 on (object 5 is the page content).
fn annotated_pdf(annots: &str, extra: &[String]) -> Document {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R /Resources << /Font << /F1 {FONT} >> >> /Annots [{annots}] >>"),
        "<< /Type /StructTreeRoot >>".into(),
        stream("/P << /MCID 0 >> BDC BT /F1 12 Tf 10 10 Td (Hello) Tj ET EMC"),
    ];
    objects.extend_from_slice(extra);
    pdf(&objects, "")
}

/// A check box whose appearance states draw the check mark in `font`, which the page content
/// never uses: objects 6 (the widget), 7 and 8 (its On and Off appearances) and 9 (the font).
fn check_box(font: &str) -> Vec<String> {
    vec![
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (Agree) /Rect [10 10 30 30] /AS /On /AP << /N << /On 7 0 R /Off 8 0 R >> >> >>".into(),
        "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << /Font << /ZaDb 9 0 R >> >> /Length 31 >>\nstream\nBT /ZaDb 12 Tf 4 4 Td (4) Tj ET\nendstream"
            .into(),
        "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Length 0 >>\nstream\n\nendstream".into(),
        font.into(),
    ]
}

/// The PDFBox corpus' AcroForm files (PDFBOX-3828, PDFBOX-4066, PDFBOX-2419 and 33 more) draw
/// their check marks in ZapfDingbats, in the check boxes' appearance streams only, without a
/// ToUnicode map. The rule read page content alone, so those fonts were never looked at.
#[test]
fn character_encoding_reads_the_fonts_of_annotation_appearances() {
    let zapf = "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>";
    let doc = annotated_pdf("6 0 R", &check_box(zapf));
    let report = check(&doc, &Options::default());
    let result = report.result(Rule::CharacterEncoding).unwrap();
    assert_eq!(result.status, Status::Failed, "{:?}", result.findings);
    assert_eq!(result.findings.len(), 1);
    assert!(result.findings[0].message.contains("ZapfDingbats"), "{}", result.findings[0].message);
    assert_eq!(result.findings[0].page, Some(0));
    // What an appearance paints is the annotation's, not untagged page content.
    assert_eq!(status(&report, Rule::TaggedContent), Status::Passed);
    assert_eq!(status(&report, Rule::ImageOnly), Status::Passed);

    // A font that no name excuses: an Identity-H font of no known collection.
    let identity = "<< /Type /Font /Subtype /Type0 /BaseFont /AppearanceCID /Encoding /Identity-H /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /AppearanceCID /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>] >>";
    let doc = annotated_pdf("6 0 R", &check_box(identity));
    let report = checked(&doc, &[Rule::CharacterEncoding]);
    let result = report.result(Rule::CharacterEncoding).unwrap();
    assert_eq!(result.status, Status::Failed, "{:?}", result.findings);
    assert!(result.findings[0].message.contains("AppearanceCID"));

    // The down appearance is read too, and a state dictionary given by reference.
    let mut objects = check_box(identity);
    objects[0] = "<< /Type /Annot /Subtype /Widget /FT /Btn /T (Agree) /Rect [10 10 30 30] /AS /Off /AP << /N 8 0 R /D 10 0 R >> >>".into();
    objects.push("<< /On 7 0 R >>".into());
    let doc = annotated_pdf("6 0 R", &objects);
    assert_eq!(status(&checked(&doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding), Status::Failed, "down appearance");

    // With a ToUnicode map, the same appearance passes.
    let mapped = "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /ToUnicode 10 0 R >>";
    let mut objects = check_box(mapped);
    objects.push(stream(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <34> <2714> endbfchar endcmap end end",
    ));
    let doc = annotated_pdf("6 0 R", &objects);
    assert_eq!(status(&checked(&doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding), Status::Passed);
}

/// Appearances that refer to themselves, to nothing, or to things that aren't streams end the
/// walk; appearances past their decode budget leave the rule to a person, without touching the
/// page content's rules.
#[test]
fn appearance_oddities_and_budgets_end_without_a_guess() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let odd = vec![
        "<< /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /AP << /N 8 0 R /R 3 0 R /D << /On 99 0 R /Off 3 0 R >> >> >>".to_string(),
        "<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /AP 9 0 R >>".into(),
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << /Me 8 0 R >> >> /Length 6 >>\nstream\n/Me Do\nendstream".into(),
        "<< /N 9 0 R >>".into(),
    ];
    let doc = annotated_pdf("6 0 R 7 0 R 99 0 R 4 0 R", &odd);
    let report = check(&doc, &Options::default());
    assert_eq!(status(&report, Rule::CharacterEncoding), Status::Passed);

    // One appearance draws a 1 MiB form 300 times: more than a page's decode budget.
    let mut doc = annotated_pdf("6 0 R", &check_box("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"));
    let mut filler = Dict::new();
    filler.set(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    let filler = doc.add(Stream::flate(filler, &vec![b' '; 1 << 20]));
    let mut xobjects = Dict::new();
    xobjects.set(b"Fm".to_vec(), Object::Ref(filler));
    let mut resources = Dict::new();
    resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
    let mut form = Dict::new();
    form.set(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    form.set(b"Resources".to_vec(), Object::Dict(resources));
    let heavy = doc.add(Stream::from_raw(form, "/Fm Do ".repeat(300).into_bytes()));
    doc.update_dict(ObjRef::new(6, 0), |w| {
        let mut states = Dict::new();
        states.set(b"On".to_vec(), Object::Ref(heavy));
        let mut ap = Dict::new();
        ap.set(b"N".to_vec(), Object::Dict(states));
        w.set(b"AP".to_vec(), Object::Dict(ap));
    })
    .unwrap();
    let report = check(&doc, &Options::default());
    assert_eq!(status(&report, Rule::CharacterEncoding), Status::Manual);
    assert_eq!(status(&report, Rule::TaggedContent), Status::Passed, "the page content was read whole");

    // A page of one image, with a check box: the check mark's text is not page text.
    let mut doc = annotated_pdf("6 0 R", &check_box("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"));
    let image = doc.add(Stream::from_raw(
        {
            let mut d = Dict::new();
            for (k, v) in [("Subtype", "Image"), ("ColorSpace", "DeviceGray")] {
                d.set(k.as_bytes().to_vec(), Object::Name(v.as_bytes().to_vec()));
            }
            for k in ["Width", "Height"] {
                d.set(k.as_bytes().to_vec(), Object::Int(1));
            }
            d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
            d
        },
        vec![0],
    ));
    let content = doc.add(Stream::from_raw(Dict::new(), b"/Artifact BMC q 200 0 0 200 0 0 cm /Im Do Q EMC".to_vec()));
    doc.update_dict(ObjRef::new(3, 0), |p| {
        let mut xobjects = Dict::new();
        xobjects.set(b"Im".to_vec(), Object::Ref(image));
        let mut resources = Dict::new();
        resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
        p.set(b"Resources".to_vec(), Object::Dict(resources));
        p.set(b"Contents".to_vec(), Object::Ref(content));
    })
    .unwrap();
    assert_eq!(status(&check(&doc, &Options::default()), Rule::ImageOnly), Status::Failed);
}

/// ZapfDingbats' built-in glyph names (a1 to a191) map to no Unicode value, and a symbolic
/// TrueType font has no glyph names to go by, so neither passes by its name alone (PDFBOX-2710,
/// PDFBOX-2164 and PDFBOX-2543 in the PDFBox corpus). Symbol, as a Type 1 font, still does: ISO
/// 14289-1 7.21.7 accepts the Symbol font's named characters.
#[test]
fn character_encoding_needs_a_map_for_zapfdingbats_and_symbolic_truetype() {
    let one = |font: &str| {
        let doc = pdf(
            &[
                "<< /Type /Catalog /Pages 2 0 R >>".into(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
                stream("BT /F1 12 Tf 10 10 Td (4) Tj ET"),
                font.into(),
            ],
            "",
        );
        status(&checked(&doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding)
    };
    for (font, expected) in [
        ("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>", Status::Failed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /FontDescriptor << /Flags 32 >> >>", Status::Failed),
        ("<< /Type /Font /Subtype /TrueType /BaseFont /Symbol /FontDescriptor << /Flags 4 >> >>", Status::Failed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /Symbol >>", Status::Passed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /Symbol /FontDescriptor << /Flags 4 >> >>", Status::Passed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /Encoding /WinAnsiEncoding >>", Status::Passed),
        ("<< /Type /Font /Subtype /TrueType /BaseFont /ZapfDingbats /FontDescriptor << /Flags 32 >> >>", Status::Passed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>", Status::Passed),
        // An encoding dictionary that changes nothing leaves the built-in encoding (ISO 32000-2
        // Table 112); one with a base encoding or differences is the font's own declaration.
        ("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /Encoding << /Type /Encoding >> >>", Status::Failed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /Encoding << /BaseEncoding /WinAnsiEncoding >> >>", Status::Passed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /Encoding << /Differences [52 /four] >> >>", Status::Passed),
        ("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << >> >>", Status::Passed),
    ] {
        assert_eq!(one(font), expected, "{font}");
    }
}

/// Two pages, page 1 with `/F1` Helvetica and page 2 with `/F1` ZapfDingbats (objects 6 and 7),
/// each with an empty content stream (10) and widgets: page 1 `annots1`, page 2 `annots2`. Object 8
/// and 9 are widgets whose normal appearance is object 11, `appearance`.
fn two_page_appearances(annots1: &str, annots2: &str, appearance: &str) -> Document {
    let widget = "<< /Type /Annot /Subtype /Widget /FT /Btn /T (Agree) /Rect [10 10 30 30] /AP << /N 11 0 R >> >>";
    pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 10 0 R /Resources << /Font << /F1 6 0 R >> >> /Annots [{annots1}] >>"
            ),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 10 0 R /Resources << /Font << /F1 7 0 R >> >> /Annots [{annots2}] >>"
            ),
            "<< /Type /StructTreeRoot >>".into(),
            FONT.into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>".into(),
            widget.into(),
            widget.into(),
            stream(""),
            appearance.into(),
        ],
        "",
    )
}

/// An appearance's fonts are found however its text selects one and however its stream is
/// compressed: an ExtGState's /Font through `gs` (ISO 32000-2 Table 57), and a Flate predictor
/// given in /DecodeParms by reference, in the appearance and in a form it draws.
#[test]
fn appearance_fonts_are_found_through_gs_and_indirect_decode_parameters() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let encoding = |doc: &Document| status(&checked(doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding);
    // ZapfDingbats (object 7) selected by `/GS1 gs`, with no Tf.
    let draws = "BT /GS1 gs 4 4 Td (4) Tj ET";
    let by_gs = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << /ExtGState << /GS1 << /Font [7 0 R 12] >> >> >> /Length {} >>\nstream\n{draws}\nendstream",
        draws.len()
    );
    assert_eq!(encoding(&two_page_appearances("8 0 R", "", &by_gs)), Status::Failed);
    // Behind a PNG predictor whose parameters are an indirect dictionary: every byte after a zero.
    let predicted = |doc: &mut Document, text: &str, resources: Dict| {
        let parms = doc.add(Object::Dict(Dict::from_iter([(b"Predictor".to_vec(), Object::Int(10)), (b"Columns".to_vec(), Object::Int(1))])));
        let rows: Vec<u8> = text.bytes().flat_map(|b| [0, b]).collect();
        let mut dict = Dict::new();
        dict.set(b"Subtype".to_vec(), Object::name("Form"));
        dict.set(b"Resources".to_vec(), Object::Dict(resources));
        let mut s = Stream::flate(dict, &rows);
        s.dict.set(b"DecodeParms".to_vec(), Object::Ref(parms));
        s
    };
    let zadb = Dict::from_iter([(b"Font".to_vec(), Object::Dict(Dict::from_iter([(b"ZaDb".to_vec(), Object::Ref(ObjRef::new(7, 0)))])))]);
    let mut doc = two_page_appearances("8 0 R", "", "null");
    let appearance = predicted(&mut doc, "BT /ZaDb 12 Tf 4 4 Td (4) Tj ET", zadb.clone());
    doc.set(ObjRef::new(11, 0), appearance);
    assert_eq!(encoding(&doc), Status::Failed, "the appearance");
    let mut doc = two_page_appearances("8 0 R", "", "null");
    let inner = predicted(&mut doc, "BT /ZaDb 12 Tf 4 4 Td (4) Tj ET", zadb);
    let inner = doc.add(inner);
    let outer = Dict::from_iter([(b"XObject".to_vec(), Object::Dict(Dict::from_iter([(b"Fm".to_vec(), Object::Ref(inner))])))]);
    let appearance = predicted(&mut doc, "/Fm Do", outer);
    doc.set(ObjRef::new(11, 0), appearance);
    assert_eq!(encoding(&doc), Status::Failed, "a form the appearance draws");
}

/// An appearance stream that decodes only up to damage is no pass: the font the damage hid may
/// be unmapped, so with nothing found the rule is left to a manual check.
#[test]
fn a_damaged_appearance_stream_leaves_character_encoding_to_a_manual_check() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let encoding = |doc: &Document| status(&checked(doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding);
    let zadb = Dict::from_iter([(b"Font".to_vec(), Object::Dict(Dict::from_iter([(b"ZaDb".to_vec(), Object::Ref(ObjRef::new(7, 0)))])))]);
    // Paths that paint nothing, then ZapfDingbats text.
    let text: String = (0..400).map(|i| format!("{} {} m ", i * 7 % 13, i * 11 % 17)).collect::<String>() + "n BT /ZaDb 12 Tf 4 4 Td (4) Tj ET";
    let mut dict = Dict::new();
    dict.set(b"Subtype".to_vec(), Object::name("Form"));
    dict.set(b"Resources".to_vec(), Object::Dict(zadb));
    let whole = Stream::flate(dict, text.as_bytes());
    let mut doc = two_page_appearances("8 0 R", "", "null");
    doc.set(ObjRef::new(11, 0), whole.clone());
    assert_eq!(encoding(&doc), Status::Failed, "read whole");
    // Cut off halfway: the ZapfDingbats text is lost with the rest.
    let cut = whole.raw.get(..whole.raw.len() / 2).unwrap().to_vec();
    doc.set(ObjRef::new(11, 0), Stream::from_raw(whole.dict.clone(), cut));
    assert_eq!(encoding(&doc), Status::Manual, "read up to the damage");
}

/// An appearance is read once per resource context, and again where a walk of it was cut short;
/// one past the form depth limit, or that is not a form XObject, is no guess either way.
#[test]
fn appearance_walks_follow_their_resources_their_budget_and_their_type() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let encoding = |doc: &Document| status(&checked(doc, &[Rule::CharacterEncoding]), Rule::CharacterEncoding);
    // No /Resources of its own: /F1 is Helvetica on page 1 and ZapfDingbats on page 2.
    let draws = "BT /F1 12 Tf 4 4 Td (4) Tj ET";
    let bare = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Length {} >>\nstream\n{draws}\nendstream", draws.len());
    assert_eq!(encoding(&two_page_appearances("8 0 R", "9 0 R", &bare)), Status::Failed, "page 2's /F1 is read");
    assert_eq!(encoding(&two_page_appearances("8 0 R", "", &bare)), Status::Passed);

    // A walk cut short on page 1, past the budget a heavy appearance spent, is read again on page 2.
    let own = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << /Font << /ZaDb 7 0 R >> >> /Length {} >>\nstream\n{}\nendstream",
        draws.len(),
        draws.replace("/F1", "/ZaDb")
    );
    let mut doc = two_page_appearances("8 0 R 9 0 R", "9 0 R", &own);
    let mut filler = Dict::new();
    filler.set(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    let filler = doc.add(Stream::flate(filler, &vec![b' '; 1 << 20]));
    let mut xobjects = Dict::new();
    xobjects.set(b"Fm".to_vec(), Object::Ref(filler));
    let mut resources = Dict::new();
    resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
    let mut form = Dict::new();
    form.set(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    form.set(b"Resources".to_vec(), Object::Dict(resources));
    let heavy = doc.add(Stream::from_raw(form, "/Fm Do ".repeat(300).into_bytes()));
    doc.update_dict(ObjRef::new(8, 0), |w| {
        let mut ap = Dict::new();
        ap.set(b"N".to_vec(), Object::Ref(heavy));
        w.set(b"AP".to_vec(), Object::Dict(ap));
    })
    .unwrap();
    // Page 1 alone: its walk is cut short before the appearance's font, so it can't tell.
    let first = check(&doc, &Options { rules: [Rule::CharacterEncoding].into(), pages: Some(vec![0]) });
    assert_eq!(status(&first, Rule::CharacterEncoding), Status::Manual, "page 1 is cut short");
    assert_eq!(encoding(&doc), Status::Failed, "read again with page 2's budget");

    // ZapfDingbats in the fourteenth form down from the appearance: past the depth limit.
    let nested = |levels: usize| {
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [5 0 R] >>".into(),
            stream(""),
            "<< /Type /Annot /Subtype /Widget /Rect [10 10 30 30] /AP << /N 6 0 R >> >>".into(),
        ];
        for i in 0..levels {
            let next = 7 + i;
            objs.push(format!(
                "<< /Subtype /Form /BBox [0 0 20 20] /Resources << /XObject << /Fm {next} 0 R >> >> /Length 6 >>\nstream\n/Fm Do\nendstream"
            ));
        }
        objs.push(format!(
            "<< /Subtype /Form /BBox [0 0 20 20] /Resources << /Font << /ZaDb {} 0 R >> >> /Length {} >>\nstream\n{}\nendstream",
            7 + levels,
            draws.len(),
            draws.replace("/F1", "/ZaDb")
        ));
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>".into());
        encoding(&pdf(&objs, ""))
    };
    assert_eq!(nested(3), Status::Failed);
    assert_eq!(nested(13), Status::Manual, "past the depth limit");

    // An appearance that doesn't decode at all (nine filters, past the chain the decoder reads)
    // may select any font: it can't tell either.
    let undecodable = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Filter [{}] /Length 1 >>
stream
>
endstream",
        "/ASCIIHexDecode ".repeat(9)
    );
    assert_eq!(encoding(&two_page_appearances("8 0 R", "", &undecodable)), Status::Manual, "an undecodable appearance");

    // An appearance state that is an image is not read as content.
    let image = format!(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Resources << /Font << /F1 7 0 R >> >> /Length {} >>\nstream\n{draws}\nendstream",
        draws.len()
    );
    assert_eq!(encoding(&two_page_appearances("8 0 R", "", &image)), Status::Passed);

    // Without the Character Encoding rule, appearances are not read at all.
    let doc = two_page_appearances("8 0 R", "9 0 R", &own);
    let pages = pdfcraft_model::pages(&doc);
    assert!(!content::Scan::run(&doc, &pages, &[0, 1], true).fonts.is_empty());
    assert!(content::Scan::run(&doc, &pages, &[0, 1], false).fonts.is_empty());
}

#[test]
fn rules_have_ids_and_the_report_lists_them() {
    assert_eq!(Rule::ALL.len(), 32);
    for r in Rule::ALL {
        assert_eq!(Rule::from_id(r.id()), Some(r));
    }
    let per: Vec<usize> = Category::ALL.iter().map(|c| Rule::ALL.iter().filter(|r| r.category() == *c).count()).collect();
    assert_eq!(per, [8, 9, 2, 5, 5, 2, 1]);
    let doc = pdf(&good(), "/Info 8 0 R");
    let report = check(&doc, &Options::default());
    let html = report_html(&report, "a<b>.pdf", "2026-10-02", "en", &in_english);
    assert!(html.contains("a&lt;b&gt;.pdf") && html.contains("Accessibility permission flag") && html.contains("Needs manual check: 5"));
    assert!(html.contains("<h3>Headings</h3>"));
    // In another language every word of ours is said in it, down to the `lang`; the file name is the
    // file's own and stays as it is.
    let other = report_html(&report, "a<b>.pdf", "2026-10-02", "es", &|w| format!("«{w}»"));
    assert!(other.contains("<html lang=\"es\">") && other.contains("<h3>«Headings»</h3>") && other.contains("a&lt;b&gt;.pdf"));
    assert!(!other.contains(">Headings<"), "an English heading is left in the report: {other}");
    let manual_only = Report { results: vec![RuleResult { rule: Rule::LogicalReadingOrder, status: Status::Manual, findings: Vec::new() }] };
    let manual_html = report_html(&manual_only, "review.pdf", "2026-10-02", "en", &in_english);
    assert!(manual_html.contains("<p>Needs manual check: 1</p>"));
    assert!(!manual_html.contains("no problems"));
    let all_passed = Report { results: vec![RuleResult { rule: Rule::LogicalReadingOrder, status: Status::Passed, findings: Vec::new() }] };
    let passed_html = report_html(&all_passed, "review.pdf", "2026-10-02", "en", &in_english);
    assert!(passed_html.contains("<p>The checker found no problems in this document.</p>"), "{passed_html}");
}

fn figures_doc() -> Document {
    pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 /Resources << /XObject << /Im 10 0 R >> >> >>"
                .into(),
            stream(
                "/Figure << /MCID 0 >> BDC q 40 0 0 20 10 150 cm /Im Do Q EMC \
                 /Photo << /MCID 1 >> BDC 100 100 50 30 re f EMC",
            ),
            "<< /Type /StructTreeRoot /K 6 0 R /ParentTree 9 0 R /RoleMap << /Photo /Figure >> >>".into(),
            "<< /S /Document /P 5 0 R /K [7 0 R 8 0 R] >>".into(),
            "<< /S /Figure /P 6 0 R /Pg 3 0 R /K 0 >>".into(),
            "<< /S /Photo /P 6 0 R /Pg 3 0 R /Alt (A bar) /K 1 >>".into(),
            "<< /Nums [0 [7 0 R 8 0 R]] >>".into(),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
                .into(),
        ],
        "",
    )
}

#[test]
fn figures_are_listed_with_their_alt_text_and_place() {
    let doc = figures_doc();
    let f = figures(&doc);
    assert_eq!(f.len(), 2, "role-mapped Photo counts");
    assert_eq!((f[0].page, f[0].alt.as_deref(), f[0].bbox), (Some(0), None, Some([10.0, 150.0, 50.0, 170.0])));
    assert_eq!((f[1].alt.as_deref(), f[1].bbox), (Some("A bar"), Some([100.0, 100.0, 150.0, 130.0])));
    let report = check(&doc, &Options { rules: [Rule::FiguresAltText].into(), pages: None });
    let finding = &report.result(Rule::FiguresAltText).unwrap().findings[0];
    assert_eq!((finding.object, finding.page, finding.bbox), (Some(f[0].obj), Some(0), f[0].bbox));
}

#[test]
fn tag_content_lists_direct_marked_content() {
    let doc = figures_doc();
    let tags = tags(&doc);
    let first = tag_content(&doc, tags[1].object).unwrap();
    let second = tag_content(&doc, tags[2].object).unwrap();
    assert_eq!((first[0].page, first[0].mcid, first[0].text.as_str()), (Some(0), 0, ""));
    assert_eq!((second[0].page, second[0].mcid, second[0].text.as_str()), (Some(0), 1, ""));
}

#[test]
fn sibling_tags_move_in_reading_order_without_changing_content() {
    let mut doc = figures_doc();
    let before: Vec<_> = tags(&doc).into_iter().map(|tag| tag.object.num).collect();
    assert_eq!(before, [6, 7, 8]);
    let content = doc.get(pdfcraft_cos::ObjRef::new(4, 0));
    move_tag(&mut doc, pdfcraft_cos::ObjRef::new(8, 0), pdfcraft_cos::ObjRef::new(7, 0), TagPlacement::Before).unwrap();
    assert_eq!(tags(&doc).into_iter().map(|tag| tag.object.num).collect::<Vec<_>>(), [6, 8, 7]);
    assert_eq!(doc.get(pdfcraft_cos::ObjRef::new(4, 0)), content, "page content stays unchanged");
    assert_eq!(
        move_tag(&mut doc, pdfcraft_cos::ObjRef::new(8, 0), pdfcraft_cos::ObjRef::new(7, 0), TagPlacement::Before),
        Err(TagError::AlreadyThere)
    );
    move_tag(&mut doc, pdfcraft_cos::ObjRef::new(8, 0), pdfcraft_cos::ObjRef::new(7, 0), TagPlacement::After).unwrap();
    assert_eq!(tags(&doc).into_iter().map(|tag| tag.object.num).collect::<Vec<_>>(), [6, 7, 8]);
    assert_eq!(
        move_tag(&mut doc, pdfcraft_cos::ObjRef::new(8, 0), pdfcraft_cos::ObjRef::new(6, 0), TagPlacement::Before),
        Err(TagError::NotSiblings)
    );
    assert_eq!(
        move_tag(&mut doc, pdfcraft_cos::ObjRef::new(8, 1), pdfcraft_cos::ObjRef::new(7, 0), TagPlacement::Before),
        Err(TagError::NotSiblings)
    );
    doc.update_dict(pdfcraft_cos::ObjRef::new(6, 0), |d| {
        d.set(
            b"K".to_vec(),
            pdfcraft_cos::Object::Array(vec![
                pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(7, 0)),
                pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(8, 0)),
                pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(7, 0)),
            ]),
        );
    })
    .unwrap();
    assert_eq!(
        move_tag(&mut doc, pdfcraft_cos::ObjRef::new(8, 0), pdfcraft_cos::ObjRef::new(7, 0), TagPlacement::After),
        Err(TagError::AmbiguousChildren)
    );
}

#[test]
fn setting_alt_text_and_marking_decorative() {
    let mut doc = figures_doc();
    let f = figures(&doc);
    set_alt(&mut doc, f[0].obj, Some("  A grey square ")).unwrap();
    assert_eq!(figures(&doc)[0].alt.as_deref(), Some("A grey square"));
    let r = check(&doc, &Options { rules: [Rule::FiguresAltText].into(), pages: None });
    assert_eq!(r.result(Rule::FiguresAltText).unwrap().status, Status::Passed);
    set_alt(&mut doc, f[0].obj, None).unwrap();
    assert_eq!(figures(&doc)[0].alt, None);
    assert_eq!(set_alt(&mut doc, pdfcraft_cos::ObjRef::new(6, 0), Some("x")), Err(AltError::NotAFigure(6)));
    // Decorative: the figure leaves the tags and its content becomes an artifact.
    mark_decorative(&mut doc, f[0].obj).unwrap();
    let left = figures(&doc);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].alt.as_deref(), Some("A bar"));
    let r = check(&doc, &Options { rules: [Rule::FiguresAltText, Rule::TaggedContent].into(), pages: None });
    assert_eq!(failed(&r), Vec::<Rule>::new(), "{:?}", r.results);
    let pages = pdfcraft_model::pages(&doc);
    let c = doc.resolve(pages[0].dict.get(b"Contents").unwrap());
    let pdfcraft_cos::Object::Stream(c) = &*c else { panic!("one content stream") };
    let text = String::from_utf8(c.decoded().unwrap()).unwrap();
    assert!(text.contains("/Artifact BMC") && !text.contains("/MCID 0"), "{text}");
}

#[test]
fn marking_a_leaf_tag_as_an_artifact_preserves_appearance_and_structure_integrity() {
    let mut doc = figures_doc();
    let page = pdfcraft_model::pages(&doc)[0].obj;
    mark_tag_artifact(&mut doc, pdfcraft_cos::ObjRef::new(7, 0)).unwrap();
    assert_eq!(tags(&doc).into_iter().map(|tag| tag.object.num).collect::<Vec<_>>(), [6, 8]);
    let c = doc.resolve(doc.get(page).as_dict().unwrap().get(b"Contents").unwrap());
    let pdfcraft_cos::Object::Stream(c) = &*c else { panic!("one content stream") };
    let text = String::from_utf8(c.decoded().unwrap()).unwrap();
    assert!(text.contains("/Artifact BMC") && !text.contains("/MCID 0"), "{text}");
    let report = check(&doc, &Options { rules: [Rule::TaggedContent, Rule::FiguresAltText].into(), pages: None });
    assert_eq!(failed(&report), Vec::<Rule>::new(), "{:?}", report.results);
    assert_eq!(mark_tag_artifact(&mut doc, pdfcraft_cos::ObjRef::new(6, 0)), Err(ArtifactError::HasChildren));
    assert_eq!(mark_tag_artifact(&mut doc, pdfcraft_cos::ObjRef::new(7, 0)), Err(ArtifactError::NotATag(7)));
}

#[test]
fn marking_decorative_survives_a_parent_tree_with_an_unpaired_key() {
    // A trailing key without a value, matching the page's StructParents (#1809), and the same
    // with no valid pair at all.
    let tree = |nums: &str| pdf(&[format!("<< /Nums {nums} >>")], "").get(pdfcraft_cos::ObjRef::new(1, 0)).as_ref().clone();
    for (nums, cleared) in [("[0 [7 0 R 8 0 R] 0]", "[0 [null 8 0 R] 0]"), ("[0]", "[0]")] {
        let mut doc = figures_doc();
        let pt = pdfcraft_cos::ObjRef::new(9, 0);
        doc.set(pt, tree(nums));
        let f = figures(&doc);
        mark_decorative(&mut doc, f[0].obj).unwrap();
        assert_eq!(figures(&doc).len(), 1, "{nums}");
        // The pair is cleared and the unpaired key is kept as it was.
        assert_eq!(*doc.get(pt), tree(cleared), "{nums}");
    }
}

/// `figures_doc` with its property lists named in the page resources (one inline, one indirect)
/// instead of written inline in the content.
fn named_figures_doc() -> Document {
    pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 \
             /Resources << /XObject << /Im 10 0 R >> /Properties << /P0 << /MCID 0 >> /P1 11 0 R /Other << /Note (kept) >> >> >> >>"
                .into(),
            stream(
                "/Figure /P0 BDC q 40 0 0 20 10 150 cm /Im Do Q EMC \
                 /Photo /P1 BDC 100 100 50 30 re f EMC",
            ),
            "<< /Type /StructTreeRoot /K 6 0 R /ParentTree 9 0 R /RoleMap << /Photo /Figure >> >>".into(),
            "<< /S /Document /P 5 0 R /K [7 0 R 8 0 R] >>".into(),
            "<< /S /Figure /P 6 0 R /Pg 3 0 R /K 0 >>".into(),
            "<< /S /Photo /P 6 0 R /Pg 3 0 R /Alt (A bar) /K 1 >>".into(),
            "<< /Nums [0 [7 0 R 8 0 R]] >>".into(),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
                .into(),
            "<< /MCID 1 >>".into(),
        ],
        "",
    )
}

#[test]
fn named_property_lists_are_found_and_marked_decorative_like_inline_ones() {
    let (mut inline, mut named) = (figures_doc(), named_figures_doc());
    let place = |doc: &Document| figures(doc).into_iter().map(|f| (f.obj, f.page, f.alt, f.bbox)).collect::<Vec<_>>();
    assert_eq!(place(&named), place(&inline), "both figures, placed where their content is drawn");
    for doc in [&mut inline, &mut named] {
        mark_decorative(doc, pdfcraft_cos::ObjRef::new(8, 0)).unwrap();
        let left = figures(doc);
        assert_eq!((left.len(), left[0].obj.num, left[0].bbox), (1, 7, Some([10.0, 150.0, 50.0, 170.0])));
        let pages = pdfcraft_model::pages(doc);
        let c = doc.resolve(pages[0].dict.get(b"Contents").unwrap());
        let Object::Stream(c) = &*c else { panic!("one content stream") };
        let text = String::from_utf8(c.decoded().unwrap()).unwrap();
        assert!(text.contains("/Artifact BMC") && !text.contains("/P1") && !text.contains("/MCID 1"), "{text}");
        assert!(text.contains("/Im Do"), "the drawing itself stays: {text}");
        let nums = doc.get(pdfcraft_cos::ObjRef::new(9, 0)).as_dict().and_then(|d| d.get(b"Nums").cloned());
        assert_eq!(
            nums,
            Some(Object::Array(vec![Object::Int(0), Object::Array(vec![Object::Ref(pdfcraft_cos::ObjRef::new(7, 0)), Object::Null])])),
            "the parent tree no longer points MCID 1 at the removed figure"
        );
        let r = check(doc, &Options { rules: [Rule::FiguresAltText, Rule::TaggedContent].into(), pages: None });
        assert_eq!(r.result(Rule::TaggedContent).unwrap().status, Status::Passed, "{:?}", r.results);
    }
    let props = pdfcraft_model::pages(&named)[0].dict.get(b"Resources").and_then(|r| named.resolve(r).as_dict().cloned());
    let props = props.and_then(|r| r.get(b"Properties").and_then(|p| named.resolve(p).as_dict().cloned())).unwrap();
    assert!(props.contains(b"P0") && props.contains(b"P1") && props.contains(b"Other"), "resources are left as they were");
}

#[test]
fn mark_tag_artifact_finds_named_property_lists_and_indirect_mcrs() {
    use pdfcraft_cos::{Dict, ObjRef, Object};
    let mut doc = named_figures_doc();
    let mcr = doc.add(Object::Dict([(b"Type".to_vec(), Object::name("MCR")), (b"MCID".to_vec(), Object::Int(0))].into_iter().collect::<Dict>()));
    doc.update_dict(ObjRef::new(7, 0), |d| d.set(b"K".to_vec(), Object::Ref(mcr))).unwrap();
    assert_eq!(figures(&doc)[0].bbox, Some([10.0, 150.0, 50.0, 170.0]), "indirect MCR is resolved for figure bounds");

    for (tag, gone) in [(ObjRef::new(7, 0), "/P0"), (ObjRef::new(8, 0), "/P1")] {
        mark_tag_artifact(&mut doc, tag).unwrap();
        let pages = pdfcraft_model::pages(&doc);
        let c = doc.resolve(pages[0].dict.get(b"Contents").unwrap());
        let Object::Stream(c) = &*c else { panic!("one content stream") };
        let text = String::from_utf8(c.decoded().unwrap()).unwrap();
        assert!(text.contains("/Artifact BMC") && !text.contains(gone), "{text}");
    }
    assert_eq!(tags(&doc).into_iter().map(|t| t.object.num).collect::<Vec<_>>(), [6]);
    let nums = doc.get(ObjRef::new(9, 0)).as_dict().and_then(|d| d.get(b"Nums").cloned());
    assert_eq!(nums, Some(Object::Array(vec![Object::Int(0), Object::Array(vec![Object::Null, Object::Null])])));
    let r = check(&doc, &Options { rules: [Rule::FiguresAltText, Rule::TaggedContent].into(), pages: None });
    assert_eq!(failed(&r), Vec::<Rule>::new(), "{:?}", r.results);
}

#[test]
fn mark_tag_artifact_validates_parent_and_all_mcids_before_mutating_document() {
    use pdfcraft_cos::{ObjRef, Object};

    // Missing /P on the tag must fail before touching /Contents or /ParentTree.
    let mut no_parent = figures_doc();
    let before_contents = no_parent.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned();
    let before_pt = no_parent.get(ObjRef::new(9, 0)).as_ref().clone();
    no_parent
        .update_dict(ObjRef::new(7, 0), |d| {
            d.remove(b"P");
        })
        .unwrap();
    assert_eq!(mark_tag_artifact(&mut no_parent, ObjRef::new(7, 0)), Err(ArtifactError::NoParent));
    assert_eq!(no_parent.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), before_contents);
    assert_eq!(*no_parent.get(ObjRef::new(9, 0)), before_pt);

    // Duplicate entry in parent's /K must fail with AmbiguousParent before touching /Contents or /ParentTree.
    let mut dup_parent = figures_doc();
    dup_parent
        .update_dict(ObjRef::new(6, 0), |d| {
            d.set(b"K".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(7, 0)), Object::Ref(ObjRef::new(8, 0)), Object::Ref(ObjRef::new(7, 0))]));
        })
        .unwrap();
    assert_eq!(mark_tag_artifact(&mut dup_parent, ObjRef::new(7, 0)), Err(ArtifactError::AmbiguousParent));
    assert_eq!(dup_parent.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), before_contents);
    assert_eq!(*dup_parent.get(ObjRef::new(9, 0)), before_pt);

    // Partial MCID match (MCID 0 present, MCID 99 absent) must fail with ContentNotFound in
    // mark_tag_artifact without mutating /Contents, while mark_decorative still converts MCID 0.
    let mut partial = figures_doc();
    partial.update_dict(ObjRef::new(7, 0), |d| d.set(b"K".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(99)]))).unwrap();
    assert_eq!(mark_tag_artifact(&mut partial, ObjRef::new(7, 0)), Err(ArtifactError::ContentNotFound));
    assert_eq!(partial.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), before_contents);
    assert_eq!(*partial.get(ObjRef::new(9, 0)), before_pt);
    mark_decorative(&mut partial, ObjRef::new(7, 0)).unwrap();
    assert_ne!(partial.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), before_contents);
    assert_ne!(*partial.get(ObjRef::new(9, 0)), before_pt);

    // When none of a figure's MCIDs appear on the page, mark_decorative leaves /Contents and /ParentTree untouched.
    let mut absent = figures_doc();
    absent.update_dict(ObjRef::new(7, 0), |d| d.set(b"K".to_vec(), Object::Int(99))).unwrap();
    mark_decorative(&mut absent, ObjRef::new(7, 0)).unwrap();
    assert_eq!(absent.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), before_contents);
    assert_eq!(*absent.get(ObjRef::new(9, 0)), before_pt);
}

/// zlib data that reads as `readable` and is then damaged, with more of the stream after the
/// damage: a stored block, then a block of the reserved type (RFC 1951 §3.2.3), then `rest`.
fn damaged_flate(readable: &[u8], rest: &[u8]) -> pdfcraft_cos::Stream {
    let len = u16::try_from(readable.len()).unwrap();
    let mut raw = vec![0x78, 0x01, 0x00];
    raw.extend_from_slice(&len.to_le_bytes());
    raw.extend_from_slice(&(!len).to_le_bytes());
    raw.extend_from_slice(readable);
    raw.push(0x07);
    raw.extend_from_slice(rest);
    let mut dict = pdfcraft_cos::Dict::new();
    dict.set(b"Filter".to_vec(), pdfcraft_cos::Object::name("FlateDecode"));
    pdfcraft_cos::Stream::from_raw(dict, raw)
}

/// A tag's content in a stream damaged partway stays tagged: rewriting the stream from what
/// decoded would lose what follows the damage. Nothing changes, the structure tree and the stream
/// included. Content in a whole stream before a damaged one is marked, and the damaged one kept
/// as stored.
#[test]
fn a_tags_content_in_a_stream_damaged_partway_is_not_rewritten() {
    use pdfcraft_cos::{ObjRef, Object};
    let content = b"/Figure << /MCID 0 >> BDC q 40 0 0 20 10 150 cm /Im Do Q EMC /Photo << /MCID 1 >> BDC 100 100 50 30 re f EMC\n";
    let damaged = damaged_flate(content, b"0 0 1 rg 0 0 10 10 re f");
    let mut doc = figures_doc();
    doc.set(ObjRef::new(4, 0), damaged.clone());
    let contents = |doc: &Document| doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned();
    let state = |doc: &Document| (contents(doc), doc.get(ObjRef::new(9, 0)), doc.get(ObjRef::new(6, 0)), doc.get(ObjRef::new(4, 0)));
    let before = state(&doc);
    assert_eq!(figures(&doc).len(), 2, "read up to the damage");
    assert_eq!(mark_tag_artifact(&mut doc, ObjRef::new(7, 0)), Err(ArtifactError::Damaged));
    assert_eq!(mark_decorative(&mut doc, ObjRef::new(7, 0)), Err(AltError::Damaged));
    assert_eq!(state(&doc), before);

    let mut doc = figures_doc();
    let other = doc.add(damaged_flate(b"0 g\n", b"0 0 1 rg 0 0 10 10 re f"));
    doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(4, 0)), Object::Ref(other)])))
        .unwrap();
    mark_tag_artifact(&mut doc, ObjRef::new(7, 0)).unwrap();
    let Some(Object::Array(list)) = contents(&doc) else { panic!("contents {:?}", contents(&doc)) };
    assert_ne!(list.first(), Some(&Object::Ref(ObjRef::new(4, 0))), "the tag's stream is rewritten");
    assert_eq!(list.get(1), Some(&Object::Ref(other)), "kept as stored");
}

/// What follows the damage is unknown, the syntax the next stream starts in too, so a tag's
/// content in a stream after a damaged one stays tagged. Here a comment the damage leaves open
/// runs on into the next stream, up to its first end of line, and a string starting there reads
/// as operators, among them what looks like the figure's content: rewritten, it would change the
/// string. Nothing changes, the structure tree included.
#[test]
fn a_tags_content_after_a_damaged_stream_is_not_rewritten() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let in_a_string = b"(a note\n/Figure << /MCID 0 >> BDC 0 g EMC\n) pop /Photo << /MCID 1 >> BDC 100 100 50 30 re f EMC";
    for (damaged, after) in [(b"0 g\n".as_slice(), None), (b"0 g % a comment".as_slice(), Some(in_a_string.as_slice()))] {
        let mut doc = figures_doc();
        if let Some(after) = after {
            doc.set(ObjRef::new(4, 0), Stream::from_raw(Dict::new(), after.to_vec()));
        }
        let first = doc.add(damaged_flate(damaged, b"\n0 0 1 rg 0 0 10 10 re f"));
        doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(first), Object::Ref(ObjRef::new(4, 0))])))
            .unwrap();
        let state = |doc: &Document| {
            (doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), doc.get(ObjRef::new(9, 0)), doc.get(ObjRef::new(6, 0)))
        };
        let before = state(&doc);
        assert_eq!(mark_tag_artifact(&mut doc, ObjRef::new(7, 0)), Err(ArtifactError::Damaged), "{damaged:?}");
        assert_eq!(mark_decorative(&mut doc, ObjRef::new(7, 0)), Err(AltError::Damaged), "{damaged:?}");
        assert_eq!(state(&doc), before, "{damaged:?}");
    }
}

/// A page may split its content between an operator's operands and its keyword. When the operands
/// of the figure's `BDC` end the stream before one damaged from its start or one that doesn't
/// decode, the `BDC` the page reads is in what wasn't read: joined without it, those operands and
/// the next tag's read as one `BDC`, which reaches into the stream after it. Neither marking
/// changes anything, the structure tree included.
#[test]
fn a_tags_operands_before_a_stream_not_read_whole_are_not_rewritten() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let rest = b" BDC q 40 0 0 20 10 150 cm /Im Do Q EMC";
    for damaged in [true, false] {
        let mut doc = figures_doc();
        doc.set(ObjRef::new(4, 0), Stream::from_raw(Dict::new(), b"/Figure << /MCID 0 >>".to_vec()));
        let hidden = if damaged {
            damaged_flate(b"", rest)
        } else {
            let filter = doc.add(Object::name("FlateDecode"));
            let mut s = Stream::flate(Dict::new(), rest);
            s.dict.set(b"Filter".to_vec(), Object::Ref(filter));
            s
        };
        let hidden = doc.add(hidden);
        let after = doc.add(Object::Stream(Stream::from_raw(Dict::new(), b"/Photo << /MCID 1 >> BDC 100 100 50 30 re f EMC".to_vec())));
        let listed = Object::Array(vec![Object::Ref(ObjRef::new(4, 0)), Object::Ref(hidden), Object::Ref(after)]);
        doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), listed)).unwrap();
        let state = |doc: &Document| {
            (doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), doc.get(ObjRef::new(9, 0)), doc.get(ObjRef::new(6, 0)))
        };
        let before = state(&doc);
        assert_eq!(mark_tag_artifact(&mut doc, ObjRef::new(7, 0)), Err(ArtifactError::Damaged), "damaged: {damaged}");
        assert_eq!(mark_decorative(&mut doc, ObjRef::new(7, 0)), Err(AltError::Damaged), "damaged: {damaged}");
        assert_eq!(state(&doc), before, "damaged: {damaged}");
    }
}

/// A tag's content not found on the page may be in a stream that doesn't decode: it isn't known
/// to be off the page, so neither marking changes anything, the structure tree included.
#[test]
fn a_tags_content_not_found_beside_a_stream_that_does_not_decode_is_not_taken_for_absent() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let mut doc = figures_doc();
    doc.update_dict(ObjRef::new(7, 0), |d| d.set(b"K".to_vec(), Object::Int(2))).unwrap();
    let mut dict = Dict::new();
    dict.set(b"Filter".to_vec(), Object::name("NoSuchFilter"));
    let other = doc.add(Object::Stream(Stream::from_raw(dict, b"/Figure << /MCID 2 >> BDC 0 g EMC".to_vec())));
    doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(other), Object::Ref(ObjRef::new(4, 0))])))
        .unwrap();
    let state = |doc: &Document| {
        (doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned(), doc.get(ObjRef::new(9, 0)), doc.get(ObjRef::new(6, 0)))
    };
    let before = state(&doc);
    assert_eq!(mark_decorative(&mut doc, ObjRef::new(7, 0)), Err(AltError::Damaged));
    assert_eq!(mark_tag_artifact(&mut doc, ObjRef::new(7, 0)), Err(ArtifactError::Damaged));
    assert_eq!(state(&doc), before);
}

/// A tag's content not found before the damage in a damaged stream may be past it: it isn't known
/// to be off the page, so neither marking changes anything.
#[test]
fn a_tags_content_past_the_damage_is_not_taken_for_absent() {
    use pdfcraft_cos::ObjRef;
    let damaged =
        damaged_flate(b"/Photo << /MCID 1 >> BDC 100 100 50 30 re f EMC\n", b"/Figure << /MCID 0 >> BDC q 40 0 0 20 10 150 cm /Im Do Q EMC");
    let mut doc = figures_doc();
    doc.set(ObjRef::new(4, 0), damaged);
    let contents = |doc: &Document| doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned();
    let before = (contents(&doc), doc.get(ObjRef::new(9, 0)), doc.get(ObjRef::new(6, 0)));
    assert_eq!(mark_decorative(&mut doc, ObjRef::new(7, 0)), Err(AltError::Damaged));
    assert_eq!(mark_tag_artifact(&mut doc, ObjRef::new(7, 0)), Err(ArtifactError::Damaged));
    assert_eq!((contents(&doc), doc.get(ObjRef::new(9, 0)), doc.get(ObjRef::new(6, 0))), before);
}

/// A page's `/StructParents` given by reference is read through it: the parent tree no longer
/// points the marked content at the tag.
#[test]
fn struct_parents_given_by_reference_are_read() {
    use pdfcraft_cos::{ObjRef, Object};
    let by_reference = || {
        let mut doc = figures_doc();
        let key = doc.add(Object::Int(0));
        doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"StructParents".to_vec(), Object::Ref(key))).unwrap();
        doc
    };
    let nums = |doc: &Document| doc.get(ObjRef::new(9, 0)).as_dict().and_then(|d| d.get(b"Nums").cloned());
    let mut doc = by_reference();
    mark_decorative(&mut doc, ObjRef::new(7, 0)).unwrap();
    assert_eq!(nums(&doc), Some(Object::Array(vec![Object::Int(0), Object::Array(vec![Object::Null, Object::Ref(ObjRef::new(8, 0))])])));
    let mut doc = by_reference();
    mark_tag_artifact(&mut doc, ObjRef::new(8, 0)).unwrap();
    assert_eq!(nums(&doc), Some(Object::Array(vec![Object::Int(0), Object::Array(vec![Object::Ref(ObjRef::new(7, 0)), Object::Null])])));
}

/// A content stream that doesn't decode at all is kept as stored, and a tag in the page's other
/// streams is still marked: only running past the decode budget refuses.
#[test]
fn a_tag_beside_a_stream_that_does_not_decode_is_marked() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let mut doc = figures_doc();
    let mut dict = Dict::new();
    dict.set(b"Filter".to_vec(), Object::name("NoSuchFilter"));
    let other = doc.add(Object::Stream(Stream::from_raw(dict, b"0 g".to_vec())));
    doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(other), Object::Ref(ObjRef::new(4, 0))])))
        .unwrap();
    mark_tag_artifact(&mut doc, ObjRef::new(7, 0)).unwrap();
    let contents = doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents").cloned();
    let Some(Object::Array(list)) = contents else { panic!("contents {contents:?}") };
    assert_eq!(list.first(), Some(&Object::Ref(other)), "kept as stored");
}

fn ref_(n: u32) -> Option<pdfcraft_cos::ObjRef> {
    Some(pdfcraft_cos::ObjRef::new(n, 0))
}

/// Two tagged pages: role-mapped and nested headings, actual text, a ToUnicode font, a heading
/// without text and a heading that lists itself among its kids.
fn headings_doc() -> Vec<String> {
    vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 8 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 6 0 R /Resources << /Font << /F1 7 0 R /F2 9 0 R >> >> >>".into(),
        stream(
            "/H1 << /MCID 0 >> BDC BT /F1 12 Tf 20 180 Td (Chapter) Tj ( One) Tj ET EMC \
             /P << /MCID 1 >> BDC BT (Body) Tj ET EMC \
             /H << /MCID 2 >> BDC BT /F1 10 Tf [(Sec) -500 (A)] TJ ET EMC",
        ),
        stream("/H2 << /MCID 0 >> BDC BT /F1 12 Tf (Ignored) Tj ET EMC /H3 << /MCID 1 >> BDC BT /F2 12 Tf <0102> Tj ET EMC"),
        FONT.into(),
        "<< /Type /StructTreeRoot /K 10 0 R /RoleMap << /Chapter /H1 >> >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Custom /ToUnicode 11 0 R >>".into(),
        "<< /S /Document /K [12 0 R << /S /P /Pg 3 0 R /K 1 >> << /S /Sect /K << /S /Sect /K 13 0 R >> >> 14 0 R 15 0 R 16 0 R] >>".into(),
        stream(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange \
             2 beginbfchar <01> <0041> <02> <0042> endbfchar endcmap end end",
        ),
        "<< /S /Chapter /Pg 3 0 R /K 0 >>".into(),
        "<< /S /H /Pg 3 0 R /K << /Type /MCR /MCID 2 >> >>".into(),
        "<< /S /H2 /Pg 4 0 R /ActualText (Override) /K 0 >>".into(),
        "<< /S /H3 /Pg 4 0 R /K [1 15 0 R] >>".into(),
        "<< /S /H1 /Pg 4 0 R /K 9 >>".into(),
    ]
}

#[test]
fn headings_are_found_with_their_levels_titles_and_pages() {
    let doc = pdf(&headings_doc(), "");
    let found: Vec<_> = headings(&doc).into_iter().map(|h| (h.title, h.level, h.page, h.obj)).collect();
    assert_eq!(
        found,
        [
            ("Chapter One".to_string(), 1, 0, ref_(12)),
            ("Sec A".to_string(), 2, 0, ref_(13)),
            ("Override".to_string(), 2, 1, ref_(14)),
            ("AB".to_string(), 3, 1, ref_(15)),
        ]
    );
}

#[test]
fn tag_content_reads_the_text_of_each_marked_content_reference() {
    let doc = pdf(&headings_doc(), "");
    let items = |n| tag_content(&doc, ref_(n).unwrap()).unwrap().into_iter().map(|i| (i.page, i.mcid, i.text)).collect::<Vec<_>>();
    assert_eq!(items(12), [(Some(0), 0, "Chapter One".to_string())]);
    assert_eq!(items(13), [(Some(0), 2, "Sec A".to_string())]);
    assert_eq!(items(15), [(Some(1), 1, "AB".to_string())]);
}

/// Helvetica advances (standard 14 metrics, per 1000 em) of the characters the tests below draw.
fn helvetica_width(c: char) -> f64 {
    match c {
        'C' | 'w' => 722.0,
        'P' => 667.0,
        'T' | 'F' => 611.0,
        'v' => 500.0,
        'r' => 333.0,
        't' | ' ' => 278.0,
        'i' => 222.0,
        _ => 556.0, // a e h o p
    }
}

/// `text` drawn one glyph at a time from (72, y), each glyph moved into place with its own `Td`,
/// as Chromium writes text. With `spaces`, the space is drawn too; without, the next glyph is
/// just moved past it.
fn glyph_by_glyph(text: &str, size: f64, y: f64, spaces: bool) -> String {
    let mut ops = format!("BT /F1 {size} Tf 72 {y} Td");
    let mut step = 0.0;
    for c in text.chars() {
        if c == ' ' && !spaces {
            step += helvetica_width(c) / 1000.0 * size;
            continue;
        }
        ops.push_str(&format!(" {step:.3} 0 Td ({c}) Tj"));
        step = helvetica_width(c) / 1000.0 * size;
    }
    ops + " ET"
}

/// `text` drawn one glyph at a time with `/F1 1 Tf` and a `Tm` per glyph scaled to `size`; the
/// space is skipped over, not drawn.
fn glyph_by_tm(text: &str, size: f64, y: f64) -> String {
    let mut ops = "BT /F1 1 Tf".to_string();
    let mut x = 72.0;
    for c in text.chars() {
        if c != ' ' {
            ops.push_str(&format!(" {size} 0 0 {size} {x:.3} {y} Tm ({c}) Tj"));
        }
        x += helvetica_width(c) / 1000.0 * size;
    }
    ops + " ET"
}

/// Marked-content stack reads while `f` runs.
fn mark_reads(f: impl FnOnce()) -> usize {
    MARK_READS.with(|c| c.set(0));
    f();
    MARK_READS.with(|c| c.get())
}

/// Page content nesting `depth` unmarked `BMC` blocks around a marked one, with `ops` operators inside.
fn deeply_nested_page(doc: &mut Document, depth: usize, ops: usize) -> pdfcraft_cos::Dict {
    use pdfcraft_cos::{Dict, Stream};
    let mut data = "/Figure << /MCID 0 >> BDC ".to_string();
    data.push_str(&"/X BMC ".repeat(depth));
    data.push_str(&"0 0 1 1 re f ".repeat(ops));
    data.push_str(&"EMC ".repeat(depth + 1));
    let content = doc.add(Stream::flate(Dict::new(), data.as_bytes()));
    [(b"Contents".to_vec(), Object::Ref(content))].into_iter().collect()
}

#[test]
fn marked_text_reads_its_enclosing_id_in_constant_steps() {
    let mut doc = Document::new_empty();
    let page = deeply_nested_page(&mut doc, 5_000, 5_000);
    let reads = mark_reads(|| {
        crate::headings::mcid_texts(&doc, &page);
    });
    // About 15 000 operators; a scan of the stack per operator reads millions of entries.
    assert!(reads <= 4 * 15_000, "{reads} stack reads");
}

#[test]
fn figure_bounds_read_the_marked_content_state_in_constant_steps() {
    let mut doc = Document::new_empty();
    let page = deeply_nested_page(&mut doc, 5_000, 5_000);
    // No mark encloses figure 7, so a scan of the stack per operator reads all of it.
    let reads = mark_reads(|| {
        crate::alt::content_bboxes(&doc, &page, &std::collections::HashSet::from([(None, 7)]));
    });
    assert!(reads <= 4 * 15_000, "{reads} stack reads");
}

#[test]
fn figure_bounds_take_one_pass_over_each_page() {
    let n = 50;
    let content: Vec<String> = (0..n).map(|i| format!("/Figure << /MCID {i} >> BDC {i} 0 1 1 re f EMC")).collect();
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 6 + i)).collect();
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".into(),
        stream(&content.join(" ")),
        format!("<< /Type /StructTreeRoot /K [{}] >>", kids.join(" ")),
    ];
    objs.extend((0..n).map(|i| format!("<< /S /Figure /Pg 3 0 R /K {i} >>")));
    let doc = pdf(&objs, "");
    BOUNDS_PASSES.with(|c| c.set(0));
    let f = figures(&doc);
    assert_eq!(BOUNDS_PASSES.with(|c| c.get()), 1, "page passes");
    assert_eq!(f.len(), n);
    assert!(f.iter().enumerate().all(|(i, f)| f.bbox == Some([i as f64, 0.0, i as f64 + 1.0, 1.0])));
}

/// One tagged page whose H1 headings show `contents` (one marked-content sequence each).
fn heading_page(contents: &[String]) -> Document {
    let marked: Vec<String> = contents.iter().enumerate().map(|(i, c)| format!("/H1 << /MCID {i} >> BDC {c} EMC")).collect();
    let kids: Vec<String> = (0..contents.len()).map(|i| format!("{} 0 R", 7 + i)).collect();
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> >> >>".into(),
        stream(&marked.join("\n")),
        format!("<< /Type /StructTreeRoot /K [{}] >>", kids.join(" ")),
        FONT.into(),
    ];
    objs.extend((0..contents.len()).map(|i| format!("<< /S /H1 /Pg 3 0 R /K {i} >>")));
    pdf(&objs, "")
}

/// Chromium (Skia) places each glyph with its own `Td`: a heading must read as its words, not as
/// "C h a p t e r T w o", whether the space is drawn or only skipped over. A heading set with a
/// negative font size or `Tz` keeps its words too.
#[test]
fn headings_drawn_glyph_by_glyph_keep_their_words() {
    let doc = heading_page(&[
        "BT /F1 20 Tf 72 700 Td (Chapter One) Tj ET".into(),
        glyph_by_glyph("Chapter Two", 20.0, 650.0, true),
        glyph_by_glyph("Chapter Three", 20.0, 600.0, false),
        // Each glyph placed with its own Tm, at font size 1 scaled by the matrix.
        glyph_by_tm("Part Five", 18.0, 550.0),
        // Kerning inside a word, then a word space as a TJ adjustment, then a wrapped line.
        "BT /F1 16 Tf 72 450 Td [(Ch) 40 (apter) -350 (Four)] TJ 0 -20 Td (continued) Tj ET".into(),
        // A negative font size runs the glyphs backwards in text space: alone, in a mirrored
        // text matrix (upright on the page), with a word space as a TJ adjustment, and the same
        // with a negative horizontal scale instead (reset after, as Tz outlives the text object).
        "BT /F1 -20 Tf 72 380 Td (Chapter Six) Tj ET".into(),
        "BT /F1 -20 Tf -1 0 0 -1 300 330 Tm (Chapter Seven) Tj ET".into(),
        "BT /F1 -20 Tf 72 280 Td [(Chapter) -300 (Eight)] TJ ET".into(),
        "BT /F1 20 Tf -100 Tz 300 230 Td [(Chapter) -300 (Nine)] TJ ET 100 Tz".into(),
    ]);
    let titles: Vec<String> = headings(&doc).into_iter().map(|h| h.title).collect();
    assert_eq!(
        titles,
        [
            "Chapter One",
            "Chapter Two",
            "Chapter Three",
            "Part Five",
            "Chapter Four continued",
            "Chapter Six",
            "Chapter Seven",
            "Chapter Eight",
            "Chapter Nine"
        ]
    );
}

/// Inside a text object `q`/`Q` save and restore the text matrices (ISO 32000-2 §9.4.1, as
/// corrected by the PDF Association's errata, issue 368), as the renderer does: a word whose
/// glyphs continue after a `Q` stays one word.
#[test]
fn q_inside_a_text_object_restores_the_text_matrices() {
    let doc = heading_page(&[
        "BT /F1 20 Tf 72 700 Td (Chap) Tj q 0 -100 Td Q (ter One) Tj ET".into(),
        "BT /F1 20 Tf 72 650 Td (Chap) Tj q 1 0 0 1 300 300 Tm Q (ter Two) Tj ET".into(),
    ]);
    let titles: Vec<String> = headings(&doc).into_iter().map(|h| h.title).collect();
    assert_eq!(titles, ["Chapter One", "Chapter Two"]);
}

#[test]
fn headings_naming_one_large_string_stop_decoding_it_at_the_allowance() {
    let count = 100;
    let kids = (0..count).map(|i| format!("{} 0 R", 8 + i)).collect::<Vec<_>>().join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        stream("BT ET"),
        "<< /Type /StructTreeRoot /K 6 0 R >>".to_string(),
        format!("<< /S /Document /P 5 0 R /K [{kids}] >>"),
        format!("({})", "a".repeat(512 << 10)),
    ];
    objects.extend((0..count).map(|_| "<< /S /H1 /P 6 0 R /Pg 3 0 R /ActualText 7 0 R >>".to_string()));
    let (found, cut) = headings_with_truncation(&pdf(&objects, ""));
    assert!(!found.is_empty() && found.len() < count, "{}", found.len());
    assert!(cut, "headings whose title the allowance turned away were dropped unreported");
}

/// A title source too large for the allowance is passed over for the next one, and the heading
/// it names is kept and not reported as missing.
#[test]
fn a_title_too_large_for_the_allowance_falls_back_without_truncation() {
    let objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        stream("BT ET"),
        "<< /Type /StructTreeRoot /K 6 0 R >>".to_string(),
        "<< /S /Document /P 5 0 R /K [8 0 R] >>".to_string(),
        format!("({})", "a".repeat((32 << 20) / 3 + 1)),
        "<< /S /H1 /P 6 0 R /Pg 3 0 R /ActualText 7 0 R /Alt (Short) >>".to_string(),
    ];
    let (found, cut) = headings_with_truncation(&pdf(&objects, ""));
    let titles: Vec<String> = found.into_iter().map(|h| h.title).collect();
    assert_eq!((titles, cut), (vec!["Short".to_string()], false));
}

/// A tree of `count` H1 elements, each with its text and page.
fn many_headings(count: usize) -> Vec<String> {
    let kids: String = (0..count).map(|i| format!("{} 0 R ", i + 7)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        stream("BT ET"),
        "<< /Type /StructTreeRoot /K 6 0 R >>".to_string(),
        format!("<< /S /Document /P 5 0 R /K [{kids}] >>"),
    ];
    objects.extend((0..count).map(|_| "<< /S /H1 /P 6 0 R /Pg 3 0 R /ActualText (Head) >>".to_string()));
    objects
}

#[test]
fn headings_past_the_cap_are_reported() {
    let (at_cap, cut) = headings_with_truncation(&pdf(&many_headings(MAX_HEADINGS), ""));
    assert_eq!((at_cap.len(), cut), (MAX_HEADINGS, false));
    let (over, cut) = headings_with_truncation(&pdf(&many_headings(MAX_HEADINGS + 1), ""));
    assert_eq!((over.len(), cut), (MAX_HEADINGS, true), "a heading past the cap was dropped unreported");
}

#[test]
fn a_heading_nested_past_the_depth_limit_is_reported() {
    let mut objs = headings_doc();
    let (found, cut) = headings_with_truncation(&pdf(&objs, ""));
    assert!(!found.is_empty() && !cut);
    // Element 17 opens a chain of 300 sections, each holding the next, around one H1.
    let first = objs.len() + 1;
    objs[9] = format!("<< /S /Document /K [12 0 R {first} 0 R] >>");
    objs.extend((1..=300).map(|i| format!("<< /S /Sect /K {} 0 R >>", first + i)));
    objs.push("<< /S /H1 /Pg 3 0 R /ActualText (Deep) >>".into());
    let (found, cut) = headings_with_truncation(&pdf(&objs, ""));
    assert!(found.iter().all(|h| h.title != "Deep") && cut, "a heading too deep to reach was dropped unreported");
}

/// A branch too deep to walk is skipped, not the end of the walk: a heading after it is found.
#[test]
fn a_heading_after_a_branch_past_the_depth_limit_is_found() {
    let mut objs = headings_doc();
    let first = objs.len() + 1;
    objs[9] = format!("<< /S /Document /K [{first} 0 R 12 0 R] >>");
    objs.extend((1..=300).map(|i| format!("<< /S /Sect /K {} 0 R >>", first + i)));
    objs.push("<< /S /H1 /Pg 3 0 R /ActualText (Deep) >>".into());
    let (found, cut) = headings_with_truncation(&pdf(&objs, ""));
    let titles: Vec<&str> = found.iter().map(|h| h.title.as_str()).collect();
    assert_eq!((titles, cut), (vec!["Chapter One"], true), "the deep branch stopped the walk");
}

/// An H1 `sects + 1` elements down whose title is only its marked content.
fn heading_under_sections(sects: usize) -> (Vec<Heading>, bool) {
    let mut objs = headings_doc();
    let first = objs.len() + 1;
    objs[9] = format!("<< /S /Document /K {first} 0 R >>");
    objs.extend((1..=sects).map(|i| format!("<< /S /Sect /K {} 0 R >>", first + i)));
    objs.push("<< /S /H1 /Pg 3 0 R /K 0 >>".into());
    headings_with_truncation(&pdf(&objs, ""))
}

/// Marked content past the depth limit is reported too: the H1 whose title it holds is lost.
#[test]
fn marked_content_past_the_depth_limit_is_reported() {
    let (found, cut) = heading_under_sections(254);
    assert_eq!((found.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(), cut), (vec!["Chapter One"], false));
    let (found, cut) = heading_under_sections(255);
    assert!(found.is_empty() && cut, "a heading whose text was too deep was dropped unreported");
}

#[test]
fn an_untagged_document_has_no_headings() {
    let mut objs = headings_doc();
    objs[0] = "<< /Type /Catalog /Pages 2 0 R >>".into();
    assert!(headings(&pdf(&objs, "")).is_empty());
}

/// `[(FIRSTARR)] [(LASTARR)] TJ` is malformed (a surplus array operand), but the operator still
/// draws only the one immediately before it, as the renderer and every other reader agree (#3569)
/// -- not the first, which is never drawn at all.
#[test]
fn a_heading_with_a_tj_surplus_array_reads_the_one_the_page_draws() {
    let doc = heading_page(&["BT /F1 20 Tf 72 700 Td [(FIRSTARR)] [(LASTARR)] TJ ET".into()]);
    let titles: Vec<String> = headings(&doc).into_iter().map(|h| h.title).collect();
    assert_eq!(titles, ["LASTARR"]);
}

/// The text of every `"…"` literal with a space in it, outside comments and byte strings.
fn sentences(source: &str) -> Vec<String> {
    let b = source.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'"' {
            let byte_string = i > 0 && b[i - 1] == b'b';
            let start = i + 1;
            i = start;
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            // Quotes and backslashes are ASCII, so this never cuts a character in two.
            let text = source.get(start..i.min(b.len())).unwrap_or_default();
            if !byte_string && text.contains(' ') {
                out.push(text.replace("\\\"", "\""));
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Every sentence the rules can say is listed in `WORDINGS`, so an interface showing the report in
/// another language has something to translate. The two rule files hold no prose of their own, so a
/// literal with a space in it is a sentence a person reads.
#[test]
fn wordings_are_complete() {
    let mut missing = Vec::new();
    for source in [include_str!("content.rs"), include_str!("structure.rs")] {
        for sentence in sentences(source) {
            if !WORDINGS.contains(&sentence.as_str()) {
                missing.push(sentence);
            }
        }
    }
    assert!(missing.is_empty(), "add these to WORDINGS, and a translation of each to every interface: {missing:#?}");
}

/// Every word the report page says of its own is listed in `REPORT_WORDS`, and every word on that
/// list is one the page says: the page hands each over to `words` as a literal, so the two can be
/// read off one another.
#[test]
fn report_words_are_complete() {
    let source = include_str!("report.rs");
    let mut said = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("words(\"") {
        rest = &rest[at + 7..];
        let Some(end) = rest.find('"') else { break };
        said.push(&rest[..end]);
        rest = &rest[end..];
    }
    let missing: Vec<&&str> = said.iter().filter(|word| !REPORT_WORDS.contains(word)).collect();
    assert!(missing.is_empty(), "add these to REPORT_WORDS, and a translation of each to every interface: {missing:#?}");
    let unsaid: Vec<&&str> = REPORT_WORDS.iter().filter(|word| !said.contains(word)).collect();
    assert!(unsaid.is_empty(), "REPORT_WORDS lists words the page no longer says: {unsaid:#?}");
}

/// `say` puts the values in, and what it puts in is never read as a hole of its own: a document that
/// names a font `{p}` cannot make a finding say which page it is on.
#[test]
fn say_fills_holes_once() {
    let values = [("{p}", "7".to_string()), ("{}", "{p} {n}".to_string())];
    assert_eq!(
        say("Font {} on page {p} doesn't map its characters to Unicode", &values),
        "Font {p} {n} on page 7 doesn't map its characters to Unicode"
    );
    // A hole with nothing for it, and a brace with nothing closing it, are left as they stand.
    assert_eq!(say("{a} {p} {", &values), "{a} 7 {");
}

/// A finding whose frame holds another wording says the whole thing in English, holes and all
/// filled, and still hands the interface the two wordings to translate.
#[test]
fn a_nested_finding_says_itself() {
    let values = vec![("{min}", "1".to_string()), ("{max}", "2".to_string()), ("{ty}", "Table".to_string()), ("{p}", "3".to_string())];
    let f = Finding::nested(Some(2), "{ty} element on page {p}: {what}", "rows have between {min} and {max} columns", values);
    assert_eq!(f.message, "Table element on page 3: rows have between 1 and 2 columns");
    assert_eq!(f.said(&in_english), f.message, "saying it in English is the message");
    // Both wordings are translated, each on its own, and the document's words are left alone.
    assert_eq!(f.said(&|w: &str| format!("«{w}»")), "«Table element on page 3: «rows have between 1 and 2 columns»»");
}

/// Horizontal stretching must not raise the vertical line-break threshold.
#[test]
fn horizontally_scaled_wrapped_heading_keeps_a_space_between_lines() {
    let doc = heading_page(&["BT /F1 20 Tf 400 Tz 72 700 Td (I) Tj 0 -30 Td (Overview) Tj ET".into()]);
    let titles: Vec<String> = headings(&doc).into_iter().map(|h| h.title).collect();
    assert_eq!(titles, ["I Overview"]);
}

#[test]
fn repeated_content_references_share_one_decode_budget() {
    use pdfcraft_cos::{Dict, MAX_PAGE_DECODED, Object, Stream};
    let mut doc = Document::new_empty();
    let stream = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
    let page: Dict = [(b"Contents".to_vec(), Object::Array(vec![Object::Ref(stream); 300]))].into_iter().collect();
    let data = crate::alt::page_content(&doc, &page);
    assert!(data.len() <= MAX_PAGE_DECODED + 300, "{} bytes", data.len());
}

/// A figure whose marked content goes on in a stream past the page's decode budget is refused,
/// not removed with that content still pointing at it.
#[test]
fn marking_decorative_refuses_content_past_the_decode_budget() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let mut doc = figures_doc();
    let filler = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
    let last = doc.add(Stream::from_raw(Dict::new(), b"/Figure << /MCID 0 >> BDC 0 0 5 5 re f EMC".to_vec()));
    let mut contents = vec![Object::Ref(ObjRef::new(4, 0))];
    contents.extend(std::iter::repeat_n(Object::Ref(filler), 256));
    contents.push(Object::Ref(last));
    doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), Object::Array(contents))).unwrap();
    assert!(mark_decorative(&mut doc, ObjRef::new(7, 0)).is_err());
    assert_eq!(figures(&doc).len(), 2, "the figure stays");
}

/// Text past the page's decode budget is unread, so a page that shows images and no text so far
/// can't be called image-only, nor its content all tagged.
#[test]
fn content_past_the_decode_budget_needs_a_manual_check() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> /Font << /F1 6 0 R >> >> >>"
                .into(),
            stream("/Artifact BMC q 200 0 0 200 0 0 cm /Im Do Q EMC"),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
                .into(),
            FONT.into(),
        ],
        "",
    );
    let filler = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
    let text = doc.add(Stream::from_raw(Dict::new(), b"BT /F1 12 Tf 10 10 Td (Hello) Tj ET".to_vec()));
    let mut contents = vec![Object::Ref(ObjRef::new(4, 0))];
    contents.extend(std::iter::repeat_n(Object::Ref(filler), 256));
    contents.push(Object::Ref(text));
    doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), Object::Array(contents))).unwrap();
    let report = check(&doc, &Options::default());
    assert_eq!(status(&report, Rule::ImageOnly), Status::Manual);
    assert_eq!(status(&report, Rule::TaggedContent), Status::Manual);
}

/// Marking a tag as an artifact replaces the page's content with what it decoded, so content past
/// the page's decode budget is refused rather than dropped from the page.
#[test]
fn marking_a_tag_artifact_refuses_content_past_the_decode_budget() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let mut doc = figures_doc();
    let filler = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
    let last = doc.add(Stream::from_raw(Dict::new(), b"0 0 5 5 re f".to_vec()));
    let mut contents = vec![Object::Ref(ObjRef::new(4, 0))];
    contents.extend(std::iter::repeat_n(Object::Ref(filler), 256));
    contents.push(Object::Ref(last));
    let contents = Object::Array(contents);
    doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Contents".to_vec(), contents.clone())).unwrap();
    assert_eq!(mark_tag_artifact(&mut doc, ObjRef::new(7, 0)), Err(ArtifactError::TooLarge));
    assert_eq!(doc.get(ObjRef::new(3, 0)).as_dict().unwrap().get(b"Contents"), Some(&contents), "the page keeps its content");
}

#[test]
fn autotag_text_refuses_pages_that_share_content_past_the_total_operator_allowance() {
    // Each page is just under the per-page limit; sharing one stream makes the total 21 times it.
    let content = format!("BT (a) Tj ET {}", "q Q ".repeat(49_990));
    let pages = 21;
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 4 + i)).collect();
    let mut bodies = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {pages} /MediaBox [0 0 200 200] >>", kids.join(" ")),
        stream(&content),
    ];
    bodies.extend((0..pages).map(|_| "<< /Type /Page /Parent 2 0 R /Contents 3 0 R >>".to_string()));
    let mut doc = pdf(&bodies, "");
    let Err(AutoTagError::Unsupported { reason, .. }) = autotag_text(&mut doc) else { panic!("expected a refusal") };
    assert!(reason.contains("too much content"), "{reason}");
}

#[test]
fn autotag_form_fields_tags_widgets_of_a_shared_annots_array_once() {
    let mut doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots 7 0 R >>".into(),
            "<< /Length 0 >>\nstream\n\nendstream".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [20 60 120 80] >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots 7 0 R >>".into(),
            "[5 0 R 5 0 R]".into(),
        ],
        "",
    );
    assert_eq!(tag_form_fields(&mut doc).unwrap(), 1);
}

#[test]
fn checker_reports_each_untagged_annotation_without_copying_shared_dictionaries() {
    let doc = pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R 4 0 R 5 0 R] >>".into(),
            "<< /Type /Annot /Subtype /Text /Rect [20 60 120 80] >>".into(),
            "<< /Type /Annot /Subtype /Popup /Rect [20 60 120 80] >>".into(),
        ],
        "",
    );
    let pages = pdfcraft_model::pages(&doc);
    let found = content::page_rule(&doc, Rule::TaggedAnnotations, &pages, &[0], &Default::default(), false);
    assert_eq!(found.len(), 2, "the popup is skipped, each listed text annotation reported");
}

mod untagged;
