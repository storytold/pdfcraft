use super::*;
use crate::{Kind, NewMeasurement, Scale, add, distance};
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
        leader_length: 0.0,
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

/// Whether any object of a saved copy of `d` is a line annotation: the measurements here are lines.
fn saved_holds_a_measurement(d: &Document) -> bool {
    reopen(d).scan_objects().any(|(_, o)| o.as_dict().is_some_and(|x| x.get(b"Subtype").and_then(Object::as_name) == Some(&b"Line"[..])))
}

#[test]
fn a_deleted_measurement_is_gone_from_a_full_save_once_the_record_is_pruned() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![a] }, &meta()).unwrap();
    assert!(saved_holds_a_measurement(&d));
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(Vec::new()))).unwrap();
    assert!(saved_holds_a_measurement(&d), "the record's entry keeps the deleted annotation reachable");
    assert_eq!(prune(&mut d, meta).unwrap(), 1);
    assert!(!saved_holds_a_measurement(&d), "the pruned record no longer reaches the annotation");
    assert_eq!(prune(&mut d, meta).unwrap(), 0, "nothing stale is left to drop");
}

#[test]
fn pruning_keeps_the_entries_of_measurements_still_on_a_page() {
    let mut d = doc("", &[]);
    let (a, b) = (measure(&mut d, 10.0), measure(&mut d, 20.0));
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![a, b] }, &meta()).unwrap();
    let kept = annot(&d, 1);
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(kept)]))).unwrap();
    assert_eq!(prune(&mut d, meta).unwrap(), 1);
    let d = reopen(&d);
    assert_eq!(members(&d, g), vec![At { page: 0, index: 0 }]);
}

#[test]
fn a_record_that_cannot_be_rewritten_is_not_pruned() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    apply(&mut d, &GroupEdit::Assign { group: DEFAULT_GROUP, members: vec![a] }, &meta()).unwrap();
    let mut private = private_dict(&d).unwrap();
    private.set(b"Version".to_vec(), Object::Int(MAX_VERSION + 1));
    set_private(&mut d, private);
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(Vec::new()))).unwrap();
    assert_eq!(prune(&mut d, meta).unwrap(), 0);
    assert!(read(&d).newer);
    assert_eq!(read(&d).entries.len(), 1, "a newer record is left as it was");
}

#[test]
fn a_stored_name_past_the_limit_or_an_id_that_is_not_a_number_is_damaged_not_cut_or_replaced() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![a] }, &meta()).unwrap();
    let private = private_dict(&d).unwrap();
    let mut long = private.clone();
    let mut groups = d.resolve(long.get(b"Groups").unwrap()).as_array().unwrap().clone();
    let mut second = groups[1].as_dict().unwrap().clone();
    second.set(b"Name".to_vec(), Object::String(PdfString::text(&"x".repeat(MAX_NAME_BYTES + 1))));
    groups[1] = Object::Dict(second);
    long.set(b"Groups".to_vec(), Object::Array(groups));
    set_private(&mut d, long);
    assert!(read(&d).damaged, "a name this build would cut is not rewritten");
    let mut odd = private;
    let mut entries = d.resolve(odd.get(b"Dimensions").unwrap()).as_array().unwrap().clone();
    let mut first = entries[0].as_dict().unwrap().clone();
    first.set(b"Id".to_vec(), Object::name("one"));
    entries[0] = Object::Dict(first);
    odd.set(b"Dimensions".to_vec(), Object::Array(entries));
    set_private(&mut d, odd);
    assert!(read(&d).damaged, "an entry id that is not a number would be replaced");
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
fn a_private_record_that_is_not_a_dictionary_is_replaced_at_the_first_edit() {
    let mut d = doc("/PieceInfo << /PCft_Measure << /Private 7 >> >>", &[]);
    let a = measure(&mut d, 10.0);
    assert!(!groups(&d).read_only);
    let g = add_group(&mut d, "Plan");
    let d = reopen(&d);
    assert!(groups(&d).groups.iter().any(|x| x.id == g && x.name == "Plan"));
    assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
}

#[test]
fn a_damaged_record_is_listed_but_not_rewritten() {
    for private in [
        "/Version /three",
        "/NextGroup (x)",
        "/Groups 5",
        "/Dimensions (x)",
        "/Groups [<< /Id -1 >> 3 << /Name (No id) >>]",
        "/Dimensions [<< /Annot 1 /Group 99 >> 4]",
    ] {
        let mut d = doc(&format!("/PieceInfo << /PCft_Measure << /Private << {private} >> >> >>"), &[]);
        let a = measure(&mut d, 10.0);
        let listed = groups(&d);
        assert_eq!(listed.groups.len(), 1, "{private}");
        assert!(listed.read_only, "{private}");
        assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
        let before = d.get(d.root().unwrap());
        assert!(apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &meta()).is_err(), "{private}");
        assert_eq!(d.get(d.root().unwrap()), before, "{private}");
    }
}

fn assert_not_rewritten(d: &mut Document, case: &str) {
    assert!(groups(d).read_only, "{case}");
    let before = d.get(d.root().unwrap());
    assert!(apply(d, &GroupEdit::Add { name: "Plan".into() }, &meta()).is_err(), "{case}");
    assert_eq!(d.get(d.root().unwrap()), before, "{case}");
}

#[test]
fn a_group_id_listed_twice_is_damaged_so_the_second_is_not_dropped() {
    for (private, listed) in [
        ("/Groups [<< /Id 3 /Name (Site) >> << /Id 3 /Name (Copy) /Unit (ft) >>]", 2),
        ("/Groups [<< /Id 0 /Name (Plan) >> << /Id 0 /Name (Copy) /Unit (ft) >>]", 1),
    ] {
        let mut d = doc(&format!("/PieceInfo << /PCft_Measure << /Private << {private} >> >> >>"), &[]);
        let a = measure(&mut d, 10.0);
        let read = groups(&d);
        assert_eq!(read.groups.len(), listed, "{private}");
        assert_ne!(read.groups.iter().map(|g| g.name.as_str()).next_back(), Some("Copy"), "the first entry is the one listed");
        assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
        assert_not_rewritten(&mut d, private);
    }
}

fn entry(a: ObjRef, group: Option<Object>, id: i64) -> Object {
    let mut e = Dict::new();
    e.set(b"Id".to_vec(), Object::Int(id));
    e.set(b"Annot".to_vec(), Object::Ref(a));
    if let Some(g) = group {
        e.set(b"Group".to_vec(), g);
    }
    Object::Dict(e)
}
fn private_with_dimensions(d: &mut Document, dimensions: Vec<Object>) {
    let mut private = Dict::new();
    private.set(b"Version".to_vec(), Object::Int(1));
    private.set(b"Dimensions".to_vec(), Object::Array(dimensions));
    set_private(d, private);
}

#[test]
fn an_annotation_listed_twice_is_damaged_so_the_second_entry_is_not_dropped() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let r = annot(&d, 0);
    private_with_dimensions(&mut d, vec![entry(r, Some(Object::Int(0)), 1), entry(r, Some(Object::Int(0)), 2)]);
    assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
    assert_not_rewritten(&mut d, "duplicate /Annot");
}

#[test]
fn a_group_that_is_not_a_group_number_is_damaged_not_rewritten_as_the_default() {
    for group in [Object::String(PdfString::text("3")), Object::Int(-1), Object::Real(2.5)] {
        let mut d = doc("", &[]);
        let a = measure(&mut d, 10.0);
        let r = annot(&d, 0);
        let case = format!("{group:?}");
        private_with_dimensions(&mut d, vec![entry(r, Some(group), 1)]);
        assert_eq!(members(&d, DEFAULT_GROUP), vec![a], "{case}");
        assert_not_rewritten(&mut d, &case);
    }
    let mut d = doc("", &[]);
    measure(&mut d, 10.0);
    let r = annot(&d, 0);
    private_with_dimensions(&mut d, vec![entry(r, None, 1)]);
    assert!(!groups(&d).read_only, "an entry without /Group is in the default group, not damaged");
}

fn annot(d: &Document, index: usize) -> ObjRef {
    let page = d.get(ObjRef::new(3, 0));
    let annots = d.resolve(page.as_dict().unwrap().get(b"Annots").unwrap());
    annots.as_array().unwrap()[index].as_ref().unwrap()
}

#[test]
fn an_area_whose_subtype_is_held_as_its_own_object_is_stored_closed() {
    for indirect in [false, true] {
        let mut d = doc("", &[]);
        shape(&mut d, Kind::Area, vec![[0.0, 0.0], [50.0, 0.0], [50.0, 40.0]]);
        let r = annot(&d, 0);
        let subtype = if indirect { Object::Ref(d.add(Object::name("Polygon"))) } else { Object::name("Polygon") };
        d.update_dict(r, |a| a.set(b"Subtype".to_vec(), subtype)).unwrap();
        add_group(&mut d, "Plan");
        let dims = stored(&reopen(&d), b"Dimensions");
        assert_eq!(dims.len(), 1);
        assert!(matches!(dims[0].get(b"Closed"), Some(Object::Bool(true))), "indirect {indirect}: {:?}", dims[0]);
        assert!(matches!(dims[0].get(b"Area"), Some(Object::Bool(true))), "indirect {indirect}");
    }
}

#[test]
fn a_name_that_would_not_read_back_as_typed_is_refused() {
    let mut d = doc("", &[]);
    assert!(apply(&mut d, &GroupEdit::Add { name: "\u{FEFF}Plan".into() }, &meta()).is_err());
    let g = add_group(&mut d, "Ébauche 平面");
    let plan = add_group(&mut d, "Plan");
    assert!(apply(&mut d, &GroupEdit::Rename { group: g, name: "\u{FEFF}Plan".into() }, &meta()).is_err());
    let d = reopen(&d);
    let names: Vec<String> = groups(&d).groups.into_iter().filter(|x| x.id == g || x.id == plan).map(|x| x.name).collect();
    assert_eq!(names, ["Ébauche 平面", "Plan"]);
}

#[test]
fn a_new_group_does_not_adopt_measurements_of_a_missing_group() {
    let mut d = doc("", &[]);
    let a = measure(&mut d, 10.0);
    let mut entry = Dict::new();
    entry.set(b"Id".to_vec(), Object::Int(0));
    entry.set(b"Group".to_vec(), Object::Int(1));
    entry.set(b"Annot".to_vec(), Object::Ref(annot(&d, 0)));
    let mut private = Dict::new();
    private.set(b"Version".to_vec(), Object::Int(3));
    private.set(b"Dimensions".to_vec(), Object::Array(vec![Object::Dict(entry)]));
    set_private(&mut d, private);
    assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
    let g = add_group(&mut d, "Plan");
    assert_eq!(g, 1, "the new group takes the id the stored entry names");
    let d = reopen(&d);
    assert!(members(&d, g).is_empty());
    assert_eq!(members(&d, DEFAULT_GROUP), vec![a]);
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

fn line_dimension(l: Option<[f64; 4]>) -> Dict {
    let mut a = Dict::new();
    a.set(b"Type".to_vec(), Object::name("Annot"));
    a.set(b"Subtype".to_vec(), Object::name("Line"));
    a.set(b"IT".to_vec(), Object::name("LineDimension"));
    a.set(b"Rect".to_vec(), Object::Array([0.0, 0.0, 100.0, 20.0].into_iter().map(Object::Real).collect()));
    if let Some(l) = l {
        a.set(b"L".to_vec(), Object::Array(l.into_iter().map(Object::Real).collect()));
    }
    a
}
fn set_annots(d: &mut Document, annots: Vec<Object>) {
    d.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), Object::Array(annots))).unwrap();
}
fn set_private(d: &mut Document, private: Dict) {
    let mut piece = Dict::new();
    piece.set(b"LastModified".to_vec(), Object::String(PdfString::text("D:2026")));
    piece.set(b"Private".to_vec(), Object::Dict(private));
    let mut pieces = Dict::new();
    pieces.set(PIECE.to_vec(), Object::Dict(piece));
    let root = d.root().unwrap();
    d.update_dict(root, |c| c.set(b"PieceInfo".to_vec(), Object::Dict(pieces))).unwrap();
}

#[test]
fn a_measurement_inside_the_annotation_list_is_listed_and_refused_by_name() {
    let mut d = doc("", &[]);
    let indirect = d.add(Object::Dict(line_dimension(Some([0.0, 0.0, 50.0, 0.0]))));
    set_annots(&mut d, vec![Object::Dict(line_dimension(Some([0.0, 10.0, 50.0, 10.0]))), Object::Ref(indirect)]);
    let (inside, own) = (At { page: 0, index: 0 }, At { page: 0, index: 1 });
    assert_eq!(members(&d, DEFAULT_GROUP), vec![inside, own], "every measurement is listed, in page order");
    let g = add_group(&mut d, "Plan");
    let e = apply(&mut d, &GroupEdit::Assign { group: g, members: vec![inside] }, &meta()).unwrap_err();
    assert!(e.to_string().contains("measurement 1 on page 1"), "{e}");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![own] }, &meta()).unwrap();
    assert_eq!(members(&reopen(&d), g), vec![own]);
}

#[test]
fn a_measurement_inside_the_annotation_list_counts_as_kept_in_the_default_group() {
    let mut d = doc("", &[]);
    let indirect = d.add(Object::Dict(line_dimension(Some([0.0, 0.0, 50.0, 0.0]))));
    set_annots(&mut d, vec![Object::Ref(indirect)]);
    let alone = groups(&d).groups.into_iter().find(|g| g.id == DEFAULT_GROUP).unwrap().kept;
    set_annots(&mut d, vec![Object::Dict(line_dimension(Some([0.0, 10.0, 50.0, 10.0]))), Object::Ref(indirect)]);
    let listing = groups(&d).groups.into_iter().find(|g| g.id == DEFAULT_GROUP).unwrap();
    assert_eq!(listing.members.len(), 2);
    assert_eq!(listing.kept, alone + 1, "a scale change can't redraw a measurement with no reference of its own");
}

#[test]
fn the_id_of_the_highest_deleted_group_is_not_given_again() {
    let mut d = doc("", &[]);
    let plan = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Delete { group: plan, move_to: None }, &meta()).unwrap();
    let mut d = reopen(&d);
    let site = add_group(&mut d, "Site");
    assert!(site > plan, "a caller still holding {plan} must not reach {site}");
    // A record written without /NextGroup learns the mark from the delete itself.
    let catalog = "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 3 /Groups [<< /Id 0 /Name (Default) >> << /Id 1 /Name (Plan) >>] >> >> >>";
    let mut d = doc(catalog, &[]);
    apply(&mut d, &GroupEdit::Delete { group: 1, move_to: None }, &meta()).unwrap();
    assert!(add_group(&mut reopen(&d), "Site") > 1);
}

#[test]
fn a_new_record_without_a_date_takes_the_documents_or_is_refused() {
    let no_date = Meta { date: None, id: "m".into() };
    let mut d = doc("", &[]);
    let e = apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &no_date);
    assert!(e.is_err(), "the page-piece date is required and there is none to take");
    assert!(private_dict(&d).is_none());
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R >>")
        .obj("<< /CreationDate (D:20200101) /ModDate (D:20250505) >>")
        .trailer_entry("/Info 4 0 R");
    let mut d = Document::open(Arc::new(pdf.build())).unwrap();
    apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &no_date).unwrap();
    let catalog = d.get(d.root().unwrap());
    let pieces = d.resolve(catalog.as_dict().unwrap().get(b"PieceInfo").unwrap());
    let piece = d.resolve(pieces.as_dict().unwrap().get(PIECE).unwrap());
    let date = piece.as_dict().unwrap().get(b"LastModified").and_then(Object::as_string).map(PdfString::to_text);
    assert_eq!(date.as_deref(), Some("D:20250505"), "the document's last change");
}

#[test]
fn keys_this_build_does_not_use_in_the_private_record_are_kept() {
    let catalog = "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 11 /VendorSetting 42 >> >> >>";
    let mut d = doc(catalog, &[]);
    apply(&mut d, &GroupEdit::Rename { group: DEFAULT_GROUP, name: "Details".into() }, &meta()).unwrap();
    assert_eq!(int(&private_dict(&reopen(&d)).unwrap(), b"VendorSetting"), Some(42));
}

#[test]
fn an_edit_that_would_overfill_the_record_is_refused_at_the_limit_not_before() {
    for (stored, fits) in [(crate::MAX_ANNOTATIONS - 1, true), (crate::MAX_ANNOTATIONS, false)] {
        let mut d = doc("", &[]);
        measure(&mut d, 10.0);
        let entries = (0..stored).map(|i| {
            let mut e = Dict::new();
            e.set(b"Id".to_vec(), Object::Int(i as i64));
            e.set(b"Group".to_vec(), Object::Int(0));
            Object::Dict(e)
        });
        let mut private = Dict::new();
        private.set(b"Version".to_vec(), Object::Int(3));
        private.set(b"Dimensions".to_vec(), Object::Array(entries.collect()));
        set_private(&mut d, private);
        let done = apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &meta());
        assert_eq!(done.is_ok(), fits, "{stored} stored entries and one new measurement");
    }
}

fn long_paths(d: &mut Document, paths: usize) -> Vec<Object> {
    let vertices: Vec<Object> = (0..crate::MAX_POINTS * 2).map(|i| Object::Real(i as f64)).collect();
    (0..paths)
        .map(|_| {
            let mut a = line_dimension(None);
            a.set(b"Subtype".to_vec(), Object::name("PolyLine"));
            a.set(b"IT".to_vec(), Object::name("PolyLineDimension"));
            a.set(b"Vertices".to_vec(), Object::Array(vertices.clone()));
            Object::Ref(d.add(Object::Dict(a)))
        })
        .collect()
}

#[test]
fn geometry_past_the_budget_stays_unlisted_and_moving_it_is_refused() {
    let mut d = doc("", &[]);
    let paths = MAX_NEW_COORDINATES / (crate::MAX_POINTS * 2) + 1;
    let annots = long_paths(&mut d, paths);
    set_annots(&mut d, annots);
    let plan = add_group(&mut d, "Plan");
    let listed = stored(&d, b"Dimensions").len();
    assert_eq!(listed, paths - 1, "the paths that fit are listed, the last waits");
    assert_eq!(members(&d, DEFAULT_GROUP).len(), paths, "an unlisted measurement is still in the default group");
    let before = private_dict(&d);
    let all: Vec<At> = (0..paths).map(|index| At { page: 0, index }).collect();
    let mut fresh = doc("", &[]);
    let annots = long_paths(&mut fresh, paths);
    set_annots(&mut fresh, annots);
    let mut plan_group = Dict::new();
    plan_group.set(b"Id".to_vec(), Object::Int(1));
    plan_group.set(b"Name".to_vec(), Object::String(PdfString::text("Plan")));
    let mut private = Dict::new();
    private.set(b"Version".to_vec(), Object::Int(3));
    private.set(b"Groups".to_vec(), Object::Array(vec![Object::Dict(plan_group)]));
    set_private(&mut fresh, private);
    let before_fresh = private_dict(&fresh);
    let moved = apply(&mut fresh, &GroupEdit::Assign { group: 1, members: all }, &meta());
    assert!(moved.is_err(), "moving more than the budget at once is refused");
    assert_eq!(private_dict(&fresh), before_fresh, "nothing is written");
    apply(&mut d, &GroupEdit::Assign { group: plan, members: vec![At { page: 0, index: paths - 1 }] }, &meta()).unwrap();
    assert_ne!(private_dict(&d), before);
    assert_eq!(members(&reopen(&d), plan), vec![At { page: 0, index: paths - 1 }], "the waiting one is listed once it is moved");
}

#[test]
fn a_listed_measurement_moves_with_its_stored_shape_even_when_the_annotation_has_none() {
    let mut d = doc("", &[]);
    let broken = d.add(Object::Dict(line_dimension(None)));
    set_annots(&mut d, vec![Object::Ref(broken)]);
    let mut entry = Dict::new();
    entry.set(b"Id".to_vec(), Object::Int(0));
    entry.set(b"Group".to_vec(), Object::Int(0));
    entry.set(b"Annot".to_vec(), Object::Ref(broken));
    entry.set(b"Kind".to_vec(), Object::name("linear"));
    entry.set(b"A".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(0.0)]));
    entry.set(b"B".to_vec(), Object::Array(vec![Object::Real(5.0), Object::Real(0.0)]));
    let mut private = Dict::new();
    private.set(b"Version".to_vec(), Object::Int(3));
    private.set(b"Groups".to_vec(), Object::Array(vec![]));
    private.set(b"Dimensions".to_vec(), Object::Array(vec![Object::Dict(entry)]));
    set_private(&mut d, private);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![At { page: 0, index: 0 }] }, &meta()).unwrap();
    assert_eq!(members(&reopen(&d), g), vec![At { page: 0, index: 0 }]);
}

#[test]
fn next_group_is_written_only_when_a_deleted_id_needs_it() {
    let mut d = doc("", &[]);
    add_group(&mut d, "Plan");
    let site = add_group(&mut d, "Site");
    assert_eq!(int(&private_dict(&d).unwrap(), b"NextGroup"), None, "the highest live id already says it");
    apply(&mut d, &GroupEdit::Delete { group: site, move_to: None }, &meta()).unwrap();
    assert_eq!(int(&private_dict(&d).unwrap(), b"NextGroup"), Some(i64::from(site) + 1));
}

#[test]
fn no_measurement_id_is_given_twice() {
    let catalog =
        "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 3 /Dimensions [<< /Id 9223372036854775807 /Group 0 >>] >> >> >>";
    let mut d = doc(catalog, &[]);
    assert!(apply(&mut d, &GroupEdit::Add { name: "Plan".into() }, &meta()).is_ok(), "no new entry, no new id needed");
    measure(&mut d, 10.0);
    assert!(apply(&mut d, &GroupEdit::Add { name: "Site".into() }, &meta()).is_err());
}

#[test]
fn a_measurement_without_readable_geometry_gets_no_entry_and_cant_be_moved() {
    let mut d = doc("", &[]);
    let broken = d.add(Object::Dict(line_dimension(None)));
    set_annots(&mut d, vec![Object::Ref(broken)]);
    let g = add_group(&mut d, "Plan");
    assert!(stored(&d, b"Dimensions").is_empty(), "an entry without its geometry breaks the shared layout");
    let e = apply(&mut d, &GroupEdit::Assign { group: g, members: vec![At { page: 0, index: 0 }] }, &meta()).unwrap_err();
    assert!(e.to_string().contains("measurement 1 on page 1"), "{e}");
}

#[test]
fn a_path_past_the_point_limit_is_not_stored_cut_short() {
    let mut d = doc("", &[]);
    let vertices: Vec<Object> = (0..crate::MAX_POINTS * 2 + 2).map(|i| Object::Real(i as f64)).collect();
    let mut a = line_dimension(None);
    a.set(b"Subtype".to_vec(), Object::name("PolyLine"));
    a.set(b"IT".to_vec(), Object::name("PolyLineDimension"));
    a.set(b"Vertices".to_vec(), Object::Array(vertices));
    let long = d.add(Object::Dict(a));
    set_annots(&mut d, vec![Object::Ref(long)]);
    let g = add_group(&mut d, "Plan");
    assert!(stored(&d, b"Dimensions").is_empty(), "no entry holds the first points of a longer path");
    let e = apply(&mut d, &GroupEdit::Assign { group: g, members: vec![At { page: 0, index: 0 }] }, &meta()).unwrap_err();
    assert!(e.to_string().contains("measurement 1 on page 1"), "{e}");
}

#[test]
fn a_line_whose_ends_are_indirect_numbers_can_be_moved() {
    let mut d = doc("", &[]);
    let ends: Vec<Object> = [0.0, 10.0, 50.0, 10.0].into_iter().map(|x| Object::Ref(d.add(Object::Real(x)))).collect();
    let mut a = line_dimension(None);
    a.set(b"L".to_vec(), Object::Array(ends));
    let line = d.add(Object::Dict(a));
    set_annots(&mut d, vec![Object::Ref(line)]);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![At { page: 0, index: 0 }] }, &meta()).unwrap();
    assert_eq!(members(&reopen(&d), g), vec![At { page: 0, index: 0 }]);
}

#[test]
fn other_keys_of_the_stored_entry_are_kept() {
    let catalog = "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Note (kept) /Private << /Version 3 >> >> >>";
    let mut d = doc(catalog, &[]);
    add_group(&mut d, "Plan");
    let d = reopen(&d);
    let catalog = d.get(d.root().unwrap());
    let pieces = d.resolve(catalog.as_dict().unwrap().get(b"PieceInfo").unwrap());
    let entry = d.resolve(pieces.as_dict().unwrap().get(PIECE).unwrap());
    let note = entry.as_dict().unwrap().get(b"Note").map(|n| d.resolve(n).as_string().unwrap().to_text());
    assert_eq!(note.as_deref(), Some("kept"));
    assert_eq!(groups(&d).groups.len(), 2);
}

fn pt(e: &Dict, key: &[u8]) -> [f64; 2] {
    let a: Vec<f64> = e.get(key).and_then(Object::as_array).unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    [a[0], a[1]]
}
fn real(e: &Dict, key: &[u8]) -> f64 {
    e.get(key).and_then(Object::as_f64).unwrap()
}

#[test]
fn the_record_holds_a_radius_as_its_circle_and_an_angle_as_its_arms() {
    let mut d = doc("", &[]);
    let rim = vec![[350.0, 400.0], [300.0, 450.0], [250.0, 400.0]];
    let radius = shape(&mut d, Kind::Radius, rim.clone());
    let diameter = shape(&mut d, Kind::Diameter, rim.clone());
    let moved = shape(&mut d, Kind::Radius, rim);
    let angle = shape(&mut d, Kind::Angle, vec![[100.0, 100.0], [50.0, 50.0], [150.0, 50.0]]);
    let r = crate::annot(&d, moved.page, moved.index).unwrap().0;
    d.update_dict(r, |x| x.set(b"L".to_vec(), Object::Array([0, 0, 10, 0].map(Object::Int).to_vec()))).unwrap();
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![angle] }, &meta()).unwrap();
    assert_eq!(members(&d, g), vec![angle], "an angle is a measurement a group can hold");
    let d = reopen(&d);
    assert_eq!(members(&d, DEFAULT_GROUP), vec![radius, diameter, moved]);
    let dims = stored(&d, b"Dimensions");
    let kinds: Vec<_> = dims.iter().map(|e| e.name(b"Kind").unwrap().to_vec()).collect();
    assert_eq!(kinds.iter().filter(|k| k.as_slice() == b"circular").count(), 2);
    assert_eq!(kinds.iter().filter(|k| k.as_slice() == b"linear").count(), 1, "a radius whose line was moved off its circle is a line");
    for e in dims.iter().filter(|e| e.name(b"Kind") == Some(&b"circular"[..])) {
        let c = pt(e, b"Center");
        assert!(distance(c, [300.0, 400.0]) < 1e-6 && (real(e, b"Radius") - 50.0).abs() < 1e-6 && real(e, b"Residual") >= 0.0);
        assert!(matches!(e.get(b"Diameter"), Some(Object::Bool(_))));
    }
    assert_eq!(dims.iter().filter(|e| matches!(e.get(b"Diameter"), Some(Object::Bool(true)))).count(), 1);
    let a = dims.iter().find(|e| e.name(b"Kind") == Some(&b"angular"[..])).unwrap();
    assert_eq!(int(a, b"Group"), Some(i64::from(g)));
    assert!(distance(pt(a, b"Apex"), [50.0, 50.0]) < 1e-9);
    let (da, db) = (pt(a, b"DirA"), pt(a, b"DirB"));
    assert!((da[0] - da[1]).abs() < 1e-9 && (da[0].hypot(da[1]) - 1.0).abs() < 1e-9, "arm a points up and right from the apex");
    assert!(distance(db, [1.0, 0.0]) < 1e-9, "arm b points right");
    assert!(real(a, b"ArcRadius") > 0.0);
}

fn numbered_groups(count: usize) -> Dict {
    let list = (1..=count).map(|i| {
        let mut g = Dict::new();
        g.set(b"Id".to_vec(), Object::Int(i as i64));
        g.set(b"Name".to_vec(), Object::String(PdfString::text(&format!("G{i}"))));
        Object::Dict(g)
    });
    let mut private = Dict::new();
    private.set(b"Version".to_vec(), Object::Int(3));
    private.set(b"Groups".to_vec(), Object::Array(list.collect()));
    private
}

#[test]
fn a_stored_group_list_is_counted_with_the_default_group_it_lacks() {
    for (stored, fits) in [(MAX_GROUPS - 1, true), (MAX_GROUPS, false)] {
        let mut d = doc("", &[]);
        set_private(&mut d, numbered_groups(stored));
        let listing = groups(&d);
        assert_eq!(listing.groups.len(), stored + 1, "the default group is listed too");
        assert_eq!(listing.read_only, !fits, "{stored} stored groups and the default");
        let done = apply(&mut d, &GroupEdit::Rename { group: 1, name: "First".into() }, &meta());
        assert_eq!(done.is_ok(), fits, "{stored} stored groups and the default");
        if fits {
            assert_eq!(groups(&reopen(&d)).groups.len(), MAX_GROUPS, "a full record is written and read back whole");
        }
    }
}

#[test]
fn a_stored_measurement_id_held_as_its_own_object_is_kept_and_not_given_again() {
    let catalog = "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 3 /Dimensions [<< /Id 5 0 R /Group 0 >>] >> >> >>";
    let mut d = doc(catalog, &["7"]);
    measure(&mut d, 10.0);
    add_group(&mut d, "Plan");
    let dims = stored(&reopen(&d), b"Dimensions");
    assert!(dims.iter().any(|e| matches!(e.get(b"Id"), Some(Object::Ref(_)))), "the stored id is kept as it is");
    let new = dims.iter().find(|e| e.name(b"Kind") == Some(&b"linear"[..])).unwrap();
    assert!(int(new, b"Id").unwrap() > 7, "a new entry takes an id after the stored one");
}

#[test]
fn a_stored_entry_without_a_kind_keeps_the_shape_it_holds() {
    let mut d = doc("", &[]);
    let line = d.add(Object::Dict(line_dimension(Some([0.0, 10.0, 50.0, 10.0]))));
    set_annots(&mut d, vec![Object::Ref(line)]);
    let mut entry = Dict::new();
    entry.set(b"Id".to_vec(), Object::Int(0));
    entry.set(b"Group".to_vec(), Object::Int(0));
    entry.set(b"Annot".to_vec(), Object::Ref(line));
    entry.set(b"A".to_vec(), Object::Array(vec![Object::Real(1.0), Object::Real(1.0)]));
    entry.set(b"B".to_vec(), Object::Array(vec![Object::Real(2.0), Object::Real(2.0)]));
    let mut private = Dict::new();
    private.set(b"Version".to_vec(), Object::Int(3));
    private.set(b"Dimensions".to_vec(), Object::Array(vec![Object::Dict(entry)]));
    set_private(&mut d, private);
    let g = add_group(&mut d, "Plan");
    apply(&mut d, &GroupEdit::Assign { group: g, members: vec![At { page: 0, index: 0 }] }, &meta()).unwrap();
    let d = reopen(&d);
    let dims = stored(&d, b"Dimensions");
    assert_eq!(dims.len(), 1);
    assert_eq!((pt(&dims[0], b"A"), pt(&dims[0], b"B")), ([1.0, 1.0], [2.0, 2.0]), "the stored shape is not replaced by the annotation's");
    assert_eq!(members(&d, g), vec![At { page: 0, index: 0 }]);
}

#[test]
fn a_stored_fraction_group_is_written_without_decimal_places() {
    for (frac, extra) in [("/fraction", &[][..]), ("5 0 R", &["/fraction"][..])] {
        let catalog = format!(
            "/PieceInfo << /PCft_Measure << /LastModified (D:2026) /Private << /Version 3 /Groups [<< /Id 3 /Name (Plan) /Frac {frac} /Denom 16 >>] >> >> >>"
        );
        let mut d = doc(&catalog, extra);
        add_group(&mut d, "Site");
        let groups = stored(&reopen(&d), b"Groups");
        let plan = groups.iter().find(|g| int(g, b"Id") == Some(3)).unwrap();
        assert!(plan.get(b"Denom").is_some() && plan.get(b"Places").is_none(), "{frac}: {plan:?}");
        assert_eq!(matches!(plan.get(b"Frac"), Some(Object::Ref(_))), !extra.is_empty(), "the stored reference is kept");
    }
}
