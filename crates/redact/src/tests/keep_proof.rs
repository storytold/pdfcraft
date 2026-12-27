// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

//! The proof of a kept area looks at every point of every path, painted or not.

use super::*;

const AREA: [f64; 4] = [20.0, 20.0, 200.0, 280.0];

/// The proof of `AREA` kept from a page, once its content is replaced by `content`.
fn proof_of(content: &str) -> Proof {
    let mut doc = one_page(b"0 g 30 30 40 40 re f", "", vec![]);
    let (_, snapshot) = keep_only(&mut doc, 0, AREA).unwrap();
    let page = pdfcraft_model::page_at(&doc, 0).unwrap();
    let new = doc.add(Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Ref(new))).unwrap();
    snapshot.prove(&doc, None, &ProofOptions::default())
}

#[test]
fn a_point_outside_is_found_in_a_path_whatever_becomes_of_it() {
    for (what, content) in [
        ("a path that paints nothing", "0 g 30 30 m 233.5 100 l n"),
        ("a lone move before a clip", "q 233.5 100 m 30 30 40 40 re W n Q"),
        ("a lone move before a fill", "0 g 233.5 100 m 30 30 40 40 re f"),
        ("a fill with no area", "0 g 30 30 m 233.5 100 l f"),
        ("a line", "0 G 30 30 m 233.5 30 l S"),
    ] {
        assert!(!proof_of(content).passed(), "{what} was not found");
    }
    let inside = proof_of("0 g 30 30 m 90 90 l n 30 30 40 40 re f q 30 30 m W n Q");
    assert!(inside.passed(), "paths inside are not findings: {:?}", inside.failures);
}

#[test]
fn a_path_left_unpainted_at_the_end_of_the_content_is_still_found() {
    for (what, content) in [
        ("at the end of the stream", "30 30 40 40 re f 333.5 377.25 m 350 390 l"),
        ("before a text operator", "30 30 40 40 re f 333.5 377.25 m 350 390 l BT ET"),
    ] {
        assert!(!proof_of(content).passed(), "{what}: the point outside was not found");
    }
    assert!(proof_of("30 30 40 40 re f 30 30 m 90 90 l").passed(), "an unfinished path inside is no finding");
}

#[test]
fn an_unpainted_path_outside_the_area_does_not_stay_in_the_saved_page() {
    let mut doc = one_page(b"30 30 40 40 re f 333.5 377.25 m 350 390 l", "", vec![]);
    let (_, snapshot) = keep_only(&mut doc, 0, AREA).unwrap();
    let saved = content(&doc, 0);
    assert!(!saved.contains("333.5") && saved.contains("30 30 40 40 re"), "{saved}");
    assert!(snapshot.prove(&doc, None, &ProofOptions::default()).passed());
    // Met before a text operator, the open path is refused, not written.
    let mut doc = one_page(b"30 30 40 40 re f 333.5 377.25 m 350 390 l BT ET", "", vec![]);
    assert!(keep_only(&mut doc, 0, AREA).is_err());
}
