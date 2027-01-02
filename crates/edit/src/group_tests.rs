//! Edit a PDF ▸ Group: Image and Form artwork drawn as one Form.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object, Stream};

use crate::images::{self, ImageChange};
use crate::tests::page_content_bytes;
use crate::{ObjectKind, ObjectTarget, group_objects};

fn image(index: usize) -> ObjectTarget {
    ObjectTarget { kind: ObjectKind::Image, index }
}

/// One page drawing `content`, with a 4x2 gray image as /Im0 and Helvetica as /F1.
fn page(content: &str) -> Document {
    page_with(content, "")
}

/// [`page`] with `image_extra` added to the image's dictionary.
fn page_with(content: &str, image_extra: &str) -> Document {
    page_full(content, image_extra, "")
}

/// [`page_with`] with `res_extra` added to the page's resources.
fn page_full(content: &str, image_extra: &str, res_extra: &str) -> Document {
    let image = format!(
        "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 8 {image_extra} >>\nstream\n\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\nendstream"
    );
    page_raw(content, &image, res_extra)
}

/// A page whose /Im0 (object 6) is `xobject`, whatever kind it is.
fn page_raw(content: &str, xobject: &str, res_extra: &str) -> Document {
    page_objects(content, xobject, res_extra, &[])
}

/// [`page_raw`] with `extra` as objects 7, 8, ...
fn page_objects(content: &str, xobject: &str, res_extra: &str, extra: &[&str]) -> Document {
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im0 6 0 R >> {res_extra} >> >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        xobject.to_string(),
    ];
    objs.extend(extra.iter().map(|o| o.to_string()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn reopen(doc: &Document) -> Document {
    let bytes = pdfcraft_cos::write_incremental(doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    Document::open(Arc::new(bytes)).unwrap()
}

fn rects(doc: &Document) -> Vec<[f64; 4]> {
    images::page_images(doc, 0).unwrap().iter().map(|i| i.rect).collect()
}

fn near(a: [f64; 4], b: [f64; 4], slack: f64) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= slack)
}

const THREE: &str = "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q q 50 0 0 50 10 10 cm /Im0 Do Q";

#[test]
fn grouping_two_images_leaves_one_form_around_both_and_the_third_alone() {
    let mut doc = page(THREE);
    let group = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    let now = images::page_images(&doc, 0).unwrap();
    assert_eq!(now.len(), 2, "two members became one item: {:?}", now.iter().map(|i| i.rect).collect::<Vec<_>>());
    let grouped = now.get(group.index).unwrap();
    assert!(grouped.is_form);
    assert!(near(grouped.rect, [100.0, 100.0, 450.0, 450.0], 2.0), "the form covers both members: {:?}", grouped.rect);
    assert_eq!(now.iter().filter(|i| !i.is_form).count(), 1, "the third stays a plain image");

    // Saved and reopened, it is still one form and the bytes name one form Do.
    let doc = reopen(&doc);
    assert_eq!(images::page_images(&doc, 0).unwrap().iter().filter(|i| i.is_form).count(), 1);
    let text = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert_eq!(text.matches(" Do").count(), 2, "one group and the third image: {text}");
}

#[test]
fn ungroup_restores_the_members_where_they_were() {
    let mut doc = page(THREE);
    let before = rects(&doc);
    let group = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    images::change_image(&mut doc, 0, group.index, &ImageChange::Ungroup).unwrap();
    let after = rects(&doc);
    assert_eq!(after.len(), before.len());
    for rect in &before {
        assert!(after.iter().any(|a| near(*a, *rect, 1e-6)), "{rect:?} is back in {after:?}");
    }
}

fn group_text(content: &str) -> String {
    let mut doc = page(content);
    group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned()
}

#[test]
fn the_group_takes_the_members_place_in_the_paint_order() {
    let text =
        group_text("0.5 g 0 0 10 10 re f q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q BT /F1 12 Tf 72 700 Td (After) Tj ET");
    let (before, group, after) = (text.find("re f").unwrap(), text.find("PCGroup1 Do").unwrap(), text.find("After").unwrap());
    assert!(before < group && group < after, "content before stays behind and content after stays in front: {text}");
    assert_eq!(text.matches(" Do").count(), 1, "the members left the page: {text}");
}

#[test]
fn text_state_set_before_the_members_is_unchanged() {
    // A text clip from before the members already applies to them and to the group alike.
    let text = group_text("7 Tr BT /F1 12 Tf 72 700 Td (x) Tj ET q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q");
    assert!(text.find("7 Tr").unwrap() < text.find("PCGroup1 Do").unwrap(), "{text}");
    assert!(text.find("(x)").unwrap() < text.find("PCGroup1 Do").unwrap(), "{text}");
}

#[test]
fn a_marked_content_point_between_members_is_allowed() {
    group_text("q 100 0 0 100 100 100 cm /Im0 Do Q /Pt MP q 150 0 0 150 300 300 cm /Im0 Do Q");
}

fn refused(content: &str, targets: &[ObjectTarget]) -> String {
    let mut doc = page(content);
    let before = page_content_bytes(&doc, 0);
    let err = group_objects(&mut doc, 0, targets).unwrap_err().to_string();
    assert_eq!(page_content_bytes(&doc, 0), before, "a refusal changes nothing");
    err
}

#[test]
fn state_changes_between_members_refuse_the_group() {
    for between in ["0.5 g", "1 0 0 1 5 5 cm", "10 10 50 50 re W n", "/GS0 gs", "2 w"] {
        let content = format!("q 100 0 0 100 100 100 cm /Im0 Do Q {between} q 150 0 0 150 300 300 cm /Im0 Do Q");
        refused(&content, &[image(0), image(1)]);
    }
}

#[test]
fn members_in_different_graphics_states_refuse_the_group() {
    refused("q 100 0 0 100 100 100 cm /Im0 Do Q q 1 0 0 1 0 0 cm q 50 0 0 50 10 10 cm /Im0 Do Q Q", &[image(0), image(1)]);
}

#[test]
fn a_member_clipped_from_outside_refuses_the_group() {
    refused("0 0 400 400 re W n q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q", &[image(0), image(1)]);
}

#[test]
fn bad_selections_are_refused() {
    refused(THREE, &[image(0)]);
    refused(THREE, &[image(0), image(0)]);
    refused(THREE, &[image(0), image(9)]);
    let with_text = format!("{THREE} BT /F1 12 Tf 72 700 Td (Words) Tj ET");
    refused(&with_text, &[image(1), ObjectTarget { kind: ObjectKind::Text, index: 0 }]);
}

#[test]
fn anything_drawn_between_the_members_refuses_the_group_and_says_how_to_fix_it() {
    let err = refused(
        "q 100 0 0 100 100 100 cm /Im0 Do Q BT /F1 12 Tf 72 700 Td (Between) Tj ET q 150 0 0 150 300 300 cm /Im0 Do Q",
        &[image(0), image(1)],
    );
    assert!(err.contains("next to each other") && err.contains("Bring to Front"), "{err}");
}

/// Operators that look harmless but are not: each would change what a member inherits or what
/// covers it once the group is drawn in one place.
#[test]
fn text_state_and_clip_and_cover_between_members_each_refuse_the_group() {
    for between in [
        // A text clip: BT..ET under an inherited render mode 4-7 clips what is drawn after it.
        "7 Tr BT /F1 12 Tf 72 700 Td (x) Tj ET",
        // Tf sets text state that outlives ET.
        "BT /F1 12 Tf ET",
        // The double-quote operator sets word and character spacing.
        "BT /F1 12 Tf 72 700 Td 5 3 (x) \" ET",
        "5 Tw",
        // Artwork covered by a full-page fill must stay covered.
        "0 0 600 800 re f",
        "q 0 0 1 rg 0 0 600 800 re f Q",
    ] {
        let err = refused(&format!("q 100 0 0 100 100 100 cm /Im0 Do Q {between} q 150 0 0 150 300 300 cm /Im0 Do Q"), &[image(0), image(1)]);
        assert!(err.contains("drawn between"), "{between}: {err}");
    }
}

#[test]
fn tagged_content_refuses_the_group() {
    let member = |n: &str| format!("q 100 0 0 100 {n} 100 cm /Im0 Do Q");
    for content in [
        // Marked content with an MCID inside a member.
        format!("q /Figure <</MCID 0>> BDC 100 0 0 100 100 100 cm /Im0 Do EMC Q {}", member("300")),
        // Both members inside one tagged sequence.
        format!("/P <</MCID 1>> BDC {} {} EMC", member("100"), member("300")),
        // A tagged sequence inside the second member.
        format!("{} q /Span <</MCID 2>> BDC 100 0 0 100 300 100 cm /Im0 Do EMC Q", member("100")),
        // The tag is the operand before the properties, whatever comes before it.
        format!("/OC /P <</MCID 3>> BDC {} {} EMC", member("100"), member("300")),
    ] {
        let err = refused(&content, &[image(0), image(1)]);
        assert!(err.contains("tagged"), "{content}: {err}");
    }
}

#[test]
fn layer_and_artifact_marked_content_does_not_block_the_group() {
    group_text("/OC /MC0 BDC /Artifact BMC q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q EMC EMC");
}

#[test]
fn artifact_marked_content_with_properties_does_not_block_the_group() {
    group_text("/Artifact <</Type /Pagination>> BDC q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q EMC");
}

#[test]
fn marked_content_with_properties_but_no_mcid_is_refused_as_tagged() {
    let err = refused(&format!("/Span <</ActualText (x)>> BDC {THREE} EMC"), &[image(0), image(1)]);
    assert!(err.contains("tagged"), "{err}");
}

#[test]
fn an_image_that_is_itself_tagged_refuses_the_group() {
    let mut doc = page_with(THREE, "/StructParent 0");
    let err = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap_err().to_string();
    assert!(err.contains("tagged"), "{err}");
}

#[test]
fn a_form_that_is_itself_tagged_refuses_the_group() {
    let form = "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /StructParents 0 /Length 12 >>\nstream\n0 0 1 1 re f\nendstream";
    let mut doc = page_raw(THREE, form, "");
    let err = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap_err().to_string();
    assert!(err.contains("tagged"), "{err}");
}

const PATTERNS: &str = "/Pattern << /P0 7 0 R >> /ColorSpace << /Cs0 [/Pattern /DeviceRGB] /Cs1 [/ICCBased 7 0 R] >>";

#[test]
fn a_pattern_colour_in_force_at_a_member_refuses_the_group() {
    let member = "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q";
    for content in [
        // Set before the members, under a scaling matrix, as a producer that flips or scales would.
        format!("1.5 0 0 1.5 0 0 cm /Pattern cs /P0 scn {member}"),
        format!("1.5 0 0 1.5 0 0 cm /Pattern CS /P0 SCN {member}"),
        // Through a named colour space resource.
        format!("/Cs0 cs 1 0 0 /P0 scn {member}"),
        // Set inside a member, before a stencil mask or a form paints.
        "q 100 0 0 100 100 100 cm /Pattern cs /P0 scn /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q".to_string(),
        // An unknown colour space name is treated as a pattern.
        format!("/Missing cs {member}"),
        // The last operand names the colour space; a surplus one before it does not hide a pattern.
        format!("1.5 0 0 1.5 0 0 cm /DeviceGray /Pattern cs /P0 scn {member}"),
        format!("1.5 0 0 1.5 0 0 cm /DeviceGray /Pattern CS /P0 SCN {member}"),
        // A colour operator without its numbers does not end the pattern.
        format!("/Pattern cs /P0 scn rg {member}"),
        format!("/Pattern CS /P0 SCN 0 0 0 K {member}"),
        // A pattern picked by name paints without a pattern colour space.
        format!("1.5 0 0 1.5 0 0 cm 0 g /P0 scn {member}"),
        format!("1.5 0 0 1.5 0 0 cm 0 G /P0 SCN {member}"),
    ] {
        let mut doc = page_full(&content, "", PATTERNS);
        let before = page_content_bytes(&doc, 0);
        let err = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap_err().to_string();
        assert!(err.contains("pattern"), "{content}: {err}");
        assert_eq!(page_content_bytes(&doc, 0), before, "a refusal changes nothing");
    }
}

#[test]
fn a_colour_space_that_reaches_a_pattern_through_a_reference_refuses_the_group() {
    let member = "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q";
    // Object 7 is the name /Pattern; object 99 does not exist.
    let spaces = "/ColorSpace << /CsI [7 0 R /DeviceRGB] /CsN 7 0 R /CsD 99 0 R /CsE [99 0 R] >>";
    let xobj = "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 8 >>\nstream\n\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\nendstream";
    for name in ["CsI", "CsN", "CsD", "CsE"] {
        let content = format!("1.5 0 0 1.5 0 0 cm /{name} cs 1 0 0 /P1 scn {member}");
        let mut doc = page_objects(&content, xobj, spaces, &["/Pattern"]);
        let before = page_content_bytes(&doc, 0);
        let err = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap_err().to_string();
        assert!(err.contains("pattern"), "{name}: {err}");
        assert_eq!(page_content_bytes(&doc, 0), before, "a refusal changes nothing");
    }
}

#[test]
fn a_pattern_that_is_no_longer_in_force_or_never_reaches_a_member_does_not_refuse() {
    let member = "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q";
    for content in [
        // Restored by Q before the members.
        format!("q /Pattern cs /P0 scn 0 0 5 5 re f Q {member}"),
        // Replaced by a device colour.
        format!("/Pattern cs /P0 scn 0.5 g {member}"),
        // A non-pattern named space.
        format!("/Cs1 cs {member}"),
        // A pattern used only after the members.
        format!("{member} /Pattern cs /P0 scn 0 0 5 5 re f"),
    ] {
        let mut doc = page_full(&content, "", PATTERNS);
        group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap_or_else(|e| panic!("{content}: {e}"));
    }
}

#[test]
fn a_shading_painted_between_the_members_refuses_the_group() {
    let err = refused("q 100 0 0 100 100 100 cm /Im0 Do Q /Sh0 sh q 150 0 0 150 300 300 cm /Im0 Do Q", &[image(0), image(1)]);
    assert!(err.contains("drawn between") && err.contains("`sh`"), "{err}");
}

#[test]
fn the_form_box_margin_is_in_points_whatever_the_scale() {
    // Everything is drawn under a 1/100 scale: a one-point margin is 100 form units.
    let mut doc = page("0.01 0 0 0.01 0 0 cm q 10000 0 0 10000 10000 10000 cm /Im0 Do Q q 10000 0 0 10000 30000 30000 cm /Im0 Do Q");
    let group = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    let form = images::page_images(&doc, 0).unwrap().get(group.index).and_then(|i| i.object).unwrap();
    let object = doc.resolve(&pdfcraft_cos::Object::Ref(form));
    let pdfcraft_cos::Object::Stream(form_stream) = object.as_ref() else { panic!("the group is a form stream") };
    let bbox: Vec<f64> = form_stream.dict.get(b"BBox").and_then(|b| b.as_array()).unwrap().iter().filter_map(|v| v.as_f64()).collect();
    assert!(near([bbox[0], bbox[1], bbox[2], bbox[3]], [9900.0, 9900.0, 40100.0, 40100.0], 1.0), "{bbox:?}");
}

/// The most entries `ungroup` accepts in one kind of resource.
const MAX_RESOURCES: usize = 4096;

const TWO: &str = "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q";

/// [`page`] whose /XObject resources hold `entries` names in all, `/Im0` among them.
fn page_with_xobjects(content: &str, entries: usize) -> Document {
    let mut doc = page(content);
    let mut xobjects = pdfcraft_cos::Dict::new();
    for n in 0..entries.saturating_sub(1) {
        xobjects.set(format!("X{n}").into_bytes(), Object::Ref(ObjRef::new(6, 0)));
    }
    xobjects.set(b"Im0".to_vec(), Object::Ref(ObjRef::new(6, 0)));
    doc.update_dict(ObjRef::new(3, 0), |d| {
        let mut res = d.get(b"Resources").and_then(Object::as_dict).cloned().unwrap_or_default();
        res.set(b"XObject".to_vec(), Object::Dict(xobjects));
        d.set(b"Resources".to_vec(), Object::Dict(res));
    })
    .unwrap();
    doc
}

#[test]
fn a_page_that_could_not_take_its_group_apart_again_refuses_the_group() {
    let mut full = page_with_xobjects(TWO, MAX_RESOURCES);
    let before = page_content_bytes(&full, 0);
    let why = group_objects(&mut full, 0, &[image(0), image(1)]).unwrap_err().to_string();
    assert!(why.contains("too many"), "{why}");
    assert_eq!(page_content_bytes(&full, 0), before, "a refusal changes nothing");

    // One entry of room is enough for the group, and the group can be ungrouped.
    let mut room = page_with_xobjects(TWO, MAX_RESOURCES - 1);
    let group = group_objects(&mut room, 0, &[image(0), image(1)]).unwrap();
    images::change_image(&mut room, 0, group.index, &ImageChange::Ungroup).unwrap();
}

#[test]
fn every_kind_of_resource_ungroup_limits_refuses_the_group() {
    let properties = |n: usize| (0..n).map(|i| format!("/P{i} << >> ")).collect::<String>();
    let mut full = page_full(TWO, "", &format!("/Properties << {} >>", properties(MAX_RESOURCES + 1)));
    let before = page_content_bytes(&full, 0);
    let why = group_objects(&mut full, 0, &[image(0), image(1)]).unwrap_err().to_string();
    assert!(why.contains("too many"), "{why}");
    assert_eq!(page_content_bytes(&full, 0), before, "a refusal changes nothing");

    let mut room = page_full(TWO, "", &format!("/Properties << {} >>", properties(MAX_RESOURCES)));
    group_objects(&mut room, 0, &[image(0), image(1)]).unwrap();
}

#[test]
fn members_larger_together_than_ungroup_reads_refuse_the_group() {
    // Two streams under the limit for one, each a member padded with white space.
    let member = |at: usize| {
        let mut data = format!("q 100 0 0 100 {at} 100 cm /Im0 Do").into_bytes();
        data.resize(33 << 20, b' ');
        data.extend_from_slice(b" Q");
        Object::Stream(Stream::flate(pdfcraft_cos::Dict::new(), &data))
    };
    let mut doc = page(TWO);
    let streams = [100, 300].map(|at| Object::Ref(doc.add(member(at))));
    doc.update_dict(ObjRef::new(3, 0), |d| d.set(b"Contents".to_vec(), Object::Array(streams.to_vec()))).unwrap();
    let before = page_content_bytes(&doc, 0);
    let why = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap_err().to_string();
    assert!(why.contains("taken apart"), "{why}");
    assert!(page_content_bytes(&doc, 0) == before, "a refusal changes nothing");
}

#[test]
fn a_member_that_leaves_a_path_open_refuses_the_group() {
    let first = "q 100 0 0 100 100 100 cm /Im0 Do Q";
    for open in ["100 100 50 50 re", "0 0 m 10 10 l", "0 0 m 10 10 l h", "0 0 m 1 1 2 2 3 3 c"] {
        let content = format!("{first} q 150 0 0 150 300 300 cm /Im0 Do {open} Q f");
        let why = refused(&content, &[image(0), image(1)]);
        assert!(why.contains("path"), "{open}: {why}");
        // Discarded inside the member, the same path leaves nothing open.
        group_text(&format!("{first} q 150 0 0 150 300 300 cm /Im0 Do {open} n Q"));
    }
}

#[test]
fn a_path_open_before_a_member_refuses_the_group() {
    let why = refused(&format!("0 0 m 10 10 l {TWO} f"), &[image(0), image(1)]);
    assert!(why.contains("shared content") || why.contains("path"), "{why}");
    let why = refused("q 100 0 0 100 100 100 cm /Im0 Do Q 0 0 m 10 10 l q 150 0 0 150 300 300 cm /Im0 Do Q f", &[image(0), image(1)]);
    assert!(!why.is_empty());
    // A `Q` does not close a path, so one left open in an earlier scope is still open at the group.
    for open in ["q 10 10 50 50 re Q", "q 0 0 m 10 10 l Q"] {
        let why = refused(&format!("{open} {TWO} f"), &[image(0), image(1)]);
        assert!(why.contains("path"), "{open}: {why}");
    }
}

#[test]
fn a_do_with_a_surplus_operand_refuses_the_group() {
    let doc = |content: &str| page_with_xobjects(content, 1);
    for content in [
        "q 100 0 0 100 100 100 cm /Im0 /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q",
        "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 /Im0 Do Q",
    ] {
        let mut d = doc(content);
        let before = page_content_bytes(&d, 0);
        let why = group_objects(&mut d, 0, &[image(0), image(1)]).unwrap_err().to_string();
        assert!(why.contains("operand"), "{why}");
        assert_eq!(page_content_bytes(&d, 0), before, "a refusal changes nothing");
    }
}

fn saved(doc: &Document) -> Vec<u8> {
    pdfcraft_cos::write_incremental(doc, &pdfcraft_cos::SaveOptions::default()).unwrap()
}

/// The page of [`TWO`] with a picture mark added by `mark` (which gets the page's own /Im0 as the picture).
fn page_with_mark(mark: impl FnOnce(&mut Document, crate::MarkSource)) -> Document {
    let mut doc = page("q 100 0 0 100 100 100 cm /Im0 Do Q");
    mark(&mut doc, crate::MarkSource { xobject: ObjRef::new(6, 0), size: (4.0, 2.0), image: true });
    doc
}

#[test]
fn objects_from_a_watermark_stream_and_the_page_refuse_the_group_and_change_nothing() {
    for n in 0..3 {
        let mut doc = page_with_mark(|d, s| match n {
            0 => crate::add_watermark(d, &[0], &crate::Watermark { source: Some(s), behind: true, ..Default::default() }, false).unwrap(),
            1 => crate::add_watermark(d, &[0], &crate::Watermark { source: Some(s), behind: false, ..Default::default() }, false).unwrap(),
            _ => crate::add_background(d, &[0], &crate::Background { source: Some(s), ..Default::default() }, false).unwrap(),
        });
        assert_eq!(images::page_images(&doc, 0).unwrap().len(), 2, "mark {n}");
        let before = saved(&doc);
        for order in [[image(0), image(1)], [image(1), image(0)]] {
            let why = group_objects(&mut doc, 0, &order).unwrap_err().to_string();
            assert!(why.contains("watermark, background, header or footer"), "mark {n}: {why}");
            assert_eq!(saved(&doc), before, "mark {n}: a refusal changes nothing");
        }
    }
}

#[test]
fn page_images_in_different_plain_streams_still_group() {
    let mut doc = page("q 100 0 0 100 100 100 cm /Im0 Do Q");
    let second = doc.add(Object::Stream(Stream::flate(pdfcraft_cos::Dict::new(), b"q 150 0 0 150 300 300 cm /Im0 Do Q")));
    doc.update_dict(ObjRef::new(3, 0), |d| {
        d.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(4, 0)), Object::Ref(second)]));
    })
    .unwrap();
    assert_eq!(images::page_images(&doc, 0).unwrap().len(), 2);
    group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    assert_eq!(images::page_images(&doc, 0).unwrap().len(), 1);
}

#[test]
fn an_unreadable_inline_image_between_members_refuses_the_group() {
    let content = ("q 100 0 0 100 100 100 cm /Im0 Do Q BI /W 1 /H 1 /BPC 8 /CS /G 7 ID \u{7f} EI q 150 0 0 150 300 300 cm /Im0 Do Q").to_string();
    assert!(pdfcraft_content::parse(content.as_bytes()).ambiguous_images > 0, "the fixture must be ambiguous");
    let why = refused(&content, &[image(0), image(1)]);
    assert!(why.contains("can't be read exactly"), "{why}");
}
