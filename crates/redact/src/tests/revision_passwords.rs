// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Password-field values that an earlier saved revision still stores: found by field name and
//! revision, never by value, and a file that cannot be read in full is disclosed, not guessed at.

use super::*;
use crate::revision_passwords::{MAX_REVISIONS, StoredPasswordValue, scan_stored_password_values};

/// A one-page form with a password text field named `pin`, `/V` set to `value` when given.
/// Returns the file and where its xref starts.
fn base(value: Option<&str>, flags: u32) -> (Vec<u8>, usize) {
    let v = value.map_or(String::new(), |v| format!(" /V ({v})"));
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>".to_owned(),
        format!("<< /Type /Annot /Subtype /Widget /FT /Tx /Ff {flags} /T (pin) /Rect [10 10 100 30] /P 3 0 R{v} >>"),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref_at = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for off in offs {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    (out, xref_at)
}

const PASSWORD: u32 = 8192;

/// `base` with an incremental update that redefines the field with `/V` = `value`.
fn with_update(value: Option<&str>) -> Vec<u8> {
    let (mut file, prev) = base(Some("hunter2"), PASSWORD);
    let v = value.map_or(String::new(), |v| format!(" /V ({v})"));
    let off = file.len();
    file.extend_from_slice(
        format!("4 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Tx /Ff {PASSWORD} /T (pin) /Rect [10 10 100 30] /P 3 0 R{v} >>\nendobj\n").as_bytes(),
    );
    let xref_at = file.len();
    file.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \n4 1\n{off:010} 00000 n \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {prev} >>\nstartxref\n{xref_at}\n%%EOF\n"
        )
        .as_bytes(),
    );
    file
}

fn open(bytes: &[u8]) -> Option<Document> {
    Document::open_with_password(Arc::new(bytes.to_vec()), None).ok()
}

fn scan(bytes: &[u8]) -> crate::revision_passwords::PasswordValueScan {
    let ends = open(bytes).map(|d| d.revision_ends()).filter(|e| !e.is_empty()).unwrap_or_else(|| vec![bytes.len()]);
    scan_stored_password_values(bytes, &ends, open)
}

#[test]
fn a_value_an_earlier_revision_stores_is_found_after_a_later_one_withholds_it() {
    let found = scan(&with_update(None));
    assert_eq!(found.revisions, 2);
    assert_eq!(found.unreadable_revisions, 0);
    assert_eq!(found.stored, vec![StoredPasswordValue { field: "pin".into(), revision: 0 }]);
    assert_eq!((found.in_superseded().count(), found.in_latest().count()), (1, 0));
}

#[test]
fn a_value_in_the_revision_a_reader_opens_is_reported_as_latest() {
    let found = scan(&base(Some("hunter2"), PASSWORD).0);
    assert_eq!(found.revisions, 1);
    assert_eq!((found.in_latest().count(), found.in_superseded().count()), (1, 0));
}

#[test]
fn a_file_that_never_stored_a_value_reports_nothing() {
    assert!(scan(&base(None, PASSWORD).0).stored.is_empty());
    assert!(scan(&base(Some(""), PASSWORD).0).stored.is_empty(), "an empty /V holds nothing");
}

#[test]
fn a_plain_text_field_is_not_a_password_field() {
    assert!(scan(&base(Some("hunter2"), 0).0).stored.is_empty());
}

#[test]
fn a_revision_that_does_not_open_is_counted_not_guessed() {
    let file = with_update(None);
    let ends = open(&file).unwrap_or_else(unreachable_fixture).revision_ends();
    let mut calls = 0;
    let found = scan_stored_password_values(&file, &ends, |b| {
        calls += 1;
        if calls == 1 { None } else { open(b) }
    });
    assert_eq!((found.revisions, found.unreadable_revisions), (2, 1));
    assert!(found.stored.is_empty(), "the unopened revision's fields are unknown, not assumed");
    // An end past the file's own length is counted too.
    let past = scan_stored_password_values(&file, &[file.len() + 10], open);
    assert_eq!((past.revisions, past.unreadable_revisions), (1, 1));
}

fn unreachable_fixture() -> Document {
    open(&base(None, 0).0).expect("the fixture opens")
}

#[test]
fn an_absurd_count_of_revisions_is_bounded_and_disclosed() {
    let file = with_update(None);
    let ends = vec![file.len(); MAX_REVISIONS * 4];
    let mut opened = 0;
    let found = scan_stored_password_values(&file, &ends, |b| {
        opened += 1;
        open(b)
    });
    assert_eq!(found.revisions, MAX_REVISIONS * 4);
    assert!(opened <= MAX_REVISIONS, "opened {opened}");
    assert!(found.unreadable_revisions >= MAX_REVISIONS * 3);
}

#[test]
fn hostile_input_never_panics() {
    const CYCLIC: &[u8] = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [3 0 R] >> >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [2 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /FT /Tx /Ff 8192 /T (p) /V (x) /Kids [3 0 R] /Parent 3 0 R >>\nendobj\ntrailer\n<< /Root 1 0 R /Size 4 >>\nstartxref\n0\n%%EOF\n";
    for n in 0..CYCLIC.len() {
        let cut = CYCLIC.get(..n).unwrap_or(&[]);
        assert!(scan(cut).revisions >= 1);
    }
    assert!(scan(CYCLIC).revisions >= 1);
    assert_eq!(scan(b"").revisions, 1);
    let noise: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    let _ = scan(&noise);
    // No ends at all: nothing to open, nothing found.
    assert_eq!(scan_stored_password_values(CYCLIC, &[], open), Default::default());
}

/// A one-revision file made of `objs` (object 1 is the catalog).
fn assemble(objs: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref_at = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offs {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn a_password_value_of_off_is_still_a_stored_value() {
    let found = scan(&base(Some("Off"), PASSWORD).0);
    assert_eq!(found.stored, vec![StoredPasswordValue { field: "pin".into(), revision: 0 }]);
}

#[test]
fn a_value_of_off_inherited_from_the_parent_field_is_still_a_stored_value() {
    let bytes = assemble(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] >>".into(),
        "<< /T (form) /FT /Tx /Ff 8192 /V (Off) /Kids [5 0 R] >>".into(),
        "<< /Type /Annot /Subtype /Widget /T (pin) /Parent 4 0 R /Rect [10 10 100 30] /P 3 0 R >>".into(),
    ]);
    let found = scan(&bytes);
    assert_eq!(found.stored, vec![StoredPasswordValue { field: "form.pin".into(), revision: 0 }]);
}

#[test]
fn a_form_nested_deeper_than_the_reader_walks_counts_its_revision_as_unreadable() {
    const DEPTH: usize = 70;
    // Fields 4.. nest one inside the next; the last is a password field storing a value.
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".into(),
    ];
    for i in 0..DEPTH {
        let me = 4 + i;
        let parent = if i == 0 { String::new() } else { format!(" /Parent {} 0 R", me - 1) };
        objs.push(if i + 1 == DEPTH {
            format!("<< /T (f{i}) /FT /Tx /Ff {PASSWORD} /V (hunter2){parent} >>")
        } else {
            format!("<< /T (f{i}) /Kids [{} 0 R]{parent} >>", me + 1)
        });
    }
    let found = scan(&assemble(&objs));
    assert_eq!(found.unreadable_revisions, 1, "fields past the walk's depth were never read");
    assert!(found.stored.is_empty(), "the deep field is not reported as read");
}

/// One page, no widgets on it, and the form: `fields` is the `/Fields` value and `rest` the objects
/// from 4 on.
fn form_with(fields: &str, rest: &[&str]) -> Vec<u8> {
    let mut objs: Vec<String> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields {fields} >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".into(),
    ];
    objs.extend(rest.iter().map(|o| (*o).to_owned()));
    assemble(&objs)
}

const PIN: &str = "/T (pin) /FT /Tx /Ff 8192";
/// An object the reader cannot parse.
const BROKEN: &str = "<< /Odd ) >>";

#[test]
fn a_form_object_that_will_not_load_counts_its_revision_as_unreadable() {
    // `/Fields` itself, a field in it, and a field's `/Kids` entry.
    for (case, bytes) in
        [form_with("4 0 R", &[BROKEN]), form_with("[4 0 R]", &[BROKEN]), form_with("[4 0 R]", &["<< /T (form) /Kids [5 0 R] >>", BROKEN])]
            .into_iter()
            .enumerate()
    {
        let found = scan(&bytes);
        assert_eq!(found.unreadable_revisions, 1, "case {case}: {found:?}");
        assert!(found.stored.is_empty());
    }
}

#[test]
fn a_reference_to_nothing_is_no_field_not_an_unreadable_one() {
    let found = scan(&form_with("[9 0 R]", &[]));
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 0), "{found:?}");
}

#[test]
fn a_value_that_holds_no_text_is_not_a_stored_password() {
    for v in ["<FEFF>", "()", "<>"] {
        let bytes = form_with("[4 0 R]", &[&format!("<< {PIN} /V {v} >>")]);
        let found = scan(&bytes);
        assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 0), "/V {v}: {found:?}");
    }
    let empty_stream = form_with("[4 0 R]", &[&format!("<< {PIN} /V 5 0 R >>"), "<< /Length 0 >>\nstream\n\nendstream"]);
    let found = scan(&empty_stream);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 0), "{found:?}");
    let full_stream = form_with("[4 0 R]", &[&format!("<< {PIN} /V 5 0 R >>"), "<< /Length 7 >>\nstream\nhunter2\nendstream"]);
    assert_eq!(scan(&full_stream).stored.len(), 1);
}

#[test]
fn a_stored_value_that_will_not_decode_counts_its_revision_as_unreadable() {
    let undecodable = form_with("[4 0 R]", &[&format!("<< {PIN} /V 5 0 R >>"), "<< /Length 7 /Filter /FlateDecode >>\nstream\nhunter2\nendstream"]);
    let found = scan(&undecodable);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (1, 0), "{found:?}");
    let value_broken = form_with("[4 0 R]", &[&format!("<< {PIN} /V 5 0 R >>"), BROKEN]);
    let found = scan(&value_broken);
    assert_eq!(found.unreadable_revisions, 1, "{found:?}");
}

#[test]
fn a_value_inherited_down_the_kids_is_found_though_the_kid_names_no_parent() {
    // The kid is listed under `form` and has a `/T` of its own, but no `/Parent`: the form reader
    // still reads it as form's kid, inheriting form's `/V` of `Off`.
    let bytes =
        form_with("[4 0 R]", &["<< /T (form) /FT /Tx /Ff 8192 /V (Off) /Kids [5 0 R] >>", "<< /T (pin) /Rect [10 10 100 30] /Subtype /Widget >>"]);
    let found = scan(&bytes);
    assert_eq!(found.unreadable_revisions, 0, "{found:?}");
    assert_eq!(found.stored.len(), 1, "{found:?}");
    // And a `/Parent` that names another dictionary with no `/V` changes nothing.
    let other = form_with(
        "[4 0 R]",
        &["<< /T (form) /FT /Tx /Ff 8192 /V (Off) /Kids [5 0 R] >>", "<< /T (pin) /Parent 6 0 R /Subtype /Widget >>", "<< /T (elsewhere) >>"],
    );
    assert_eq!(scan(&other).stored.len(), 1);
}

#[test]
fn an_array_or_name_value_is_read_not_waved_through() {
    let field = |v: &str, extra: &[&str]| {
        let mut rest: Vec<String> = vec![format!("<< {PIN} /V {v} >>")];
        rest.extend(extra.iter().map(|e| (*e).to_owned()));
        let refs: Vec<&str> = rest.iter().map(String::as_str).collect();
        scan(&form_with("[4 0 R]", &refs))
    };
    let stream = "<< /Length 7 >>\nstream\nhunter2\nendstream";
    let found = field("[5 0 R]", &[stream]);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 1), "text in an array: {found:?}");
    let found = field("[5 0 R]", &[BROKEN]);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (1, 0), "unloadable element: {found:?}");
    let found = field("/Off", &[]);
    assert_eq!(found.stored.len(), 1, "a name is a value: {found:?}");
    let found = field("[]", &[]);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 0), "{found:?}");
    // A chain of references longer than the reader follows is not read.
    let chain: Vec<String> = (5..16).map(|n| format!("{} 0 R", n + 1)).collect();
    let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
    let found = field("5 0 R", &refs);
    assert_eq!(found.unreadable_revisions, 1, "reference chain: {found:?}");
}

#[test]
fn a_text_element_does_not_hide_an_unreadable_one_in_either_order() {
    for v in ["[(x) 5 0 R]", "[5 0 R (x)]"] {
        let found = scan(&form_with("[4 0 R]", &[&format!("<< {PIN} /V {v} >>"), BROKEN]));
        assert_eq!((found.unreadable_revisions, found.stored.len()), (1, 1), "/V {v}: {found:?}");
    }
}

/// A one-page file whose widget (object 4) is on the page and not in `/Fields`; `rest` is from 5 on.
fn adopted(widget: &str, rest: &[&str]) -> Vec<u8> {
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>".into(),
        format!("<< /Subtype /Widget /Rect [10 10 100 30] {widget} >>"),
    ];
    objs.extend(rest.iter().map(|o| (*o).to_owned()));
    assemble(&objs)
}

#[test]
fn an_adopted_widget_whose_parent_chain_will_not_load_counts_its_revision_as_unreadable() {
    let own = "/T (pin) /FT /Tx /Ff 8192 /V (x) /Parent 5 0 R";
    let far = adopted(own, &["<< /T (a) /Parent 6 0 R >>", BROKEN]);
    for (case, bytes) in [adopted(own, &[BROKEN]), far].into_iter().enumerate() {
        let found = scan(&bytes);
        assert_eq!(found.unreadable_revisions, 1, "case {case}: {found:?}");
    }
    // A parent the file doesn't hold is no field: the widget is a root, read in full.
    let found = scan(&adopted(own, &[]));
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 1), "{found:?}");
}

#[test]
fn a_nameless_listed_field_whose_parent_will_not_load_counts_its_revision_as_unreadable() {
    let bytes = form_with("[4 0 R]", &["<< /FT /Tx /Ff 8192 /V (x) /Parent 5 0 R >>", BROKEN]);
    let found = scan(&bytes);
    assert_eq!(found.unreadable_revisions, 1, "{found:?}");
}

#[test]
fn a_reference_with_the_wrong_generation_names_nothing_not_the_object_of_that_number() {
    // `/V 5 1 R` reads as null where object 5 is generation 0, as `Document::get` does.
    let text = form_with("[4 0 R]", &[&format!("<< {PIN} /V 5 1 R >>"), "(hunter2)"]);
    let found = scan(&text);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 0), "{found:?}");
    // And a slot that would not load, named with a generation it doesn't have, is not a failure.
    let broken = form_with("[4 0 R]", &[&format!("<< {PIN} /V 5 1 R >>"), BROKEN]);
    let found = scan(&broken);
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 0), "{found:?}");
    let fields = form_with("4 1 R", &[BROKEN]);
    assert_eq!(scan(&fields).unreadable_revisions, 0);
}

/// A page whose `/Annots` lists widget 4 and the form's `/Fields` `fields`; widget 4 is a password
/// field storing a value, `nameless` or named, and `above` ancestors (objects 5..) lead up from it.
fn parent_chain(fields: &str, nameless: bool, above: usize) -> Vec<u8> {
    let name = if nameless { "" } else { "/T (pin) " };
    let mut objs: Vec<String> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields {fields} >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>".into(),
        format!("<< /Subtype /Widget /FT /Tx /Ff {PASSWORD} {name}/V (hunter2) /Rect [0 0 9 9] /Parent 5 0 R >>"),
    ];
    for i in 0..above {
        let me = 5 + i;
        let up = if i + 1 == above { String::new() } else { format!(" /Parent {} 0 R", me + 1) };
        objs.push(format!("<< /T (a{i}) /Kids [{} 0 R]{up} >>", me - 1));
    }
    assemble(&objs)
}

#[test]
fn a_parent_walk_that_stops_at_its_depth_limit_counts_its_revision_as_unreadable() {
    // Adopted from the page, and reached as a nameless kid `/Fields` lists: the two callers.
    for (case, bytes) in [parent_chain("[]", false, 70), parent_chain("[4 0 R]", true, 70)].into_iter().enumerate() {
        let found = scan(&bytes);
        assert_eq!(found.unreadable_revisions, 1, "case {case}: {found:?}");
        // The adopted widget is not read without its top; a listed one is read on its own.
        assert_eq!(found.stored.len(), case, "case {case}: {found:?}");
    }
    // A short chain reaches its top and is read.
    let found = scan(&parent_chain("[]", false, 3));
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 1), "{found:?}");
}

#[test]
fn an_ancestor_the_field_walk_covered_at_the_depth_limit_ends_the_climb_cleanly() {
    // Object 68 is the 64th ancestor of widget 4; `/Fields` lists it, so its subtree was read.
    // Listing 69 instead would trip the field walk's own depth limit, a different signal.
    let found = scan(&parent_chain("[68 0 R]", false, 70));
    assert_eq!(found.unreadable_revisions, 0, "{found:?}");
}

#[test]
fn a_kids_array_that_will_not_load_at_any_hop_counts_its_revision_as_unreadable() {
    let form = "<< /T (form) /Kids 5 0 R >>";
    for (case, bytes) in [
        // The array itself would not load.
        form_with("[4 0 R]", &[form, BROKEN]),
        // The array is one reference on from `/Kids`, and that second object would not load.
        form_with("[4 0 R]", &[form, "6 0 R", BROKEN]),
        form_with("[4 0 R]", &[form, "6 0 R", "7 0 R", BROKEN]),
    ]
    .into_iter()
    .enumerate()
    {
        let found = scan(&bytes);
        assert_eq!(found.unreadable_revisions, 1, "case {case}: {found:?}");
        assert!(found.stored.is_empty(), "case {case}: {found:?}");
    }
    // The same chain, every object loading, is read.
    let found = scan(&form_with("[4 0 R]", &[form, "6 0 R", "[7 0 R]", &format!("<< {PIN} /V (hunter2) >>")]));
    assert_eq!((found.unreadable_revisions, found.stored.len()), (0, 1), "{found:?}");
}
