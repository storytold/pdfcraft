//! Deleting and merging never change what stays, and refuse when the file can't be read whole:
//! state across a page's content streams, quoted shows, rules written in place, appearances on a
//! layer, shared arrays and generation aliases.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_layers::{ContentPolicy, LayerError, delete_layer, merge_layers, properties, set_properties};
use pdfcraft_testkit::Pdf;

pub(super) fn at(num: u32) -> ObjRef {
    ObjRef { num, generation: 0 }
}

pub(super) fn bytes(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

/// One page drawing `contents` as its content streams (objects 4 and on), then layers One and
/// Two (the next two objects, bound as /L1 and /L2), then `extra` objects (a stream when it has
/// content). `config` is the default configuration's extra entries, `annots` the page's `/Annots`.
pub(super) fn build(contents: &[&str], config: &str, annots: &str, extra: &[(&str, Option<&str>)]) -> (Document, ObjRef, ObjRef) {
    let n = u32::try_from(contents.len()).unwrap();
    let (one, two) = (4 + n, 5 + n);
    let refs: String = (4..4 + n).map(|i| format!("{i} 0 R ")).collect();
    let mut pdf = Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{one} 0 R {two} 0 R] /D << /Order [{one} 0 R {two} 0 R] {config} >> >> >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents [{refs}] /Resources << /Properties << /L1 {one} 0 R /L2 {two} 0 R >> >> /Annots [{annots}] >>"));
    for c in contents {
        pdf = pdf.stream("", c);
    }
    pdf = pdf.obj("<< /Type /OCG /Name (One) >>").obj("<< /Type /OCG /Name (Two) >>");
    for (body, content) in extra {
        pdf = match content {
            Some(c) => pdf.stream(body, c),
            None => pdf.obj(body),
        };
    }
    (Document::open(Arc::new(pdf.build())).unwrap(), at(one), at(two))
}

pub(super) fn stream_text(doc: &Document, num: u32) -> String {
    let object = doc.get(at(num));
    let Object::Stream(s) = &*object else { panic!("object {num} is a stream") };
    String::from_utf8(s.decoded().unwrap().to_vec()).unwrap()
}

fn stream_dict(doc: &Document, num: u32) -> pdfcraft_cos::Dict {
    let object = doc.get(at(num));
    let Object::Stream(s) = &*object else { panic!("object {num} is a stream") };
    s.dict.clone()
}

fn refuses_remove(contents: &[&str]) {
    let (mut doc, one, _) = build(contents, "", "", &[]);
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, one, ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(..))), "{contents:?}: {result:?}");
    assert_eq!(bytes(&doc), before, "{contents:?}");
}

#[test]
fn text_removed_at_the_end_of_one_stream_is_not_followed_by_text_that_would_move() {
    refuses_remove(&["BT /OC /L1 BDC (gone) Tj EMC", "(stays) Tj ET"]);
    let (mut doc, one, _) = build(&["BT /OC /L1 BDC (gone) Tj EMC 0 0 Td", "(stays) Tj ET"], "", "", &[]);
    delete_layer(&mut doc, one, ContentPolicy::RemoveContent).unwrap();
    assert!(stream_text(&doc, 5).contains("(stays) Tj"));
}

#[test]
fn a_clipping_render_mode_set_in_an_earlier_stream_still_refuses_removed_text() {
    refuses_remove(&["BT 7 Tr", "/OC /L1 BDC (x) Tj EMC ET"]);
}

#[test]
fn a_stream_drawn_after_different_content_on_two_pages_is_refused() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [7 0 R] /D << /Order [7 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents [5 0 R 6 0 R] /Resources << /Properties << /L1 7 0 R >> >> >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents [6 0 R] /Resources << /Properties << /L1 7 0 R >> >> >>")
        .stream("", "BT")
        .stream("", "/OC /L1 BDC (x) Tj EMC ET")
        .obj("<< /Type /OCG /Name (One) >>");
    let mut doc = Document::open(Arc::new(pdf.build())).unwrap();
    let before = bytes(&doc);
    assert!(matches!(delete_layer(&mut doc, at(7), ContentPolicy::RemoveContent), Err(LayerError::ContentNotRewritable(6, 0, _))));
    assert_eq!(bytes(&doc), before);
}

#[test]
fn a_removed_quoted_show_leaves_the_text_after_it_displaced() {
    refuses_remove(&["BT /OC /L1 BDC (gone) ' EMC (stays) Tj ET"]);
    refuses_remove(&["BT /OC /L1 BDC 1 2 (gone) \" EMC (stays) Tj ET"]);
}

#[test]
fn a_kept_quoted_show_starts_a_new_line_and_clears_the_displacement() {
    let (mut doc, one, _) = build(&["BT /OC /L1 BDC (gone) Tj EMC (stays) ' (more) Tj ET"], "", "", &[]);
    delete_layer(&mut doc, one, ContentPolicy::RemoveContent).unwrap();
    assert!(stream_text(&doc, 4).contains("(more) Tj"));
}

const RULE: &str = "<< /Type /OCMD /OCGs [5 0 R 6 0 R] >>";

#[test]
fn a_rule_written_in_place_that_names_the_layer_refuses_both_edits() {
    // Layers are objects 5 and 6 with one content stream.
    let cases = [
        build(&["/OC /L1 BDC EMC"], "", "", &[]).0,
        build(&["x"], "", "7 0 R", &[("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /OC << /Type /OCMD /OCGs [5 0 R 6 0 R] >> >>", None)]).0,
    ];
    let mut with_props = cases[0].clone();
    let page = with_props.get(at(3));
    let mut page = page.as_dict().cloned().unwrap();
    let mut res = page.get(b"Resources").and_then(|r| with_props.resolve(r).as_dict().cloned()).unwrap();
    let mut props = res.get(b"Properties").and_then(|p| with_props.resolve(p).as_dict().cloned()).unwrap();
    let rule = Document::open(Arc::new(Pdf::new().obj(RULE).build())).unwrap().get(at(1)).as_dict().cloned().unwrap();
    props.set("L1", Object::Dict(rule));
    res.set("Properties", Object::Dict(props));
    page.set("Resources", Object::Dict(res));
    with_props.set_existing(at(3), Object::Dict(page)).unwrap();
    for mut doc in [with_props, cases[1].clone()] {
        let before = bytes(&doc);
        assert_eq!(delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered), Err(LayerError::DirectRule));
        assert_eq!(merge_layers(&mut doc, at(5), &[at(6)]), Err(LayerError::DirectRule));
        assert_eq!(bytes(&doc), before);
    }
}

#[test]
fn a_rule_nested_too_deeply_to_read_refuses() {
    let deep = format!("<< /Type /OCMD /VE {}5 0 R{} >>", "[/Or ".repeat(40), "]".repeat(40));
    let (mut doc, one, _) = build(&["x"], "", "7 0 R", &[("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /OC 8 0 R >>", None), (&deep, None)]);
    let before = bytes(&doc);
    assert!(matches!(delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered), Err(LayerError::Damaged(_))));
    assert_eq!(bytes(&doc), before);
}

const APPEARANCE: &str = "<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /AP << /N 8 0 R >> >>";
const ON_ONE: (&str, Option<&str>) = ("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /OC 5 0 R", Some("0 0 9 9 re f"));

#[test]
fn an_appearance_on_the_layer_follows_the_layer() {
    let page_annots = |doc: &Document| doc.resolve(doc.get(at(3)).as_dict().unwrap().get(b"Annots").unwrap()).as_array().unwrap().len();
    let (mut doc, one, _) = build(&["x"], "", "7 0 R", &[(APPEARANCE, None), ON_ONE]);
    delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
    assert!(stream_dict(&doc, 8).get(b"OC").is_none(), "the appearance is on no layer");
    assert_eq!(page_annots(&doc), 1);
    let (mut doc, one, _) = build(&["x"], "", "7 0 R", &[(APPEARANCE, None), ON_ONE]);
    delete_layer(&mut doc, one, ContentPolicy::RemoveContent).unwrap();
    assert_eq!(page_annots(&doc), 0, "an appearance that went with its layer does not show again");
    let (mut doc, one, two) = build(&["x"], "", "7 0 R", &[(APPEARANCE, None), ON_ONE]);
    merge_layers(&mut doc, two, &[one]).unwrap();
    let dict = stream_dict(&doc, 8);
    assert_eq!(dict.get(b"OC").and_then(Object::as_ref), Some(two));
}

#[test]
fn a_rule_sharing_an_array_with_the_configuration_leaves_the_configuration_alone() {
    // Object 7 is both the default configuration's /ON and the rule's /OCGs; it names Two.
    let config = "/BaseState /OFF /ON 7 0 R";
    let extra = [("[6 0 R]", None), ("<< /Type /OCMD /OCGs 7 0 R >>", None), ("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /OC 8 0 R >>", None)];
    let (mut doc, one, two) = build(&["x"], config, "9 0 R", &extra);
    assert!(!properties(&doc, one).unwrap().visible && properties(&doc, two).unwrap().visible);
    merge_layers(&mut doc, one, &[two]).unwrap();
    assert!(!properties(&doc, one).unwrap().visible, "the layer that stays keeps its own state");
    let rule = doc.get(at(8)).as_dict().cloned().unwrap();
    let groups = format!("{:?}", doc.resolve(rule.get(b"OCGs").unwrap()));
    assert!(groups.contains("num: 5") && !groups.contains("num: 6"), "{groups}");
}

/// The layers an array object lists, by object number.
fn listed(doc: &Document, num: u32) -> Vec<u32> {
    let object = doc.get(at(num));
    let Object::Array(items) = &*object else { panic!("object {num} is an array") };
    items.iter().filter_map(|i| i.as_ref().map(|r| r.num)).collect()
}

#[test]
fn an_array_two_configuration_entries_share_loses_the_layer_once_for_both() {
    // Object 7 is both /ON and /OFF of the default configuration and names One and Two.
    let config = "/ON 7 0 R /OFF 7 0 R";
    let extra = [("[5 0 R 6 0 R]", None)];
    let (mut doc, one, two) = build(&["x"], config, "", &extra);
    delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
    assert_eq!(listed(&doc, 7), [6], "the shared array lost the deleted layer");
    let (mut doc, one, two2) = build(&["x"], config, "", &extra);
    assert_eq!(two, two2);
    merge_layers(&mut doc, one, &[two]).unwrap();
    assert_eq!(listed(&doc, 7), [5], "the shared array lost the merged layer");
}

#[test]
fn an_array_a_rule_shares_with_the_configuration_is_not_edited_by_a_refused_delete() {
    // Object 7 is the configuration's /ON and the rule's /OCGs; the rule names both layers.
    let config = "/BaseState /OFF /ON 7 0 R";
    let extra =
        [("[5 0 R 6 0 R]", None), ("<< /Type /OCMD /OCGs 7 0 R >>", None), ("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /OC 8 0 R >>", None)];
    let (mut doc, one, _) = build(&["x"], config, "9 0 R", &extra);
    let before = bytes(&doc);
    assert_eq!(
        delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered),
        Err(LayerError::InMembership(8, 0)),
        "a rule over several layers is refused"
    );
    assert_eq!(bytes(&doc), before, "the shared array is untouched");
}

/// Object 3 holds `[L]`, reached as `3 1 R` by `/OCGs` and as `3 0 R` by `/OFF`: a repaired file's
/// two ways to the one object.
fn aliased() -> Document {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs 3 1 R /D << /Order [4 0 R] /OFF 3 0 R >> >> >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "[4 0 R]",
        "<< /Type /OCG /Name (One) >>",
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        let generation = u8::from(i == 2);
        out.extend_from_slice(format!("{} {generation} obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

#[test]
fn showing_a_layer_does_not_empty_the_registry_that_a_generation_alias_shares() {
    let mut doc = aliased();
    let layer = at(4);
    let hidden = properties(&doc, layer).unwrap();
    assert!(!hidden.visible, "the fixture hides it");
    let edit = pdfcraft_layers::LayerEdit { visible: Some(true), ..Default::default() };
    set_properties(&mut doc, layer, &edit).unwrap();
    assert!(properties(&doc, layer).unwrap().visible, "still a layer, now shown");
}

/// One page drawing on layer 5 through `/L1`, where the registry names the layer as `5 1 R` and the
/// page's resources as `5 0 R`: the xref says generation 0 and the object's header 1, and the COS
/// reader accepts both.
fn aliased_layer_on_a_page() -> Document {
    let content = "/OC /L1 BDC 0 0 9 9 re f EMC";
    let objs = [
        (1, 0, "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 1 R] /D << /Order [5 1 R] >> >> >>".to_string()),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (3, 0, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 4 0 R /Resources << /Properties << /L1 5 0 R >> >> >>".to_string()),
        (4, 0, format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())),
        (5, 1, "<< /Type /OCG /Name (One) >>".to_string()),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (num, generation, body) in &objs {
        offsets.push(out.len());
        out.extend_from_slice(format!("{num} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

#[test]
fn a_layer_the_pages_name_under_another_accepted_generation_is_not_missed() {
    for policy in [ContentPolicy::RemoveContent, ContentPolicy::KeepUnlayered] {
        let mut doc = aliased_layer_on_a_page();
        let before = bytes(&doc);
        let layer = ObjRef { num: 5, generation: 1 };
        let result = delete_layer(&mut doc, layer, policy);
        assert!(matches!(result, Err(LayerError::Damaged(_))), "{policy:?}: {result:?}");
        assert_eq!(bytes(&doc), before, "{policy:?}: a refused delete changes nothing");
    }
}

#[test]
fn an_annotation_with_an_appearance_on_the_layer_and_another_off_it_is_not_removed_whole() {
    let annot = "<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /AP << /N 8 0 R /R 9 0 R >> >>";
    let normal = ("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", Some("0 0 5 5 re f"));
    let extra = [(annot, None), normal, ON_ONE];
    let (mut doc, one, _) = build(&["x"], "", "7 0 R", &extra);
    let before = bytes(&doc);
    assert_eq!(delete_layer(&mut doc, one, ContentPolicy::RemoveContent), Err(LayerError::MixedAppearances(7, 0)));
    assert_eq!(bytes(&doc), before);
    // Kept on no layer, every appearance stays and the annotation with it.
    delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
    assert!(stream_dict(&doc, 9).get(b"OC").is_none());
    let page = doc.get(at(3)).as_dict().cloned().unwrap();
    assert_eq!(doc.resolve(page.get(b"Annots").unwrap()).as_array().unwrap().len(), 1);
}

fn annot_oc(doc: &Document) -> Option<ObjRef> {
    doc.get(at(7)).as_dict().unwrap().get(b"OC").and_then(Object::as_ref)
}

#[test]
fn an_annotation_listed_only_for_its_appearance_keeps_its_own_layer() {
    let annot = "<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /OC 6 0 R /AP << /N 8 0 R >> >>";
    let (mut doc, one, two) = build(&["x"], "", "7 0 R", &[(annot, None), ON_ONE]);
    delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
    assert_eq!(annot_oc(&doc), Some(two), "the annotation stays on its own layer");
    assert!(stream_dict(&doc, 8).get(b"OC").is_none(), "the appearance that sat on the deleted layer is freed");
    let (mut doc, one, two) = build(&["x"], "", "7 0 R", &[(annot, None), ON_ONE]);
    merge_layers(&mut doc, two, &[one]).unwrap();
    assert_eq!(annot_oc(&doc), Some(two));
    assert_eq!(stream_dict(&doc, 8).get(b"OC").and_then(Object::as_ref), Some(two));
}

#[test]
fn an_annotation_whose_own_membership_rule_matches_loses_it_and_one_that_does_not_keeps_it() {
    let annot = "<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /OC 9 0 R /AP << /N 8 0 R >> >>";
    for (rule, kept) in [("<< /Type /OCMD /OCGs 5 0 R >>", false), ("<< /Type /OCMD /OCGs 6 0 R >>", true)] {
        let (mut doc, one, _) = build(&["x"], "", "7 0 R", &[(annot, None), ON_ONE, (rule, None)]);
        delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
        assert_eq!(annot_oc(&doc).is_some(), kept, "{rule}");
        assert!(stream_dict(&doc, 8).get(b"OC").is_none());
    }
}

#[test]
fn page_streams_that_each_leave_a_growing_stack_for_the_next_are_refused_not_copied() {
    let opening = "q ".repeat(100);
    let mut contents = vec!["/OC /L1 BDC 0 0 9 9 re f EMC".to_string()];
    contents.extend((0..400).map(|_| opening.clone()));
    let refs: Vec<&str> = contents.iter().map(String::as_str).collect();
    let (mut doc, one, _) = build(&refs, "", "", &[]);
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, one, ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(..))), "{result:?}");
    assert_eq!(bytes(&doc), before);
}
