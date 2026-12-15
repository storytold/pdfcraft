//! Inserted and combined pages bring their own scripts and launch actions along; the copy counts
//! them, so it can say so (#9785).

use super::*;

fn js(marker: &str) -> String {
    format!("<< /S /JavaScript /JS (console.println\\('{marker}'\\);) >>")
}

/// The page of #9785: a page-open script, a JavaScript link, a Launch link and a square comment
/// with a page-visible script.
fn scripted() -> Document {
    let b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /AA << /O {} >> /Annots [5 0 R 6 0 R 7 0 R] >>", js("PAGE")),
        body("S1"),
        format!("<< /Type /Annot /Subtype /Link /Rect [72 650 300 680] /Border [0 0 0] /A {} >>", js("LINK")),
        "<< /Type /Annot /Subtype /Link /Rect [72 600 300 630] /Border [0 0 0] /A << /S /Launch /F (LAUNCH.exe) >> >>".into(),
        format!("<< /Type /Annot /Subtype /Square /Rect [350 600 450 680] /NM (sq) /AA << /PV {} >> >>", js("PV")),
    ];
    open(build(&b, "/Root 1 0 R"))
}

/// Inserting the scripted page counts its three scripts and its Launch link; a file whose pages
/// only link within themselves (a GoTo action, a destination) brings nothing counted.
#[test]
fn inserted_pages_count_the_scripts_and_launch_actions_they_bring() {
    let mut dst = doc_b();
    let out = insert_file_pages(&mut dst, &scripted(), "scripted", &[0], 1, FieldConflicts::Rename).unwrap();
    assert_eq!((out.actions_carried.javascript, out.actions_carried.launch), (3, 1), "{:?}", out.actions_carried);
    assert_eq!(out.actions_carried.total(), 4, "nothing else is counted: {:?}", out.actions_carried);

    let mut dst = doc_b();
    let plain = insert_file_pages(&mut dst, &doc_a(), "plain", &[0, 1, 2], 1, FieldConflicts::Rename).unwrap();
    assert!(plain.actions_carried.is_empty(), "{:?}", plain.actions_carried);
}

/// Combine says which source brought what: a field's keystroke script above a widget and the
/// Launch action chained after a link's script count for their file, and a plain file has no entry.
#[test]
fn combine_counts_carried_actions_per_source_through_fields_and_chains() {
    let b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(), // 1
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(), // 2
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [6 0 R 7 0 R] >>".into(), // 3
        body("F1"),                                                                 // 4
        format!("<< /FT /Tx /T (total) /Kids [6 0 R] /AA << /K {} >> >>", js("KEY")), // 5
        "<< /Type /Annot /Subtype /Widget /Rect [10 10 100 30] /Parent 5 0 R >>".into(), // 6
        "<< /Type /Annot /Subtype /Link /Rect [10 50 100 70] /A << /S /JavaScript /JS (1;) /Next [8 0 R] >> >>".into(), // 7
        "<< /S /Launch /F (run.exe) >>".into(),                                     // 8
    ];
    let form = open(build(&b, "/Root 1 0 R"));
    let out = combine_with(&[("Plain", &doc_a()), ("Form", &form)], FieldConflicts::Rename).unwrap();
    let [(title, carried)] = out.actions_carried.as_slice() else { panic!("one source carried actions: {:?}", out.actions_carried) };
    assert_eq!(title, "Form");
    assert_eq!((carried.javascript, carried.launch), (2, 1), "{carried:?}");
}
