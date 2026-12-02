use super::*;
use crate::{Kind, NewMeasurement, Scale, add};
use pdfcraft_annot::Style;
use pdfcraft_cos::{SaveOptions, write_full};
use pdfcraft_testkit::Pdf;
use std::sync::Arc;

fn doc(catalog_extra: &str, extra: &[&str]) -> Document {
    let pdf = Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R {catalog_extra} >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
        .stream("", "")
        .objs(extra);
    Document::open(Arc::new(pdf.build())).unwrap()
}
fn meta() -> Meta {
    Meta { date: Some("D:20261202120000Z".into()), id: "m".into() }
}
fn measure(d: &mut Document, x: f64) -> At {
    shape(d, Kind::Distance, vec![[x, 10.0], [x, 100.0]])
}
fn shape(d: &mut Document, kind: Kind, points: Vec<[f64; 2]>) -> At {
    let m = NewMeasurement {
        page: 0,
        kind,
        points,
        scale: Scale::new(2.0, "m", 2).unwrap(),
        style: Style::default(),
        label: String::new(),
        author: "A".into(),
    };
    At { page: 0, index: add(d, &m, &meta()).unwrap() }
}
fn reopen(d: &Document) -> Document {
    Document::open(Arc::new(write_full(d, &SaveOptions::default()).unwrap())).unwrap()
}
fn members(d: &Document, group: u32) -> Vec<At> {
    groups(d).groups.into_iter().find(|g| g.id == group).map(|g| g.members).unwrap_or_default()
}
fn add_group(d: &mut Document, name: &str) -> u32 {
    apply(d, &GroupEdit::Add { name: name.into() }, &meta()).unwrap()
}

#[test]
fn groups_and_membership_survive_a_save() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let b = measure(&mut d, 20.0);
    let site = add_group(&mut d, "Site plan");
    apply(&mut d, &GroupEdit::Assign { group: site, members: vec![b] }, &meta()).unwrap();
    apply(&mut d, &GroupEdit::Rename { group: DEFAULT_GROUP, name: "Details".into() }, &meta()).unwrap();
    let d = reopen(&d);
    let listed = groups(&d);
    assert_eq!(listed.groups.len(), 2);
    assert!(listed.groups.iter().any(|g| g.id == DEFAULT_GROUP && g.name == "Details"));
    assert_eq!(members(&d, site), vec![b]);
    assert_eq!(members(&d, DEFAULT_GROUP), vec![a], "a measurement nobody moved stays in the default group");
}

#[test]
fn a_new_measurement_and_one_moved_back_are_in_the_default_group() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let g = add_group(&mut d, "Elevation");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![a] }, &meta()).unwrap();
    let b = measure(&mut d, 30.0);
    assert_eq!(members(&d, DEFAULT_GROUP), vec![b]);
    apply(&mut d, &GroupEdit::Assign { group: DEFAULT_GROUP, members: vec![a] }, &meta()).unwrap();
    assert!(members(&d, g).is_empty());
    assert_eq!(members(&reopen(&d), DEFAULT_GROUP).len(), 2);
}

#[test]
fn deleting_a_group_with_measurements_needs_somewhere_to_put_them() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let from = add_group(&mut d, "A");
    let to = add_group(&mut d, "B");
    apply(&mut d, &GroupEdit::Assign { group: from, members: vec![a] }, &meta()).unwrap();
    assert!(apply(&mut d, &GroupEdit::Delete { group: from, move_to: None }, &meta()).is_err());
    assert!(apply(&mut d, &GroupEdit::Delete { group: DEFAULT_GROUP, move_to: None }, &meta()).is_err());
    apply(&mut d, &GroupEdit::Delete { group: from, move_to: Some(to) }, &meta()).unwrap();
    let d = reopen(&d);
    assert!(groups(&d).groups.iter().all(|g| g.id != from));
    assert_eq!(members(&d, to), vec![a]);
    // A deleted group's id is not handed out again, so a stale reference can't land in a new group.
    let mut d = d;
    assert!(add_group(&mut d, "C") > to);
}

#[test]
fn names_must_be_present_and_distinct() {
    let mut d = doc("", &[]);
    add_group(&mut d, "Plan");
    assert!(apply(&mut d, &GroupEdit::Add { name: "  ".into() }, &meta()).is_err());
    assert!(apply(&mut d, &GroupEdit::Add { name: "plan".into() }, &meta()).is_err());
    assert!(apply(&mut d, &GroupEdit::Add { name: "x".repeat(MAX_NAME_BYTES + 1) }, &meta()).is_err());
    let site = add_group(&mut d, "Ébauche");
    assert!(apply(&mut d, &GroupEdit::Add { name: "ébauche".into() }, &meta()).is_err(), "case is ignored beyond ASCII");
    assert!(apply(&mut d, &GroupEdit::Rename { group: site, name: "PLAN".into() }, &meta()).is_err());
    let d = reopen(&d);
    assert!(groups(&d).groups.iter().any(|g| g.name == "Ébauche"), "a name outside ASCII survives a save");
}

#[test]
fn a_record_larger_than_this_build_reads_is_not_rewritten() {
    let many: String = (0..=MAX_GROUPS).map(|i| format!("<< /Id {i} /Name (G{i}) >> ")).collect();
    let catalog = format!("/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 3 /Groups [{many}] >> >> >>");
    let mut d = doc(&catalog, &[]);
    assert!(groups(&d).read_only);
    let before = d.get(d.root().unwrap());
    assert!(apply(&mut d, &GroupEdit::Rename { group: 1, name: "Plan".into() }, &meta()).is_err(), "a rewrite would drop the groups past the cap");
    assert_eq!(d.get(d.root().unwrap()), before);
}

#[test]
fn pages_with_more_annotations_than_are_read_are_not_rewritten() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![a] }, &meta()).unwrap();
    let page = ObjRef::new(3, 0);
    let mut annots = d.get(page).as_dict().and_then(|p| p.get(b"Annots").cloned()).and_then(|a| a.as_array().cloned()).unwrap();
    annots.extend(std::iter::repeat_n(Object::Ref(ObjRef::new(9, 0)), crate::MAX_ANNOTATIONS));
    d.update_dict(page, |p| p.set(b"Annots".to_vec(), Object::Array(annots))).unwrap();
    assert!(groups(&d).read_only);
    assert!(apply(&mut d, &GroupEdit::Add { name: "Elevation".into() }, &meta()).is_err(), "entries past the read annotations would be dropped");
}

#[test]
fn an_edit_without_a_date_keeps_the_stored_one() {
    let catalog = "/PieceInfo << /PCft_Measure << /LastModified (D:20250101) /Private << /Version 3 >> >> >>";
    let mut d = doc(catalog, &[]);
    apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &Meta { date: None, id: "m".into() }).unwrap();
    let catalog = d.get(d.root().unwrap());
    let pieces = d.resolve(catalog.as_dict().unwrap().get(b"PieceInfo").unwrap());
    let piece = d.resolve(pieces.as_dict().unwrap().get(PIECE).unwrap());
    assert!(piece.as_dict().unwrap().get(b"LastModified").is_some(), "the page-piece date is required");
}

#[test]
fn only_measurements_can_join_a_group() {
    let mut d = doc("", &["<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] >>"]);
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(5, 0))]))).unwrap();
    let g = add_group(&mut d, "Plan");
    let square = At { page: 0, index: 0 };
    assert!(apply(&mut d, &GroupEdit::Assign { group: g, members: vec![square] }, &meta()).is_err());
    assert!(apply(&mut d, &GroupEdit::Assign { group: g, members: vec![At { page: 0, index: 9 }] }, &meta()).is_err());
}

#[test]
fn a_deleted_measurement_leaves_the_record_at_the_next_change() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![a] }, &meta()).unwrap();
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(Vec::new()))).unwrap();
    assert!(members(&d, g).is_empty());
    add_group(&mut d, "Other");
    let private = private_dict(&d).unwrap();
    let stored = d.resolve(private.get(b"Dimensions").unwrap());
    assert!(stored.as_array().unwrap().is_empty());
}

#[test]
fn other_applications_piece_data_is_kept_and_a_shared_one_is_copied() {
    let mut d = doc("/PieceInfo 5 0 R", &["<< /Other << /LastModified (D:2020) /Private 1 >> >>"]);
    let page_ref_before = d.get(ObjRef::new(5, 0));
    add_group(&mut d, "Plan");
    assert_eq!(d.get(ObjRef::new(5, 0)), page_ref_before, "a /PieceInfo other objects may share is copied, not edited");
    let catalog = d.get(d.root().unwrap());
    let pieces = d.resolve(catalog.as_dict().unwrap().get(b"PieceInfo").unwrap());
    let pieces = pieces.as_dict().unwrap();
    assert!(pieces.get(b"Other").is_some() && pieces.get(PIECE).is_some());
    let data = d.resolve(pieces.get(PIECE).unwrap());
    assert!(data.as_dict().unwrap().get(b"LastModified").is_some(), "the page-piece date is required");
}

#[test]
fn a_newer_record_is_read_but_not_rewritten() {
    let catalog =
        format!("/PieceInfo << /{} << /LastModified (D:2030) /Private << /Version 99 /Groups [<< /Id 4 /Name (Future) >>] >> >> >>", "PCft_Measure");
    let mut d = doc(&catalog, &[]);
    let listed = groups(&d);
    assert!(listed.read_only);
    assert!(listed.groups.iter().any(|g| g.name == "Future"));
    let before = d.get(d.root().unwrap());
    assert!(apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &meta()).is_err());
    assert_eq!(d.get(d.root().unwrap()), before);
}

#[test]
fn a_damaged_record_reads_as_the_default_group() {
    for private in [
        "/Private 7",
        "/Private << /Groups 5 /Dimensions (x) >>",
        "/Private << /Groups [<< /Id -1 >> 3 << /Name (No id) >>] /Dimensions [<< /Annot 1 /Group 99 >> 4] >>",
    ] {
        let mut d = doc(&format!("/PieceInfo << /PCft_Measure << {private} >> >>"), &[]);
        let a = measure(&mut d, 10.0);
        let listed = groups(&d);
        assert_eq!(listed.groups.len(), 1, "{private}");
        assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
        add_group(&mut d, "Plan");
    }
}

fn stored(d: &Document, key: &[u8]) -> Vec<Dict> {
    let private = private_dict(d).unwrap();
    let list = d.resolve(private.get(key).unwrap());
    list.as_array().unwrap().iter().map(|o| d.resolve(o).as_dict().unwrap().clone()).collect()
}
fn int(d: &Dict, key: &[u8]) -> Option<i64> {
    d.get(key).and_then(Object::as_int)
}

#[test]
fn a_record_in_the_shared_layout_keeps_what_this_build_does_not_use() {
    let catalog = "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 11         /Groups [<< /Id 0 /Name (Default) /Unit (ft) /Scale /calibrated /ScaleValue 48.0 /Frac /fraction /Denom 16 /Visible true >>                  << /Id 3 /Name (Site) /Unit (m) /Scale /never /Frac /decimal /Standard /iso >>]         /Dimensions [<< /Id 7 /Group 3 /Kind /angular /Apex [1 2] /Annot 5 0 R >> << /Id 8 /Group 3 /Kind /linear /Annot 999 0 R >>] >> >> >>";
    let mut d = doc(catalog, &["<< /Type /Annot /Subtype /FreeText /Rect [0 0 10 10] >>"]);
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(5, 0))]))).unwrap();
    let a = measure(&mut d, 10.0);
    assert!(apply(&mut d, &GroupEdit::Delete { group: 3, move_to: None }, &meta()).is_err(), "the angular entry still holds the group");
    apply(&mut d, &GroupEdit::Assign { group: 3, members: vec![a] }, &meta()).unwrap();
    apply(&mut d, &GroupEdit::Rename { group: 3, name: "Site plan".into() }, &meta()).unwrap();
    let d = reopen(&d);
    let private = private_dict(&d).unwrap();
    assert_eq!(int(&private, b"Version"), Some(11), "an older layout number would invite a build to drop newer keys");
    let groups = stored(&d, b"Groups");
    let default = groups.iter().find(|g| int(g, b"Id") == Some(0)).unwrap();
    assert_eq!(default.get(b"ScaleValue").and_then(Object::as_f64), Some(48.0));
    assert_eq!(default.name(b"Frac"), Some(&b"fraction"[..]));
    let site = groups.iter().find(|g| int(g, b"Id") == Some(3)).unwrap();
    assert_eq!(site.name(b"Standard"), Some(&b"iso"[..]));
    assert_eq!(members(&d, 3), vec![a]);
    let dims = stored(&d, b"Dimensions");
    let angular = dims.iter().find(|e| int(e, b"Id") == Some(7)).unwrap();
    assert!(angular.get(b"Apex").is_some() && int(angular, b"Group") == Some(3), "an entry for another kind is kept whole");
    assert!(dims.iter().all(|e| int(e, b"Id") != Some(8)), "an entry whose annotation left the pages is dropped");
    let new = dims.iter().find(|e| e.get(b"Kind").and_then(Object::as_name) == Some(&b"linear"[..])).unwrap();
    assert!(int(new, b"Id").unwrap() > 8, "a new entry takes an id after every stored one");
}

#[test]
fn a_new_record_has_what_the_shared_layout_requires() {
    let mut d = doc("", &[]);
    measure(&mut d, 10.0);
    shape(&mut d, Kind::Perimeter, vec![[0.0, 0.0], [50.0, 0.0], [50.0, 40.0]]);
    shape(&mut d, Kind::Area, vec![[0.0, 0.0], [50.0, 0.0], [50.0, 40.0]]);
    add_group(&mut d, "Plan");
    let d = reopen(&d);
    let private = private_dict(&d).unwrap();
    // The shared layout's number for a record whose newest feature is a closed area: a reader of
    // an older layout then refuses to rewrite it rather than drop the area.
    assert_eq!(int(&private, b"Version"), Some(5), "a closed area needs the layout that has areas");
    let groups = stored(&d, b"Groups");
    assert!(groups.iter().any(|g| int(g, b"Id") == Some(i64::from(DEFAULT_GROUP))), "the default group is always written");
    for g in &groups {
        assert!(g.get(b"Name").is_some() && g.get(b"Unit").is_some() && g.name(b"Scale").is_some() && g.name(b"Frac").is_some());
    }
    let dims = stored(&d, b"Dimensions");
    assert_eq!(dims.len(), 3, "every measurement is listed");
    for e in &dims {
        assert!(int(e, b"Id").is_some() && int(e, b"Group").is_some() && e.get(b"Annot").is_some());
        match e.name(b"Kind") {
            Some(b"linear") => assert!(e.get(b"A").is_some() && e.get(b"B").is_some() && e.name(b"Constraint").is_some()),
            Some(b"perimeter") => {
                let closed = matches!(e.get(b"Closed"), Some(Object::Bool(true)));
                assert_eq!(closed, matches!(e.get(b"Area"), Some(Object::Bool(true))));
                assert!(e.get(b"Points").and_then(Object::as_array).is_some_and(|p| p.len() == 6));
            }
            other => panic!("unexpected kind {other:?}"),
        }
    }
}
