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

/// A shading paints its whole clip, so clipping the marks out of it kept its samples (and what it
/// drew under the mark) in the file. One whose clip can reach a mark goes, with its resource
/// entry; one clipped away from every mark stays.
#[test]
fn a_shading_under_a_mark_leaves_the_saved_file() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = one_page(
        b"/Sh1 sh q 200 200 50 50 re W n /Sh2 sh Q q 0 0 100 100 re W n /Sh3 sh Q",
        "/Shading << /Sh1 7 0 R /Sh2 8 0 R /Sh3 9 0 R >>",
        vec![stream(mesh, b"UNCLIPPED_SECRET_MESH"), stream(mesh, b"PUBLIC_MESH_FAR_AWAY"), stream(mesh, b"CLIPPED_SECRET_MESH")],
    );
    let rects = [[10.0, 10.0, 50.0, 50.0]];
    assert_eq!(under(&mut doc, 0, &rects), 2, "the verifier counts the two shadings that can reach the mark");
    mark(&mut doc, 0, &rects, "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.shadings_removed, 2, "{r:?}");
    let c = content(&doc, 0);
    assert!(!c.contains("/Sh1 sh") && !c.contains("/Sh3 sh"), "{c}");
    assert!(c.contains("200 200 50 50 re\nW\nn\n/Sh2 sh"), "the shading clipped away from the mark stays: {c}");
    assert!(!full_save_holds(&doc, b"UNCLIPPED_SECRET_MESH"), "the unclipped shading is still reachable");
    assert!(!full_save_holds(&doc, b"CLIPPED_SECRET_MESH"), "the shading clipped over the mark is still reachable");
    assert!(full_save_holds(&doc, b"PUBLIC_MESH_FAR_AWAY"), "the surviving shading was lost");
}

/// A surviving Type 3 glyph without resources of its own draws `/Sh1 sh` through the page's
/// resources: the page content names no shading, but the entry stays for the glyph.
#[test]
fn a_shading_a_resourceless_type3_glyph_draws_stays_in_the_page_resources() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"0 0 20 20 re f BT /T3 10 Tf 200 200 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> /Shading << /Sh1 8 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"/Sh1 sh"),
        stream(mesh, b"GLYPH_SHADING_MESH"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 30.0, 30.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(full_save_holds(&doc, b"GLYPH_SHADING_MESH"), "the glyph's shading was unlinked");
}

/// A resourceless Type 3 font selected through an ExtGState `/Font` entry draws `/Sh1 sh` in its
/// glyph program through the page's resources: the entry stays, though no `/Font` resource lists it.
#[test]
fn a_shading_an_extgstate_selected_type3_glyph_draws_stays() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"/GS1 gs 0 0 20 20 re f BT 200 200 Td (A) Tj ET"),
        b"<< /ExtGState << /GS1 << /Font [6 0 R 10] >> >> /Shading << /Sh1 8 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"/Sh1 sh"),
        stream(mesh, b"GLYPH_SHADING_MESH"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 30.0, 30.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(full_save_holds(&doc, b"GLYPH_SHADING_MESH"), "the glyph's shading was unlinked");
}

/// Only the shadings a resourceless Type 3 glyph names are kept for it: another shading removed
/// under the mark still leaves the file.
#[test]
fn a_resourceless_type3_glyph_does_not_keep_a_shading_it_does_not_draw() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R >>".to_vec(),
        stream("", b"/Sh1 sh BT /T3 10 Tf 200 200 Td (A) Tj ET"),
        b"<< /Font << /T3 6 0 R >> /Shading << /Sh1 8 0 R /Sh2 9 0 R >> >>".to_vec(),
        TYPE3.as_bytes().to_vec(),
        stream("", b"/Sh2 sh"),
        stream(mesh, b"REMOVED_SHADING_MESH"),
        stream(mesh, b"GLYPH_SHADING_MESH"),
    ]);
    mark(&mut doc, 0, &[[0.0, 0.0, 300.0, 300.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"REMOVED_SHADING_MESH"), "a shading no glyph draws was kept");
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

/// An unclipped shading paints the whole page however far away the mark is: a clip box capped at
/// ±1e6 let a mark past it miss the shading.
#[test]
fn an_unclipped_shading_reaches_a_mark_past_a_million_units() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = one_page(b"/Sh1 sh", "/Shading << /Sh1 7 0 R >>", vec![stream(mesh, b"FAR_SECRET_MESH")]);
    let rects = [[2.0e6, 10.0, 2.0e6 + 40.0, 50.0]];
    assert_eq!(under(&mut doc, 0, &rects), 1, "the verifier sees the shading under the far mark");
}

/// A page sharing the resources reads `/Sh1` only after an inline image the renderer reads no
/// image for: whether it still draws the shading is a guess, so the shared entry is not unlinked
/// on that guess; the redaction refuses instead.
#[test]
fn a_shared_shading_after_an_ambiguous_inline_image_is_not_unlinked() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 5 0 R /Resources 7 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 6 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"/Sh1 sh"),
        stream("", b"BI /W 4 /H 1 /BPC 8 /CS /G ID abc /Sh1 sh"),
        b"<< /Shading << /Sh1 8 0 R >> >>".to_vec(),
        stream(mesh, b"SHARED_MESH"),
    ]);
    mark(&mut doc, 0, &[[10.0, 10.0, 50.0, 50.0]], "");
    let before = full_save_holds(&doc, b"SHARED_MESH");
    assert!(before);
    assert!(apply(&mut doc, None).is_err(), "the shared shading's use on page 2 can't be read");
}

/// 2 000 Type 3 fonts (objects 6 on) that all list one large glyph program (object 5), each shown
/// at x 10 with no width, the page's resources ending with `extra_res` and its content with
/// `extra_content`.
fn fonts_sharing_one_glyph_program(extra_res: &str, extra_content: &str, extra_objs: Vec<Vec<u8>>) -> Document {
    const FONTS: usize = 2_000;
    let names: String = (0..FONTS).map(|i| format!("/T{i} {} 0 R ", 6 + i)).collect();
    let shows: String = (0..FONTS).map(|i| format!("/T{i} 10 Tf (A) Tj ")).collect();
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << {names}>> {extra_res}>> >>")
            .into_bytes(),
        stream("", format!("BT 10 100 Td {shows}ET {extra_content}").as_bytes()),
        stream("", [b"SHARED_GLYPH ".as_slice(), &b"0 0 m 1 1 l S ".repeat(50_000)].concat()),
    ];
    objs.extend((0..FONTS).map(|_| {
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [0] /Encoding << /Differences [65 /A] >> /CharProcs << /A 5 0 R >> >>".to_vec()
    }));
    objs.extend(extra_objs);
    pdf(objs)
}

/// Type 3 cleanup decoded a glyph program again for every font listing it: 2 000 fonts sharing
/// one large program read it 2 000 times. It is read once now, and the cleanup still keeps the
/// glyph every font shows.
#[test]
fn a_glyph_program_many_type3_fonts_share_is_read_once() {
    let mut doc = fonts_sharing_one_glyph_program("", "", Vec::new());
    // The glyphs are drawn at x 10 with no width, so a mark away from them leaves them all.
    mark(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]], "");
    let started = std::time::Instant::now();
    apply(&mut doc, None).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
    let font = doc.get(ObjRef::new(6, 0));
    let procs = doc.resolve(font.as_dict().unwrap().get(b"CharProcs").unwrap());
    assert!(procs.as_dict().unwrap().contains(b"A"), "the glyph every font shows was unlinked");
}

/// The shading cleanup looks for `sh` in the glyph programs of Type 3 fonts, and read a program
/// again for every font listing it: 2 000 fonts sharing one large program ran past the page's
/// allowance and refused the redaction. Each program is read once, and the shading no content
/// or glyph uses is still dropped.
#[test]
fn a_glyph_program_many_type3_fonts_share_is_read_once_by_the_shading_cleanup() {
    let mesh = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]";
    let mut doc = fonts_sharing_one_glyph_program("/Shading << /Sh1 2006 0 R >> ", "210 210 20 20 re f", vec![stream(mesh, b"UNUSED_MESH")]);
    mark(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"UNUSED_MESH"), "the shading nothing uses survived");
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
