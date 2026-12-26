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

/// A page with `SECRETTOKEN` under the mark and `keepme` outside it, in content stream 4 0 R,
/// which `catalog`, `resources` and `extra` may name again.
fn content_named_again(catalog: &str, resources: &str, stream_keys: &str, extra: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {resources} >> >>")
            .into_bytes(),
        stream(stream_keys, b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET BT /F1 10 Tf 100 200 Td (keepme) Tj ET"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
    ];
    objs.extend(extra);
    let mut doc = pdf(objs);
    mark(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0]], "");
    doc
}

/// The page's original content stream is replaced, not changed, as another page may draw it:
/// anything else that names it must not keep the unredacted bytes in a full save (#7922).
#[test]
fn a_redacted_pages_original_content_named_elsewhere_leaves_the_saved_file() {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 300 300]";
    let cases = [
        ("a private catalog key", content_named_again("/VPriv << /Copy 4 0 R >>", "", "", vec![])),
        (
            "a structure element's /Stm",
            content_named_again(
                "/StructTreeRoot 7 0 R",
                "",
                "",
                vec![
                    b"<< /Type /StructTreeRoot /K 8 0 R >>".to_vec(),
                    b"<< /Type /StructElem /S /Span /P 7 0 R /Pg 3 0 R /K << /Type /MCR /Pg 3 0 R /MCID 0 /Stm 4 0 R >> >>".to_vec(),
                ],
            ),
        ),
        ("a resource name nothing draws", content_named_again("", "/XObject << /Fq 4 0 R >>", form, vec![])),
    ];
    for (case, mut doc) in cases {
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{case}: nothing was redacted");
        assert!(!full_save_holds(&doc, b"SECRETTOKEN"), "{case} keeps the original content stream");
        assert!(full_save_holds(&doc, b"keepme"), "{case}: the text outside the mark is gone");
    }
}

/// Page 1's content stream 5 0 R holds `SECRETTOKEN` under the mark; page 2 is not marked and
/// draws `page_two` with `resources`, which `pages_resources` (on the /Pages node) may add to.
fn content_another_page_names(pages_resources: &str, resources: &str, page_two: &[u8], extra: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 {pages_resources} >>").into_bytes(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 8 0 R {resources} >>").into_bytes(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET"),
        FONT.replace("95 0 R", "7 0 R").into_bytes(),
        widths(),
        stream("", page_two),
    ];
    objs.extend(extra);
    let mut doc = pdf(objs);
    mark(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0]], "");
    doc
}

/// An unmarked page that draws the marked page's original content as a form keeps showing it,
/// directly or through a form its inherited resources name, or through an annotation's
/// appearance on a page with no resources (#7922). One that names it without drawing it doesn't
/// keep it in the file.
#[test]
fn a_content_stream_another_page_draws_as_a_form_stays_after_redaction() {
    let own = "/Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>";
    let mark_rect = [[90.0, 90.0, 170.0, 115.0]];
    let in_content = [
        ("directly", content_another_page_names("", own, b"/S Do", vec![])),
        (
            "through a form its inherited resources name",
            content_another_page_names(
                "/Resources << /Font << /F1 6 0 R >> /XObject << /Outer 9 0 R >> >>",
                "",
                b"/Outer Do",
                vec![stream(
                    "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>",
                    b"/S Do",
                )],
            ),
        ),
    ];
    for (case, mut doc) in in_content {
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{case}: nothing was redacted");
        let mut saved = Document::open(Arc::new(write_full(&doc, &SaveOptions::default()).unwrap())).unwrap();
        for (when, doc) in [("in memory", &mut doc), ("after a full save", &mut saved)] {
            assert_eq!(under(doc, 0, &mark_rect), 0, "{case}, {when}: the marked page still shows it");
            assert!(under(doc, 1, &mark_rect) > 0, "{case}, {when}: the unmarked page lost the text it draws");
        }
    }
    let mut appearance = content_another_page_names(
        "",
        "/Annots [9 0 R]",
        b"",
        vec![
            b"<< /Type /Annot /Subtype /Square /Rect [0 0 300 300] /AP << /N 10 0 R >> >>".to_vec(),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>", b"/S Do"),
        ],
    );
    assert!(apply(&mut appearance, None).unwrap().glyphs > 0);
    assert_eq!(under(&mut appearance, 0, &mark_rect), 0, "the marked page still shows it");
    assert!(full_save_holds(&appearance, b"SECRETTOKEN"), "an appearance on the unmarked page lost the form it draws");
    let mut undrawn = content_another_page_names("", own, b"", vec![]);
    assert!(apply(&mut undrawn, None).unwrap().glyphs > 0);
    assert!(!full_save_holds(&undrawn, b"SECRETTOKEN"), "a name the unmarked page never draws keeps the original");
}

/// The unmarked page names the original /S but draws only /Outer, which draws its own /S, another
/// form. A name is looked up where the stream using it draws from, so the page's /S, which
/// nothing draws, doesn't keep the original in the file, and Outer's form stays (#7922).
#[test]
fn a_content_stream_named_where_nothing_draws_it_leaves_though_a_form_draws_that_name() {
    let mut doc = content_another_page_names(
        "",
        "/Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R /Outer 9 0 R >> >>",
        b"/Outer Do",
        vec![
            stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 6 0 R >> /XObject << /S 10 0 R >> >>", b"/S Do"),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"BT /F1 10 Tf 100 100 Td (OUTERSHOWS) Tj ET"),
        ],
    );
    assert!(apply(&mut doc, None).unwrap().glyphs > 0, "nothing was redacted");
    assert!(!full_save_holds(&doc, b"SECRETTOKEN"), "a name only a form's own resources draw kept the page's original");
    let mut saved = Document::open(Arc::new(write_full(&doc, &SaveOptions::default()).unwrap())).unwrap();
    assert!(under(&mut saved, 1, &[[90.0, 90.0, 170.0, 115.0]]) > 0, "the unmarked page lost the form Outer draws");
}

/// The unmarked page reaches the original only through a tiling pattern, a soft mask's group or
/// a Type 3 glyph (its font selected by a graphics state's `/Font`, with no `Tf`) it selects,
/// whether or not it then paints with it. Selecting paints nothing, and what is
/// painted with it isn't followed: keeping the original could leave the marked text in the file,
/// and pointing it at the copy could change the page. Apply refuses (#7922).
#[test]
fn a_content_stream_reached_only_through_a_selected_pattern_or_soft_mask_refuses_the_redaction() {
    let pattern = "/Resources << /Font << /F1 6 0 R >> /Pattern << /P 9 0 R >> >>";
    let mask = "/Resources << /Font << /F1 6 0 R >> /ExtGState << /GS << /SMask << /S /Luminosity /G 5 0 R >> >> >> >>";
    let tile = stream(
        "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 300 300] /XStep 300 /YStep 300 /Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>",
        b"/S Do",
    );
    let cases = [
        ("a pattern selected and never painted", pattern, b"/Pattern cs /P scn".as_slice(), vec![tile.clone()]),
        ("a pattern painted", pattern, b"/Pattern cs /P scn 0 0 300 300 re f".as_slice(), vec![tile]),
        ("a soft mask selected and never painted", mask, b"q /GS gs Q".as_slice(), vec![]),
        ("a soft mask painted", mask, b"q /GS gs 0 0 300 300 re f Q".as_slice(), vec![]),
        (
            "a Type 3 font a graphics state selects",
            "/Resources << /ExtGState << /GS << /Font [9 0 R 10] >> >> >>",
            b"/GS gs BT 100 100 Td (a) Tj ET".as_slice(),
            vec![
                b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 10 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] /Resources << /XObject << /S 5 0 R >> >> >>".to_vec(),
                stream("", b"1000 0 d0 /S Do"),
            ],
        ),
    ];
    for (case, resources, content, extra) in cases {
        let mut doc = content_another_page_names("", resources, content, extra);
        let out = apply(&mut doc, None);
        assert!(matches!(&out, Err(RedactError::Refused(reason)) if reason.contains("whether a page shows it")), "{case}: {out:?}");
    }
}

/// One case of an original drawn only through a selection: its name, the unmarked page's
/// resources, what that page draws, the extra objects, and the keys the original's dictionary gains.
type SelectedOriginal<'a> = (&'a str, &'a str, &'a [u8], Vec<Vec<u8>>, &'a [(&'a [u8], Object)]);

/// The original is not a form at all but an unmarked page's tiling pattern cell, painted with
/// `scn`, or a Type 3 glyph procedure it shows. Either is drawn only through a selection, so
/// Apply refuses rather than repoint the page's pattern or font at the redacted copy (#7922).
#[test]
fn a_content_stream_that_is_also_a_pattern_cell_or_glyph_refuses_the_redaction() {
    let pattern = [
        (b"PatternType".as_slice(), Object::Int(1)),
        (b"PaintType", Object::Int(1)),
        (b"TilingType", Object::Int(1)),
        (b"XStep", Object::Int(300)),
        (b"YStep", Object::Int(300)),
    ];
    let cases: [SelectedOriginal<'_>; 2] = [
        (
            "a tiling pattern painted with scn",
            "/Resources << /Font << /F1 6 0 R >> /Pattern << /P 5 0 R >> >>",
            b"/Pattern cs /P scn 0 0 300 300 re f",
            vec![],
            &pattern,
        ),
        (
            "a Type 3 glyph shown with Tj",
            "/Resources << /Font << /T3 9 0 R >> >>",
            b"BT /T3 10 Tf 100 100 Td (a) Tj ET",
            vec![b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 5 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] /Resources << /Font << /F1 6 0 R >> >> >>".to_vec()],
            &[],
        ),
    ];
    for (case, resources, content, extra, dict) in cases {
        let mut doc = content_another_page_names("", resources, content, extra);
        // The original becomes a plain stream, or a pattern: no /Subtype /Form.
        let original = ObjRef::new(5, 0);
        let Object::Stream(mut s) = (*doc.get(original)).clone() else { panic!("{case}: no original stream") };
        for key in [b"Type".as_slice(), b"Subtype"] {
            s.dict.remove(key);
        }
        for (key, value) in dict {
            s.dict.set(key.to_vec(), value.clone());
        }
        doc.set_existing(original, Object::Stream(s)).unwrap();
        let out = apply(&mut doc, None);
        assert!(matches!(&out, Err(RedactError::Refused(reason)) if reason.contains("whether a page shows it")), "{case}: {out:?}");
    }
}

/// Page 1's content streams, which aren't forms, are also listed by a page under the /Pages of a
/// second /Catalog outside the page tree, and an unmarked page has an appearance that won't
/// decode. Nothing could draw the originals but as /Contents, so what the pages draw needn't be
/// read: Apply goes ahead and the originals leave the saved file (#7922).
#[test]
fn a_content_stream_only_an_orphan_page_tree_lists_leaves_without_reading_the_pages() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Old 10 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents [5 0 R 6 0 R] /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 9 0 R /Annots [13 0 R] >>".to_vec(),
        stream("", b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET"),
        stream("", b"BT /F1 10 Tf 100 250 Td (MORESECRET) Tj ET"),
        FONT.replace("95 0 R", "8 0 R").into_bytes(),
        widths(),
        stream("", b""),
        b"<< /Type /Catalog /Pages 11 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [12 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 11 0 R /MediaBox [0 0 300 300] /Contents [5 0 R 6 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /AP << /N 14 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Filter /FlateDecode", b"not deflate data"),
    ]);
    mark(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0], [90.0, 240.0, 170.0, 265.0]], "");
    let out = apply(&mut doc, None);
    assert!(out.as_ref().is_ok_and(|r| r.glyphs > 0), "{out:?}");
    for secret in [b"SECRETTOKEN".as_slice(), b"MORESECRET"] {
        assert!(!full_save_holds(&doc, secret), "{}: an original an orphan page lists stayed", String::from_utf8_lossy(secret));
    }
}

/// An unmarked annotation shows the original itself, as its normal appearance or a state of its
/// down appearance, and no `Do` draws it: it stays for that annotation (#7922).
#[test]
fn a_content_stream_an_annotation_shows_as_its_appearance_stays_after_redaction() {
    for (case, ap) in [("normal", "/N 5 0 R"), ("down, by state", "/D << /On 5 0 R >>")] {
        let mut doc = content_another_page_names(
            "",
            "/Annots [9 0 R]",
            b"",
            vec![format!("<< /Type /Annot /Subtype /Square /Rect [0 0 300 300] /AP << {ap} >> >>").into_bytes()],
        );
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{case}: nothing was redacted");
        assert_eq!(under(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0]]), 0, "{case}: the marked page still shows it");
        // Only the annotation still names the original.
        assert!(full_save_holds(&doc, b"SECRETTOKEN"), "{case}: the annotation lost the appearance it shows");
    }
}

/// The control: another page draws the same content stream, so the original stays with it.
#[test]
fn a_content_stream_another_page_draws_stays_after_redaction() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /VPriv << /Copy 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        stream("", b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET"),
        FONT.replace("95 0 R", "7 0 R").into_bytes(),
        widths(),
    ]);
    mark(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0]], "");
    assert!(apply(&mut doc, None).unwrap().glyphs > 0);
    assert!(!content(&doc, 0).contains("SECRETTOKEN"), "the marked page still shows it");
    assert!(content(&doc, 1).contains("SECRETTOKEN"), "the unmarked page lost what it shows");
}

/// Page 1 (marked) and page 2 (not) share content stream 5 0 R, one of them through object 8,
/// which is only `5 0 R`; `catalog` may name 5 again.
fn content_through_an_alias(alias_on_marked: bool, catalog: &str) -> Document {
    let (one, two) = if alias_on_marked { ("8 0 R", "5 0 R") } else { ("5 0 R", "8 0 R") };
    let mut doc = pdf(vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {one} /Resources << /Font << /F1 6 0 R >> >> >>").into_bytes(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {two} /Resources << /Font << /F1 6 0 R >> >> >>").into_bytes(),
        stream("", b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET"),
        FONT.replace("95 0 R", "7 0 R").into_bytes(),
        widths(),
        b"5 0 R".to_vec(),
    ]);
    mark(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0]], "");
    doc
}

/// A page whose `/Contents` names the shared stream through an object that is only a reference to
/// it draws that stream, so it keeps it, either way round (#7922).
#[test]
fn a_content_stream_another_page_draws_through_an_alias_stays_after_redaction() {
    for alias_on_marked in [false, true] {
        let mut doc = content_through_an_alias(alias_on_marked, "");
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "alias on the marked page: {alias_on_marked}");
        assert!(!content(&doc, 0).contains("SECRETTOKEN"), "alias on the marked page: {alias_on_marked}: the marked page still shows it");
        assert!(content(&doc, 1).contains("SECRETTOKEN"), "alias on the marked page: {alias_on_marked}: the unmarked page lost what it shows");
    }
}

/// The unmarked page draws the original through an object that is only a reference to it: as a
/// form its resources name, or as an annotation's appearance (#7922). That alias sits where a page
/// draws, so the page keeps the original and never shows the redacted copy.
#[test]
fn a_content_stream_another_page_draws_through_an_alias_in_its_resources_or_appearance_stays() {
    let mark_rect = [[90.0, 90.0, 170.0, 115.0]];
    let mut form =
        content_another_page_names("", "/Resources << /Font << /F1 6 0 R >> /XObject << /S 9 0 R >> >>", b"/S Do", vec![b"5 0 R".to_vec()]);
    assert!(apply(&mut form, None).unwrap().glyphs > 0, "nothing was redacted");
    assert_eq!(under(&mut form, 0, &mark_rect), 0, "the marked page still shows it");
    assert!(shows_token(&form, 9), "the unmarked page's form shows the redacted copy");
    assert!(full_save_holds(&form, b"SECRETTOKEN"), "the unmarked page lost the form it draws");
    let mut appearance = content_another_page_names(
        "",
        "/Annots [9 0 R]",
        b"",
        vec![b"<< /Type /Annot /Subtype /Square /Rect [0 0 300 300] /AP << /N 10 0 R >> >>".to_vec(), b"5 0 R".to_vec()],
    );
    assert!(apply(&mut appearance, None).unwrap().glyphs > 0, "nothing was redacted");
    assert_eq!(under(&mut appearance, 0, &mark_rect), 0, "the marked page still shows it");
    assert!(shows_token(&appearance, 10), "the appearance on the unmarked page shows the redacted copy");
    assert!(full_save_holds(&appearance, b"SECRETTOKEN"), "the unmarked page lost the appearance it shows");
}

/// Whether the stream object `alias` leads to, as a reader follows it, still draws `SECRETTOKEN`:
/// the original, not the redacted copy.
fn shows_token(doc: &Document, alias: u32) -> bool {
    let drawn = doc.resolve(&Object::Ref(ObjRef::new(alias, 0)));
    matches!(&*drawn, Object::Stream(s) if s.decoded().is_ok_and(|d| d.windows(11).any(|w| w == b"SECRETTOKEN")))
}

/// The marked page names its content through an alias, and the catalog names the stream itself:
/// the whole chain is the original, and none of it may keep the text in a full save (#7922).
#[test]
fn a_content_stream_a_page_names_through_an_alias_leaves_the_saved_file() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /VPriv << /Copy 5 0 R /Alias 8 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 8 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        b"<< >>".to_vec(),
        stream("", b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET BT /F1 10 Tf 100 200 Td (keepme) Tj ET"),
        FONT.replace("95 0 R", "7 0 R").into_bytes(),
        widths(),
        b"5 0 R".to_vec(),
    ]);
    mark(&mut doc, 0, &[[90.0, 90.0, 170.0, 115.0]], "");
    assert!(apply(&mut doc, None).unwrap().glyphs > 0, "nothing was redacted");
    assert!(!full_save_holds(&doc, b"SECRETTOKEN"), "the stream at the end of the alias keeps the original content");
    assert!(full_save_holds(&doc, b"keepme"), "the text outside the mark is gone");
}

/// The unmarked page draws the original as a form whose `/Subtype` is written by reference, as
/// the renderer reads it: it keeps showing it (#7922).
#[test]
fn a_content_stream_another_page_draws_as_a_form_with_its_subtype_by_reference_stays() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 8 0 R /Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >> >>"
            .to_vec(),
        stream("/Type /XObject /Subtype 9 0 R /BBox [0 0 300 300]", b"BT /F1 10 Tf 100 100 Td (SECRETTOKEN) Tj ET"),
        FONT.replace("95 0 R", "7 0 R").into_bytes(),
        widths(),
        stream("", b"/S Do"),
        b"/Form".to_vec(),
    ]);
    let rect = [[90.0, 90.0, 170.0, 115.0]];
    assert!(under(&mut doc, 1, &rect) > 0, "the unmarked page draws the form before apply");
    mark(&mut doc, 0, &rect, "");
    assert!(apply(&mut doc, None).unwrap().glyphs > 0, "nothing was redacted");
    assert_eq!(under(&mut doc, 0, &rect), 0, "the marked page still shows it");
    assert!(under(&mut doc, 1, &rect) > 0, "the unmarked page lost the form it draws");
}

/// An appearance dictionary's own keys other than /N, /R and /D are never shown: one naming the
/// original doesn't keep it in the file once something else makes the drawing walk run (#7922).
#[test]
fn a_private_appearance_key_does_not_keep_the_original_content() {
    let mut doc = content_another_page_names(
        "",
        "/Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >> /Annots [9 0 R]",
        b"",
        vec![
            b"<< /Type /Annot /Subtype /Square /Rect [0 0 300 300] /AP << /N 10 0 R /Private 5 0 R >> >>".to_vec(),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"0 g 0 0 10 10 re f"),
        ],
    );
    assert!(apply(&mut doc, None).unwrap().glyphs > 0, "nothing was redacted");
    assert!(!full_save_holds(&doc, b"SECRETTOKEN"), "a private appearance key kept the original content");
}

/// A shrinking header's `cm` stream is replaced too, to take its copy of the header's settings
/// away (#5785); something else naming the original must not keep them in the file (#7922).
#[test]
fn a_header_cm_stream_named_elsewhere_leaves_the_saved_file() {
    let mut doc = one_page(b"BT /F1 10 Tf 10 100 Td (AB) Tj ET", "", vec![]);
    let mut hf = pdfcraft_edit::HeaderFooter { shrink: true, ..Default::default() };
    hf.text[1] = "SECRET9".into();
    pdfcraft_edit::add_header_footer(&mut doc, &[0], &hf, false, &pdfcraft_edit::Context { date: (2026, 10, 1) }).unwrap();
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let contents = doc.resolve(page.dict.get(b"Contents").unwrap()).as_array().unwrap().to_vec();
    // The settings' other copy: on the stream that doesn't draw the header's text.
    let shrink = contents
        .iter()
        .filter_map(Object::as_ref)
        .find(|r| {
            matches!(&*doc.get(*r), Object::Stream(s) if s.dict.get(b"PCHeaderFooter").is_some()
                && !s.decoded().unwrap().windows(7).any(|w| w == b"SECRET9"))
        })
        .expect("the shrink's cm stream records the settings");
    let catalog = doc.trailer().get(b"Root").and_then(Object::as_ref).unwrap();
    doc.update_dict(catalog, |d| d.set(b"VPriv".to_vec(), Object::Ref(shrink))).unwrap();
    mark(&mut doc, 0, &[[0.0, 240.0, 300.0, 300.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"SECRET9"), "the original cm stream kept the header's settings");
    assert!(content(&doc, 0).contains("(AB)"), "the rest of the page stays");
}

/// An annotation no viewer or printer draws -- Hidden, neither viewed nor printed, a pop-up, or
/// Invisible and of a type that isn't standard -- doesn't keep the original as its appearance: it
/// leaves the saved file (#7922). One that is printed though not viewed, or Invisible and of a
/// standard type, still shows it, so the original stays.
#[test]
fn an_appearance_no_viewer_or_printer_draws_does_not_keep_the_original_content() {
    for (case, annot, kept) in [
        ("hidden, though printed", "/Subtype /Square /F 6", false),
        ("neither viewed nor printed", "/Subtype /Square /F 32", false),
        ("a pop-up", "/Subtype /Popup /F 4", false),
        ("invisible, of a private type", "/Subtype /Private /F 5", false),
        ("printed though not viewed", "/Subtype /Square /F 36", true),
        ("invisible, of a standard type", "/Subtype /Square /F 1", true),
    ] {
        let mut doc = content_another_page_names(
            "",
            "/Annots [9 0 R]",
            b"",
            vec![format!("<< /Type /Annot {annot} /Rect [0 0 300 300] /AP << /N 5 0 R >> >>").into_bytes()],
        );
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{case}: nothing was redacted");
        assert_eq!(full_save_holds(&doc, b"SECRETTOKEN"), kept, "{case}: whether the original stays");
    }
}

/// An annotation with no rectangle to place its appearance in -- none, one that isn't four
/// numbers, or one with no area -- is drawn by no viewer or printer, viewed or printed only: it
/// doesn't keep the original as its appearance (#7922).
#[test]
fn an_appearance_with_no_usable_rectangle_does_not_keep_the_original_content() {
    for rect in ["", "/Rect [0 0 300]", "/Rect [0 0 300 (x)]", "/Rect 10 0 R", "/Rect [0 0 0 300]", "/Rect [0 300 300 300]"] {
        for flags in ["/F 36", "/F 4", ""] {
            let mut doc = content_another_page_names(
                "",
                "/Annots [9 0 R]",
                b"",
                vec![format!("<< /Type /Annot /Subtype /Square {flags} {rect} /AP << /N 5 0 R >> >>").into_bytes(), b"(rect)".to_vec()],
            );
            assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{rect} {flags}: nothing was redacted");
            assert!(!full_save_holds(&doc, b"SECRETTOKEN"), "{rect} {flags}: the original stays");
        }
    }
}

/// A `/Rect` held through a chain of references is read as the print path reads it, through up to
/// 64: a rectangle 40 references away is printed, so the original stays as its appearance, while
/// one past 64, or a cycle, places nothing, as before (#7922).
#[test]
fn an_appearance_whose_rectangle_is_many_references_away_keeps_the_original_content() {
    // Objects 10 onwards: `hops` references in a row, then the rectangle (or, for `None`, a cycle).
    let chain = |hops: Option<u32>| -> Vec<Vec<u8>> {
        match hops {
            Some(hops) => (0..hops).map(|k| format!("{} 0 R", 11 + k).into_bytes()).chain([b"[0 0 300 300]".to_vec()]).collect(),
            None => vec![b"11 0 R".to_vec(), b"10 0 R".to_vec()],
        }
    };
    for (hops, kept) in [(Some(40), true), (Some(70), false), (None, false)] {
        let mut objs = vec![b"<< /Type /Annot /Subtype /Square /F 4 /Rect 10 0 R /AP << /N 5 0 R >> >>".to_vec()];
        objs.extend(chain(hops));
        let mut doc = content_another_page_names("", "/Annots [9 0 R]", b"", objs);
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{hops:?}: nothing was redacted");
        assert_eq!(full_save_holds(&doc, b"SECRETTOKEN"), kept, "{hops:?} references: whether the original stays");
    }
}

/// Many annotations share one dictionary of appearance states, each showing the state its `/AS`
/// names, so counted once for each of them its entries are more references than the walk queues:
/// it is read once, and Apply goes ahead (#7922).
#[test]
fn annotations_sharing_one_large_dictionary_of_appearance_states_read_it_once() {
    let states: String = (0..1100).map(|i| format!("/S{i} 5 0 R ")).collect();
    let annots: String = (0..1000).map(|_| "<< /Type /Annot /Subtype /Square /Rect [0 0 300 300] /AP << /N 9 0 R >> /AS /S0 >> ").collect();
    let mut doc = content_another_page_names("", &format!("/Annots [{annots}]"), b"", vec![format!("<< {states}>>").into_bytes()]);
    assert!(apply(&mut doc, None).unwrap().glyphs > 0, "nothing was redacted");
    assert!(full_save_holds(&doc, b"SECRETTOKEN"), "the annotations lost the appearance they show");
}

/// The unmarked page names the original as a form, and its content, or a form it draws, has bytes
/// the parser can't read: what it draws can't be told, so Apply refuses rather than guess (#7922).
#[test]
fn unreadable_bytes_where_a_page_could_draw_the_original_refuse_the_redaction() {
    let own = "/Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>";
    let nested = "/Resources << /XObject << /Outer 9 0 R >> >>";
    let outer = |data: &[u8]| vec![stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /XObject << /S 5 0 R >> >>", data)];
    for (case, mut doc) in [
        ("after the page's Do", content_another_page_names("", own, b"/S Do )", vec![])),
        ("before the page's Do", content_another_page_names("", own, b") /S Do", vec![])),
        ("in a form the page draws", content_another_page_names("", nested, b"/Outer Do", outer(b"/S Do )"))),
    ] {
        let out = apply(&mut doc, None);
        assert!(matches!(out, Err(RedactError::Refused(_))), "{case}: {out:?}");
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

/// Object 5, the marked page's original content, with `keys` set in its dictionary.
fn with_original_keys(mut doc: Document, keys: &[(&[u8], Object)]) -> Document {
    let original = ObjRef::new(5, 0);
    let Object::Stream(mut s) = (*doc.get(original)).clone() else { panic!("no original stream") };
    for (key, value) in keys {
        s.dict.set(key.to_vec(), value.clone());
    }
    doc.set_existing(original, Object::Stream(s)).unwrap();
    doc
}

/// An annotation keeps the original as its appearance only where a viewer or printer draws it
/// (#7922): of /N or /R states, the one its `/AS` names; of an annotation only a printer draws
/// (NoView with Print), its /N alone, and only with a `/BBox` that has some area through its
/// `/Matrix`. An original only an appearance nothing draws names leaves the saved file.
#[test]
fn an_appearance_only_the_drawn_state_or_printed_look_keeps_the_original_content() {
    let numbers = |v: &[f64]| Object::Array(v.iter().map(|n| Object::Real(*n)).collect());
    let flat_box: Vec<(&[u8], Object)> = vec![(b"BBox", numbers(&[0.0, 0.0, 0.0, 300.0]))];
    let flat_matrix: Vec<(&[u8], Object)> = vec![(b"Matrix", numbers(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]))];
    for (case, annot, keys, kept) in [
        ("printed only, as its down look", "/F 36 /AP << /N 10 0 R /D 5 0 R >>", vec![], false),
        ("printed only, as its rollover look", "/F 36 /AP << /N 10 0 R /R 5 0 R >>", vec![], false),
        ("a normal state /AS doesn't name", "/F 4 /AP << /N << /On 5 0 R /Off 10 0 R >> >> /AS /Off", vec![], false),
        ("a rollover state, with no /AS", "/F 4 /AP << /N 10 0 R /R << /On 5 0 R >> >>", vec![], false),
        ("printed only, a box with no area", "/F 36 /AP << /N 5 0 R >>", flat_box, false),
        ("printed only, a box its matrix flattens", "/F 36 /AP << /N 5 0 R >>", flat_matrix, false),
        ("a normal state /AS names", "/F 4 /AP << /N << /On 5 0 R /Off 10 0 R >> >> /AS /On", vec![], true),
        ("printed only, a normal state /AS names", "/F 36 /AP << /N << /On 5 0 R /Off 10 0 R >> >> /AS /On", vec![], true),
    ] {
        let doc = content_another_page_names(
            "",
            "/Annots [9 0 R]",
            b"",
            vec![
                format!("<< /Type /Annot /Subtype /Square /Rect [0 0 300 300] {annot} >>").into_bytes(),
                stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"0 0 5 5 re f"),
            ],
        );
        let mut doc = with_original_keys(doc, &keys);
        assert!(apply(&mut doc, None).unwrap().glyphs > 0, "{case}: nothing was redacted");
        assert_eq!(full_save_holds(&doc, b"SECRETTOKEN"), kept, "{case}: whether the original stays");
    }
}

/// When what a page draws can't be read, the refusal names that page, and the stream it reaches
/// that couldn't be read (#7922).
#[test]
fn a_refusal_for_what_a_page_draws_names_the_page_and_the_stream() {
    let own = "/Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>";
    let nested = "/Resources << /XObject << /Outer 9 0 R >> >>";
    let outer = vec![stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /XObject << /S 5 0 R >> >>", b"/S Do )")];
    for (case, mut doc, names) in [
        ("its content", content_another_page_names("", own, b"/S Do )", vec![]), "its content"),
        ("a form it draws", content_another_page_names("", nested, b"/Outer Do", outer), "object 9 0 R"),
    ] {
        let before = write_full(&doc, &SaveOptions::default()).unwrap();
        let out = apply(&mut doc, None);
        let Err(RedactError::Refused(reason)) = &out else { panic!("{case}: {out:?}") };
        assert!(reason.contains("page 2") && reason.contains(names), "{case}: {reason}");
        assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "{case}: a refused redaction changes nothing");
    }
}

/// An unmarked page draws the marked page's original content stream as an image (`Do` of the same
/// stream, its dictionary an image's). Pointing that at the redacted copy would change the image
/// the page shows, and keeping it keeps the marked text's bytes: Apply refuses, and nothing changes.
#[test]
fn a_content_stream_another_page_draws_as_an_image_refuses_the_redaction() {
    let own = "/Resources << /Font << /F1 6 0 R >> /XObject << /S 5 0 R >> >>";
    let doc = content_another_page_names("", own, b"q 100 0 0 100 0 0 cm /S Do Q", vec![]);
    let image: Vec<(&[u8], Object)> = vec![
        (b"Subtype", Object::name("Image")),
        (b"Width", Object::Int(8)),
        (b"Height", Object::Int(1)),
        (b"ColorSpace", Object::name("DeviceGray")),
        (b"BitsPerComponent", Object::Int(8)),
    ];
    let mut doc = with_original_keys(doc, &image);
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let out = apply(&mut doc, None);
    assert!(matches!(out, Err(RedactError::Refused(_))), "{out:?}");
    assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "a refused redaction changes nothing");
}
