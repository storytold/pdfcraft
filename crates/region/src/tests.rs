// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

use std::sync::Arc;

use pdfcraft_cos::{Document, Object, SaveOptions, write_full};
use pdfcraft_testkit::Pdf;

use super::{RegionError, extract_region};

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

#[test]
fn content_too_far_away_to_cut_is_refused_not_kept() {
    let far = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>")
        .stream("", "BT /F1 14 Tf 1 0 0 1 50000000 300 Tm (FARAWAYTEXT) Tj ET")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .build();
    assert!(matches!(extract_region(&open(far), 0, AREA), Err(RegionError::TooLarge)));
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
    assert!(super::layers::drop_unused(&mut doc).is_err());
}

#[test]
fn content_that_outgrows_the_decode_allowance_is_refused_not_passed_unchecked() {
    // Five streams of 60 MiB: each is under the per-stream bound and holds no large number.
    let doc = open(bomb_page("[4 0 R 5 0 R 6 0 R 7 0 R 8 0 R]", 5, 60 << 13));
    assert!(super::tidy::has_huge_coordinates(&doc));
    let small = open(bomb_page("[4 0 R]", 1, 1 << 13));
    assert!(!super::tidy::has_huge_coordinates(&small));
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
    assert!(!contains(&saved, "/Annots") && !contains(&saved, "FreeText") && !contains(&saved, "6B228FCE"), "the comment is not in the new page");
    let why = report.flatten_error.expect("the refusal is reported");
    assert!(why.contains("U+6B22"), "{why}");
    assert_eq!(report.flattened, 0);
    let (_, clean) = extract_region(&open(fixture("")), 0, AREA).unwrap();
    assert_eq!(clean.flatten_error, None);
}
