//! Inserted and combined pages bring their own scripts and launch actions along; the copy counts
//! them, so it can say so (#9785).

use super::*;

fn js(marker: &str) -> String {
    format!("<< /S /JavaScript /JS (console.println\\('{marker}'\\);) >>")
}

/// The page of #9785: a page-open script, a JavaScript link, a Launch link and a square comment
/// with a page-visible script.
fn scripted() -> Document {
    scripted_with("", "", &[])
}

/// [`scripted`] with `square` added to the square comment's dictionary, `annots` to the page's
/// annotations, and `objs` after the others (from 8 on).
fn scripted_with(square: &str, annots: &str, objs: &[String]) -> Document {
    let mut b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /AA << /O {} >> /Annots [5 0 R 6 0 R 7 0 R {annots}] >>",
            js("PAGE")
        ),
        body("S1"),
        format!("<< /Type /Annot /Subtype /Link /Rect [72 650 300 680] /Border [0 0 0] /A {} >>", js("LINK")),
        "<< /Type /Annot /Subtype /Link /Rect [72 600 300 630] /Border [0 0 0] /A << /S /Launch /F (LAUNCH.exe) >> >>".into(),
        format!("<< /Type /Annot /Subtype /Square /Rect [350 600 450 680] /NM (sq) /AA << /PV {} >> {square} >>", js("PV")),
    ];
    b.extend(objs.iter().cloned());
    open(build(&b, "/Root 1 0 R"))
}

/// One page whose annotations are `annots`, with `objs` after it (from 4 on).
fn page_with(annots: &str, objs: &[&str]) -> Document {
    let mut b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{annots}] >>"),
    ];
    b.extend(objs.iter().map(|o| o.to_string()));
    open(build(&b, "/Root 1 0 R"))
}

/// What inserting every page of `src` into a fresh document counted.
fn carried_by(src: &Document) -> CarriedActions {
    let mut dst = doc_b();
    insert_file_pages(&mut dst, src, "src", &[0], 1, FieldConflicts::Rename).unwrap().actions_carried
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
/// Launch action chained after a link's script count for their file, and a plain file's entry is
/// empty (one entry per source, in order).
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
    let [(plain, nothing), (title, carried)] = out.actions_carried.as_slice() else { panic!("one entry per source: {:?}", out.actions_carried) };
    assert_eq!((plain.as_str(), nothing.is_empty()), ("Plain", true));
    assert_eq!(title, "Form");
    assert_eq!((carried.javascript, carried.launch), (2, 1), "{carried:?}");
}

/// A comment's pop-up names the comment as its parent: that is no field above a widget, so the
/// comment's script still counts once.
#[test]
fn a_comments_pop_up_does_not_count_its_script_again() {
    let popup = "<< /Type /Annot /Subtype /Popup /Parent 7 0 R /Rect [450 600 550 680] >>".to_string();
    let carried = carried_by(&scripted_with("/Popup 8 0 R", "8 0 R", &[popup]));
    assert_eq!((carried.javascript, carried.launch), (3, 1), "{carried:?}");
}

/// A Rendition action that carries a script (`/JS`) runs it: it counts as JavaScript. One that
/// only plays media does not count.
#[test]
fn a_rendition_script_counts_as_javascript() {
    let carried = carried_by(&page_with(
        "4 0 R 5 0 R",
        &[
            "<< /Type /Annot /Subtype /Screen /Rect [10 10 100 100] /A << /S /Rendition /OP 0 /JS (play;) >> >>",
            "<< /Type /Annot /Subtype /Screen /Rect [10 110 100 200] /A << /S /Rendition /OP 0 >> >>",
        ],
    ));
    assert_eq!(carried.javascript, 1, "{carried:?}");
    assert_eq!(carried.total(), 1, "{carried:?}");
}

/// A chain that starts with a GoTo goes on to the actions after it: a comment's GoTo trigger
/// followed by a script counts the script. A link's GoTo is rewritten for the copy without what
/// followed it, so its chained script does not come along and is not counted.
#[test]
fn a_script_chained_after_a_goto_counts_when_the_copy_keeps_it() {
    let carried = carried_by(&page_with(
        "4 0 R 5 0 R",
        &[
            "<< /Type /Annot /Subtype /Square /Rect [10 10 100 100] /AA << /PO << /S /GoTo /D [3 0 R /Fit] /Next << /S /JavaScript /JS (kept;) >> >> >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [10 110 100 200] /A << /S /GoTo /D [3 0 R /Fit] /Next << /S /JavaScript /JS (dropped;) >> >> >>",
        ],
    ));
    assert_eq!(carried.javascript, 1, "{carried:?}");
}

/// Insert Pages counts a field's script above a widget the pages bring, as Combine does.
#[test]
fn inserted_pages_count_the_scripts_of_the_fields_above_their_widgets() {
    let b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R] >>".into(),
        format!("<< /FT /Tx /T (total) /Kids [5 0 R] /AA << /K {} /F {} >> >>", js("KEY"), js("FORMAT")),
        "<< /Type /Annot /Subtype /Widget /Rect [10 10 100 30] /Parent 4 0 R >>".into(),
    ];
    let carried = carried_by(&open(build(&b, "/Root 1 0 R")));
    assert_eq!(carried.javascript, 2, "{carried:?}");
}

/// An annotation listed through an object that holds only a reference to it still counts its
/// actions.
#[test]
fn an_annotation_reached_through_an_alias_counts_its_actions() {
    let carried = carried_by(&page_with(
        "4 0 R",
        &["5 0 R", "<< /Type /Annot /Subtype /Square /Rect [10 10 100 100] /AA << /PV << /S /JavaScript /JS (1;) >> >> >>"],
    ));
    assert_eq!(carried.javascript, 1, "{carried:?}");
}

/// One action stored once counts once, whether a trigger names it or names an object that holds
/// only a reference to it.
#[test]
fn an_action_reached_directly_and_through_an_alias_counts_once() {
    let carried = carried_by(&page_with(
        "4 0 R",
        &["<< /Type /Annot /Subtype /Square /Rect [10 10 100 100] /AA << /PV 5 0 R /PO 6 0 R >> >>", "6 0 R", "<< /S /JavaScript /JS (1;) >>"],
    ));
    assert_eq!(carried.javascript, 1, "{carried:?}");
}

/// An action whose type is given by reference is counted by the type it names.
#[test]
fn an_action_type_given_by_reference_counts() {
    let carried =
        carried_by(&page_with("4 0 R", &["<< /Type /Annot /Subtype /Link /Rect [10 10 100 100] /A << /S 5 0 R /F (run.exe) >> >>", "/Launch"]));
    assert_eq!(carried.launch, 1, "{carried:?}");
}

/// A widget whose type is given by reference is still a widget: its field's script counts.
#[test]
fn a_widget_typed_by_reference_counts_its_fields_scripts() {
    let b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R] >>".into(),
        format!("<< /FT /Tx /T (total) /Kids [5 0 R] /AA << /K {} >> >>", js("KEY")),
        "<< /Type /Annot /Subtype 6 0 R /Rect [10 10 100 30] /Parent 4 0 R >>".into(),
        "/Widget".into(),
    ];
    let carried = carried_by(&open(build(&b, "/Root 1 0 R")));
    assert_eq!(carried.javascript, 1, "{carried:?}");
}

/// An annotation listed both directly and through an object that holds only a reference to it is
/// one annotation: its inline script counts once.
#[test]
fn an_annotation_listed_directly_and_through_an_alias_counts_once() {
    let carried = carried_by(&page_with(
        "4 0 R 5 0 R",
        &["5 0 R", "<< /Type /Annot /Subtype /Square /Rect [10 10 100 100] /AA << /PV << /S /JavaScript /JS (1;) >> >> >>"],
    ));
    assert_eq!(carried.javascript, 1, "{carried:?}");
}

/// An additional-actions dictionary stored once and shared by two annotations holds its inline
/// script once: it counts once. Two annotations with dictionaries of their own count twice.
#[test]
fn a_shared_additional_actions_dictionary_counts_its_inline_script_once() {
    let carried = carried_by(&page_with(
        "4 0 R 5 0 R",
        &[
            "<< /Type /Annot /Subtype /Square /Rect [10 10 100 100] /AA 6 0 R >>",
            "<< /Type /Annot /Subtype /Square /Rect [10 110 100 200] /AA 6 0 R >>",
            "<< /PV << /S /JavaScript /JS (1;) >> >>",
        ],
    ));
    assert_eq!(carried.javascript, 1, "{carried:?}");

    let own = "<< /Type /Annot /Subtype /Square /Rect [10 10 100 100] /AA << /PV << /S /JavaScript /JS (1;) >> >> >>";
    let carried = carried_by(&page_with("4 0 R 5 0 R", &[own, own]));
    assert_eq!(carried.javascript, 2, "{carried:?}");
}
