// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object, PdfString, SaveOptions, write_full};
use pdfcraft_testkit::Pdf;

use super::{RegionError, extract_region};

/// The fixture Han (欢 / U+6B22) cannot be drawn into flattened appearances.
fn flatten_fixture_han_refused() -> bool {
    !pdfcraft_fonts::cjk_has('\u{6B22}')
}

/// The kept area of the fixture: left of the 200 mark, between 20 and 380 up the page.
const AREA: [f64; 4] = [20.0, 20.0, 200.0, 380.0];

const OUTSIDE: [&str; 13] = [
    "OUTSIDESECRET",
    "FORMOUTSIDE",
    "LAYERTWO",
    "INVISIBLEOUT",
    "FARAWAYTEXT",
    "NOTESECRET",
    "OUTLINESECRET",
    "SECRETTITLE",
    "OUTSIDELAYERNAME",
    "OUTSIDEPIXELDATA",
    "OUTSIDE!",
    "ATTACHSECRET",
    "OTHERPAGETEXT",
];

const INSIDE: [&str; 5] = ["INSIDEWORD", "FORMINSIDE", "LAYERONE", "INVISIBLEIN", "INSIDE!!"];

fn content() -> String {
    [
        "BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET",
        "BT /F1 14 Tf 250 300 Td (OUTSIDESECRET) Tj ET",
        "BT /F1 14 Tf 1 0 0 1 5000000 300 Tm (FARAWAYTEXT) Tj ET",
        "BT /F1 12 Tf 3 Tr 30 330 Td (INVISIBLEIN) Tj 1 0 0 1 260 330 Tm (INVISIBLEOUT) Tj ET",
        "1 0 0 rg 30 100 40 40 re f",
        "0 0 1 rg 250 100 60 60 re f",
        "q 80 0 0 80 250 200 cm /Im1 Do Q",
        "q 200 0 0 20 100 40 cm /Im2 Do Q",
        "q 1 0 0 1 100 340 cm /Fm1 Do Q",
        "/OC /OC1 BDC BT /F1 12 Tf 30 270 Td (LAYERONE) Tj ET EMC",
        "/OC /OC2 BDC BT /F1 12 Tf 260 270 Td (LAYERTWO) Tj ET EMC",
    ]
    .join("\n")
}

/// A two-page file; page 1 (index 0) holds the content, with `page_extra` added to its dictionary.
fn fixture(page_extra: &str) -> Vec<u8> {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /Outlines 12 0 R /Names << /EmbeddedFiles << /Names [(CATALOGSECRET) << /Type /Filespec /F (a.txt) >>] >> >> /AcroForm << /Fields [] /DA (CATALOGSECRET2) >> /PageLabels << /Nums [0 << /P (CATALOGSECRET3) >>] >> /OCProperties << /OCGs [10 0 R 11 0 R] /D << /ON [10 0 R 11 0 R] /Order [10 0 R 11 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R 15 0 R] /Count 2 >>")
        .obj(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] {page_extra} /Contents 4 0 R /Annots [9 0 R 14 0 R] \
             /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R /Fm1 8 0 R >> /Properties << /OC1 10 0 R /OC2 11 0 R >> >> >>"
        ))
        .stream("", content())
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .stream("/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "OUTSIDEPIXELDATA")
        .stream("/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "INSIDE!!OUTSIDE!")
        .stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 5 0 R >> >>",
            "BT /F1 10 Tf 0 5 Td (FORMINSIDE) Tj 1 0 0 1 120 5 Tm (FORMOUTSIDE) Tj ET",
        )
        .obj("<< /Type /Annot /Subtype /Link /Rect [50 50 100 100] /A << /S /URI /URI (http://example.test/) >> >>")
        .obj("<< /Type /OCG /Name (VISIBLELAYERNAME) >>")
        .obj("<< /Type /OCG /Name (OUTSIDELAYERNAME) >>")
        .obj("<< /Type /Outlines /First 13 0 R /Last 13 0 R /Count 1 >>")
        .obj("<< /Title (OUTLINESECRET) /Parent 12 0 R /Dest [3 0 R /Fit] >>")
        .obj("<< /Type /Annot /Subtype /Text /Rect [260 250 280 270] /Contents (NOTESECRET) /T (ATTACHSECRET) >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 16 0 R /Resources << /Font << /F1 5 0 R >> >> >>")
        .stream("", "BT /F1 10 Tf 10 10 Td (OTHERPAGETEXT) Tj ET")
        .obj("<< /Title (SECRETTITLE) >>")
        .trailer_entry("/Info 17 0 R")
        .build()
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(Arc::new(bytes)).unwrap()
}

/// Everything a reader could recover from `doc` once saved: the file itself and every stream decoded.
fn saved_text(doc: &Document) -> Vec<u8> {
    let bytes = write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    let again = open(bytes.clone());
    let mut all = bytes;
    for (_, obj) in again.scan_objects() {
        if let Object::Stream(s) = &*obj
            && let Ok(d) = s.decoded()
        {
            all.extend_from_slice(&d);
        }
    }
    all
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn outside_content_is_gone_from_the_saved_file_and_inside_stays() {
    let src = open(fixture(""));
    let (out, report) = extract_region(&src, 0, AREA).unwrap();
    let saved = saved_text(&out);
    for s in OUTSIDE {
        assert!(!contains(&saved, s), "{s} is still in the saved file");
    }
    for s in INSIDE {
        assert!(contains(&saved, s), "{s} was lost from the area");
    }
    assert_eq!(pdfcraft_organize::page_count(&out).unwrap(), 1);
    assert!(report.glyphs > 0 && report.images_changed > 0 && report.paths_changed > 0);
    assert!(report.layers_dropped >= 1);
}

#[test]
fn the_page_is_framed_to_the_area_and_the_source_is_unchanged() {
    let bytes = fixture("");
    let src = open(bytes.clone());
    let (out, report) = extract_region(&src, 0, AREA).unwrap();
    let page = pdfcraft_model::page_at(&out, 0).unwrap();
    assert_eq!(page.crop(&out), AREA);
    assert_eq!(page.media(&out), AREA);
    assert_eq!(report.area, AREA);
    assert_eq!(pdfcraft_organize::page_count(&src).unwrap(), 2);
    assert!(contains(&saved_text(&src), "OUTSIDESECRET"));
}

#[test]
fn a_rotated_page_with_a_user_unit_keeps_both() {
    let src = open(fixture("/Rotate 90 /UserUnit 2"));
    let (out, _) = extract_region(&src, 0, AREA).unwrap();
    let page = pdfcraft_model::page_at(&out, 0).unwrap();
    assert_eq!(page.rotation(&out), 90);
    assert_eq!(page.user_unit(&out), 2.0);
    assert!(!contains(&saved_text(&out), "OUTSIDESECRET"));
}

#[test]
fn a_crop_box_away_from_the_origin_limits_the_area() {
    let src = open(fixture("/CropBox [100 50 300 350]"));
    let (out, report) = extract_region(&src, 0, AREA).unwrap();
    assert_eq!(report.area, [100.0, 50.0, 200.0, 350.0]);
    let page = pdfcraft_model::page_at(&out, 0).unwrap();
    assert_eq!(page.crop(&out), [100.0, 50.0, 200.0, 350.0]);
    assert!(!contains(&saved_text(&out), "INSIDEWORD"), "text left of the crop box is outside the area");
}

#[test]
fn an_empty_or_off_page_area_is_refused() {
    let src = open(fixture(""));
    assert!(matches!(extract_region(&src, 0, [10.0, 10.0, 10.0, 90.0]), Err(RegionError::InvalidArea)));
    assert!(matches!(extract_region(&src, 0, [f64::NAN, 0.0, 10.0, 10.0]), Err(RegionError::InvalidArea)));
    assert!(matches!(extract_region(&src, 0, [500.0, 500.0, 600.0, 600.0]), Err(RegionError::OutsidePage)));
    assert!(matches!(extract_region(&src, 5, AREA), Err(RegionError::NoSuchPage(5))));
}

#[test]
fn nothing_but_the_page_travels_along() {
    let src = open(fixture(""));
    let (out, _) = extract_region(&src, 0, AREA).unwrap();
    let root = out.get(out.root().unwrap());
    let catalog = root.as_dict().unwrap();
    for key in [b"Outlines".as_slice(), b"Names", b"Metadata", b"AcroForm"] {
        assert!(catalog.get(key).is_none());
    }
    assert!(out.trailer().get(b"Info").is_none());
    for key in [b"PageLabels".as_slice(), b"OpenAction"] {
        assert!(catalog.get(key).is_none());
    }
    assert!(!contains(&saved_text(&out), "CATALOGSECRET"));
    let page = pdfcraft_model::page_at(&out, 0).unwrap();
    assert!(page.dict.get(b"Annots").is_none());
}

/// `pairs` run-length pairs of `0x00`: 128 bytes each once decoded, a bomb of 64 to 1.
fn zeros(pairs: usize) -> Vec<u8> {
    [0x81u8, 0x00].repeat(pairs)
}

fn bomb_page(contents: &str, streams: usize, pairs: usize) -> Vec<u8> {
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {contents} /Resources << >> >>"));
    for _ in 0..streams {
        pdf = pdf.stream("/Filter /RunLengthDecode", zeros(pairs));
    }
    pdf.build()
}

#[test]
fn one_stream_named_many_times_cannot_outgrow_the_page_decode_allowance() {
    // 70 MiB decoded, named four times: each fits the per-stream bound, together they do not.
    let mut doc = open(bomb_page("[4 0 R 4 0 R 4 0 R 4 0 R]", 1, 70 << 13));
    assert!(super::usage::drop_undrawn(&mut doc).is_err());
}

#[test]
fn a_refused_flatten_is_in_the_report_and_the_comment_is_not_in_the_page() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R] >>")
        .stream("", " ")
        .obj("<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /DA (0 g /Helv 12 Tf) /Contents <FEFF6B228FCE> /F 4 >>")
        .build();
    let (out, report) = extract_region(&open(src), 0, AREA).unwrap();
    let saved = saved_text(&out);
    if flatten_fixture_han_refused() {
        assert!(!contains(&saved, "/Annots") && !contains(&saved, "FreeText") && !contains(&saved, "6B228FCE"), "the comment is not in the new page");
        let why = report.flatten_error.expect("the refusal is reported");
        assert!(why.contains("U+6B22"), "{why}");
        assert_eq!(report.flattened, 0);
    } else {
        assert_eq!(report.flatten_error, None, "{report:?}");
        assert_eq!(report.flattened, 1, "{report:?}");
        assert!(!contains(&saved, "FreeText"), "the comment is flattened, not left as an annotation");
        assert!(contains(&saved, "/PCCj"), "the flattened CJK comment draws with the embedded CJK face");
    }
    let (_, clean) = extract_region(&open(fixture("")), 0, AREA).unwrap();
    assert_eq!(clean.flatten_error, None);
}

/// A one-page file whose content is `content`, with Helvetica as `/F1`, `resources` added to the
/// page's and `objects` numbered from 6.
fn page_with(content: &str, resources: &str, objects: &[(&str, &str)]) -> Vec<u8> {
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {resources} >> >>"))
        .stream("", content)
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .obj("<< /Type /OCG /Name (USEDLAYERNAME) >>");
    for (dict, data) in objects {
        pdf = if data.is_empty() { pdf.obj(*dict) } else { pdf.stream(dict, *data) };
    }
    pdf.build()
}

/// What is left of `bytes` once its [`AREA`] is saved.
fn cut(bytes: Vec<u8>) -> Vec<u8> {
    saved_text(&extract_region(&open(bytes), 0, AREA).unwrap().0)
}

#[test]
fn composed_transforms_cannot_carry_content_past_the_cut() {
    let step = "1 0 0 1 5000000 0 cm";
    let shown = |inner: &str| format!("BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET q {step} {step} {inner} Q");
    let huge = format!("1{}", "0".repeat(30));
    let form = ("/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Matrix [1 0 0 1 5000000 0]", "BT /F1 10 Tf 0 5 Td (FARSECRET) Tj ET");
    let text = "BT /F1 14 Tf 30 300 Td (FARSECRET) Tj ET";
    let pixels = ("/Type /XObject /Subtype /Image /Width 9 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "FARSECRET");
    for (what, bytes) in [
        ("text", page_with(&shown(text), "", &[])),
        (
            "a scale",
            page_with(&format!("BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET q 10000 0 0 10000 0 0 cm 10000 0 0 10000 0 0 cm {text} Q"), "", &[]),
        ),
        (
            "text too far out for a number",
            page_with(&format!("BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET q {} {text} Q", format!("{huge} 0 0 {huge} 0 0 cm ").repeat(11)), "", &[]),
        ),
        ("a form", page_with(&shown("/X Do"), "/XObject << /X 7 0 R >>", &[form])),
        ("an image", page_with(&shown("90 0 0 90 0 300 cm /X Do"), "/XObject << /X 7 0 R >>", &[pixels])),
    ] {
        let saved = cut(bytes);
        assert!(!contains(&saved, "FARSECRET"), "{what} moved far off the page by several transforms is still in the file");
        assert!(contains(&saved, "INSIDEWORD"), "{what}");
    }
}

#[test]
fn a_glyph_that_crosses_the_edge_by_a_hair_is_removed() {
    // Helvetica's A is 0.667 em wide: at 12 points it ends 8.004 points right of its start.
    for (x, stays) in [(192.496, false), (191.9, true)] {
        let saved = cut(page_with(&format!("BT /F1 12 Tf 1 0 0 1 {x} 300 Tm (A) Tj ET"), "", &[]));
        assert_eq!(contains(&saved, "(A)"), stays, "a glyph at {x}, the edge at {}", AREA[2]);
    }
}

#[test]
fn a_long_number_in_text_is_not_a_coordinate() {
    let saved = cut(page_with("BT /F1 12 Tf 30 300 Td (123456789) Tj ET", "", &[]));
    assert!(contains(&saved, "123456789"));
}

#[test]
fn a_layer_still_drawn_keeps_its_binding_however_the_content_is_written() {
    let props = "/Properties << /OC1 6 0 R >>";
    let form = ("/Type /XObject /Subtype /Form /BBox [0 0 400 400]", "/OC/OC1 BDC BT /F1 12 Tf 30 300 Td(INSIDEWORD)Tj ET EMC");
    for (what, content, resources) in [
        ("no white space", "/OC/OC1 BDC BT /F1 12 Tf 30 300 Td(INSIDEWORD)Tj ET EMC", props.to_string()),
        ("an escaped name", "/OC /O#431 BDC BT /F1 12 Tf 30 300 Td (INSIDEWORD) Tj ET EMC", props.to_string()),
        ("a form that uses the page's resources", "/X Do", format!("{props} /XObject << /X 7 0 R >>")),
    ] {
        let (out, _) = extract_region(&open(page_with(content, &resources, &[form])), 0, AREA).unwrap();
        let page = pdfcraft_model::page_at(&out, 0).unwrap();
        let res = out.resolve(page.dict.get(b"Resources").unwrap());
        let bound = res.as_dict().unwrap().get(b"Properties").map(|p| out.resolve(p)).is_some_and(|p| p.as_dict().unwrap().contains(b"OC1"));
        assert!(bound, "{what}: the content still names the layer");
        assert!(contains(&saved_text(&out), "USEDLAYERNAME"), "{what}");
    }
}

#[test]
fn a_comment_flattening_cannot_draw_is_reported_as_left_out() {
    let with = |extra: &str| {
        let annot = format!(
            "<< /Type /Annot /Subtype /Square /Rect [100 200 200 250] /C [1 0 0] /Contents (CLOUDSECRET) /BE << /S /C /I 2 >> /RD [60 30 60 30] {extra} >>"
        );
        let src = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R] >>")
            .stream("", "0 0 1 rg 30 100 40 40 re f")
            .obj(annot)
            .build();
        extract_region(&open(src), 0, AREA).unwrap()
    };
    let (out, report) = with("/F 4");
    assert!(report.flatten_error.as_ref().is_some_and(|e| e.contains("comment")), "{report:?}");
    assert!(!contains(&saved_text(&out), "CLOUDSECRET"), "the comment is not in the new page");
    assert_eq!(with("/F 2").1.flatten_error, None, "a hidden comment is not a comment left out");
}

#[test]
fn a_refused_flatten_of_a_field_does_not_refuse_the_export() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /DA (0 g /Helv 12 Tf) >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R] >>")
        .stream("", "0 0 1 rg 30 100 40 40 re f")
        .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (FIELDSECRET) /V <FEFF6B228FCE> /Rect [30 30 150 60] /F 4 /DA (0 g /Helv 12 Tf) >>")
        .build();
    let (out, report) = extract_region(&open(src), 0, AREA).unwrap();
    if flatten_fixture_han_refused() {
        assert!(report.flatten_error.as_ref().is_some_and(|e| e.contains("U+6B22")), "{report:?}");
    } else {
        assert_eq!(report.flatten_error, None, "{report:?}");
        assert_eq!(report.flattened, 1, "{report:?}");
    }
    let saved = saved_text(&out);
    assert!(contains(&saved, "30 100 40 40 re"), "the page's own content stays");
    if flatten_fixture_han_refused() {
        assert!(!contains(&saved, "FIELDSECRET") && !contains(&saved, "6B228FCE"), "the field is not in the new page");
    } else {
        assert!(contains(&saved, "/PCCj"), "the flattened CJK field draws with the embedded CJK face");
    }
}

#[test]
fn a_result_the_proof_cannot_check_is_refused() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>")
        .stream("", "BT /F1 12 Tf 60 200 Td <00410042> Tj ET")
        .obj("<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H /DescendantFonts [6 0 R] >>")
        .obj("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X /CIDSystemInfo << /Registry (X) /Ordering (Y) /Supplement 0 >> /DW 1000 >>")
        .build();
    let r = extract_region(&open(src), 0, AREA);
    assert!(matches!(r, Err(RegionError::Unchecked(_))), "{:?}", r.map(|r| r.1));
}

#[test]
fn a_string_of_spaces_is_not_text_the_proof_cannot_read() {
    let saved = cut(page_with("BT /F1 12 Tf 30 300 Td (INSIDEWORD) Tj ( ) Tj ET", "", &[]));
    assert!(contains(&saved, "INSIDEWORD"));
}

#[test]
fn content_outside_is_found_wherever_the_page_draws_it_from() {
    let inside = "BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET";
    let far = "BT /F1 10 Tf 300 300 Td (FARSECRET) Tj ET";
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 100 100]";
    let glyphs = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [.001 0 0 .001 0 0] /CharProcs << /a 8 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] /Resources << >> >>";
    for (what, content, resources, objects) in [
        (
            "a picture nothing draws",
            inside.to_string(),
            "/XObject << /X 7 0 R >>",
            vec![("/Subtype /Image /Width 9 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "FARSECRET")],
        ),
        ("a form whose box lies inside", format!("{inside} q 1 0 0 1 50 50 cm /X Do Q"), "/XObject << /X 7 0 R >>", vec![(form, far)]),
        (
            "a form in a form",
            format!("{inside} q 1 0 0 1 50 50 cm /X Do Q"),
            "/XObject << /X 7 0 R /Y 8 0 R >>",
            vec![(form, "1 0 0 1 10 10 cm /Y Do"), (form, far)],
        ),
        ("replacement text", format!("{inside} /Span << /ActualText (FARSECRET) >> BDC {} EMC", far.replace("FARSECRET", "x")), "", vec![]),
        (
            "replacement text for words on both sides",
            format!("{inside} /Span << /ActualText (FARSECRET) >> BDC BT /F1 14 Tf 30 200 Td (a) Tj 270 0 Td (b) Tj ET EMC"),
            "",
            vec![],
        ),
        ("replacement text for nothing", format!("{inside} /Span << /ActualText (FARSECRET) >> BDC EMC"), "", vec![]),
        ("replacement text at a point", format!("{inside} /Span << /ActualText (FARSECRET) >> DP"), "", vec![]),
        (
            "an object of an unknown kind",
            format!("{inside} q 1 0 0 1 50 50 cm /X Do Q"),
            "/XObject << /X 7 0 R >>",
            vec![("/Type /XObject /Subtype /Unknown", far)],
        ),
        (
            "replacement text in a property list",
            format!("{inside} /Span /P1 BDC BT /F1 14 Tf 30 200 Td (a) Tj 270 0 Td (b) Tj ET EMC"),
            "/Properties << /P1 << /ActualText (FARSECRET) >> >>",
            vec![],
        ),
        (
            "a Type 3 glyph",
            format!("{inside} BT /T 20 Tf 300 300 Td (a) Tj ET"),
            "/Font << /F1 5 0 R /T 7 0 R >>",
            vec![(glyphs, ""), ("", "1000 0 d0 % FARSECRET\n0 0 500 500 re f")],
        ),
        ("a clip outside", format!("{inside} q 300 111.25 40 40 re W n 30 30 5 5 re f Q"), "", vec![]),
    ] {
        let saved = cut(page_with(&content, resources, &objects));
        assert!(!contains(&saved, "FARSECRET") && !contains(&saved, "111.25"), "{what} is still in the file");
        assert!(contains(&saved, "INSIDEWORD"), "{what}");
    }
}

#[test]
fn text_in_a_soft_mask_that_lies_outside_refuses_the_export() {
    let group = "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >>";
    let state = ("<< /SMask << /S /Luminosity /G 8 0 R >> >>", "");
    let page = |x: u32| {
        let mask = format!("BT /F1 14 Tf {x} 300 Td (MASKWORD) Tj ET");
        open(page_with("/G gs 30 280 100 60 re f", "/ExtGState << /G 7 0 R >>", &[state, (group, &mask)]))
    };
    assert!(extract_region(&page(300), 0, AREA).is_err());
    let (out, _) = extract_region(&page(30), 0, AREA).unwrap();
    assert!(contains(&saved_text(&out), "MASKWORD"), "a mask that lies inside stays");
}

#[test]
fn shapes_and_shadings_across_the_edge_do_not_refuse_the_export() {
    let shading = "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 400 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>";
    let cell = ("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 8 8] /XStep 8 /YStep 8 /Resources << >>", "0 0 4 4 re f");
    for (what, content, resources) in [
        ("a shading over the page", "/S sh", shading),
        ("a shading in a clip", "q 30 30 300 300 re W n /S sh Q", shading),
        ("a shading under a page-sized matrix", "q 600 0 0 600 0 0 cm /S sh Q", shading),
        ("a shading under a large matrix and odd edges", "q 792 0 0 792 0.3 0.7 cm /S sh Q", shading),
        ("a pattern", "/Pattern cs /P scn 30 30 40 40 re f 30 90 300 40 re f", "/Pattern << /P 7 0 R >>"),
    ] {
        let r = extract_region(&open(page_with(content, resources, &[cell])), 0, AREA);
        let (out, _) = r.unwrap_or_else(|e| panic!("{what}: {e}"));
        let page = pdfcraft_model::page_at(&out, 0).unwrap();
        let used = resources.split(' ').next().unwrap().trim_start_matches('/');
        let res = out.resolve(page.dict.get(b"Resources").unwrap());
        assert!(res.as_dict().unwrap().contains(used.as_bytes()), "{what}: its resource stays");
        assert!(!contains(&saved_text(&out), "30 90 300 40"), "{what}");
        if what == "a pattern" {
            // The rectangle that crosses the edge is cut there, not removed.
            assert!(contains(&saved_text(&out), "30 90 m"), "{what}: the part inside stays");
        }
    }
}

#[test]
fn replacement_text_for_words_that_stay_is_kept() {
    let span = "/Span << /ActualText (SPOKENWORD) >> BDC";
    let words = "BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET";
    for (what, content) in [
        ("blocks in blocks", format!("{span} /P << /MCID 0 >> BDC EMC /P << /MCID 1 >> BDC {words} EMC EMC")),
        ("a block never closed", format!("{span} {words}")),
        ("an inline image", format!("{words} {span} q 9 0 0 9 30 30 cm BI /W 1 /H 1 /CS /G /BPC 8 ID x EI Q EMC")),
    ] {
        assert!(contains(&cut(page_with(&content, "", &[])), "SPOKENWORD"), "{what}");
    }
}

#[test]
fn resources_inherited_from_the_page_tree_stay_with_what_draws_with_them() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 5 0 R >> /XObject << /X 6 0 R >> >> >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R >>")
        .stream("", "BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .stream("/Subtype /Image /Width 9 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "FARSECRET")
        .build();
    let saved = cut(src);
    assert!(contains(&saved, "INSIDEWORD") && contains(&saved, "Helvetica"));
    assert!(!contains(&saved, "FARSECRET"));
}

#[test]
fn replacement_text_around_a_paint_with_nothing_to_paint_does_not_stay() {
    let span = "/Span << /ActualText (EMPTYSECRET) >> BDC";
    let words = "BT /F1 14 Tf 30 300 Td (INSIDEWORD) Tj ET";
    for paint in [
        "f",
        "S",
        "B",
        "b*",
        "n f",
        "30 30 m f",
        "30 30 m 40 40 m S",
        "30 30 l f",
        "30 280 20 20 re n 30 30 m f",
        "re f",
        "30 280 20 re f",
        "30 m 40 40 l f",
    ] {
        let saved = cut(page_with(&format!("{words} {span} {paint} EMC"), "", &[]));
        assert!(!contains(&saved, "EMPTYSECRET"), "`{paint}` paints nothing, so its words have nothing to stand for");
        assert!(contains(&saved, "INSIDEWORD"), "{paint}");
    }
    for paint in ["30 280 20 20 re f", "30 30 m 50 50 l S", "1 J 30 30 m 30 30 l S", "1 J 30 30 m h S", "1 J 30 30 m s", "1 J 30 30 m b"] {
        let kept = cut(page_with(&format!("{span} {paint} EMC"), "", &[]));
        assert!(contains(&kept, "EMPTYSECRET"), "`{paint}` can paint, so it keeps its words");
    }
}

#[test]
fn replacement_text_around_a_text_operator_with_surplus_operands_does_not_stay() {
    let span = "/Span << /ActualText (SURPLUSSECRET) >> BDC";
    for (what, shown) in [("Tj", "(unused) () Tj"), ("TJ", "[(unused)] [] TJ"), ("'", "(unused) () '")] {
        let content = format!("{span} BT /F1 14 Tf 30 300 Td {shown} ET EMC");
        assert!(!contains(&cut(page_with(&content, "", &[])), "SURPLUSSECRET"), "{what} shows its last operand, which is empty");
    }
    let kept = format!("{span} BT /F1 14 Tf 30 300 Td () (shown) Tj ET EMC");
    assert!(contains(&cut(page_with(&kept, "", &[])), "SURPLUSSECRET"), "a last operand that shows keeps its words");
}

#[test]
fn replacement_text_in_a_soft_mask_that_cannot_be_cleaned_refuses_the_export() {
    let group = "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >>";
    let state = ("<< /SMask << /S /Luminosity /G 8 0 R >> >>", "");
    let mask = "/Span << /ActualText (MASKSECRET) >> BDC EMC 30 280 50 50 re f";
    let page = open(page_with("/G gs 30 280 100 60 re f", "/ExtGState << /G 7 0 R >>", &[state, (group, mask)]));
    assert!(extract_region(&page, 0, AREA).is_err());
}

#[test]
fn a_form_field_drawn_by_the_cleanup_is_counted_as_flattened() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] /DA (0 g /Helv 12 Tf) >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R] >>")
        .stream("", "0 0 1 rg 30 100 40 40 re f")
        .obj("<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /DA (0 g /Helv 12 Tf) /Contents <FEFF6B228FCE> /F 4 >>")
        .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (F) /V (FIELDWORD) /Rect [30 30 150 60] /F 4 /DA (0 g /Helv 12 Tf) >>")
        .build();
    let (out, report) = extract_region(&open(src), 0, AREA).unwrap();
    if flatten_fixture_han_refused() {
        let why = report.flatten_error.clone().expect("the comment is left out");
        assert!(why.contains("comments") && !why.contains("form fields"), "only the comment is named: {why}");
        assert_eq!((report.flattened, report.annotations_dropped), (1, 1), "{report:?}");
    } else {
        assert_eq!(report.flatten_error, None, "{report:?}");
        assert_eq!((report.flattened, report.annotations_dropped), (2, 0), "{report:?}");
        assert!(contains(&saved_text(&out), "/PCCj"), "the flattened CJK comment draws with the embedded CJK face");
    }
}

#[test]
fn a_hidden_form_field_is_dropped_not_counted_as_flattened() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R 7 0 R] /DA (0 g /Helv 12 Tf) >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R 7 0 R] >>")
        .stream("", "0 0 1 rg 30 100 40 40 re f")
        .obj("<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /DA (0 g /Helv 12 Tf) /Contents <FEFF6B228FCE> /F 4 >>")
        .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (F) /V (FIELDWORD) /Rect [30 30 150 60] /F 4 /DA (0 g /Helv 12 Tf) >>")
        .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (H) /V (HIDDENWORD) /Rect [30 70 150 90] /F 2 /DA (0 g /Helv 12 Tf) >>")
        .build();
    let (out, report) = extract_region(&open(src), 0, AREA).unwrap();
    if flatten_fixture_han_refused() {
        assert_eq!((report.flattened, report.annotations_dropped), (1, 2), "{report:?}");
    } else {
        assert_eq!((report.flattened, report.annotations_dropped), (2, 1), "{report:?}");
        assert!(contains(&saved_text(&out), "/PCCj"), "the flattened CJK comment draws with the embedded CJK face");
    }
}

#[test]
fn a_picture_that_stays_keeps_the_colour_space_it_names() {
    let image = ("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /CS1 /BitsPerComponent 8", "AB");
    let resources = "/XObject << /Im 7 0 R >> /ColorSpace << /CS1 /DeviceGray /CS2 /DeviceRGB >>";
    let (out, _) = extract_region(&open(page_with("q 80 0 0 80 30 280 cm /Im Do Q", resources, &[image])), 0, AREA).unwrap();
    let page = pdfcraft_model::page_at(&out, 0).unwrap();
    let res = out.resolve(page.dict.get(b"Resources").unwrap());
    let spaces = res.as_dict().and_then(|d| d.get(b"ColorSpace")).map(|c| out.resolve(c));
    let spaces = spaces.as_deref().and_then(Object::as_dict).expect("the colour spaces stay");
    assert!(spaces.contains(b"CS1") && !spaces.contains(b"CS2"), "only the one a picture names stays");
}

#[test]
fn page_entries_that_name_other_content_do_not_travel_along() {
    for (what, extra, secret) in [
        ("a document part naming another page", "/DPart << /Type /DPart /Start 15 0 R /End 15 0 R >>", "OTHERPAGETEXT"),
        ("a viewport", "/VP [<< /Type /Viewport /BBox [0 0 10 10] /Name (VIEWPORTSECRET) >>]", "VIEWPORTSECRET"),
        ("navigation steps", "/PresSteps << /Type /NavNode /NA << /S /URI /URI (http://example.test/PRESSECRET) >> /Next 15 0 R >>", "PRESSECRET"),
        ("an unknown key", "/XPrivate << /Page 15 0 R /Note (PRIVATENOTE) >>", "PRIVATENOTE"),
    ] {
        let (out, _) = extract_region(&open(fixture(extra)), 0, AREA).unwrap();
        let saved = saved_text(&out);
        assert!(!contains(&saved, secret), "{what}: {secret} is in the saved file");
        assert!(!contains(&saved, "OTHERPAGETEXT"), "{what}: the other page is in the saved file");
        assert_eq!(pdfcraft_organize::page_count(&out).unwrap(), 1, "{what}");
    }
}

#[test]
fn the_layers_a_page_keeps_stay_in_the_panel_order() {
    let (out, _) = extract_region(&open(fixture("")), 0, AREA).unwrap();
    let root = out.get(out.root().unwrap());
    let props = out.resolve(root.as_dict().unwrap().get(b"OCProperties").unwrap());
    let config = out.resolve(props.as_dict().unwrap().get(b"D").unwrap());
    let order = out.resolve(config.as_dict().unwrap().get(b"Order").expect("the order stays"));
    assert_eq!(order.as_array().unwrap().len(), 1, "only the layer still drawn is listed");
}

#[test]
fn a_refusal_names_the_proofs_reasons_and_not_the_strip_it_checked() {
    let proof = pdfcraft_redact::Proof {
        entries: Vec::new(),
        surfaces: Vec::new(),
        failures: vec![
            "page 1 region [0.0, 0.0, 10.0, 10.0]: a shading still paints inside the region".into(),
            "page 1 region [5.0, 5.0, 9.0, 9.0]: a shading still paints inside the region".into(),
            "the output could not be read back".into(),
        ],
    };
    let text = super::unchecked_reason(&proof);
    assert_eq!(text, "a shading still paints inside the region; the output could not be read back");
    let empty = pdfcraft_redact::Proof { entries: Vec::new(), surfaces: Vec::new(), failures: Vec::new() };
    assert!(super::unchecked_reason(&empty).contains("0 place(s) not searched"));
}

#[test]
fn a_picture_that_cannot_be_cleared_is_removed_whole_and_counted() {
    let masked = "/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Mask [0 0]";
    let (out, report) =
        extract_region(&open(page_with("q 80 0 0 80 150 200 cm /Im Do Q", "/XObject << /Im 7 0 R >>", &[(masked, "INSIDE!!OUTSIDE!")])), 0, AREA)
            .unwrap();
    assert_eq!(report.images_removed_whole, 1, "{report:?}");
    assert!(!contains(&saved_text(&out), "INSIDE!!OUTSIDE!"));
}

#[test]
fn a_field_that_cannot_be_drawn_leaves_out_only_the_fields() {
    let src = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] /DA (0 g /Helv 12 Tf) >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R] >>")
        .stream("", "0 0 1 rg 30 100 40 40 re f")
        .obj("<< /Type /Annot /Subtype /FreeText /Rect [30 200 150 230] /DA (0 g /Helv 12 Tf) /Contents (COMMENTWORD) /F 4 >>")
        .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (F) /V <FEFF6B228FCE> /Rect [30 30 150 60] /F 4 /DA (0 g /Helv 12 Tf) >>")
        .build();
    let (out, report) = extract_region(&open(src), 0, AREA).unwrap();
    let saved = saved_text(&out);
    if flatten_fixture_han_refused() {
        let why = report.flatten_error.clone().expect("the field is left out");
        assert!(why.contains("form field") && !why.contains("comments"), "only the fields are named: {why}");
        assert_eq!(report.flattened, 1, "{report:?}");
    } else {
        assert_eq!(report.flatten_error, None, "{report:?}");
        assert_eq!(report.flattened, 2, "{report:?}");
        assert!(contains(&saved, "/PCCj"), "the flattened CJK field draws with the embedded CJK face");
    }
    assert!(contains(&saved, "COMMENTWORD"), "the comment that could be drawn is in the new page");
}

/// A field or comment outside the area that can't be drawn isn't in the new page anyway, so it
/// neither leaves out the ones inside nor is reported.
#[test]
fn what_cannot_be_drawn_outside_the_area_does_not_leave_out_what_is_inside() {
    let build = |rect: &str, extra: &str| {
        let src = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] /DR << /Font << /Helv 9 0 R >> >> /DA (0 g /Helv 12 Tf) >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R 7 0 R 8 0 R] >>")
            .stream("", "0 0 1 rg 30 100 40 40 re f")
            .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (F) /V (FIELDWORD) /Rect [30 30 150 60] /F 4 /DA (0 g /Helv 12 Tf) >>")
            .obj(format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (G) /V <FEFF6B228FCE> /Rect {rect} /F {extra} /DA (0 g /Helv 12 Tf) >>"))
            .obj("<< /Type /Annot /Subtype /FreeText /Rect [30 200 150 230] /DA (0 g /Helv 12 Tf) /Contents (COMMENTWORD) /F 4 >>")
            .obj(format!("<< /Type /Annot /Subtype /FreeText /Rect {rect} /DA (0 g /Helv 12 Tf) /Contents <FEFF6B228FCE> /F {extra} >>"))
            .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
            .build();
        extract_region(&open(src), 0, AREA).unwrap()
    };
    // Corners in either order.
    for rect in ["[300 300 380 330]", "[380 330 300 300]"] {
        let (out, report) = build(rect, "4");
        assert_eq!(report.flatten_error, None, "{rect}");
        let text = saved_text(&out);
        assert!(contains(&text, "FIELDWORD") && contains(&text, "COMMENTWORD"), "{rect}: what is inside is in the new page");
    }
    // Inside the area, or able to reach into it from outside, it is reported when Han cannot draw.
    if flatten_fixture_han_refused() {
        for (rect, flags) in [("[30 300 110 330]", "4"), ("[300 300 380 330]", "20")] {
            let why = build(rect, flags).1.flatten_error.expect("what is left out is reported");
            assert!(why.contains("form field") && why.contains("comments"), "{rect} {flags}: {why}");
        }
    } else {
        for (rect, flags, inside) in [("[30 300 110 330]", "4", true), ("[300 300 380 330]", "20", false)] {
            let (out, report) = build(rect, flags);
            assert_eq!(report.flatten_error, None, "{rect} {flags}: {report:?}");
            assert_eq!(report.flattened, 4, "{rect} {flags}: {report:?}");
            let text = saved_text(&out);
            assert!(contains(&text, "FIELDWORD") && contains(&text, "COMMENTWORD"), "{rect} {flags}: inside words stay");
            if inside {
                assert!(contains(&text, "/PCCj"), "{rect} {flags}: flattened CJK draws with /PCCj");
            }
        }
    }
}

#[test]
fn a_layer_drawn_only_through_a_form_that_the_cut_emptied_leaves_the_file() {
    let form = ("/Type /XObject /Subtype /Form /BBox [0 0 100 40] /Resources << /Font << /F1 5 0 R >> >>", "BT /F1 12 Tf 0 10 Td (FORMTEXT) Tj ET");
    let resources = "/Properties << /OC1 6 0 R >> /XObject << /X 7 0 R >>";
    let layer = "/OC /OC1 BDC q 1 0 0 1 300 300 cm /X Do Q EMC";
    let outside = cut(page_with(layer, resources, &[form]));
    assert!(!contains(&outside, "FORMTEXT") && !contains(&outside, "USEDLAYERNAME"), "nothing of the form or its layer stays");
    let inside = cut(page_with("/OC /OC1 BDC q 1 0 0 1 30 300 cm /X Do Q EMC", resources, &[form]));
    assert!(contains(&inside, "FORMTEXT") && contains(&inside, "USEDLAYERNAME"), "a form that still paints keeps its layer");
}

#[test]
fn a_layer_folder_in_the_panel_order_stays_while_a_layer_in_it_does() {
    let keep = |o: &Object| o.as_ref() == Some(ObjRef::new(6, 0));
    let used = Object::Ref(ObjRef::new(6, 0));
    let gone = Object::Ref(ObjRef::new(9, 0));
    let label = Object::String(PdfString::text("Folder"));
    let order = vec![label.clone(), Object::Array(vec![gone.clone(), used.clone()]), label, Object::Array(vec![gone])];
    let kept = super::layers::order_kept(&order, &keep, 0);
    assert_eq!(kept.len(), 2, "one folder with its label stays, the emptied one goes");
    assert!(matches!(&kept[1], Object::Array(a) if a.len() == 1));
}

mod cut_paths;

#[test]
fn a_layer_folder_labelled_inside_its_array_keeps_the_label() {
    let keep = |o: &Object| o.as_ref() == Some(ObjRef::new(6, 0));
    let used = Object::Ref(ObjRef::new(6, 0));
    let gone = Object::Ref(ObjRef::new(9, 0));
    let label = Object::String(PdfString::text("Folder"));
    let order = vec![Object::Array(vec![label.clone(), gone.clone(), used]), Object::Array(vec![label, gone])];
    let kept = super::layers::order_kept(&order, &keep, 0);
    assert_eq!(kept.len(), 1, "the emptied folder goes");
    assert!(matches!(&kept[0], Object::Array(a) if a.len() == 2 && matches!(&a[0], Object::String(_))), "{kept:?}");
}

#[test]
fn a_group_member_comment_that_cannot_be_drawn_is_reported_but_a_reply_is_not() {
    let with = |rt: &str| {
        let src = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R] >>")
            .stream("", "0 0 1 rg 30 100 40 40 re f")
            .obj("<< /Type /Annot /Subtype /Text /Rect [30 30 50 50] /Contents (PARENT) /F 4 /AP << /N 7 0 R >> >>")
            .obj(format!("<< /Type /Annot /Subtype /Square /Rect [100 200 200 250] /C [1 0 0] /Contents (CLOUDSECRET) /BE << /S /C /I 2 >> /RD [60 30 60 30] /F 4 /IRT 5 0 R {rt} >>"))
            .stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", "0 g 0 0 20 20 re f")
            .build();
        extract_region(&open(src), 0, AREA).unwrap().1
    };
    assert!(with("/RT /Group").flatten_error.as_ref().is_some_and(|e| e.contains("comment")), "a group member is not a reply");
    assert_eq!(with("/RT /R").flatten_error, None, "a reply is not on any page");
}

#[test]
fn a_form_inheriting_its_resources_is_judged_by_each_caller() {
    let shared = ("/Type /XObject /Subtype /Form /BBox [0 0 400 400]", "/X Do");
    let empty = ("/Type /XObject /Subtype /Form /BBox [0 0 400 400]", " ");
    let fill = ("/Type /XObject /Subtype /Form /BBox [0 0 400 400]", "0 0 1 rg 31 101 41 41 re f");
    let a = ("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /XObject << /X 8 0 R /S 7 0 R >> >>", "/S Do");
    let b = ("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /XObject << /X 9 0 R /S 7 0 R >> >>", "/S Do");
    for (order, what) in [("/A Do /B Do", "the empty caller first"), ("/B Do /A Do", "the painting caller first")] {
        let saved = cut(page_with(order, "/XObject << /A 10 0 R /B 11 0 R >>", &[shared, empty, fill, a, b]));
        assert!(contains(&saved, "31 101 41 41 re"), "{what}: the form that paints lost its binding");
    }
}

#[test]
fn a_graphics_state_name_past_the_cap_is_refused_without_a_save() {
    let names: String = (0..300).map(|i| format!("/G{i} gs ")).collect();
    let page = page_with(&format!("{names}0 0 1 rg 30 100 40 40 re f"), "", &[]);
    assert!(extract_region(&open(page), 0, AREA).is_err(), "a name was dropped without a word");
}
