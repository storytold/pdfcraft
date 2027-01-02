use super::{
    sweep::{add_needle, bytes_counts, bytes_hits},
    util::Ctx,
};
use std::collections::HashSet;

#[test]
fn a_thousand_needles_share_one_multimegabyte_scan() {
    let mut needles = Vec::new();
    for i in 0..1000 {
        add_needle(&mut needles, false, format!("SECRET_{i:04}"), None);
    }
    let hay = vec![b'z'; 8 << 20];
    assert_eq!(bytes_hits(&needles, &hay, 6, &Ctx::new(HashSet::new())), Some(Vec::new()));
    assert_eq!(bytes_counts(&needles, &hay, 6, &Ctx::new(HashSet::new())), Some(Vec::new()));
}

#[test]
fn overlapping_encodings_count_one_occurrence() {
    let mut needles = Vec::new();
    add_needle(&mut needles, false, "SECRET42".into(), None);
    let text: Vec<u8> = "SECRET42".encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut hay = vec![0xfe, 0xff];
    hay.extend(text);
    assert_eq!(bytes_counts(&needles, &hay, 6, &Ctx::new(HashSet::new())), Some(vec![(0, 1)]));
}

#[test]
fn match_count_exhaustion_is_incomplete_not_a_truncated_pass() {
    let mut needles = Vec::new();
    add_needle(&mut needles, true, "SECRET42".into(), None);
    let hay = b"SECRET42 ".repeat((1 << 16) + 1);
    assert!(bytes_counts(&needles, &hay, 6, &Ctx::new(HashSet::new())).is_none());
}

#[test]
fn many_small_objects_can_be_swept_with_the_same_matchers() {
    use super::{
        Surface, Verdict,
        limits::MAX_WORK,
        sweep::{Acc, sweep_doc},
    };
    use crate::tests_verify::{open, pdf_bytes};

    let mut needles = Vec::new();
    for i in 0..40 {
        add_needle(&mut needles, false, format!("REMOVED_{i:04}"), None);
    }
    let mut objects = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec()];
    objects.extend((0..100).map(|_| b"<< /S /Span /ActualText (Ordinary) >>".to_vec()));
    for has_survivor in [false, true] {
        let mut objects = objects.clone();
        if has_survivor {
            objects.push(b"<< /S /Span /ActualText (REMOVED_0039) >>".to_vec());
        }
        let bytes = pdf_bytes(objects, "");
        let doc = open(bytes.clone());
        let mut acc = Acc::new(Ctx::new(HashSet::new()), &needles);
        // Plenty for the patterns once and all these small inputs, but too little to
        // construct the same matchers for each name and string.
        acc.ctx.work.set(MAX_WORK - 200_000);
        sweep_doc(&doc, &bytes, 0, "", &mut acc);
        let objects = acc.finish().into_iter().find(|r| r.surface == Surface::ObjectStrings).unwrap();
        assert!(objects.problems.is_empty(), "{:?}", objects.problems);
        assert_eq!(objects.verdict, if has_survivor { Verdict::Survivor } else { Verdict::Clean });
    }
}
