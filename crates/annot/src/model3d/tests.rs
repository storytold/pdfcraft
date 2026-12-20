use std::sync::Arc;

use super::*;

/// A one-page document whose page has `annots` as its `/Annots`, plus `extra` objects from 4 on.
fn doc(annots: &str, extra: &[Vec<u8>]) -> Document {
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /Annots {annots} >>").into_bytes(),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs)
}

/// A document of `objs`, numbered from 1; the first is the catalog.
fn file(objs: &[Vec<u8>]) -> Document {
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

fn stream(dict: &str, body: &[u8]) -> Vec<u8> {
    let mut s = format!("<< {dict} /Length {} >>\nstream\n", body.len()).into_bytes();
    s.extend_from_slice(body);
    s.extend_from_slice(b"\nendstream");
    s
}

fn annot(dd: &str) -> Vec<u8> {
    format!("<< /Type /Annot /Subtype /3D /Rect [0 0 100 100] /3DD {dd} >>").into_bytes()
}

#[test]
fn a_plain_3d_stream_is_read_through_its_filters() {
    let d = doc("[4 0 R]", &[annot("5 0 R"), stream("/Type /3D /Subtype /PRC /Filter /ASCIIHexDecode", b"505243>")]);
    assert_eq!(model_3d(&d, 0, 0), Ok(Model3d { kind: Model3dKind::Prc, data: b"PRC".to_vec() }));
}

#[test]
fn a_3dref_leads_to_the_stream_it_names() {
    let d = doc("[4 0 R]", &[annot("<< /Type /3DRef /3D 5 0 R >>"), stream("/Type /3D /Subtype /PRC", b"PRC")]);
    assert_eq!(model_3d(&d, 0, 0).map(|m| m.data), Ok(b"PRC".to_vec()));
}

#[test]
fn a_3dref_and_its_format_may_be_named_through_references() {
    let d = doc("[4 0 R]", &[annot("<< /Type 6 0 R /3D 5 0 R >>"), stream("/Type /3D /Subtype 7 0 R", b"PRC"), b"/3DRef".to_vec(), b"/PRC".to_vec()]);
    assert_eq!(model_3d(&d, 0, 0), Ok(Model3d { kind: Model3dKind::Prc, data: b"PRC".to_vec() }));
}

#[test]
fn a_u3d_stream_is_read_and_says_so() {
    let d = doc("[4 0 R]", &[annot("5 0 R"), stream("/Type /3D /Subtype /U3D", b"U3D")]);
    assert_eq!(model_3d(&d, 0, 0).map(|m| m.kind), Ok(Model3dKind::U3d));
}

#[test]
fn a_3d_annotation_without_a_stream_is_invalid() {
    let d = doc("[<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] >>]", &[]);
    assert!(matches!(model_3d(&d, 0, 0), Err(AnnotError::Invalid(m)) if m.contains("no 3D stream")));
}

#[test]
fn an_unknown_format_is_invalid() {
    let d = doc("[4 0 R]", &[annot("5 0 R"), stream("/Type /3D /Subtype /STL", b"x")]);
    assert!(matches!(model_3d(&d, 0, 0), Err(AnnotError::Invalid(m)) if m.contains("unknown format (STL)")));
}

#[test]
fn a_3dref_is_followed_once_and_only_to_a_stream() {
    // A reference naming another reference, or one that names itself, is damage: no stream.
    let d = doc("[4 0 R]", &[annot("5 0 R"), b"<< /Type /3DRef /3D 6 0 R >>".to_vec(), b"<< /Type /3DRef /3D 5 0 R >>".to_vec()]);
    assert!(matches!(model_3d(&d, 0, 0), Err(AnnotError::Invalid(m)) if m.contains("no 3D stream")));
    // The stream is under `/3D`; a `/3DD` inside the reference is not the standard's key.
    let d = doc("[4 0 R]", &[annot("<< /Type /3DRef /3DD 5 0 R >>"), stream("/Type /3D /Subtype /PRC", b"PRC")]);
    assert!(matches!(model_3d(&d, 0, 0), Err(AnnotError::Invalid(m)) if m.contains("no 3D stream")));
}

#[test]
fn another_annotation_is_not_a_3d_one() {
    let d = doc("[<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >> 4 0 R]", &[annot("5 0 R"), stream("/Subtype /PRC", b"PRC")]);
    assert!(matches!(model_3d(&d, 0, 0), Err(AnnotError::Invalid(m)) if m.contains("not a 3D annotation")));
    assert_eq!(model_3d(&d, 0, 2), Err(AnnotError::NoSuchAnnotation { page: 0, index: 2 }));
    assert_eq!(model_3d_annotations(&d, 0), Ok(vec![1]));
    assert_eq!(model_3d_annotations(&d, 1), Err(AnnotError::NoSuchPage(1)));
}

#[test]
fn shown_positions_follow_the_inspectors_rules() {
    // A 3D annotation whose `/Subtype` is a reference, one listed twice, a hidden one, and a
    // square: the first is listed, the repeat counted once, where it is first listed.
    let d = doc(
        "[6 0 R 4 0 R 7 0 R 4 0 R 8 0 R]",
        &[
            b"<< /Type /Annot /Subtype 5 0 R /Rect [0 0 1 1] >>".to_vec(),
            b"/3D".to_vec(),
            b"<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>".to_vec(),
            b"<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] /F 2 >>".to_vec(),
            b"<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] >>".to_vec(),
        ],
    );
    assert_eq!(positions(&d), vec![(0, 1), (0, 4)]);
    assert_eq!(model_3d_annotations(&d, 0), Ok(vec![1, 2, 3, 4]));
}

#[test]
fn a_type_other_than_annot_is_not_a_3d_annotation_as_in_the_inspector() {
    // A `/Type /Font` with a 3D subtype is skipped; a null or dangling `/Type` is absent.
    let d = doc(
        "[<< /Type /Font /Subtype /3D /Rect [0 0 1 1] >> << /Type null /Subtype /3D /Rect [0 0 1 1] >> << /Type 99 0 R /Subtype /3D /Rect [0 0 1 1] >> << /Subtype /3D /Rect [0 0 1 1] >>]",
        &[],
    );
    assert_eq!(model_3d_annotations(&d, 0), Ok(vec![1, 2, 3]));
    assert_eq!(positions(&d), vec![(0, 1), (0, 2), (0, 3)]);
}

#[test]
fn an_annots_array_two_pages_share_is_counted_on_the_first() {
    let d = file(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 612 792] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots 6 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots 6 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots [7 0 R << /Type /Annot /Subtype /3D /Rect [0 0 1 1] >>] >>".to_vec(),
        b"[<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] >>]".to_vec(),
        b"<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] >>".to_vec(),
    ]);
    assert_eq!(positions(&d), vec![(0, 0), (2, 0), (2, 1)]);
}

#[test]
fn an_annots_array_reached_through_another_reference_is_still_shared() {
    // Page 2's /Annots is 7 0 R, a reference to 6 0 R: the same array, counted on page 1 only.
    let d = file(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots 6 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots 7 0 R >>".to_vec(),
        b"<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>".to_vec(),
        b"[<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] >>]".to_vec(),
        b"6 0 R".to_vec(),
    ]);
    assert_eq!(positions(&d), vec![(0, 0)]);
}

/// The `(page, position)` of each shown 3D annotation, without its rectangle.
fn positions(d: &Document) -> Vec<(usize, usize)> {
    shown_model_3d_positions(d).expect("lists").into_iter().map(|s| (s.page, s.index)).collect()
}

#[test]
fn shown_models_carry_their_rect_and_a_reference_chain_is_one_model() {
    // 4 0 R is listed directly and through 5 0 R, a reference to it: one model, counted where first
    // listed. Its /Rect is normalized; one without four numbers has none.
    let d = doc(
        "[4 0 R 5 0 R << /Type /Annot /Subtype /3D /Rect [0 0 1] >>]",
        &[b"<< /Type /Annot /Subtype /3D /Rect [30 40 10 20] >>".to_vec(), b"4 0 R".to_vec()],
    );
    let shown = shown_model_3d_positions(&d).expect("lists");
    assert_eq!(shown, [Shown3d { page: 0, index: 0, rect: Some([10.0, 20.0, 30.0, 40.0]) }, Shown3d { page: 0, index: 2, rect: None }]);
}

#[test]
fn at_most_1024_shown_3d_annotations_are_listed() {
    let one = "<< /Type /Annot /Subtype /3D /Rect [0 0 1 1] >> ";
    let d = doc(&format!("[{}]", one.repeat(MAX_SHOWN_3D + 1)), &[]);
    let shown = shown_model_3d_positions(&d).expect("lists");
    assert_eq!(shown.len(), MAX_SHOWN_3D);
    assert_eq!(shown.last(), Some(&Shown3d { page: 0, index: MAX_SHOWN_3D - 1, rect: Some([0.0, 0.0, 1.0, 1.0]) }));
}
