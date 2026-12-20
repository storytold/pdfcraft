//! Redacted content must leave the file: no other reference may keep it reachable by a full save.

use super::*;

/// Whether `secret` survives a full save of `doc`, in the file's bytes or in a decoded stream.
pub(super) fn full_save_holds(doc: &Document, secret: &[u8]) -> bool {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let found = |data: &[u8]| data.windows(secret.len()).any(|w| w == secret);
    if found(&bytes) {
        return true;
    }
    let saved = Document::open(Arc::new(bytes)).unwrap();
    saved.scan_objects().into_iter().any(|(_, o)| matches!(&*o, Object::Stream(s) if s.decoded().is_ok_and(|d| found(&d))))
}

#[test]
fn a_redacted_field_listed_in_the_calculation_order_leaves_the_saved_file() {
    let mut doc = one_page(b"", "", vec![]);
    pdfcraft_forms::add_field(&mut doc, 0, [10.0, 50.0, 100.0, 70.0], &pdfcraft_forms::NewField::Text { multiline: false }, Some("ssn")).unwrap();
    pdfcraft_forms::set_value(&mut doc, "ssn", &pdfcraft_forms::FieldValue::Text("SSN-078-05-1120".into())).unwrap();
    let field = pdfcraft_forms::fields(&doc).swap_remove(0).obj;
    let root = doc.root().unwrap();
    let af = doc.get(root).as_dict().unwrap().reference(b"AcroForm").unwrap();
    doc.update_dict(af, |d| d.set(b"CO".to_vec(), Object::Array(vec![Object::Ref(field)]))).unwrap();
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    assert!(!full_save_holds(&doc, b"SSN-078-05-1120"), "the field's value is still reachable");
}

/// A surviving form shares the page's resource dictionary, which lists the image the mark
/// removes; the form never draws it.
#[test]
fn a_redacted_image_does_not_survive_in_a_surviving_forms_resources() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q /Fm Do"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        b"<< /Font << /F1 5 0 R >> /XObject << /Im 8 0 R /Fm 9 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources 7 0 R", b"BT /F1 10 Tf 10 200 Td (Public) Tj ET"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(content(&doc, 0).contains("Do"), "the form is still drawn");
    assert!(!full_save_holds(&doc, b"IMAGESECRET"), "the removed image is still reachable");
}

/// The same form drawing the image itself keeps it: the page still shows it there.
#[test]
fn an_image_a_surviving_form_draws_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q /Fm Do"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        b"<< /Font << /F1 5 0 R >> /XObject << /Im 8 0 R /Fm 9 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources 7 0 R", b"q 50 0 0 50 200 200 cm /Im Do Q"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(full_save_holds(&doc, b"IMAGESECRET"), "the image the form still draws outside the mark");
}

/// The surviving form draws the image through a nested form without /Resources of its own,
/// which draws through the outer form's: the image is kept.
#[test]
fn an_image_a_surviving_forms_nested_form_draws_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q /Fm Do"),
        b"<< /XObject << /Im 6 0 R /Fm 7 0 R /Inner 8 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources 5 0 R", b"/Inner Do"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"q 50 0 0 50 200 200 cm /Im Do Q"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(full_save_holds(&doc, b"IMAGESECRET"), "the image the nested form still draws outside the mark");
}

/// Two pages share one resource dictionary, and the second draws the image only through a form
/// without /Resources: redacting the image on the first page keeps it for the second.
#[test]
fn an_image_another_page_draws_through_a_form_without_resources_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources 7 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 6 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q"),
        stream("", b"/Inner Do"),
        b"<< /XObject << /Im 8 0 R /Inner 9 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"q 50 0 0 50 200 200 cm /Im Do Q"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(full_save_holds(&doc, b"IMAGESECRET"), "the second page still draws the image through its form");
}

/// A Type 3 font whose displayed glyphs are redacted has its unused glyph programs unlinked from
/// /CharProcs and exclusive graphical resources pruned, so they do not survive in a full save (F-011).
#[test]
fn redacted_type3_glyph_and_exclusive_resources_do_not_survive_full_save() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        // Text showing AB with Type 3 font /T3
        stream("", b"BT /T3 10 Tf 10 100 Td (AB) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        // Type 3 font with /CharProcs << /A 7 0 R /B 8 0 R >> and /Resources with images for both
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 7 0 R /B 8 0 R >> /Resources << /XObject << /ImA 9 0 R /ImB 10 0 R >> >> >>".to_vec(),
        stream("", b"/ImA Do % SECRET_GLYPH_A_PAYLOAD"),
        stream("", b"/ImB Do % SURVIVING_GLYPH_B_PAYLOAD"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_A"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"PUBLIC_IMAGE_B"),
    ]);

    // Redaction mark covers only 'A' (x: 10..15, y: 95..110)
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");

    assert!(full_save_holds(&doc, b"SECRET_GLYPH_A_PAYLOAD"));
    assert!(full_save_holds(&doc, b"CONFIDENTIAL_IMAGE_A"));
    assert!(full_save_holds(&doc, b"SURVIVING_GLYPH_B_PAYLOAD"));
    assert!(full_save_holds(&doc, b"PUBLIC_IMAGE_B"));

    let report = apply(&mut doc, None).unwrap();
    assert_eq!(report.glyphs, 1);

    // After redaction, unreferenced glyph A and its exclusive image A must not survive full save
    assert!(!full_save_holds(&doc, b"SECRET_GLYPH_A_PAYLOAD"), "redacted glyph A program survived");
    assert!(!full_save_holds(&doc, b"CONFIDENTIAL_IMAGE_A"), "exclusive image for redacted glyph A survived");

    // Surviving glyph B and its image B must survive
    assert!(full_save_holds(&doc, b"SURVIVING_GLYPH_B_PAYLOAD"), "surviving glyph B was lost");
    assert!(full_save_holds(&doc, b"PUBLIC_IMAGE_B"), "surviving glyph B image was lost");

    // Reopen and inspect the Type 3 font dictionary
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let page = pdfcraft_model::pages(&saved).swap_remove(0);
    let res = saved.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let fonts = saved.resolve(res.get(b"Font").unwrap()).as_dict().unwrap().clone();
    let t3 = saved.resolve(fonts.get(b"T3").unwrap()).as_dict().unwrap().clone();
    let procs = saved.resolve(t3.get(b"CharProcs").unwrap()).as_dict().unwrap().clone();
    assert!(!procs.contains(b"A"), "CharProcs still contains unreferenced glyph A");
    assert!(procs.contains(b"B"), "CharProcs lost surviving glyph B");

    let t3_res = saved.resolve(t3.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let t3_xo = saved.resolve(t3_res.get(b"XObject").unwrap()).as_dict().unwrap().clone();
    assert!(!t3_xo.contains(b"ImA"), "Type 3 font resources still contains exclusive image ImA");
    assert!(t3_xo.contains(b"ImB"), "Type 3 font resources lost surviving image ImB");
}

/// The surviving glyph B draws a Form whose own resources also name A's image, which the Form
/// never draws. Pruning only the font's resources left that entry, so the image of the removed
/// glyph stayed in the file through the Form.
#[test]
fn a_redacted_type3_glyphs_image_does_not_survive_in_a_surviving_glyphs_form() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AB) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 7 0 R /B 8 0 R >> /Resources << /XObject << /ImA 9 0 R /Fm 10 0 R >> >> >>".to_vec(),
        stream("", b"/ImA Do"),
        stream("", b"/Fm Do"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_A"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 1000 1000] /Resources << /XObject << /ImA 9 0 R /ImB 11 0 R >> >>", b"/ImB Do"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"PUBLIC_IMAGE_B"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"CONFIDENTIAL_IMAGE_A"), "the removed glyph's image survives through the surviving glyph's form");
    assert!(full_save_holds(&doc, b"PUBLIC_IMAGE_B"), "the image the surviving glyph's form draws was lost");
}

/// The same Form, its content behind a predictor whose `/DecodeParms` are given by reference: the
/// cleanup of its resources reads it through them, and keeps the image it draws. Read without
/// them, this content's bytes are all operators that use no resource, so nothing refuses and
/// the image would go.
#[test]
fn an_image_a_type3_glyphs_form_with_parameters_by_reference_draws_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AB) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 7 0 R /B 8 0 R >> /Resources << /XObject << /ImA 9 0 R /Fm 10 0 R >> >> >>".to_vec(),
        stream("", b"/ImA Do"),
        stream("", b"/Fm Do"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_A"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 1000 1000]", b""),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"PUBLIC_IMAGE_B"),
    ]);
    let mut entries = super::form_entries([0, 0, 1000, 1000]);
    entries.push((
        "Resources",
        Object::Dict(Dict::from_iter([(
            b"XObject".to_vec(),
            Object::Dict(Dict::from_iter([(b"ImA".to_vec(), Object::Ref(ObjRef::new(9, 0))), (b"ImB".to_vec(), Object::Ref(ObjRef::new(11, 0)))])),
        )])),
    ));
    let form = super::behind_parms_by_reference(&mut doc, &entries, b"q 1000 0 0 1000 0 0 cm /ImB Do Q");
    doc.set(ObjRef::new(10, 0), form);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"CONFIDENTIAL_IMAGE_A"), "the removed glyph's image survives through the surviving glyph's form");
    assert!(full_save_holds(&doc, b"PUBLIC_IMAGE_B"), "the image the surviving glyph's form draws was lost");
}

/// The Form a kept glyph draws is walked, for the names its content uses, within the allowance of
/// a page: two forms without resources of their own that it draws, each past half of it, refuse
/// the redaction rather than being decoded in full. Two small ones are the control.
#[test]
fn the_form_a_kept_type3_glyph_draws_is_walked_within_the_allowance_of_a_page() {
    for (size, refused) in [(pdfcraft_cos::MAX_PAGE_DECODED / 2 + 1, true), (1, false)] {
        let packed = pdfcraft_filters::encode_flate(&vec![b' '; size]);
        let blank = || stream("/Type /XObject /Subtype /Form /BBox [0 0 1000 1000] /Filter /FlateDecode", packed.as_slice());
        let mut doc = pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
            stream("", b"BT /T3 10 Tf 10 100 Td (AB) Tj ET"),
            b"<< /Font << /T3 6 0 R >> >>".to_vec(),
            b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 7 0 R /B 8 0 R >> /Resources << /XObject << /ImA 9 0 R /Fm 10 0 R >> >> >>".to_vec(),
            stream("", b"/ImA Do"),
            stream("", b"/Fm Do"),
            stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_A"),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 1000 1000] /Resources << /XObject << /Sub1 11 0 R /Sub2 12 0 R >> >>", b"/Sub1 Do /Sub2 Do"),
            blank(),
            blank(),
        ]);
        mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
        let out = apply(&mut doc, None);
        if refused {
            // The font's forms are cleaned for the document, not for one page.
            assert!(
                matches!(&out, Err(RedactError::Refused(reason)) if reason.starts_with("content and forms go past what one page may read")),
                "forms of {size} bytes each: {out:?}"
            );
        } else {
            assert_eq!(out.unwrap().glyphs, 1, "forms of {size} bytes each");
        }
    }
}

/// The kept glyph programs a Type 3 cleanup reads share one page's allowance: two compressed ones,
/// each past half of it, refuse the redaction for the document, as the font's forms do, with a
/// reason that names them. One that doesn't decode keeps its own error, and two small ones are
/// the control.
#[test]
fn kept_type3_glyph_programs_past_the_allowance_of_a_page_refuse_the_document() {
    enum Then {
        PastTheAllowance,
        DoesNotDecode,
        Cleaned,
    }
    for (size, filter, then) in [
        (pdfcraft_cos::MAX_PAGE_DECODED / 2 + 1, "/FlateDecode", Then::PastTheAllowance),
        (1, "/UnsupportedForTheTest", Then::DoesNotDecode),
        (1, "/FlateDecode", Then::Cleaned),
    ] {
        let packed = pdfcraft_filters::encode_flate(&vec![b' '; size]);
        let glyph = || stream(&format!("/Filter {filter}"), packed.as_slice());
        let mut doc = pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
            stream("", b"BT /T3 10 Tf 10 100 Td (ABC) Tj ET"),
            b"<< /Font << /T3 6 0 R >> >>".to_vec(),
            b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 67 /Widths [500 500 500] /Encoding << /Differences [65 /A /B /C] >> /CharProcs << /A 7 0 R /B 8 0 R /C 9 0 R >> /Resources << /XObject << /ImA 10 0 R >> >> >>".to_vec(),
            stream("", b"/ImA Do"),
            glyph(),
            glyph(),
            stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_A"),
        ]);
        mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
        let out = apply(&mut doc, None);
        match then {
            Then::PastTheAllowance => assert!(
                matches!(&out, Err(RedactError::Refused(reason)) if reason.starts_with("the glyph programs the document's Type 3 fonts keep go, together, past what one page may read")),
                "glyph programs of {size} bytes each: {out:?}"
            ),
            Then::DoesNotDecode => assert!(
                matches!(&out, Err(RedactError::Cos(pdfcraft_cos::CosError::Filter(why))) if why.contains("UnsupportedForTheTest")),
                "glyph programs that don't decode: {out:?}"
            ),
            Then::Cleaned => assert_eq!(out.unwrap().glyphs, 1, "glyph programs of {size} bytes each"),
        }
    }
}

/// When all glyphs of a Type 3 font are redacted, the entire font is removed from Resources (F-011).
#[test]
fn all_redacted_type3_glyphs_cause_font_removal_from_resources() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> /Resources << /XObject << /ImA 8 0 R >> >> >>".to_vec(),
        stream("", b"/ImA Do % SECRET_GLYPH_ONLY_PAYLOAD"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_ONLY"),
    ]);

    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");

    let report = apply(&mut doc, None).unwrap();
    assert_eq!(report.glyphs, 1);

    assert!(!full_save_holds(&doc, b"SECRET_GLYPH_ONLY_PAYLOAD"));
    assert!(!full_save_holds(&doc, b"CONFIDENTIAL_IMAGE_ONLY"));

    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let page = pdfcraft_model::pages(&saved).swap_remove(0);
    if let Some(res_val) = page.dict.get(b"Resources")
        && let Some(res) = saved.resolve(res_val).as_dict()
        && let Some(fonts_val) = res.get(b"Font")
    {
        let fonts = saved.resolve(fonts_val).as_dict().unwrap().clone();
        assert!(!fonts.contains(b"T3"), "Font /T3 was not removed from Resources");
    }
}

/// In shared Type 3 fonts across multiple pages, glyphs used on another page are preserved (F-011).
#[test]
fn shared_type3_font_preserves_glyphs_used_by_another_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        // Page 1: draws 'A' (redacted)
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources 7 0 R >>".to_vec(),
        // Page 2: draws 'B' (survives)
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 6 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET"),
        stream("", b"BT /T3 10 Tf 10 100 Td (B) Tj ET"),
        // Shared Resources 7 0 R
        b"<< /Font << /T3 8 0 R >> >>".to_vec(),
        // Shared Type 3 font 8 0 R
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 9 0 R /B 10 0 R >> >>".to_vec(),
        stream("", b"% SECRET_PAGE1_GLYPH_A"),
        stream("", b"% PUBLIC_PAGE2_GLYPH_B"),
    ]);

    // Redact only Page 1's 'A'
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");

    let report = apply(&mut doc, None).unwrap();
    assert_eq!(report.glyphs, 1);

    // Glyph A was removed from Page 1 and used nowhere else -> unlinked!
    assert!(!full_save_holds(&doc, b"SECRET_PAGE1_GLYPH_A"));

    // Glyph B is still used on Page 2 -> kept!
    assert!(full_save_holds(&doc, b"PUBLIC_PAGE2_GLYPH_B"));

    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let pages = pdfcraft_model::pages(&saved);
    let p2_res = saved.resolve(pages[1].dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let fonts = saved.resolve(p2_res.get(b"Font").unwrap()).as_dict().unwrap().clone();
    let t3 = saved.resolve(fonts.get(b"T3").unwrap()).as_dict().unwrap().clone();
    let procs = saved.resolve(t3.get(b"CharProcs").unwrap()).as_dict().unwrap().clone();
    assert!(!procs.contains(b"A"));
    assert!(procs.contains(b"B"));
}

/// Fails closed when Type 3 font cleanup cannot be safely established (F-011).
#[test]
fn unparseable_type3_font_encoding_fails_closed() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        // Unsupported encoding /UnknownCustomEncoding without Differences
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding /UnknownCustomEncoding /CharProcs << /A 7 0 R >> >>".to_vec(),
        stream("", b"% SECRET_PAYLOAD_UNPARSEABLE"),
    ]);

    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");

    let res = apply(&mut doc, None);
    assert!(res.is_err(), "redaction must fail closed when Type 3 cleanup cannot be established: {res:?}");
}

/// A Type 3 font selected through an ExtGState /Font entry is a use of the font for pruning:
/// its redacted glyph program does not survive a full save (F-011).
#[test]
fn type3_font_set_through_extgstate_has_its_redacted_glyph_removed() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"/GS1 gs BT 10 100 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> /ExtGState << /GS1 8 0 R >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> >>".to_vec(),
        stream("", b"% SECRET_EXTGSTATE_GLYPH_PAYLOAD"),
        b"<< /Type /ExtGState /Font [6 0 R 10] >>".to_vec(),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    let report = apply(&mut doc, None).unwrap();
    assert_eq!(report.glyphs, 1);
    assert!(!full_save_holds(&doc, b"SECRET_EXTGSTATE_GLYPH_PAYLOAD"), "redacted glyph program survived");
}

/// A Type 3 font used only inside a Form XObject is found by the scan and its redacted glyph
/// program does not survive a full save (F-011).
#[test]
fn type3_font_used_in_a_form_xobject_has_its_redacted_glyph_removed() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"/Fm Do"),
        b"<< /XObject << /Fm 8 0 R >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> >>".to_vec(),
        stream("", b"% SECRET_FORM_GLYPH_PAYLOAD"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources 9 0 R", b"BT /T3 10 Tf 10 100 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    let report = apply(&mut doc, None).unwrap();
    assert_eq!(report.glyphs, 1);
    assert!(!full_save_holds(&doc, b"SECRET_FORM_GLYPH_PAYLOAD"), "redacted glyph program survived");
}

/// Type 3 cleanup decoded a glyph program again for every font listing it: 2 000 fonts sharing
/// one large program read it 2 000 times. It is read once now, and the cleanup still keeps the
/// glyph every font shows.
#[test]
fn a_glyph_program_many_type3_fonts_share_is_read_once() {
    const FONTS: usize = 2_000;
    let names: String = (0..FONTS).map(|i| format!("/T{i} {} 0 R ", 6 + i)).collect();
    let shows: String = (0..FONTS).map(|i| format!("/T{i} 10 Tf (A) Tj ")).collect();
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << {names}>> >> >>").into_bytes(),
        stream("", format!("BT 10 100 Td {shows}ET").as_bytes()),
        stream("", [b"SHARED_GLYPH ".as_slice(), &b"0 0 m 1 1 l S ".repeat(50_000)].concat()),
    ];
    objs.extend((0..FONTS).map(|_| {
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [0] /Encoding << /Differences [65 /A] >> /CharProcs << /A 5 0 R >> >>".to_vec()
    }));
    let mut doc = pdf(objs);
    // The glyphs are drawn at x 10 with no width, so a mark away from them leaves them all.
    mark(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]], "");
    let started = std::time::Instant::now();
    apply(&mut doc, None).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
    let font = doc.get(ObjRef::new(6, 0));
    let procs = doc.resolve(font.as_dict().unwrap().get(b"CharProcs").unwrap());
    assert!(procs.as_dict().unwrap().contains(b"A"), "the glyph every font shows was unlinked");
}

/// A Type 3 font with glyphs A (its program object 7) and B (object 8), at object 6.
const TYPE3: &str = "<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 7 0 R /B 8 0 R >> >>";

/// A form outside the mark shows glyph B of a Type 3 font, its content behind a predictor whose
/// `/DecodeParms` are given by reference: the font's cleanup reads it through them, and keeps B.
#[test]
fn a_type3_glyph_a_form_with_parameters_by_reference_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET /Fm Do"),
        b"<< /Font << /T3 6 0 R >> /XObject << /Fm 9 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"% SECRET_TYPE3_GLYPH_A"),
        stream("", b"% PUBLIC_TYPE3_GLYPH_B"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 50]", b""),
    ]);
    let mut entries = super::form_entries([0, 0, 300, 50]);
    entries.push(("Resources", Object::Ref(ObjRef::new(5, 0))));
    let form = super::behind_parms_by_reference(&mut doc, &entries, b"BT /T3 10 Tf 10 20 Td (B) Tj ET");
    doc.set(ObjRef::new(9, 0), form);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"SECRET_TYPE3_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"PUBLIC_TYPE3_GLYPH_B"), "the form still shows B");
}

/// A form the page lists but doesn't draw shows glyph B, its content behind a predictor whose
/// `/DecodeParms` are given by reference: the font's cleanup reads every surviving form, this one
/// through them, and keeps B.
#[test]
fn a_type3_glyph_an_undrawn_form_with_parameters_by_reference_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> /XObject << /Fm 9 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"% SECRET_TYPE3_GLYPH_A"),
        stream("", b"% PUBLIC_TYPE3_GLYPH_B"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 50]", b""),
    ]);
    let mut entries = super::form_entries([0, 0, 300, 50]);
    entries.push((
        "Resources",
        Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Dict(Dict::from_iter([(b"T3".to_vec(), Object::Ref(ObjRef::new(6, 0)))])))])),
    ));
    let form = super::behind_parms_by_reference(&mut doc, &entries, b"BT /T3 10 Tf 10 20 Td (B) Tj ET");
    doc.set(ObjRef::new(9, 0), form);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"SECRET_TYPE3_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"PUBLIC_TYPE3_GLYPH_B"), "the undrawn form still shows B");
}

/// Glyph B's program draws an image from the font's resources, behind a predictor whose
/// `/DecodeParms` are given by reference: the font's cleanup reads it through them, and keeps the
/// image B still draws while the one only the redacted A drew goes.
#[test]
fn an_image_a_type3_glyph_with_parameters_by_reference_draws_is_kept() {
    let image = "/Type /XObject /Subtype /Image /Width 12 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
    let font = TYPE3.replace("/CharProcs", "/Resources << /XObject << /ImA 9 0 R /ImB 10 0 R >> >> /CharProcs");
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj 0 100 Td (B) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        font.into_bytes(),
        stream("", b"/ImA Do"),
        stream("", b""),
        stream(image, b"SECRET_IMG_A"),
        stream(image, b"PUBLIC_IMG_B"),
    ]);
    let glyph = super::behind_parms_by_reference(&mut doc, &[], b"/ImB Do");
    doc.set(ObjRef::new(8, 0), glyph);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"SECRET_IMG_A"), "the image only the redacted glyph drew survived");
    assert!(full_save_holds(&doc, b"PUBLIC_IMG_B"), "glyph B still draws its image");
}

/// Whether `out` is the redaction refused, of `page` (1-based) or, with `None`, of the document, for
/// a reason that holds `reason`.
fn refused_for(out: &Result<Report, RedactError>, page: Option<usize>, reason: &str) -> bool {
    match out {
        Err(RedactError::PageRefused { page: p, reason: r }) => page == Some(*p) && r.contains(reason),
        Err(RedactError::Refused(r)) => page.is_none() && r.contains(reason),
        _ => false,
    }
}

/// The font's cleanup scans every page and form for the glyphs they show. A string left open in a
/// form nothing else reads (resources of its own, outside the mark) runs to the end of the
/// stream, hiding the glyph the form shows after it, so the redaction is refused: with the check
/// off, that glyph loses its program.
#[test]
fn unreadable_bytes_in_a_form_the_type3_cleanup_scans_refuse_the_redaction() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET /Fm Do"),
        b"<< /Font << /T3 6 0 R >> /XObject << /Fm 9 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"% SECRET_TYPE3_GLYPH_A"),
        stream("", b"% PUBLIC_TYPE3_GLYPH_B"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /T3 6 0 R >> >>", b"BT /T3 10 Tf 10 20 Td ( (B) Tj ET"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    let out = apply(&mut doc, None);
    assert!(refused_for(&out, Some(1), "content that may show a Type 3 font has bytes that can't be read"), "{out:?}");
}

/// The font's cleanup reads the program of each glyph it keeps, for the resources it uses. A
/// string left open there runs to the end of the program, hiding the image it draws after it, so
/// the redaction is refused: with the check off, the font's resources lose that image.
#[test]
fn unreadable_bytes_in_a_kept_type3_glyph_program_refuse_the_redaction() {
    let font = TYPE3.replace("/CharProcs", "/Resources << /XObject << /ImB 9 0 R >> >> /CharProcs");
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj 0 100 Td (B) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        font.into_bytes(),
        stream("", b"% SECRET_TYPE3_GLYPH_A"),
        stream("", b"500 0 d0 ( /ImB Do"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"o"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    let out = apply(&mut doc, None);
    assert!(refused_for(&out, None, "a Type 3 font's glyph has bytes that can't be read"), "{out:?}");
    assert_eq!(
        out.map(|_| ()).unwrap_err().to_string(),
        "the document can't be redacted safely: a Type 3 font's glyph has bytes that can't be read; the operation was refused"
    );
}

/// The font's cleanup scans every page, marked or not: where a page's content can't be read, the
/// refusal names that page, here the second, which no mark is on.
#[test]
fn unreadable_bytes_on_another_page_the_type3_cleanup_scans_refuse_that_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"% SECRET_TYPE3_GLYPH_A"),
        stream("", b"% PUBLIC_TYPE3_GLYPH_B"),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 10 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 20 Td ( (B) Tj ET"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 16.0, 110.0]], "");
    let out = apply(&mut doc, None);
    assert!(refused_for(&out, Some(2), "content that may show a Type 3 font has bytes that can't be read"), "{out:?}");
}

/// A Form the surviving glyph draws holds `/Resources` as an array that references the removed
/// glyph's image: it can't be pruned, so the redaction refuses rather than keep the image.
#[test]
fn a_type3_glyphs_form_with_non_dictionary_resources_fails_closed() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AB) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 7 0 R /B 8 0 R >> /Resources << /XObject << /ImA 9 0 R /Fm 10 0 R >> >> >>".to_vec(),
        stream("", b"/ImA Do"),
        stream("", b"/Fm Do"),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"CONFIDENTIAL_IMAGE_A"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 1000 1000] /Resources [9 0 R]", b""),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert!(apply(&mut doc, None).is_err());
}

/// A Type 3 font with glyphs A, B and C, whose programs are objects `a`, `a + 1` and `a + 2`.
fn type3_abc(a: u32) -> Vec<u8> {
    let (b, c) = (a + 1, a + 2);
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 67 /Widths [500 500 500] /Encoding << /Differences [65 /A /B /C] >> /CharProcs << /A {a} 0 R /B {b} 0 R /C {c} 0 R >> >>"
    )
    .into_bytes()
}

/// An annotation's appearance shows glyph B of a Type 3 font the page lists too. The appearance
/// still draws it, so its program is kept; the redacted glyph A goes.
#[test]
fn a_type3_glyph_an_annotation_appearance_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [7 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        type3_abc(9),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /DA (/T3 10 Tf 0 g) /AP << /N 8 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 6 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (B) Tj ET"),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% APPEARANCE_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_B"), "the glyph the appearance shows was unlinked");
    assert!(full_save_holds(&doc, b"PAGE_GLYPH_C"), "the glyph the page still shows was unlinked");
}

/// The same annotation also has an `/AP` entry no reader draws (`/X`), which shows the redacted
/// glyph A. It keeps nothing: A's program goes, and B, which the normal appearance shows, stays.
#[test]
fn a_type3_glyph_only_an_undrawn_appearance_entry_shows_is_unlinked() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [7 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        type3_abc(10),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /DA (/T3 10 Tf 0 g) /AP << /N 8 0 R /X 9 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 6 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (B) Tj ET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 6 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (A) Tj ET"),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% APPEARANCE_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "an undrawn appearance entry kept the redacted glyph program");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_B"), "the glyph the normal appearance shows was unlinked");
    assert!(full_save_holds(&doc, b"PAGE_GLYPH_C"), "the glyph the page still shows was unlinked");
}

/// An appearance without /Resources shows glyph B of a second Type 3 font, which the page lists
/// but its content never selects. The appearance draws through the page's resources, so the
/// rewritten page still lists that font and B's program stays.
#[test]
fn a_type3_font_only_an_appearance_without_resources_selects_stays_on_the_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [8 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R /T4 7 0 R >> >>".to_vec(),
        type3_abc(10),
        type3_abc(13),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /DA (/T4 10 Tf 0 g) /AP << /N 9 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20]", b"BT /T4 10 Tf 2 5 Td (B) Tj ET"),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
        stream("", b"% UNUSED_T4_GLYPH_A"),
        stream("", b"% APPEARANCE_GLYPH_B"),
        stream("", b"% UNUSED_T4_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_B"), "the glyph the appearance shows was unlinked");
    assert!(saved_first_page_lists_font(&doc, b"T4"), "the page no longer lists the font the appearance selects");
}

/// The same appearance, its content behind a predictor whose `/DecodeParms` are given by
/// reference: the page's cleanup reads it through them, and keeps the font it selects.
#[test]
fn a_type3_font_only_an_appearance_with_parameters_by_reference_selects_stays_on_the_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [8 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R /T4 7 0 R >> >>".to_vec(),
        type3_abc(10),
        type3_abc(13),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /DA (/T4 10 Tf 0 g) /AP << /N 9 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20]", b""),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
        stream("", b"% UNUSED_T4_GLYPH_A"),
        stream("", b"% APPEARANCE_GLYPH_B"),
        stream("", b"% UNUSED_T4_GLYPH_C"),
    ]);
    let appearance = super::behind_parms_by_reference(&mut doc, &super::form_entries([0, 0, 100, 20]), b"BT /T4 10 Tf 2 5 Td (B) Tj ET");
    doc.set(ObjRef::new(9, 0), appearance);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_B"), "the glyph the appearance shows was unlinked");
    assert!(saved_first_page_lists_font(&doc, b"T4"), "the page no longer lists the font the appearance selects");
}

/// The operators of a page's appearances count toward one total, as the content's do. Two
/// appearances under the cap alone pass it together, and the redaction is refused rather than
/// judged on part of what draws through the page's fonts.
#[test]
fn a_page_s_appearances_share_one_operator_total() {
    let big = || stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20]", b"n\n".repeat(1_100_000));
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [7 0 R 8 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        type3_abc(11),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /AP << /N 9 0 R >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 240 250 260] /P 3 0 R /AP << /N 10 0 R >> >>".to_vec(),
        big(),
        big(),
        stream("", b"% GLYPH_A"),
        stream("", b"% GLYPH_B"),
        stream("", b"% GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    let refused = apply(&mut doc, None);
    assert!(refused.is_err(), "two appearances over the operator cap together were judged in part: {refused:?}");
}

/// Their decoded bytes share one page's allowance too. Two compressed appearances, each under it
/// but past it together (and blank, so far from the operator cap), refuse the redaction rather
/// than being decoded and held in full.
#[test]
fn a_page_s_appearances_share_one_decoded_byte_allowance() {
    let packed = pdfcraft_filters::encode_flate(&vec![b' '; pdfcraft_cos::MAX_PAGE_DECODED / 2 + 1]);
    let big = || stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Filter /FlateDecode", packed.as_slice());
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [7 0 R 8 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        type3_abc(11),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /AP << /N 9 0 R >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 240 250 260] /P 3 0 R /AP << /N 10 0 R >> >>".to_vec(),
        big(),
        big(),
        stream("", b"% GLYPH_A"),
        stream("", b"% GLYPH_B"),
        stream("", b"% GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    let refused = apply(&mut doc, None);
    assert!(
        matches!(&refused, Err(RedactError::PageRefused { page: 1, reason }) if reason.starts_with("content and forms go past what one page may read")),
        "two appearances past the page's decoded-byte allowance together were read in full: {refused:?}"
    );
}

/// The appearances are read within what the page's content left of the page's allowance, not
/// within one of their own: 1 MiB of content and an appearance within half a MiB of the allowance
/// together pass it, though the appearance alone fits. A small appearance is the control.
#[test]
fn a_page_s_appearances_spend_what_its_content_left_of_the_allowance() {
    let mut content = b"BT /T3 10 Tf 10 100 Td (AC) Tj ET".to_vec();
    content.resize(1 << 20, b' ');
    let content = pdfcraft_filters::encode_flate(&content);
    for (size, refused) in [(pdfcraft_cos::MAX_PAGE_DECODED - (1 << 19), true), (1, false)] {
        let appearance = pdfcraft_filters::encode_flate(&vec![b' '; size]);
        let mut doc = pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [7 0 R] >>".to_vec(),
            stream("/Filter /FlateDecode", content.as_slice()),
            b"<< /Font << /T3 6 0 R >> >>".to_vec(),
            type3_abc(9),
            b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /P 3 0 R /AP << /N 8 0 R >> >>".to_vec(),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Filter /FlateDecode", appearance.as_slice()),
            stream("", b"% GLYPH_A"),
            stream("", b"% GLYPH_B"),
            stream("", b"% GLYPH_C"),
        ]);
        mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
        let out = apply(&mut doc, None);
        assert_eq!(out.is_err(), refused, "an appearance of {size} bytes: {out:?}");
    }
}

/// Whether the first page of a full save of `doc` lists the font `name` in its resources.
fn saved_first_page_lists_font(doc: &Document, name: &[u8]) -> bool {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let page = pdfcraft_model::pages(&saved).swap_remove(0);
    let res = saved.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    res.get(b"Font").and_then(|f| saved.resolve(f).as_dict().map(|fonts| fonts.contains(name))).unwrap_or(false)
}

/// The group of a soft mask without /Resources shows glyph B of a second Type 3 font, which the
/// page lists but its content never selects. The group draws through the page's resources, so the
/// rewritten page still lists that font and B's program stays.
#[test]
fn a_type3_font_only_a_soft_mask_without_resources_selects_stays_on_the_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET /GS1 gs 150 150 100 100 re f"),
        b"<< /Font << /T3 6 0 R /T4 7 0 R >> /ExtGState << /GS1 << /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 8 0 R >> >> >> >>"
            .to_vec(),
        type3_abc(9),
        type3_abc(12),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
            b"1 g BT /T4 40 Tf 160 180 Td (B) Tj ET",
        ),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
        stream("", b"% UNUSED_T4_GLYPH_A"),
        stream("", b"% MASK_GLYPH_B"),
        stream("", b"% UNUSED_T4_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"MASK_GLYPH_B"), "the glyph the soft mask shows was unlinked");
    assert!(saved_first_page_lists_font(&doc, b"T4"), "the page no longer lists the font the soft mask selects");
}

/// The same soft mask, its ExtGState selected after a surplus operand (`(x) /GS1 gs`), which the
/// renderer ignores: read from the front, the cleanups never read the group, and dropped the font
/// it selects and its glyph.
#[test]
fn a_type3_font_only_a_soft_mask_selected_after_a_surplus_operand_selects_stays_on_the_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET (x) /GS1 gs 150 150 100 100 re f"),
        b"<< /Font << /T3 6 0 R /T4 7 0 R >> /ExtGState << /GS1 << /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 8 0 R >> >> >> >>"
            .to_vec(),
        type3_abc(9),
        type3_abc(12),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
            b"1 g BT /T4 40 Tf 160 180 Td (B) Tj ET",
        ),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
        stream("", b"% UNUSED_T4_GLYPH_A"),
        stream("", b"% MASK_GLYPH_B"),
        stream("", b"% UNUSED_T4_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(full_save_holds(&doc, b"MASK_GLYPH_B"), "the glyph the soft mask shows was unlinked");
    assert!(saved_first_page_lists_font(&doc, b"T4"), "the page no longer lists the font the soft mask selects");
}

/// The same group, its content behind a predictor whose `/DecodeParms` are given by reference:
/// the page's cleanup reads it through them, and keeps the font it selects.
#[test]
fn a_type3_font_only_a_soft_mask_with_parameters_by_reference_selects_stays_on_the_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET /GS1 gs 150 150 100 100 re f"),
        b"<< /Font << /T3 6 0 R /T4 7 0 R >> /ExtGState << /GS1 << /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 8 0 R >> >> >> >>"
            .to_vec(),
        type3_abc(9),
        type3_abc(12),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b""),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
        stream("", b"% UNUSED_T4_GLYPH_A"),
        stream("", b"% MASK_GLYPH_B"),
        stream("", b"% UNUSED_T4_GLYPH_C"),
    ]);
    let mut entries = super::form_entries([0, 0, 300, 300]);
    entries.push((
        "Group",
        Object::Dict(Dict::from_iter([(b"S".to_vec(), Object::name("Transparency")), (b"CS".to_vec(), Object::name("DeviceGray"))])),
    ));
    let group = super::behind_parms_by_reference(&mut doc, &entries, b"1 g BT /T4 40 Tf 160 180 Td (B) Tj ET");
    doc.set(ObjRef::new(8, 0), group);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"MASK_GLYPH_B"), "the glyph the soft mask shows was unlinked");
    assert!(saved_first_page_lists_font(&doc, b"T4"), "the page no longer lists the font the soft mask selects");
}

/// The cell of a tiling pattern another page fills with shows glyph B: its program is kept. (On
/// the redacted page itself, a pattern that shows text refuses the redaction: `pattern_guard`.)
#[test]
fn a_type3_glyph_a_tiling_pattern_on_another_page_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 9 0 R >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 7 0 R /Resources 8 0 R >>".to_vec(),
        stream("", b"/Pattern cs /P1 scn 200 200 50 50 re f"),
        b"<< /Pattern << /P1 10 0 R >> >>".to_vec(),
        type3_abc(11),
        stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20 /Resources << /Font << /T3 9 0 R >> >>",
            b"BT /T3 10 Tf 2 5 Td (B) Tj ET",
        ),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% PATTERN_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"PATTERN_GLYPH_B"), "the glyph the pattern shows was unlinked");
    assert!(full_save_holds(&doc, b"PAGE_GLYPH_C"), "the glyph the page still shows was unlinked");
}

/// The group of a soft mask the page sets shows glyph B: its program is kept.
#[test]
fn a_type3_glyph_a_soft_mask_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET /GS1 gs 150 150 100 100 re f"),
        b"<< /Font << /T3 6 0 R >> /ExtGState << /GS1 << /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 7 0 R >> >> >> >>".to_vec(),
        type3_abc(8),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /T3 6 0 R >> >>",
            b"1 g BT /T3 40 Tf 160 180 Td (B) Tj ET",
        ),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% MASK_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"MASK_GLYPH_B"), "the glyph the soft mask shows was unlinked");
    assert!(full_save_holds(&doc, b"PAGE_GLYPH_C"), "the glyph the page still shows was unlinked");
}

/// A page showing `content` with glyphs A, B and C of a Type 3 font written directly in its
/// `/Font` map. Their programs are objects 5 to 7.
fn direct_type3_page(content: &[u8]) -> Document {
    let font = String::from_utf8(type3_abc(5)).unwrap();
    pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /T3 {font} >> >> >>").into_bytes(),
        stream("", content),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% KEPT_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
    ])
}

/// A Type 3 font written directly in the page's resources refused the whole redaction. It gets an
/// object of its own now: the marked glyph and its program go, and the other glyph still draws.
#[test]
fn a_type3_font_written_directly_in_the_pages_resources_is_cleaned() {
    let mut doc = direct_type3_page(b"BT /T3 10 Tf 10 100 Td (AB) Tj ET");
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert_eq!(under(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]]), 0, "the marked glyph is still drawn");
    assert_eq!(under(&mut doc, 0, &[[15.1, 95.0, 21.0, 110.0]]), 1, "the unmarked glyph no longer draws");
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"KEPT_GLYPH_B"), "the glyph the page still shows was unlinked");
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let fonts = doc.resolve(res.get(b"Font").unwrap()).as_dict().unwrap().clone();
    assert!(fonts.get(b"T3").unwrap().as_ref().is_some(), "the font is not an object of its own");
}

/// Remove Hidden Information runs the same cleanup after it takes hidden text off a page.
#[test]
fn removing_hidden_text_in_a_type3_font_written_directly_cleans_the_font() {
    use crate::sanitize::{Hidden, remove_hidden};
    let mut doc = direct_type3_page(b"BT /T3 10 Tf 3 Tr 10 100 Td (A) Tj 0 Tr 0 100 Td (B) Tj ET");
    remove_hidden(&mut doc, &[Hidden::HiddenText]).unwrap();
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the hidden glyph's program survived");
    assert!(full_save_holds(&doc, b"KEPT_GLYPH_B"), "the glyph the page still shows was unlinked");
}

/// The same font written directly in a form's resources and in a graphics state's `/Font` array
/// becomes two objects, each cleaned by what it shows: the state's font showed only the marked A,
/// and the form still shows B.
#[test]
fn a_type3_font_written_directly_in_a_form_and_a_graphics_state_is_cleaned() {
    let font = String::from_utf8(type3_abc(7)).unwrap();
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"/GS1 gs BT 10 100 Td (A) Tj ET /Fm Do"),
        format!("<< /ExtGState << /GS1 << /Font [{font} 10] >> >> /XObject << /Fm 6 0 R >> >>").into_bytes(),
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /T3 {font} >> >>"),
            b"BT /T3 10 Tf 10 200 Td (B) Tj ET",
        ),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% FORM_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"FORM_GLYPH_B"), "the glyph the form shows was unlinked");
}

/// Resource cleanup read a form without /Resources of its own again for every name that could
/// still reach the removed image. Here 3 000 names of one redacted image sit in the inherited
/// /Pages resources, and the other page draws a large such form: it is read once, and every name
/// leaves with the image.
#[test]
fn many_names_of_a_redacted_image_are_unlinked_reading_inherited_forms_once() {
    const ALIASES: usize = 3_000;
    let aliases: String = (0..ALIASES).map(|i| format!("/A{i} 6 0 R ")).collect();
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /Resources 5 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 8 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 9 0 R >>".to_vec(),
        format!("<< /XObject << /Im 6 0 R /Fm 7 0 R {aliases}>> >>").into_bytes(),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"200 200 m 210 210 l S ".repeat(20_000)),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q"),
        stream("", b"/Fm Do"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    let started = std::time::Instant::now();
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
    assert!(!full_save_holds(&doc, b"IMAGESECRET"), "an alias kept the removed image reachable");
}

/// One page drawing `content` with font /F1 and `resources`, the page keys `page`, the catalog
/// keys `catalog`, and `extra` from object 7 on.
fn page_with(content: &[u8], catalog: &str, resources: &str, page: &str, extra: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {resources} >> {page} >>")
            .into_bytes(),
        stream("", content),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
    ];
    objs.extend(extra);
    pdf(objs)
}

/// A reset button the mark misses lists the redacted field in its action's `/Fields` (#7885): that
/// reference must not keep the field and its value in the saved file.
#[test]
fn a_redacted_field_a_reset_button_names_leaves_the_saved_file() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (SSNSECRETV06) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (reset) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R] >> >>"
                .to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    assert!(pdfcraft_forms::fields(&doc).iter().any(|f| f.name == "reset"), "the button the mark misses stays");
    assert!(!full_save_holds(&doc, b"SSNSECRETV06"), "the reset action kept the redacted field");
}

/// A link the mark misses hides a comment under it (a Hide action's `/T`, #7885): the comment and
/// its text must not stay in the saved file.
#[test]
fn a_redacted_comment_a_hide_action_names_leaves_the_saved_file() {
    let mut doc = page_with(
        b"",
        "",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /FreeText /Rect [10 50 100 70] /Contents (HIDESECRETNOTE) /DA (/Helv 10 Tf 0 g) >>".to_vec(),
            b"<< /Type /Annot /Subtype /Link /Rect [200 200 250 220] /A << /S /Hide /T 7 0 R >> >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"HIDESECRETNOTE"), "the hide action kept the redacted comment");
}

/// The link holding the hide action is written as `5 1 obj` while the cross-reference table says
/// generation 0, and the page names it `5 1 R`. Dropping the comment from the action must keep the
/// link reachable through the generation the page uses.
#[test]
fn an_action_whose_generations_disagree_stays_reachable_by_both() {
    let mut doc = with_generations(&[
        (1, 0, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        (3, 0, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << >> /Annots [4 0 R 5 1 R] >>"),
        (4, 0, "<< /Type /Annot /Subtype /FreeText /Rect [10 50 100 70] /Contents (GENSECRETNOTE) /DA (/Helv 10 Tf 0 g) >>"),
        (5, 1, "<< /Type /Annot /Subtype /Link /Rect [200 200 250 220] /A << /S /Hide /T 4 0 R >> >>"),
    ]);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let links = annots_of(&doc, &page.dict).iter().filter(|a| doc.resolve(a).as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Link"))).count();
    assert_eq!(links, 1, "the link the mark misses stays on the page");
    assert!(!full_save_holds(&doc, b"GENSECRETNOTE"), "the hide action kept the redacted comment");
}

/// The redacted field is written as `4 1 obj` while the cross-reference table says generation 0;
/// the page and the form name it `4 1 R`, a reset button the mark misses `4 0 R`. Both reach it in
/// a full save, so the button's reference is dropped like the others and Apply succeeds.
#[test]
fn a_reset_button_naming_a_redacted_field_by_another_generation_is_cleaned() {
    let mut doc = with_generations(&[
        (1, 0, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 1 R 5 0 R] >> >>"),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        (3, 0, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << >> /Annots [4 1 R 5 0 R] >>"),
        (4, 1, "<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (GENSECRETV09) /Rect [10 50 100 70] /P 3 0 R >>"),
        (
            5,
            0,
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (reset) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [4 0 R] >> >>",
        ),
    ]);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    assert!(pdfcraft_forms::fields(&doc).iter().any(|f| f.name == "reset"), "the button the mark misses stays");
    assert!(!full_save_holds(&doc, b"GENSECRETV09"), "the reset action kept the redacted field");
}

/// A file of `objects` (number, generation written in the object's header, body), its
/// cross-reference table giving every object generation 0, with object 1 as the catalog.
fn with_generations(objects: &[(u32, u16, &str)]) -> Document {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (num, generation, body) in objects {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{num} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    Document::open(Arc::new(bytes)).unwrap()
}

/// A figure tags the form the mark covers through an object reference (`/OBJR`, #7885): the
/// original form, its text included, must not stay in the saved file.
#[test]
fn a_redacted_form_a_figure_tags_leaves_the_saved_file() {
    let mut doc = page_with(
        b"/Fm Do",
        "/StructTreeRoot 9 0 R /MarkInfo << /Marked true >>",
        "/XObject << /Fm 7 0 R >>",
        "",
        vec![
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >>",
                b"BT /F1 10 Tf 20 60 Td (OBJRFORMSECRET) Tj ET",
            ),
            b"<< /Type /StructElem /S /Figure /P 9 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 7 0 R /Pg 3 0 R >> >>".to_vec(),
            b"<< /Type /StructTreeRoot /K [8 0 R] >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"OBJRFORMSECRET"), "the figure's object reference kept the original form");
}

/// Any other reference that keeps a removed comment, here a rendition action's `/AN`, refuses the
/// redaction, naming the object that holds it, and leaves the document as it was.
#[test]
fn a_removed_comment_another_reference_keeps_refuses_the_redaction() {
    let mut doc = page_with(
        b"",
        "",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /FreeText /Rect [10 50 100 70] /Contents (KEPTSECRETNOTE) /DA (/Helv 10 Tf 0 g) >>".to_vec(),
            b"<< /Type /Annot /Subtype /Link /Rect [200 200 250 220] /A << /S /Rendition /OP 0 /AN 7 0 R >> >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let before = saved(&doc);
    let refused = apply(&mut doc, None);
    assert!(matches!(refused, Err(RedactError::StillReferred { removed: 7, by: Some(8) })), "{refused:?}");
    assert!(saved(&doc) == before, "a refused redaction changes nothing");
}

/// A field the form lists names the redacted field as its `/Parent`, though that field's `/Kids`
/// don't list it (#7885). The redacted field is deleted, and the survivor's `/Parent` must not keep
/// it in the form's eyes: either its value leaves the saved file, or Apply refuses unchanged.
#[test]
fn a_deleted_field_a_surviving_field_names_as_parent_does_not_stay() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 9 0 R] >>",
        "",
        "/Annots [8 0 R 9 0 R]",
        vec![
            b"<< /FT /Tx /T (Name) /V (PARENTSECRETV) /Kids [8 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (Other) /V (kept) /Parent 7 0 R /Rect [200 200 250 220] /P 3 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let before = saved(&doc);
    match apply(&mut doc, None) {
        Ok(_) => assert!(!full_save_holds(&doc, b"PARENTSECRETV"), "the survivor's /Parent kept the redacted field"),
        Err(refused) => {
            assert!(matches!(refused, RedactError::StillReferred { removed: 7, by: Some(9) }), "{refused:?}");
            assert!(saved(&doc) == before, "a refused redaction changes nothing");
        }
    }
}

/// One page draws the image object 7 under the mark as `7 {drawn} R`. A /Pages node with no pages
/// lists it in its own resources as `7 {node} R`, and a form the page draws outside the mark as
/// `7 {form} R`, each where given. When `repaired`, the cross-reference row gives object 7
/// generation 0 and its header generation 1, and both read it (#1143); otherwise both give 0.
fn image_named_by_two_generations(repaired: bool, drawn: u16, node: Option<u16>, form: Option<u16>) -> Document {
    let im = |g: Option<u16>| g.map(|g| format!("/Im 7 {g} R")).unwrap_or_default();
    let image = "/Type /XObject /Subtype /Image /Width 15 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
    let bytes = pdfcraft_testkit::Pdf::new()
        .objs(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /XObject << /Im 7 {drawn} R /Fm 9 0 R >> >> >>"
            )
            .into_bytes(),
            stream("", b"q 100 0 0 100 0 0 cm /Im Do Q q 1 0 0 1 200 200 cm /Fm Do Q"),
            FONT.replace("95 0 R", "6 0 R").into_bytes(),
            widths(),
            stream(image, b"TWOGENERATIONS!"),
            format!("<< /Type /Pages /Parent 2 0 R /Kids [] /Count 0 /Resources << /XObject << {} >> >> >>", im(node)).into_bytes(),
            stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << {} >> >>", im(form)), b"0 0 5 5 re f"),
        ])
        .build();
    let bytes = if repaired {
        let at = bytes.windows(8).position(|w| w == b"\n7 0 obj").unwrap();
        [&bytes[..at], b"\n7 1 obj", &bytes[at + 8..]].concat()
    } else {
        bytes
    };
    Document::open(Arc::new(bytes)).unwrap()
}

/// In a repaired file one object can be read under two generations: the cross-reference row's and
/// its header's. The page draws the image under one, and a /Pages node with no pages or a form the
/// page still draws lists it under the other: it loses it, so the image leaves the file.
#[test]
fn a_redacted_image_listed_under_its_other_accepted_generation_leaves_the_file() {
    for (drawn, listed) in [(0, 1), (1, 0)] {
        for (holder, node, form) in [("a /Pages node", Some(listed), None), ("a form", None, Some(listed))] {
            let mut doc = image_named_by_two_generations(true, drawn, node, form);
            assert_eq!(doc.accepted_generations(7), [0, 1], "both generations read the image");
            mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
            assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1, "drawn as 7 {drawn} R");
            assert!(content(&doc, 0).contains("/Fm Do"), "the form outside the mark is still drawn");
            assert!(!full_save_holds(&doc, b"TWOGENERATIONS!"), "drawn as 7 {drawn} R, {holder} lists 7 {listed} R: the image is still reachable");
        }
    }
}

/// A group of many named fields, one of them under the mark (#7885): the redacted one goes, and the
/// rest stay in the form under their shared parent, which keeps its value.
#[test]
fn a_broad_group_loses_only_its_redacted_field() {
    let siblings = 40u32;
    let kids: Vec<String> = (0..siblings).map(|i| format!("{} 0 R", 8 + i)).collect();
    let mut extra = vec![format!("<< /FT /Tx /T (group) /V (GROUPVALUE) /Kids [{}] >>", kids.join(" ")).into_bytes()];
    for i in 0..siblings {
        // The first sibling lies under the mark; the rest are spread across the top of the page.
        let rect = if i == 0 { "10 50 100 70".to_string() } else { format!("{} 200 {} 210", 5 * i, 5 * i + 4) };
        let value = if i == 0 { "GROUPSECRETV" } else { "kept" };
        extra.push(format!("<< /Type /Annot /Subtype /Widget /T (f{i}) /V ({value}) /Parent 7 0 R /Rect [{rect}] /P 3 0 R >>").into_bytes());
    }
    let annots: Vec<String> = (0..siblings).map(|i| format!("{} 0 R", 8 + i)).collect();
    let mut doc = page_with(b"", "/AcroForm << /Fields [7 0 R] >>", "", &format!("/Annots [{}]", annots.join(" ")), extra);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let names: Vec<String> = pdfcraft_forms::fields(&doc).iter().map(|f| f.name.clone()).collect();
    assert!(!names.iter().any(|n| n == "group.f0"), "the redacted field is gone");
    assert!((1..siblings).all(|i| names.contains(&format!("group.f{i}"))), "every other sibling stays under the group: {names:?}");
    assert!(!full_save_holds(&doc, b"GROUPSECRETV"), "the redacted field's value stayed in the saved file");
    assert!(full_save_holds(&doc, b"GROUPVALUE"), "the shared parent stays in the saved file");
}

/// A reset button the mark misses resets only the redacted field (#7885). With that field gone its
/// action must not list no fields, which readers (ours too) take for every field, the surviving
/// ones included: it goes, and the action after it still runs.
#[test]
fn a_reset_action_left_with_no_field_goes_and_the_next_one_stays() {
    let widget = |name: &str, rect: &str, rest: &str| {
        format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T ({name}) /Rect [{rect}] /P 3 0 R {rest} >>").into_bytes()
    };
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R 9 0 R 10 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R 9 0 R 10 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (SSNSECRETV07) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Alice) /DV () /Rect [200 100 280 120] /P 3 0 R >>".to_vec(),
            widget("then", "200 200 250 220", "/A 11 0 R"),
            widget("only", "200 240 250 260", "/A << /S /ResetForm /Fields 7 0 R >>"),
            b"<< /S /ResetForm /Fields [7 0 R] /Next << /S /Named /N /NextPage >> >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let fields = pdfcraft_forms::fields(&doc);
    let button = |name: &str| fields.iter().find(|f| f.name == name).map(|f| f.button.clone());
    assert_eq!(button("then"), Some(Some(pdfcraft_forms::af::ButtonAction::Named("NextPage".into()))), "the next action runs in its place");
    assert_eq!(button("only"), Some(None), "a button that reset only the redacted field resets nothing");
    assert!(!full_save_holds(&doc, b"SSNSECRETV07"), "the reset actions kept the redacted field");
}

/// A radio group the form lists holds its buttons in `/Kids`, each with its own `/T` and no
/// `/Parent` (#7885): with every button under the mark, the redaction succeeds and neither the
/// buttons nor the group's value stay in the saved file.
#[test]
fn a_redacted_radio_group_whose_buttons_name_no_parent_leaves_the_saved_file() {
    let button = |rect: &str, tip: &str| {
        format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 49152 /T (Group1) /TU ({tip}) /Rect [{rect}] /P 3 0 R /AS /Off >>").into_bytes()
    };
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >>",
        "",
        "/Annots [8 0 R 9 0 R]",
        vec![
            b"<< /FT /Btn /Ff 49152 /T (Group1) /V /RADIOSECRETV /Kids [8 0 R 9 0 R] >>".to_vec(),
            button("10 50 30 70", "RADIOSECRETONE"),
            button("40 50 60 70", "RADIOSECRETTWO"),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    for secret in [b"RADIOSECRETONE".as_slice(), b"RADIOSECRETTWO", b"RADIOSECRETV"] {
        assert!(!full_save_holds(&doc, secret), "{} stayed in the saved file", String::from_utf8_lossy(secret));
    }
}

/// A field that is itself a widget on the page, outside the mark, holds the widgets under it in
/// `/Kids`, each naming it as `/Parent` (#7885): the redaction succeeds and neither those widgets
/// nor the field's value stay in the saved file.
#[test]
fn a_redacted_field_that_is_itself_a_widget_leaves_the_saved_file() {
    let kid = |rect: &str, state: &str, text: &str| {
        format!("<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [{rect}] /P 3 0 R /AS /{state} /Contents ({text}) >>").into_bytes()
    };
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R 9 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 49152 /T (drink) /V /DRINKSECRETV /Rect [0 0 0 0] /P 3 0 R /Kids [8 0 R 9 0 R] >>"
                .to_vec(),
            kid("10 50 30 70", "DRINKSECRETV", "DRINKSECRETONE"),
            kid("40 50 60 70", "Off", "DRINKSECRETTWO"),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    for secret in [b"DRINKSECRETONE".as_slice(), b"DRINKSECRETTWO", b"DRINKSECRETV"] {
        assert!(!full_save_holds(&doc, secret), "{} stayed in the saved file", String::from_utf8_lossy(secret));
    }
}

/// A radio group that is itself a widget on the page, outside the mark, holds buttons that name no
/// `/Parent` (#7885), and a structure element tags the group through an object reference (`/OBJR`).
/// With every button under the mark the group goes too, after the structure tree was cleaned of
/// the buttons: its tag goes with it, and the redaction succeeds without the group or its value.
#[test]
fn a_tagged_field_left_without_kids_leaves_the_saved_file() {
    let button = |rect: &str, tip: &str| {
        format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 49152 /T (Group1) /TU ({tip}) /Rect [{rect}] /P 3 0 R /AS /Off >>").into_bytes()
    };
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >> /StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
        "",
        "/Annots [7 0 R 8 0 R 9 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 49152 /T (Group1) /V /TAGGEDSECRETV /TU (TAGGEDSECRETTIP) /Rect [0 0 0 0] /P 3 0 R /Kids [8 0 R 9 0 R] >>"
                .to_vec(),
            button("10 50 30 70", "TAGGEDSECRETONE"),
            button("40 50 60 70", "TAGGEDSECRETTWO"),
            b"<< /Type /StructTreeRoot /K [11 0 R] >>".to_vec(),
            b"<< /Type /StructElem /S /Form /P 10 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 7 0 R /Pg 3 0 R >> >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let report = apply(&mut doc, None).unwrap();
    assert!(report.tags > 0, "the group's tag counts among the structure-tree changes");
    for secret in [b"TAGGEDSECRETONE".as_slice(), b"TAGGEDSECRETTWO", b"TAGGEDSECRETV", b"TAGGEDSECRETTIP"] {
        assert!(!full_save_holds(&doc, secret), "{} stayed in the saved file", String::from_utf8_lossy(secret));
    }
}

/// The bytes of a full save of `doc`: equal before and after a refused redaction, which changes
/// nothing.
fn saved(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

/// A reset button the mark misses runs a chain of reset actions that reset only the redacted
/// field, each running the next one twice, the last a list of other actions (#7885). Each dropped
/// action is rewritten once, in place, and every entry that ran it keeps its reference: the chain
/// still ends in the other actions, and the saved file doesn't grow with the copies a cleaned
/// chain would otherwise multiply into.
#[test]
fn a_chain_of_dropped_actions_that_multiplies_stays_shared() {
    const LEVELS: u32 = 24;
    let first = 10;
    let leaf = first + LEVELS;
    let mut extra = vec![
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (CHAINSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (reset) /Rect [200 200 250 220] /P 3 0 R /A {first} 0 R >>").into_bytes(),
        b"<< /S /Named /N /NextPage >>".to_vec(),
    ];
    for n in first..leaf {
        let next = if n + 1 == leaf { (0..16).map(|_| "9 0 R ").collect::<String>() } else { format!("{0} 0 R {0} 0 R", n + 1) };
        extra.push(format!("<< /S /ResetForm /Fields [7 0 R] /Next [{next}] >>").into_bytes());
    }
    let mut doc = page_with(b"", "/AcroForm << /Fields [7 0 R 8 0 R] >>", "", "/Annots [7 0 R 8 0 R]", extra);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let before = saved(&doc).len();
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let fields = pdfcraft_forms::fields(&doc);
    let button = fields.iter().find(|f| f.name == "reset").map(|f| f.button.clone());
    assert_eq!(button, Some(Some(pdfcraft_forms::af::ButtonAction::Named("NextPage".into()))), "the chain still runs the other actions");
    assert!(!full_save_holds(&doc, b"CHAINSECRETV"), "the reset actions kept the redacted field");
    assert!(saved(&doc).len() < 2 * before, "the cleaned chain was copied into the saved file");
}

/// Whether a redaction of `doc` either refuses with a chain reason and changes nothing, or succeeds
/// with a saved file not many times the size of the original: the cleanup must not copy what a
/// small file names many times into every place that names it.
fn refused_or_bounded(mut doc: Document) -> bool {
    let before = saved(&doc);
    match apply(&mut doc, None) {
        Err(RedactError::Refused(reason)) => reason.contains("chain") && saved(&doc) == before,
        Ok(_) => saved(&doc).len() < 3 * before.len(),
        Err(_) => false,
    }
}

/// A button the mark misses runs a reset action that resets only the redacted field, then one
/// shared reset action (held by reference) many times over, whose own `/Next` holds a large
/// script written in place (#7885). The shared action is rewritten once, not copied into the
/// button's action once per entry that runs it: the redaction succeeds, and the saved file holds about
/// one more copy of the script, not one per entry.
#[test]
fn a_dropped_action_many_entries_run_is_rewritten_once() {
    let runs: String = (0..2_000).map(|_| "9 0 R ").collect();
    let script = "x".repeat(10_000);
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (SHAREDSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R] /Next [{runs}] >> >>"
            )
            .into_bytes(),
            format!("<< /S /ResetForm /Fields [7 0 R] /Next << /S /JavaScript /JS ({script}) >> >>").into_bytes(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let before = saved(&doc).len();
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    assert!(!full_save_holds(&doc, b"SHAREDSECRETV"), "the reset actions kept the redacted field");
    assert!(full_save_holds(&doc, script.as_bytes()), "the button no longer runs the script the chain ends in");
    assert!(saved(&doc).len() < 3 * before, "the shared action was copied once per entry");
}

/// Many reset actions written in place each reset only the redacted field and then run one list
/// held by reference, which holds a large script (#7885). Each would copy the list where it ran:
/// past what one redaction copies, it is refused, and nothing changes.
#[test]
fn a_list_many_dropped_actions_run_is_not_copied_past_the_allowance() {
    let dropped: String = (0..2_000).map(|_| "<< /S /ResetForm /Fields [7 0 R] /Next 9 0 R >> ").collect();
    let script = "x".repeat(10_000);
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (LISTSECRETV2) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R] /Next [{dropped}] >> >>"
            )
            .into_bytes(),
            format!("[<< /S /JavaScript /JS ({script}) >>]").into_bytes(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert!(refused_or_bounded(doc), "the shared list was copied once per action that ran it");
}

/// A button the mark misses runs reset actions written in place, each naming the first of a chain
/// of fields that name no `/Parent`, each the only kid of the next, the first holding the redacted
/// widget (#7885). Each round of the cleanup deletes one more field of the chain, which empties the
/// reset actions an earlier round copied into the button: each then copies a list held by
/// reference, with a large script and the reset action for the next field. One round copies well
/// under the allowance, all of them together well over it: the allowance is for the whole
/// redaction, so it is refused, or the saved file grows by no more than the allowance.
#[test]
fn rounds_of_dropped_actions_share_one_copy_allowance() {
    const FIELDS: u32 = 40;
    const RUNS: usize = 50;
    let script = "x".repeat(16_000);
    let field = |k: u32| 8 + k;
    let list = |k: u32| 8 + FIELDS + k;
    let reset = |k: u32| {
        let next = if k < FIELDS { format!("/Next {} 0 R", list(k)) } else { String::new() };
        format!("<< /S /ResetForm /Fields [{} 0 R] {next} >>", field(k))
    };
    let runs: String = (0..RUNS).map(|_| reset(1)).collect();
    let mut extra = vec![
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (ROUNDSSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [200 200 250 220] /P 3 0 R /A << /S /Named /N /NextPage /Next [{runs}] >> >>")
            .into_bytes(),
    ];
    for k in 1..=FIELDS {
        let kid = if k == 1 { 7 } else { field(k - 1) };
        extra.push(format!("<< /T (p{k}) /Kids [{kid} 0 R] >>").into_bytes());
    }
    for k in 1..FIELDS {
        extra.push(format!("[{} << /S /JavaScript /JS ({script}) >>]", reset(k + 1)).into_bytes());
    }
    let mut doc = page_with(b"", "/AcroForm << /Fields [8 0 R] >>", "", "/Annots [7 0 R 8 0 R]", extra);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    // Measured without object streams, which would compress the copies away.
    let plain = |doc: &Document| write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    let before = plain(&doc);
    match apply(&mut doc, None) {
        Err(RedactError::Refused(reason)) => {
            assert!(reason.contains("chain"), "{reason}");
            assert!(plain(&doc) == before, "a refused redaction changes nothing");
        }
        Ok(_) => {
            assert!(!full_save_holds(&doc, b"ROUNDSSECRETV"), "the chain of fields kept the redacted widget");
            let grown = plain(&doc).len().saturating_sub(before.len());
            assert!(grown <= crate::reachable::MAX_COPIED, "the rounds copied {grown} bytes in all, past one allowance");
        }
        Err(other) => panic!("{other:?}"),
    }
}

/// A button the mark misses runs a chain of reset actions, deeper than the cleanup follows, that
/// each reset only the redacted field and end in a submit action (#7885). Cutting the chain would
/// leave the button submitting nothing: the redaction is refused, and nothing changes.
#[test]
fn a_chain_of_dropped_actions_too_deep_to_follow_refuses_the_redaction() {
    const LEVELS: u32 = 70;
    let first = 10;
    let mut extra = vec![
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (DEEPSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (send) /Rect [200 200 250 220] /P 3 0 R /A {first} 0 R >>").into_bytes(),
        b"<< /S /SubmitForm /F (https://example.invalid/submit) >>".to_vec(),
    ];
    for n in first..first + LEVELS {
        let next = if n + 1 == first + LEVELS { 9 } else { n + 1 };
        extra.push(format!("<< /S /ResetForm /Fields [7 0 R] /Next {next} 0 R >>").into_bytes());
    }
    let mut doc = page_with(b"", "/AcroForm << /Fields [7 0 R 8 0 R] >>", "", "/Annots [7 0 R 8 0 R]", extra);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let before = saved(&doc);
    let refused = apply(&mut doc, None);
    assert!(matches!(&refused, Err(RedactError::Refused(reason)) if reason.contains("chain")), "{refused:?}");
    assert!(saved(&doc) == before, "a refused redaction changes nothing");
}

/// A group the form lists holds a field with a value and a kid the mark misses; that field names
/// no `/Parent`, and its only kid lies under the mark (#7885). The form deletes the emptied field
/// but leaves it in the group's `/Kids`: it goes all the same, its value with it, and the group
/// keeps its other kid.
#[test]
fn an_emptied_field_its_group_still_lists_leaves_the_saved_file() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >>",
        "",
        "/Annots [9 0 R 10 0 R]",
        vec![
            b"<< /T (gp) /Kids [8 0 R 10 0 R] >>".to_vec(),
            b"<< /FT /Tx /T (p) /V (PSECRETV) /Kids [9 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /T (d) /Parent 8 0 R /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (x) /V (XKEPTV) /Parent 7 0 R /Rect [200 200 250 220] /P 3 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"PSECRETV"), "the emptied field kept its value in the saved file");
    assert!(full_save_holds(&doc, b"XKEPTV"), "the field the mark misses stays");
    assert!(pdfcraft_forms::fields(&doc).iter().any(|f| f.name == "gp.x"), "the group keeps its other kid");
}

/// The reset action the redaction drops runs a list after it whose entries before the last one
/// are not actions. The button runs that last action in its place: what isn't an action is passed
/// over, in one reading of the list.
#[test]
fn a_dropped_actions_next_list_passes_over_what_is_not_an_action() {
    let junk: String = (0..1_000).map(|i| format!("{i} ")).collect();
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (LISTSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (then) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R] /Next [{junk} << /S /Named /N /NextPage >>] >> >>"
            )
            .into_bytes(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let fields = pdfcraft_forms::fields(&doc);
    let button = fields.iter().find(|f| f.name == "then").map(|f| f.button.clone());
    assert_eq!(button, Some(Some(pdfcraft_forms::af::ButtonAction::Named("NextPage".into()))), "the action after the list runs in its place");
    assert!(!full_save_holds(&doc, b"LISTSECRETV"), "the reset action kept the redacted field");
}

/// A group holds a value but no field type, and its only kid, under the mark, names no `/Parent`
/// (#7885). The form doesn't list the group as a field, but left without kids it still holds the
/// value the kid inherited: it goes too.
#[test]
fn an_emptied_group_the_form_does_not_list_leaves_the_saved_file() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >>",
        "",
        "/Annots [8 0 R]",
        vec![
            b"<< /T (grp) /V (EMPTIEDSECRETV) /Kids [8 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (w) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"EMPTIEDSECRETV"), "the emptied group kept its value");
}

/// Two groups nest, each listing in `/Kids` a field that names no `/Parent`: the outer one holds a
/// value, the inner one is a field of its own whose only kid lies under the mark (#7885). The form
/// takes each deleted field out of the `/Kids` that list it without deleting the field above, so
/// the inner group, then the outer one, is left without kids: both go, and the outer value too.
#[test]
fn nested_groups_emptied_through_kids_that_name_no_parent_leave_the_saved_file() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >>",
        "",
        "/Annots [9 0 R]",
        vec![
            b"<< /T (outer) /V (NESTEDSECRETV) /Kids [8 0 R] >>".to_vec(),
            b"<< /FT /Tx /T (inner) /TU (NESTEDSECRETTIP) /Kids [9 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (w) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    for secret in [b"NESTEDSECRETV".as_slice(), b"NESTEDSECRETTIP"] {
        assert!(!full_save_holds(&doc, secret), "{} stayed in the saved file", String::from_utf8_lossy(secret));
    }
}

/// A group holds two fields; the one under the mark names the group as `/Parent`, the one the
/// mark misses doesn't (#7885). The group keeps that field in its `/Kids`, so it stays, and the
/// redaction succeeds.
#[test]
fn a_group_whose_surviving_kid_names_no_parent_stays() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >>",
        "",
        "/Annots [8 0 R 9 0 R]",
        vec![
            b"<< /T (grp) /Kids [8 0 R 9 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (a) /V (KIDSECRETV) /Parent 7 0 R /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (b) /V (KIDKEPTV) /Rect [200 200 250 220] /P 3 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    assert!(!full_save_holds(&doc, b"KIDSECRETV"), "the redacted field stayed in the saved file");
    assert!(full_save_holds(&doc, b"KIDKEPTV"), "the field the mark misses stays");
}

/// The form lists both a field and its widget, which lies under the mark (#7885): the widget's
/// entry in `/Fields` goes with it, and the redaction succeeds.
#[test]
fn a_widget_the_forms_fields_list_names_leaves_with_its_field() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R] >>",
        "",
        "/Annots [8 0 R]",
        vec![
            b"<< /FT /Tx /T (ssn) /V (LISTEDSECRETV) /Kids [8 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"LISTEDSECRETV"), "the redacted field stayed in the saved file");
}

/// A structure element tags a field separate from its widget through an object reference
/// (`/OBJR`, #7885): the reference goes with the field, and the redaction succeeds.
#[test]
fn a_tagged_field_separate_from_its_widget_leaves_the_saved_file() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >> /StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
        "",
        "/Annots [8 0 R]",
        vec![
            b"<< /FT /Tx /T (ssn) /V (SEPARATESECRETV) /Kids [8 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /StructElem /S /Form /P 10 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 7 0 R /Pg 3 0 R >> >>".to_vec(),
            b"<< /Type /StructTreeRoot /K [9 0 R] >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let report = apply(&mut doc, None).unwrap();
    assert!(report.tags > 0, "the field's tag counts among the structure-tree changes");
    assert!(!full_save_holds(&doc, b"SEPARATESECRETV"), "the field's tag kept it in the saved file");
}

/// Two pages draw one image; a figure written in place tags it on the second page, with a
/// description (#7885). Redacting the image on the first page leaves it in the file for the
/// second, so its tag and description stay, and the element written in place doesn't refuse.
#[test]
fn an_image_another_page_still_draws_keeps_its_tag() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo << /Marked true >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources 7 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 6 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q"),
        stream("", b"q 50 0 0 50 200 200 cm /Im Do Q"),
        b"<< /XObject << /Im 8 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        b"<< /Type /StructTreeRoot /K [<< /Type /StructElem /S /Figure /P 9 0 R /Pg 4 0 R /Alt (SHAREDFIGUREALT) /K << /Type /OBJR /Obj 8 0 R /Pg 4 0 R >> >>] >>"
            .to_vec(),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(full_save_holds(&doc, b"IMAGESECRET"), "the second page still draws the image");
    assert!(full_save_holds(&doc, b"SHAREDFIGUREALT"), "the second page's figure keeps its description");
}

/// A field lists two widgets in `/Kids`, neither naming a `/Parent`: one on the page under the
/// mark, and one no page lists, which a structure element tags (`/OBJR`, #7885). The field goes
/// with all its widgets: the tag must not keep the unlisted one, and what it holds, in the saved
/// file.
#[test]
fn a_tagged_widget_no_page_lists_leaves_with_its_field() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R] >> /StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
        "",
        "/Annots [8 0 R]",
        vec![
            b"<< /FT /Tx /T (ssn) /V (UNLISTEDSECRETV) /Kids [8 0 R 9 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /Rect [200 200 250 220] /Contents (UNLISTEDSECRETW) >>".to_vec(),
            b"<< /Type /StructTreeRoot /K [11 0 R] >>".to_vec(),
            b"<< /Type /StructElem /S /Form /P 10 0 R /K << /Type /OBJR /Obj 9 0 R >> >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    for secret in [b"UNLISTEDSECRETW".as_slice(), b"UNLISTEDSECRETV"] {
        assert!(!full_save_holds(&doc, secret), "{} stayed in the saved file", String::from_utf8_lossy(secret));
    }
}

/// The page fills with a tiling pattern and draws an image, both under the mark. Its own
/// resources shadow a `/Pages` node's, which still name the pattern, whose cell draws the same
/// image; a figure tags the image (`/OBJR`, #7885). Once the pattern is unlinked from the node,
/// nothing draws the image: its tag must not keep it in the saved file.
#[test]
fn an_image_only_an_unlinked_patterns_cell_drew_loses_its_tag() {
    let cell = "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 300 300] /XStep 300 /YStep 300 /Resources << /XObject << /Im 5 0 R >> >>";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 7 0 R /MarkInfo << /Marked true >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Pattern << /P0 6 0 R >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> /Pattern << /P0 6 0 R >> >> >>"
            .to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q /Pattern cs /P0 scn 0 100 200 20 re f"),
        stream("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
        stream(cell, b"q 10 0 0 10 0 0 cm /Im Do Q"),
        b"<< /Type /StructTreeRoot /K [8 0 R] >>".to_vec(),
        b"<< /Type /StructElem /S /Figure /P 7 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 5 0 R /Pg 3 0 R >> >>".to_vec(),
    ]);
    mark(&mut doc, 0, &[[-5.0, -5.0, 205.0, 125.0]], "");
    let report = apply(&mut doc, None).unwrap();
    assert_eq!((report.patterns_removed, report.images_removed), (1, 1));
    assert!(!full_save_holds(&doc, b"IMAGESECRET"), "the figure's object reference kept the original image");
}

/// The redacted image is written as `5 1 obj` while the cross-reference table says generation 0;
/// the page draws it as `5 0 R` and a figure tags it as `5 1 R` (#7885). Both reach it in a full
/// save, so the figure's reference goes like one under the page's generation.
#[test]
fn a_figure_tagging_a_redacted_image_by_another_generation_loses_it() {
    let content = "q 100 0 0 100 0 0 cm /Im Do Q";
    let mut doc = with_generations(&[
        (1, 0, "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R /MarkInfo << /Marked true >> >>"),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        (3, 0, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> >> >>"),
        (4, 0, &format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())),
        (
            5,
            1,
            "<< /Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 11 >>\nstream\nIMAGESECRET\nendstream",
        ),
        (6, 0, "<< /Type /StructTreeRoot /K [7 0 R] >>"),
        (7, 0, "<< /Type /StructElem /S /Figure /P 6 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 5 1 R /Pg 3 0 R >> >>"),
    ]);
    mark(&mut doc, 0, &[[-5.0, -5.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(!full_save_holds(&doc, b"IMAGESECRET"), "the figure's object reference kept the original image");
}

/// Many links the mark misses each run a reset action written in place that resets only the
/// redacted field, then an action held by reference with a long key, then another (#7885). Each
/// link's action becomes a copy of that action, keys and all: past what one redaction copies, it
/// is refused, or the saved file grows by no more than that.
#[test]
fn the_keys_of_an_action_copied_into_many_entries_count_toward_the_allowance() {
    const LINKS: u32 = 1_000;
    let key = "k".repeat(20_000);
    let mut extra = vec![
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (KEYSSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
        format!("<< /S /Named /N /FirstPage /{key} true >>").into_bytes(),
        b"<< /S /Named /N /NextPage >>".to_vec(),
    ];
    for _ in 0..LINKS {
        extra.push(b"<< /Type /Annot /Subtype /Link /Rect [200 200 250 220] /A << /S /ResetForm /Fields [7 0 R] /Next [8 0 R 9 0 R] >> >>".to_vec());
    }
    let annots: String = std::iter::once(7).chain(10..10 + LINKS).map(|n| format!("{n} 0 R ")).collect();
    let mut doc = page_with(b"", "/AcroForm << /Fields [7 0 R] >>", "", &format!("/Annots [{annots}]"), extra);
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    // Measured without object streams, which would compress the copies away.
    let plain = |doc: &Document| write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    let before = plain(&doc);
    match apply(&mut doc, None) {
        Err(RedactError::Refused(reason)) => {
            assert!(reason.contains("chain"), "{reason}");
            assert!(plain(&doc) == before, "a refused redaction changes nothing");
        }
        Ok(_) => {
            assert!(!full_save_holds(&doc, b"KEYSSECRETV"), "the reset actions kept the redacted field");
            let grown = plain(&doc).len().saturating_sub(before.len());
            assert!(grown <= crate::reachable::MAX_COPIED, "the links' actions copied {grown} bytes, past one allowance");
        }
        Err(other) => panic!("{other:?}"),
    }
}

/// A button the mark misses runs a reset action that resets only the redacted field, then an
/// action held by reference whose own `/Next` is a list held by reference, holding one more such
/// reset action (#7885). The button runs the action in its place, with that list cleaned too: the
/// redaction succeeds.
#[test]
fn a_list_an_action_run_in_a_dropped_ones_place_holds_by_reference_is_cleaned() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (NEXTLISTSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R] /Next [9 0 R << /S /Named /N /NextPage >>] >> >>"
                .to_vec(),
            b"<< /S /Named /N /FirstPage /Next 10 0 R >>".to_vec(),
            b"[<< /S /ResetForm /Fields [7 0 R] >>]".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let fields = pdfcraft_forms::fields(&doc);
    let button = fields.iter().find(|f| f.name == "go").map(|f| f.button.clone());
    assert_eq!(button, Some(Some(pdfcraft_forms::af::ButtonAction::Named("FirstPage".into()))), "the action runs in the dropped one's place");
    assert!(!full_save_holds(&doc, b"NEXTLISTSECRETV"), "the reset actions kept the redacted field");
}

/// In an undamaged file a reference of another generation reads as null, so it doesn't name the
/// image: the entries that give it are left as they are, while the image leaves the file. The
/// entries are checked in the document, not the save (which writes an unresolvable reference as
/// `null` anyway), so that a match by object number alone, which would edit holders that never
/// named the image, is caught.
#[test]
fn a_reference_of_a_generation_the_file_does_not_accept_is_left_as_it_is() {
    let mut doc = image_named_by_two_generations(false, 0, Some(1), Some(1));
    assert_eq!(doc.accepted_generations(7), [0]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    let listed = |r: ObjRef| {
        let holder = doc.get(r);
        let holder = match &*holder {
            Object::Stream(s) => s.dict.clone(),
            other => other.as_dict().cloned().unwrap(),
        };
        let res = doc.resolve(holder.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        doc.resolve(res.get(b"XObject").unwrap()).as_dict().and_then(|xo| xo.get(b"Im").cloned())
    };
    assert_eq!(listed(ObjRef::new(8, 0)), Some(Object::Ref(ObjRef::new(7, 1))), "the /Pages node's entry");
    assert_eq!(listed(ObjRef::new(9, 0)), Some(Object::Ref(ObjRef::new(7, 1))), "the form's entry");
    assert!(!full_save_holds(&doc, b"TWOGENERATIONS!"));
}

/// One page marks text with the property list object 7 (`7 {drawn} R`), which carries an
/// /ActualText. A /Pages node with no pages lists it in its own resources as `7 {node} R`, and a
/// form the page draws outside the mark as `7 {form} R`, each where given. When `repaired`, the
/// cross-reference row gives object 7 generation 0 and its header generation 1, and both read it.
fn property_list_named_by_two_generations(drawn: u16, node: Option<u16>, form: Option<u16>) -> Document {
    let props = |g: Option<u16>| g.map(|g| format!("/Properties << /P0 7 {g} R >>")).unwrap_or_default();
    let bytes = pdfcraft_testkit::Pdf::new()
        .objs(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /Properties << /P0 7 {drawn} R >> /XObject << /Fm 9 0 R >> >> >>"
            )
            .into_bytes(),
            stream("", b"/Span /P0 BDC BT /F1 10 Tf 10 200 Td (SECRET) Tj ET EMC q 1 0 0 1 200 200 cm /Fm Do Q"),
            FONT.replace("95 0 R", "6 0 R").into_bytes(),
            widths(),
            b"<< /ActualText (TWOGENERATIONS!) >>".to_vec(),
            format!("<< /Type /Pages /Parent 2 0 R /Kids [] /Count 0 /Resources << {} >> >>", props(node)).into_bytes(),
            stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << {} >>", props(form)), b"0 0 5 5 re f"),
        ])
        .build();
    let at = bytes.windows(8).position(|w| w == b"\n7 0 obj").unwrap();
    let bytes = [&bytes[..at], b"\n7 1 obj", &bytes[at + 8..]].concat();
    Document::open(Arc::new(bytes)).unwrap()
}

/// As for an image: the page marks text with a property list under one generation of a repaired
/// file, and a /Pages node with no pages or a form the page still draws lists it under the other.
/// Its /ActualText, which carries the redacted text, leaves the file.
#[test]
fn a_removed_property_list_listed_under_its_other_accepted_generation_leaves_the_file() {
    for (drawn, listed) in [(0, 1), (1, 0)] {
        for (holder, node, form) in [("a /Pages node", Some(listed), None), ("a form", None, Some(listed))] {
            let mut doc = property_list_named_by_two_generations(drawn, node, form);
            assert_eq!(doc.accepted_generations(7), [0, 1], "both generations read the property list");
            mark(&mut doc, 0, &[[5.0, 195.0, 60.0, 212.0]], "");
            apply(&mut doc, None).unwrap();
            assert!(content(&doc, 0).contains("/Fm Do"), "the form outside the mark is still drawn");
            assert!(
                !full_save_holds(&doc, b"TWOGENERATIONS!"),
                "drawn as 7 {drawn} R, {holder} lists 7 {listed} R: the property list is still reachable"
            );
        }
    }
}

/// A field the form doesn't list in `/Fields`, with no `/Kids`, is found only through the widget
/// under the mark that names it as `/Parent`, and a reset button the mark misses names the field
/// (#7885). With the widget off the page nothing else finds the field, but the reset action would
/// keep it and its value: it goes as any redacted field does, and the button stays.
#[test]
fn a_field_found_only_through_its_redacted_widget_leaves_the_saved_file() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [9 0 R] >>",
        "",
        "/Annots [8 0 R 9 0 R]",
        vec![
            b"<< /FT /Tx /T (ssn) /V (ADOPTEDSECRETV) >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (reset) /Rect [200 200 250 220] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R 8 0 R] /Next << /S /Named /N /NextPage >> >> >>"
                .to_vec(),
        ],
    );
    assert!(pdfcraft_forms::fields(&doc).iter().any(|f| f.name == "ssn"), "the form reads the field through its widget");
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1, "the field counts as redacted");
    assert!(pdfcraft_forms::fields(&doc).iter().any(|f| f.name == "reset"), "the button the mark misses stays");
    assert!(!full_save_holds(&doc, b"ADOPTEDSECRETV"), "the reset action kept the redacted field");
}

/// A figure no longer in the structure tree's `/K` still tags the form the mark covers through an
/// object reference (`/OBJR`), and a bookmark reaches the figure through its `/SE` (#7885). The tag
/// cleanup starts from the structure tree root and never sees that figure: either the original
/// form leaves the saved file, or Apply refuses, naming the figure, and changes nothing.
#[test]
fn a_figure_only_a_bookmark_reaches_does_not_keep_a_redacted_form() {
    let mut doc = page_with(
        b"/Fm Do",
        "/StructTreeRoot 9 0 R /MarkInfo << /Marked true >> /Outlines 10 0 R",
        "/XObject << /Fm 7 0 R >>",
        "",
        vec![
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >>",
                b"BT /F1 10 Tf 20 60 Td (SEFORMSECRET) Tj ET",
            ),
            b"<< /Type /StructElem /S /Figure /P 9 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 7 0 R /Pg 3 0 R >> >>".to_vec(),
            b"<< /Type /StructTreeRoot /K [] >>".to_vec(),
            b"<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 1 >>".to_vec(),
            b"<< /Title (Figure) /Parent 10 0 R /SE 8 0 R >>".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    let before = saved(&doc);
    match apply(&mut doc, None) {
        Ok(_) => assert!(!full_save_holds(&doc, b"SEFORMSECRET"), "the figure's object reference kept the original form"),
        Err(refused) => {
            assert!(matches!(refused, RedactError::StillReferred { removed: 7, by: Some(8) }), "{refused:?}");
            assert!(saved(&doc) == before, "a refused redaction changes nothing");
        }
    }
}

/// A figure tags the image the mark covers (`/OBJR`), and the catalog names the image under a
/// generation the file doesn't accept, which reads as null and keeps nothing in a full save. That
/// reference must not count as one that keeps the image: the tag goes, and the image leaves the
/// saved file.
#[test]
fn a_reference_of_an_unaccepted_generation_does_not_keep_a_tagged_image() {
    let mut doc = page_with(
        b"q 100 0 0 100 0 0 cm /Im Do Q",
        "/StructTreeRoot 9 0 R /MarkInfo << /Marked true >> /PieceInfo << /Old 7 1 R >>",
        "/XObject << /Im 7 0 R >>",
        "",
        vec![
            stream("/Type /XObject /Subtype /Image /Width 13 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"GENOBJRSECRET"),
            b"<< /Type /StructElem /S /Figure /P 9 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 7 0 R /Pg 3 0 R >> >>".to_vec(),
            b"<< /Type /StructTreeRoot /K [8 0 R] >>".to_vec(),
        ],
    );
    assert_eq!(doc.accepted_generations(7), [0]);
    mark(&mut doc, 0, &[[0.0, 0.0, 120.0, 120.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_removed, 1);
    assert!(!full_save_holds(&doc, b"GENOBJRSECRET"), "the figure's object reference kept the original image");
}

/// Many hide actions a link runs share one list of targets held by reference, long, and naming the
/// redacted comment once (#7885). Each holder gets its own copy of the list without the comment:
/// past what one redaction copies, it is refused and nothing changes, rather than the copies
/// filling memory and the saved file.
#[test]
fn a_list_of_targets_many_actions_share_is_not_copied_past_the_allowance() {
    let targets: String = std::iter::once("7 0 R ").chain((0..1_000).map(|_| "8 0 R ")).collect();
    let hides: String = (0..600).map(|_| "<< /S /Hide /T 9 0 R >> ").collect();
    let mut doc = page_with(
        b"",
        "",
        "",
        "/Annots [7 0 R 8 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /FreeText /Rect [10 50 100 70] /Contents (LISTCOPYSECRET) /DA (/Helv 10 Tf 0 g) >>".to_vec(),
            format!("<< /Type /Annot /Subtype /Link /Rect [200 200 250 220] /A << /S /Hide /T 9 0 R /Next [{hides}] >> >>").into_bytes(),
            format!("[{targets}]").into_bytes(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    // Measured without object streams, which would compress the copies away.
    let plain = |doc: &Document| write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    let before = plain(&doc);
    match apply(&mut doc, None) {
        Err(RedactError::Refused(_)) => assert!(plain(&doc) == before, "a refused redaction changes nothing"),
        Ok(_) => {
            assert!(!full_save_holds(&doc, b"LISTCOPYSECRET"), "the hide actions kept the redacted comment");
            assert!(plain(&doc).len() < 3 * before.len(), "the shared list was copied once per action that names it");
        }
        Err(other) => panic!("{other:?}"),
    }
}

/// A reset button the mark misses lists the redacted field and a `null`, which names no field
/// (#7885). With the field gone, the `null` must not keep the action: its list would name no field,
/// which reads as every field, the surviving one included. The action goes, as one that listed only
/// the redacted field does.
#[test]
fn a_reset_action_left_with_only_entries_naming_no_field_goes() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R 9 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R 9 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (NULLSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Alice) /DV () /Rect [200 100 280 120] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (only) /Rect [200 240 250 260] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R null 42] >> >>"
                .to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let button = pdfcraft_forms::fields(&doc).into_iter().find(|f| f.name == "only").map(|f| f.button);
    assert_eq!(button, Some(None), "a button that reset only the redacted field resets nothing, not every field");
    assert!(!full_save_holds(&doc, b"NULLSECRETV"), "the reset action kept the redacted field");
}

/// A reset action lists the redacted field and an object that is only a reference to another
/// such object, which refers to a field the mark misses (#7885). The form reads that entry as the
/// field it leads to, so the action still resets that field: it stays, naming it, and only the
/// redacted field leaves its list.
#[test]
fn a_reset_action_naming_a_kept_field_through_a_chain_of_references_stays() {
    let mut doc = page_with(
        b"",
        "/AcroForm << /Fields [7 0 R 8 0 R 9 0 R] >>",
        "",
        "/Annots [7 0 R 8 0 R 9 0 R]",
        vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (ALIASSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Alice) /DV () /Rect [200 100 280 120] /P 3 0 R >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (only) /Rect [200 240 250 260] /P 3 0 R /A << /S /ResetForm /Fields [7 0 R 10 0 R] >> >>"
                .to_vec(),
            b"11 0 R".to_vec(),
            b"8 0 R".to_vec(),
        ],
    );
    mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().fields, 1);
    let button = pdfcraft_forms::fields(&doc).into_iter().find(|f| f.name == "only").map(|f| f.button);
    let reset = pdfcraft_forms::af::ButtonAction::Reset { fields: vec!["name".into()], exclude: false };
    assert_eq!(button, Some(Some(reset)), "the reset action lost the field it still names through the references");
    assert!(!full_save_holds(&doc, b"ALIASSECRETV"), "the reset action kept the redacted field");
}

/// Two buttons the mark misses run one chain of reset actions that reset only the redacted field,
/// deeper than the cleanup follows: one from its start, the other from partway along, the part it
/// runs shallow enough to follow (#7885). Whichever button is read first, the whole chain is too
/// deep from the first one: the redaction is refused, and nothing changes.
#[test]
fn a_chain_too_deep_from_one_entry_is_refused_whichever_entry_is_read_first() {
    const LEVELS: u32 = 70;
    const PARTWAY: u32 = 40;
    let first = 11;
    let chain = |k: u32| first + k - 1;
    for start_first in [true, false] {
        let (a, b) = if start_first { (chain(1), chain(PARTWAY)) } else { (chain(PARTWAY), chain(1)) };
        let button = |name: &str, rect: &str, action: u32| {
            format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T ({name}) /Rect [{rect}] /P 3 0 R /A {action} 0 R >>").into_bytes()
        };
        let mut extra = vec![
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (SUFFIXSECRETV) /Rect [10 50 100 70] /P 3 0 R >>".to_vec(),
            button("a", "200 200 250 220", a),
            b"<< /S /SubmitForm /F (https://example.invalid/submit) >>".to_vec(),
            button("b", "200 240 250 260", b),
        ];
        for k in 1..=LEVELS {
            let next = if k == LEVELS { 9 } else { chain(k + 1) };
            extra.push(format!("<< /S /ResetForm /Fields [7 0 R] /Next {next} 0 R >>").into_bytes());
        }
        let mut doc = page_with(b"", "/AcroForm << /Fields [7 0 R 8 0 R 10 0 R] >>", "", "/Annots [7 0 R 8 0 R 10 0 R]", extra);
        mark(&mut doc, 0, &[[0.0, 40.0, 120.0, 80.0]], "");
        let before = saved(&doc);
        let refused = apply(&mut doc, None);
        assert!(matches!(&refused, Err(RedactError::Refused(reason)) if reason.contains("chain")), "start read first: {start_first}: {refused:?}");
        assert!(saved(&doc) == before, "a refused redaction changes nothing");
    }
}
