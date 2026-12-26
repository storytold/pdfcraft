//! Descriptions in the structure tree (alternate text, actual text, expansions) go with the
//! content they describe, on the element that owns it and on every element above it.

use super::surviving_references::full_save_holds;
use super::*;

/// A tagged page: "SECRET" (MCID 0) inside a section whose descriptions repeat it, and "Public"
/// (MCID 1). `paragraph_parent` is the secret paragraph's /P.
fn sectioned(paragraph_parent: &str) -> Document {
    let content = b"/P <</MCID 0>> BDC BT /F1 10 Tf 10 200 Td (SECRET) Tj ET EMC /P <</MCID 1>> BDC BT /F1 10 Tf 10 100 Td (Public) Tj ET EMC";
    pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 7 0 R /MarkInfo << /Marked true >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /StructParents 0 /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        stream("", content),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        b"<< /Type /StructTreeRoot /K 8 0 R >>".to_vec(),
        b"<< /S /Document /P 7 0 R /K [11 0 R 10 0 R] >>".to_vec(),
        format!("<< /S /P /P {paragraph_parent} /Pg 3 0 R /K 0 >>").into_bytes(),
        b"<< /S /P /P 8 0 R /Pg 3 0 R /ActualText (Public) /K 1 >>".to_vec(),
        b"<< /S /Sect /P 8 0 R /ActualText (LEAK_ACTUAL) /Alt (LEAK_ALT) /E (LEAK_EXPANSION) /K 9 0 R >>".to_vec(),
    ])
}

#[test]
fn an_ancestor_describing_redacted_content_loses_its_descriptions() {
    // The paragraph names its section as parent, or (wrongly) the document: the section is found
    // either way, by its /K.
    for parent in ["11 0 R", "8 0 R"] {
        let mut doc = sectioned(parent);
        mark(&mut doc, 0, &[[5.0, 195.0, 60.0, 212.0]], "");
        apply(&mut doc, None).unwrap();
        assert!(!full_save_holds(&doc, b"LEAK_"), "a description of the redacted word survived (paragraph /P {parent})");
        let public = doc.get(ObjRef::new(10, 0)).as_dict().cloned().unwrap();
        assert!(public.contains(b"ActualText"), "an element beside it keeps its own");
    }
}

#[test]
fn a_link_element_that_keeps_its_text_loses_the_description_of_its_removed_annotation() {
    use crate::sanitize::{Hidden, remove_hidden};
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 8 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] /StructParents 0 >>"
            .to_vec(),
        stream("", b"/Link << /MCID 0 >> BDC BT /F1 10 Tf 10 230 Td (See the site) Tj ET EMC"),
        FONT.replace("95 0 R", "12 0 R").into_bytes(),
        b"<< /Type /Annot /Subtype /Link /Rect [10 228 80 240] /StructParent 1 /A << /S /URI /URI (https://example.org/) >> >>".to_vec(),
        b"null".to_vec(),
        b"<< /Type /StructTreeRoot /K 9 0 R /ParentTree << /Nums [0 [11 0 R] 1 11 0 R] >> /ParentTreeNextKey 2 >>".to_vec(),
        b"<< /Type /StructElem /S /Document /P 8 0 R /K 10 0 R >>".to_vec(),
        b"<< /Type /StructElem /S /P /P 9 0 R /ActualText (See LEAK_PARENT) /K 11 0 R >>".to_vec(),
        // The link element tags its text and the annotation; its descriptions repeat the address.
        b"<< /Type /StructElem /S /Link /P 10 0 R /Pg 3 0 R /Alt (LEAK_ALT) /ActualText (LEAK_ACTUAL) /E (LEAK_E) /T (LEAK_T) /K [0 << /Type /OBJR /Obj 6 0 R /Pg 3 0 R >>] >>".to_vec(),
        widths(),
    ]);
    let done = remove_hidden(&mut doc, &[Hidden::LinksActionsScripts]).unwrap();
    assert!(done.contains(&(Hidden::LinksActionsScripts, 1)), "{done:?}");
    assert!(!full_save_holds(&doc, b"LEAK_"), "a description of the removed link survived");
    let link = doc.get(ObjRef::new(11, 0)).as_dict().cloned().unwrap();
    assert_eq!(link.get(b"K"), Some(&Object::Array(vec![Object::Int(0)])), "the element keeps its text");
}

/// [`sectioned`], with titles that repeat the secret on the paragraph that owns it, on its section
/// and on the document element above both.
fn titled() -> Document {
    let mut doc = sectioned("11 0 R");
    let title = |t: &str| Object::String(pdfcraft_cos::PdfString::literal(t.as_bytes().to_vec()));
    for (n, t) in [(8, "LEAK_DOC_TITLE"), (9, "LEAK_OWN_TITLE"), (11, "LEAK_SECT_TITLE"), (10, "Public title")] {
        doc.update_dict(ObjRef::new(n, 0), |d| d.set(b"T".to_vec(), title(t))).unwrap();
    }
    doc
}

#[test]
fn titles_repeating_redacted_content_go_from_the_owner_and_its_ancestors() {
    let mut doc = titled();
    mark(&mut doc, 0, &[[5.0, 195.0, 60.0, 212.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"LEAK_"), "a structure title repeating the redacted word survived");
    let public = doc.get(ObjRef::new(10, 0)).as_dict().cloned().unwrap();
    assert!(public.contains(b"T"), "an element beside it keeps its own title");
}

#[test]
fn titles_repeating_hidden_text_go_from_the_owner_and_its_ancestors() {
    use crate::sanitize::{Hidden, remove_hidden};
    let mut doc = titled();
    let hidden =
        b"/P <</MCID 0>> BDC BT /F1 10 Tf 3 Tr 10 200 Td (SECRET) Tj ET EMC /P <</MCID 1>> BDC BT /F1 10 Tf 0 Tr 10 100 Td (Public) Tj ET EMC";
    doc.set(ObjRef::new(4, 0), Object::Stream(Stream::from_raw(Dict::new(), hidden.to_vec())));
    remove_hidden(&mut doc, &[Hidden::HiddenText]).unwrap();
    assert!(!full_save_holds(&doc, b"SECRET"), "the hidden text survived");
    assert!(!full_save_holds(&doc, b"LEAK_"), "a structure title repeating the hidden text survived");
    let public = doc.get(ObjRef::new(10, 0)).as_dict().cloned().unwrap();
    assert!(public.contains(b"T"), "an element beside it keeps its own title");
}

#[test]
fn an_ancestor_title_describing_a_removed_annotation_goes() {
    use crate::sanitize::{Hidden, remove_hidden};
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 8 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] /StructParents 0 >>"
            .to_vec(),
        stream("", b"/Link << /MCID 0 >> BDC BT /F1 10 Tf 10 230 Td (See the site) Tj ET EMC"),
        FONT.replace("95 0 R", "12 0 R").into_bytes(),
        b"<< /Type /Annot /Subtype /Link /Rect [10 228 80 240] /StructParent 1 /A << /S /URI /URI (https://example.org/) >> >>".to_vec(),
        b"null".to_vec(),
        b"<< /Type /StructTreeRoot /K 9 0 R /ParentTree << /Nums [0 [11 0 R] 1 11 0 R] >> /ParentTreeNextKey 2 >>".to_vec(),
        b"<< /Type /StructElem /S /Document /P 8 0 R /K 10 0 R >>".to_vec(),
        // Only a title above the link element repeats the address.
        b"<< /Type /StructElem /S /P /P 9 0 R /T (LEAK_PARENT_TITLE) /K 11 0 R >>".to_vec(),
        b"<< /Type /StructElem /S /Link /P 10 0 R /Pg 3 0 R /K [0 << /Type /OBJR /Obj 6 0 R /Pg 3 0 R >>] >>".to_vec(),
        widths(),
    ]);
    remove_hidden(&mut doc, &[Hidden::LinksActionsScripts]).unwrap();
    assert!(!full_save_holds(&doc, b"LEAK_"), "an ancestor's title describing the removed link survived");
}

/// `objs` as a file. When `repaired`, the cross-reference row gives object `num` generation 0 and
/// its header generation 1, as in a repaired file, and both `num 0 R` and `num 1 R` read it
/// (#1143); otherwise the two agree and `num 1 R` reads as null.
fn with_header_generation(objs: Vec<Vec<u8>>, num: u32, repaired: bool) -> Document {
    let bytes = Pdf::new().objs(objs).build();
    let bytes = if repaired {
        let header = format!("\n{num} 0 obj");
        let at = bytes.windows(header.len()).position(|w| w == header.as_bytes()).unwrap();
        [&bytes[..at], format!("\n{num} 1 obj").as_bytes(), &bytes[at + header.len()..]].concat()
    } else {
        bytes
    };
    let doc = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(doc.accepted_generations(num).len(), if repaired { 2 } else { 1 });
    doc
}

/// A page drawing the form object 7 as `7 {drawn} R`. The form marks "FORMSECRET" (MCID 0) and
/// "Public" (MCID 1); a paragraph whose /ActualText repeats the secret owns MCID 0, and another
/// owns MCID 1, each through an MCR naming the form as `7 {named} R` (`/Stm` and `/StmOwn`).
fn form_tagged_by(drawn: u16, named: u16, repaired: bool) -> Document {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >>";
    let mcr = |mcid: u8| format!("<< /Type /MCR /Pg 3 0 R /Stm 7 {named} R /StmOwn 7 {named} R /MCID {mcid} >>").into_bytes();
    with_header_generation(
        vec![
            b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 8 0 R /MarkInfo << /Marked true >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Fm 7 {drawn} R >> >> >>"
            )
            .into_bytes(),
            stream("", b"/Fm Do"),
            FONT.replace("95 0 R", "6 0 R").into_bytes(),
            widths(),
            stream(form, b"/P <</MCID 0>> BDC BT /F1 10 Tf 10 200 Td (FORMSECRET) Tj ET EMC /P <</MCID 1>> BDC BT /F1 10 Tf 10 100 Td (Public) Tj ET EMC"),
            b"<< /Type /StructTreeRoot /K 9 0 R >>".to_vec(),
            b"<< /S /Document /P 8 0 R /K [10 0 R 11 0 R] >>".to_vec(),
            b"<< /S /P /P 9 0 R /Pg 3 0 R /ActualText (LEAK_FORM) /K 12 0 R >>".to_vec(),
            b"<< /S /P /P 9 0 R /Pg 3 0 R /ActualText (Public) /K 13 0 R >>".to_vec(),
            mcr(0),
            mcr(1),
        ],
        7,
        repaired,
    )
}

/// In a repaired file one object can be read under two generations. The page draws the form under
/// one and the structure tree names it under the other: the element owning the redacted text
/// still loses its description, and the MCR that stays is pointed at the cleaned copy, so a full
/// save doesn't keep the original form.
#[test]
fn a_form_tagged_under_its_other_accepted_generation_is_cleaned_and_repointed() {
    for (drawn, named) in [(0, 1), (1, 0)] {
        let mut doc = form_tagged_by(drawn, named, true);
        mark(&mut doc, 0, &[[5.0, 195.0, 70.0, 212.0]], "");
        apply(&mut doc, None).unwrap();
        let at = format!("drawn as 7 {drawn} R, tagged as 7 {named} R");
        assert!(!full_save_holds(&doc, b"FORMSECRET"), "{at}: the original form is still reachable");
        assert!(!full_save_holds(&doc, b"LEAK_"), "{at}: the element kept the redacted text's description");
        let kept = doc.get(ObjRef::new(13, 0)).as_dict().cloned().unwrap();
        let copy = kept.get(b"Stm").and_then(Object::as_ref).unwrap();
        assert_ne!(copy.num, 7, "{at}: the MCR still names the original form");
        assert_eq!(kept.get(b"StmOwn").and_then(Object::as_ref), Some(copy), "{at}");
        assert!(doc.get(ObjRef::new(11, 0)).as_dict().unwrap().contains(b"ActualText"), "{at}: the public element keeps its own");
    }
}

/// A page listed in the page tree as `3 {listed} R` marks "SECRET" (MCID 0) and "Public"
/// (MCID 1). A span owns MCID 0, under a document element with /Alt repeating it. The span's page
/// is `span_pg` (its own /Pg) or else the document element's `doc_pg`. The span is reached from
/// the root's /K, or when `parent_tree_only`, only from the parent tree, so its inherited page is
/// looked up through /P.
fn page_tagged_by(listed: u16, span_pg: &str, doc_pg: &str, parent_tree_only: bool, repaired: bool) -> Document {
    let content = b"/Span <</MCID 0>> BDC BT /F1 10 Tf 10 200 Td (SECRET) Tj ET EMC /P <</MCID 1>> BDC BT /F1 10 Tf 10 100 Td (Public) Tj ET EMC";
    let root = if parent_tree_only { "/ParentTree << /Nums [0 [9 0 R 10 0 R]] >>" } else { "/K 8 0 R" };
    with_header_generation(
        vec![
            b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 7 0 R /MarkInfo << /Marked true >> >>".to_vec(),
            format!("<< /Type /Pages /Kids [3 {listed} R] /Count 1 >>").into_bytes(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /StructParents 0 /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_vec(),
            stream("", content),
            FONT.replace("95 0 R", "6 0 R").into_bytes(),
            widths(),
            format!("<< /Type /StructTreeRoot {root} >>").into_bytes(),
            format!("<< /S /Document /P 7 0 R {doc_pg} /Alt (LEAK_ALT) /K [9 0 R 10 0 R] >>").into_bytes(),
            format!("<< /S /Span /P 8 0 R {span_pg} /ActualText (LEAK_SPAN) /K 0 >>").into_bytes(),
            format!("<< /S /P /P 8 0 R /Pg 3 {listed} R /ActualText (Public) /K 1 >>").into_bytes(),
        ],
        3,
        repaired,
    )
}

/// The page tree lists the page under one generation and the structure tree names it under the
/// other, on the element itself or on the parent it inherits its page from: the element and its
/// ancestors still lose the descriptions of the redacted text.
#[test]
fn an_element_naming_the_page_under_its_other_accepted_generation_loses_its_descriptions() {
    for (listed, named) in [(0, 1), (1, 0)] {
        let pg = format!("/Pg 3 {named} R");
        for (how, span_pg, doc_pg, parent_tree_only) in [
            ("its own /Pg", pg.as_str(), "", false),
            ("its parent's /Pg", "", pg.as_str(), false),
            ("its parent's /Pg, from the parent tree", "", pg.as_str(), true),
        ] {
            let mut doc = page_tagged_by(listed, span_pg, doc_pg, parent_tree_only, true);
            mark(&mut doc, 0, &[[5.0, 195.0, 60.0, 212.0]], "");
            apply(&mut doc, None).unwrap();
            let at = format!("listed as 3 {listed} R, named as 3 {named} R by {how}");
            assert!(!content(&doc, 0).contains("SECRET"), "{at}");
            assert!(!full_save_holds(&doc, b"LEAK_"), "{at}: a description of the redacted text survived");
            assert!(doc.get(ObjRef::new(10, 0)).as_dict().unwrap().contains(b"ActualText"), "{at}: the public element keeps its own");
        }
    }
}

/// In an undamaged file a reference under another generation reads as null and names nothing: an
/// element whose /Pg or MCR /Stm gives the page's or form's number under it is not theirs, so it
/// keeps its descriptions and its /Stm. A match by object number alone would change them.
#[test]
fn a_generation_the_file_does_not_accept_names_neither_the_page_nor_the_form() {
    let mut doc = page_tagged_by(0, "/Pg 3 1 R", "", false, false);
    mark(&mut doc, 0, &[[5.0, 195.0, 60.0, 212.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!content(&doc, 0).contains("SECRET"));
    let span = doc.get(ObjRef::new(9, 0)).as_dict().cloned().unwrap();
    assert!(span.contains(b"ActualText") && span.contains(b"K"), "an element on no page was taken for the redacted page's");
    assert!(doc.get(ObjRef::new(8, 0)).as_dict().unwrap().contains(b"Alt"), "its parent was cleared as though it were");

    let mut doc = form_tagged_by(0, 1, false);
    mark(&mut doc, 0, &[[5.0, 195.0, 70.0, 212.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"FORMSECRET"));
    assert!(doc.get(ObjRef::new(10, 0)).as_dict().unwrap().contains(b"ActualText"), "an element naming no form was taken for the form's");
    for mcr in [12, 13] {
        let m = doc.get(ObjRef::new(mcr, 0)).as_dict().cloned().unwrap();
        for key in [&b"Stm"[..], b"StmOwn"] {
            assert_eq!(m.get(key).and_then(Object::as_ref), Some(ObjRef::new(7, 1)), "an MCR naming no form was repointed");
        }
    }
}
