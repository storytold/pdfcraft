//! Moving a polygon, a polyline or a drawing that carries the PDF 2.0 `/Path` entry (ISO 32000-2
//! §12.5.6.9 and §12.5.6.13): an array of arrays, each one point (two numbers) or one cubic Bézier
//! curve (six). A reader that knows `/Path` takes the outline from it and ignores `/Vertices` and
//! `/InkList`, so a move that leaves it behind moves the comment for old readers only.
//!
//! The files are written by hand: PdfCraft does not write `/Path` itself.

use crate::support;

use pdfcraft_annot::{AnnotError, Meta, move_annotation};
use pdfcraft_cos::{Dict, Document, Object};
use std::sync::Arc;

use support::bytes;
use support::fixture::{ALL_SAVES, Save, annot_entries, dict_of, nums, pdf, save_and_reopen};

/// A date as well as an id, so a move that goes through stamps `/M` and a refused one must not.
fn meta() -> Meta {
    Meta { date: Some("D:20261001120000Z".into()), id: "move".into() }
}

/// A one-page file whose `/Annots` lists the objects of `annots` in order (objects 4, 5, …),
/// followed by `others` (the objects after them).
fn page_with(annots: &[&str], others: &[&str]) -> Document {
    let listed: Vec<String> = (0..annots.len()).map(|i| format!("{} 0 R", 4 + i)).collect();
    let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{}] >>", listed.join(" "));
    let mut objs: Vec<&[u8]> =
        vec![b"<< /Type /Catalog /Pages 2 0 R /Version /2.0 >>", b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>", page.as_bytes()];
    objs.extend(annots.iter().chain(others).map(|o| o.as_bytes()));
    Document::open(Arc::new(pdf(&objs))).expect("the hand-written file opens")
}

/// The outline every fixture here starts from: a start point, a straight side, a curve and a last
/// straight side.
const OUTLINE: &str = "[[100 100] [300 100] [320 150 320 200 300 250] [100 250]]";

/// A comment of `subtype` with [`OUTLINE`] as `path`, the same corners in the entry PDF 1.x readers
/// use (`/Vertices`, or `/InkList` for a drawing), and a pop-up (object 5).
fn outlined(subtype: &str, path: &str, flags: &str) -> Document {
    let legacy = if subtype == "Ink" { "/InkList [[100 100 300 100 300 250 100 250]]" } else { "/Vertices [100 100 300 100 300 250 100 250]" };
    let annot = format!("<< /Type /Annot /Subtype /{subtype} /Rect [90 90 330 260] {flags} /Popup 5 0 R {legacy} /Path {path} >>");
    page_with(&[&annot, "<< /Type /Annot /Subtype /Popup /Parent 4 0 R /Rect [340 200 520 300] >>"], &[])
}

/// The dictionary of the `k`-th comment on the page.
fn annot(doc: &Document, k: usize) -> Dict {
    dict_of(doc, &annot_entries(doc, 0)[k]).expect("a dictionary")
}

/// The pop-up dictionary a comment names.
fn popup_of(doc: &Document, d: &Dict) -> Dict {
    doc.get(d.reference(b"Popup").expect("a /Popup reference")).as_dict().cloned().expect("a pop-up dictionary")
}

/// A `/Path` as its entries' numbers, following references at every level. `None` when it does not
/// read as an array of arrays of numbers.
fn path_of(doc: &Document, d: &Dict) -> Option<Vec<Vec<f64>>> {
    let path = doc.resolve(d.get(b"Path")?);
    path.as_array()?.iter().map(|entry| doc.resolve(entry).as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect()).collect()
}

/// A drawing's `/InkList` as one flat list of numbers.
fn ink_of(doc: &Document, d: &Dict) -> Option<Vec<f64>> {
    let list = doc.resolve(d.get(b"InkList")?);
    let strokes: Option<Vec<Vec<f64>>> =
        list.as_array()?.iter().map(|s| doc.resolve(s).as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect()).collect();
    Some(strokes?.concat())
}

/// `x y x y …` moved by `(dx, dy)`.
fn shifted(numbers: &[f64], dx: f64, dy: f64) -> Vec<f64> {
    numbers.iter().enumerate().map(|(i, v)| v + if i % 2 == 0 { dx } else { dy }).collect()
}

/// The same numbers, within what writing them to a file and reading them back may round.
fn assert_same(got: &[f64], want: &[f64], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: {got:?} against {want:?}");
    assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-3), "{what}: {got:?} against {want:?}");
}

/// Every point of the path moves with the comment, control points included, and each entry stays
/// the point or the curve it was. The entry old readers use moves by the same offset, so the two
/// still describe one outline, and so do `/Rect` and the pop-up. That holds in the document, in
/// what every kind of save writes, and in the bytes of the file.
#[test]
fn a_moved_polygon_polyline_or_drawing_takes_every_point_and_curve_of_its_path_along() {
    for subtype in ["Polygon", "PolyLine", "Ink"] {
        for (dx, dy) in [(12.5, 30.0), (-40.0, -7.25)] {
            let what = format!("{subtype} by ({dx}, {dy})");
            let mut doc = outlined(subtype, OUTLINE, "");
            let before = annot(&doc, 0);
            let path_before = path_of(&doc, &before).expect("the fixture's path reads");
            let legacy = |doc: &Document, d: &Dict| if subtype == "Ink" { ink_of(doc, d) } else { nums(doc, d, b"Vertices") };
            let legacy_before = legacy(&doc, &before).expect("the fixture's legacy entry reads");
            let rect_before = nums(&doc, &before, b"Rect").expect("a /Rect");
            let popup_before = nums(&doc, &popup_of(&doc, &before), b"Rect").expect("a pop-up /Rect");

            move_annotation(&mut doc, 0, 0, dx, dy, &meta()).unwrap_or_else(|e| panic!("{what}: {e:?}"));

            let check = |doc: &Document, stage: &str| {
                let d = annot(doc, 0);
                let path = path_of(doc, &d).unwrap_or_else(|| panic!("{what}, {stage}: the path no longer reads"));
                assert_eq!(path.len(), path_before.len(), "{what}, {stage}: as many entries");
                for (k, (now, was)) in path.iter().zip(&path_before).enumerate() {
                    assert_same(now, &shifted(was, dx, dy), &format!("{what}, {stage}: entry {k}"));
                }
                assert_same(&legacy(doc, &d).expect("the legacy entry reads"), &shifted(&legacy_before, dx, dy), &format!("{what}, {stage}: legacy"));
                assert_same(&nums(doc, &d, b"Rect").expect("a /Rect"), &shifted(&rect_before, dx, dy), &format!("{what}, {stage}: /Rect"));
                let popup = nums(doc, &popup_of(doc, &d), b"Rect").expect("a pop-up /Rect");
                assert_same(&popup, &shifted(&popup_before, dx, dy), &format!("{what}, {stage}: pop-up"));
            };
            check(&doc, "in memory");
            for save in ALL_SAVES {
                let (file, reopened) = save_and_reopen(&doc, save);
                check(&reopened, &format!("{save:?}"));
                // The bytes themselves, read without our parser. Object streams are compressed, and
                // an incremental save keeps the old object in front of the new one.
                if save != Save::FullStreams {
                    let written = bytes::numbers_of(&file, "Path");
                    let last = written.last().unwrap_or_else(|| panic!("{what}, {save:?}: no /Path in the file"));
                    assert_same(last, &shifted(&path_before.concat(), dx, dy), &format!("{what}, {save:?}: the bytes"));
                }
            }
        }
    }
}

/// A path may sit in objects of its own, at every level, and another comment may name the same
/// objects. Moving one comment gives it the moved outline, an entry listed twice moved once per
/// listing, and leaves the other comment where it was: in the document and after every save.
#[test]
fn a_path_in_shared_indirect_objects_moves_for_the_moved_comment_alone() {
    let polygon = "<< /Type /Annot /Subtype /Polygon /Rect [90 90 330 260] /Vertices [100 100 300 100 300 250] /Path 6 0 R >>";
    let mut doc = page_with(
        &[polygon, polygon],
        // The path, a start point, a point listed twice, and a number of the curve.
        &["[7 0 R 8 0 R [9 0 R 150 320 200 300 250] 8 0 R]", "[100 100]", "[300 100]", "320"],
    );
    let (moved_before, other_before) = (annot(&doc, 0), annot(&doc, 1));
    let path_before = path_of(&doc, &moved_before).expect("the shared path reads");
    assert_eq!(path_of(&doc, &other_before).as_ref(), Some(&path_before), "both comments start with one outline");
    let (dx, dy) = (25.0, -60.0);

    move_annotation(&mut doc, 0, 0, dx, dy, &meta()).expect("an indirect path moves");

    assert_eq!(annot(&doc, 1), other_before, "the other comment's dictionary is as it was");
    let check = |doc: &Document, stage: &str| {
        let path = path_of(doc, &annot(doc, 0)).unwrap_or_else(|| panic!("{stage}: the moved path no longer reads"));
        assert_eq!(path.len(), path_before.len(), "{stage}: as many entries");
        for (k, (now, was)) in path.iter().zip(&path_before).enumerate() {
            assert_same(now, &shifted(was, dx, dy), &format!("{stage}: entry {k}"));
        }
        let other = path_of(doc, &annot(doc, 1)).unwrap_or_else(|| panic!("{stage}: the other path no longer reads"));
        assert_eq!(other, path_before, "{stage}: the comment that was not moved keeps its outline");
    };
    check(&doc, "in memory");
    for save in ALL_SAVES {
        check(&save_and_reopen(&doc, save).1, &format!("{save:?}"));
    }
}

/// A path that does not read as points and curves, has a coordinate that is not a finite number,
/// or belongs to a locked comment refuses the move, and nothing of the comment or its pop-up
/// changes: not the entries read before the broken one, not `/Rect`, not the date. Each broken
/// entry here follows a sound one.
#[test]
fn a_path_that_cannot_be_moved_whole_refuses_the_move_and_changes_nothing() {
    let written = [
        ("not an array", "/Outline", ""),
        ("numbers that are not in entries", "[100 100 300 100]", ""),
        ("an entry of four numbers", "[[100 100] [300 100 300 250]]", ""),
        ("a name among the numbers", "[[100 100] [300 /top]]", ""),
        ("the path is a reference to no object", "99 0 R", ""),
        ("an entry is a reference to no object", "[[100 100] 99 0 R]", ""),
        ("a number is a reference to no object", "[[100 100] [300 99 0 R]]", ""),
        ("a locked comment", OUTLINE, "/F 128"),
    ];
    let mut cases: Vec<(&str, Document)> = written.into_iter().map(|(what, path, flags)| (what, outlined("Polygon", path, flags))).collect();
    // A file cannot spell these numbers; a document built in memory can hold them.
    for (what, value) in [("a coordinate that is not a number", f64::NAN), ("an infinite coordinate", f64::INFINITY)] {
        let mut doc = outlined("Polygon", OUTLINE, "");
        let r = annot_entries(&doc, 0)[0].as_ref().expect("an indirect entry");
        let path = Object::Array(vec![
            Object::Array(vec![Object::Real(100.0), Object::Real(100.0)]),
            Object::Array(vec![Object::Real(300.0), Object::Real(value)]),
        ]);
        doc.update_dict(r, |d| d.set(b"Path".to_vec(), path)).expect("the entry is a dictionary");
        cases.push((what, doc));
    }
    for (what, mut doc) in cases {
        // Compared as written: a value that is not a number is never equal to itself.
        let state = |doc: &Document| {
            let d = annot(doc, 0);
            format!("{d:?} {:?}", popup_of(doc, &d))
        };
        let before = state(&doc);
        // The refusal names what stopped the move, so it is this entry that was judged.
        let names = if what == "a locked comment" { "locked" } else { "/Path" };
        match move_annotation(&mut doc, 0, 0, 15.0, -20.0, &meta()) {
            Err(AnnotError::Invalid(why)) => assert!(why.contains(names), "{what}: {why}"),
            other => panic!("{what}: expected Invalid, got {other:?}"),
        }
        assert_eq!(state(&doc), before, "{what}: the comment and its pop-up are as they were");
    }
}

/// `/Path` is a polygon's, a polyline's and a drawing's entry. On any other comment it is not
/// this one, whatever it holds: the comment moves and the entry is kept as it was.
#[test]
fn a_path_entry_on_another_kind_of_comment_is_kept_as_it_was() {
    let mut doc = page_with(&["<< /Type /Annot /Subtype /Square /Rect [90 90 330 260] /Path [(private) 7] >>"], &[]);
    let before = annot(&doc, 0);
    move_annotation(&mut doc, 0, 0, 15.0, -20.0, &meta()).expect("a rectangle moves");
    let after = annot(&doc, 0);
    assert_same(&nums(&doc, &after, b"Rect").expect("a /Rect"), &shifted(&nums(&doc, &before, b"Rect").expect("a /Rect"), 15.0, -20.0), "/Rect");
    assert_eq!(after.get(b"Path"), before.get(b"Path"), "the entry is not this crate's to rewrite");
}
