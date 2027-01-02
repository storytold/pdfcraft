//! Deleting and merging layers on a one-page document: marked content, resources, annotations,
//! forms and the catalog's lists all follow.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_layers::{ContentPolicy, LayerError, delete_layer, merge_layers};
use pdfcraft_testkit::Pdf;

const SQUARES: &str =
    "q 1 0 0 rg /OC /L1 BDC 10 10 50 50 re f EMC 0 1 0 rg /OC /L2 BDC 80 10 50 50 re f EMC /OC /A BDC 150 10 20 20 re f EMC /F1 Do Q";

struct Variant {
    content: &'static str,
    annot_subtype: &'static str,
    both_rule: bool,
}

const PLAIN: Variant = Variant { content: SQUARES, annot_subtype: "Square", both_rule: false };

const DEFAULT_CONFIG: &str = "<< /Order [5 0 R 6 0 R] /OFF [5 0 R] /Locked [5 0 R] /RBGroups [[5 0 R 6 0 R]] /AS [<< /Event /Print /Category [/Print] /OCGs [5 0 R 6 0 R] >>] >>";
const PLAIN_FORM: (&str, &str) = ("/OC 5 0 R", "0 0 5 5 re f");

fn open(v: &Variant) -> Document {
    open_with(v, DEFAULT_CONFIG, PLAIN_FORM)
}

/// The fixture with its default configuration and form (dictionary entries, content) replaced.
fn open_with(v: &Variant, config: &str, form: (&str, &str)) -> Document {
    let rule_prop = if v.both_rule { " /B 8 0 R" } else { "" };
    let bytes = Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D {config} >> >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Properties << /L1 5 0 R /L2 6 0 R /A 7 0 R{rule_prop} >> /XObject << /F1 9 0 R >> >> /Annots [10 0 R 11 0 R] >>"))
        .stream("", v.content)
        .obj("<< /Type /OCG /Name (One) >>")
        .obj("<< /Type /OCG /Name (Two) >>")
        .obj("<< /Type /OCMD /OCGs 5 0 R >>")
        .obj("<< /Type /OCMD /OCGs [5 0 R 6 0 R] >>")
        .stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] {}", form.0), form.1)
        .obj(format!("<< /Type /Annot /Subtype /{} /Rect [0 0 10 10] /OC 5 0 R >>", v.annot_subtype))
        .obj("<< /Type /Annot /Subtype /Square /Rect [20 0 30 10] /OC 6 0 R >>")
        .build();
    Document::open(Arc::new(bytes)).unwrap()
}

const ONE: ObjRef = ObjRef { num: 5, generation: 0 };
const TWO: ObjRef = ObjRef { num: 6, generation: 0 };

fn dict_of(doc: &Document, r: u32) -> pdfcraft_cos::Dict {
    doc.get(ObjRef { num: r, generation: 0 }).as_dict().cloned().unwrap()
}

fn content(doc: &Document) -> String {
    let object = doc.get(ObjRef { num: 4, generation: 0 });
    let Object::Stream(s) = &*object else { panic!("content is a stream") };
    let text = String::from_utf8(s.decoded().unwrap().to_vec()).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn page_annots(doc: &Document) -> Vec<ObjRef> {
    let page = dict_of(doc, 3);
    doc.resolve(page.get(b"Annots").unwrap()).as_array().unwrap().iter().filter_map(Object::as_ref).collect()
}

fn properties(doc: &Document) -> pdfcraft_cos::Dict {
    let page = dict_of(doc, 3);
    let res = doc.resolve(page.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    doc.resolve(res.get(b"Properties").unwrap()).as_dict().cloned().unwrap()
}

fn catalog_lists(doc: &Document, key: &[u8]) -> String {
    let catalog = dict_of(doc, 1);
    let ocp = doc.resolve(catalog.get(b"OCProperties").unwrap()).as_dict().cloned().unwrap();
    let value = if key == b"OCGs" { ocp.get(key).cloned() } else { doc.resolve(ocp.get(b"D").unwrap()).as_dict().and_then(|d| d.get(key).cloned()) };
    format!("{:?}", value.unwrap_or(Object::Null))
}

fn bytes(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

#[test]
fn delete_keeps_the_drawing_and_drops_the_layer() {
    let mut doc = open(&PLAIN);
    let out = delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
    let c = content(&doc);
    assert!(!c.contains("/L1") && !c.contains("/A BDC"), "{c}");
    assert!(c.contains("10 10 50 50 re f") && c.contains("150 10 20 20 re f"), "what it drew stays: {c}");
    assert!(c.contains("/L2 BDC"), "the other layer's content is untouched: {c}");
    assert!(properties(&doc).get(b"L1").is_none() && properties(&doc).get(b"A").is_none() && properties(&doc).get(b"L2").is_some());
    assert!(dict_of(&doc, 9).get(b"OC").is_none() && dict_of(&doc, 10).get(b"OC").is_none());
    assert_eq!(page_annots(&doc).len(), 2, "kept annotations stay on the page");
    assert_eq!((out.sections, out.streams, out.annotations, out.xobjects), (2, 1, 1, 1));
}

#[test]
fn delete_removes_every_mention_in_the_catalog() {
    let mut doc = open(&PLAIN);
    delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
    for key in [&b"OCGs"[..], b"Order", b"OFF", b"Locked"] {
        assert!(!catalog_lists(&doc, key).contains("num: 5"), "{}", String::from_utf8_lossy(key));
    }
    assert!(catalog_lists(&doc, b"Order").contains("num: 6"));
    let groups = catalog_lists(&doc, b"RBGroups");
    assert!(!groups.contains("num: 5") && groups.contains("num: 6"), "{groups}");
    let apply = catalog_lists(&doc, b"AS");
    assert!(!apply.contains("num: 5") && apply.contains("num: 6"), "{apply}");
}

#[test]
fn delete_removing_content_takes_the_drawing_with_it() {
    let mut doc = open(&PLAIN);
    let out = delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent).unwrap();
    let c = content(&doc);
    assert!(c.contains("10 10 50 50 re n") && c.contains("150 10 20 20 re n"), "painting becomes no painting: {c}");
    assert!(!c.contains("/F1 Do"), "the form on the layer is not drawn: {c}");
    assert!(c.contains("80 10 50 50 re f"), "the other layer still paints: {c}");
    assert_eq!(page_annots(&doc), vec![ObjRef { num: 11, generation: 0 }], "the annotation on the layer is gone");
    assert!(out.paints >= 2 && out.calls == 1);
}

#[test]
fn delete_removing_content_refuses_a_widget() {
    let mut doc = open(&Variant { annot_subtype: "Widget", ..PLAIN });
    let before = bytes(&doc);
    assert_eq!(delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent), Err(LayerError::HasWidget(10, 0)));
    assert_eq!(bytes(&doc), before, "a refused delete changes nothing");
    delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
}

#[test]
fn delete_refuses_a_rule_over_several_layers() {
    let mut doc = open(&Variant { content: "/OC /B BDC 0 0 5 5 re f EMC", both_rule: true, ..PLAIN });
    let before = bytes(&doc);
    assert_eq!(delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered), Err(LayerError::InMembership(8, 0)));
    assert_eq!(bytes(&doc), before);
}

#[test]
fn delete_refuses_text_that_would_shift() {
    let shifting = Variant { content: "BT /F1 12 Tf /OC /L1 BDC (gone) Tj EMC (stays) Tj ET", ..PLAIN };
    let mut doc = open(&shifting);
    assert!(matches!(delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent), Err(LayerError::ContentNotRewritable(4, 0, _))));
    let mut doc = open(&shifting);
    delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
    assert!(!content(&doc).contains("/L1"));
}

#[test]
fn delete_refuses_a_section_cut_across_streams() {
    let mut doc = open(&Variant { content: "/OC /L1 BDC 0 0 5 5 re f", ..PLAIN });
    assert!(matches!(delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent), Err(LayerError::ContentNotRewritable(4, 0, _))));
}

#[test]
fn delete_refuses_what_is_not_a_layer() {
    let mut doc = open(&PLAIN);
    assert_eq!(delete_layer(&mut doc, ObjRef { num: 3, generation: 0 }, ContentPolicy::KeepUnlayered), Err(LayerError::NotALayer(3, 0)));
}

#[test]
fn merge_points_everything_at_the_survivor() {
    let mut doc = open(&Variant { content: "/OC /B BDC 0 0 5 5 re f EMC /OC /L2 BDC 0 0 5 5 re f EMC", both_rule: true, ..PLAIN });
    let out = merge_layers(&mut doc, ONE, &[TWO]).unwrap();
    assert_eq!(properties(&doc).get(b"L2").and_then(Object::as_ref), Some(ONE), "marked content now names the survivor");
    assert_eq!(dict_of(&doc, 11).get(b"OC").and_then(Object::as_ref), Some(ONE));
    let rule = format!("{:?}", dict_of(&doc, 8).get(b"OCGs"));
    assert!(!rule.contains("num: 6"), "{rule}");
    assert!(!catalog_lists(&doc, b"OCGs").contains("num: 6") && !catalog_lists(&doc, b"Order").contains("num: 6"));
    assert!(catalog_lists(&doc, b"OCGs").contains("num: 5"));
    assert_eq!((out.layers, out.bindings, out.objects, out.rules), (1, 1, 1, 1));
}

#[test]
fn merge_needs_another_layer_and_real_layers() {
    let mut doc = open(&PLAIN);
    assert_eq!(merge_layers(&mut doc, ONE, &[ONE]), Err(LayerError::NothingToMerge));
    assert_eq!(merge_layers(&mut doc, ONE, &[ObjRef { num: 3, generation: 0 }]), Err(LayerError::NotALayer(3, 0)));
}

fn alias_with_policy(policy: &str) -> Document {
    let mut doc = open(&PLAIN);
    let mut rule = dict_of(&doc, 7);
    rule.set("P", Object::Name(policy.as_bytes().to_vec()));
    doc.set_existing(ObjRef { num: 7, generation: 0 }, Object::Dict(rule)).unwrap();
    doc
}

#[test]
fn delete_refuses_a_rule_that_shows_on_a_state_other_than_on() {
    let mut doc = alias_with_policy("AllOff");
    let before = bytes(&doc);
    assert_eq!(delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered), Err(LayerError::InMembership(7, 0)));
    assert_eq!(bytes(&doc), before);
    let mut doc = alias_with_policy("AllOn");
    delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
}

#[test]
fn delete_refuses_text_hidden_by_a_clipping_render_mode() {
    let clipped = Variant { content: "BT 7 Tr /OC /L1 BDC (x) Tj EMC ET", ..PLAIN };
    let mut doc = open(&clipped);
    assert!(matches!(delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent), Err(LayerError::ContentNotRewritable(4, 0, _))));
    let mut doc = open(&Variant { content: "BT 0 Tr /OC /L1 BDC (x) Tj EMC ET", ..PLAIN });
    delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent).unwrap();
    assert!(!content(&doc).contains("(x)"), "{}", content(&doc));
}

#[test]
fn delete_replaces_a_quoted_show_with_a_move_to_the_next_line() {
    let mut doc = open(&Variant { content: "BT /OC /L1 BDC (x) ' EMC ET", ..PLAIN });
    delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent).unwrap();
    let c = content(&doc);
    assert!(c.contains("T*") && !c.contains("(x)"), "{c}");
}

#[test]
fn delete_refuses_an_ambiguous_inline_image() {
    // The image's parameters can't be read, so where it ends is a guess.
    let content = "/OC /L1 BDC BI /W 1 /H ] ID x EI EMC";
    assert!(pdfcraft_content::parse(content.as_bytes()).ambiguous_images > 0, "the fixture is ambiguous");
    let mut doc = open(&Variant { content, ..PLAIN });
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, ONE, ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(4, 0, _))), "{result:?}");
    assert_eq!(bytes(&doc), before);
}

#[test]
fn a_form_that_draws_itself_is_read_once_and_its_own_names_are_cleaned() {
    let form = ("/OC 6 0 R /Resources << /XObject << /F1 9 0 R >> /Properties << /L1 5 0 R >> >>", "/OC /L1 BDC 0 0 5 5 re f EMC /F1 Do");
    let mut doc = open_with(&PLAIN, DEFAULT_CONFIG, form);
    delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
    let object = doc.get(ObjRef { num: 9, generation: 0 });
    let Object::Stream(stream) = &*object else { panic!("the form is a stream") };
    let text = String::from_utf8(stream.decoded().unwrap().to_vec()).unwrap();
    assert!(!text.contains("/L1") && text.contains("0 0 5 5 re f") && text.contains("/F1 Do"), "{text}");
}

#[test]
fn delete_refuses_a_configuration_too_big_or_too_deep_to_edit() {
    let long = format!("<< /OFF [{}] >>", "6 0 R ".repeat(70_000));
    let mut doc = open_with(&PLAIN, &long, PLAIN_FORM);
    let before = bytes(&doc);
    assert!(matches!(delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered), Err(LayerError::Damaged(_))));
    assert_eq!(bytes(&doc), before);
    let deep = format!("<< /Order {}5 0 R{} >>", "[".repeat(40), "]".repeat(40));
    let mut doc = open_with(&PLAIN, &deep, PLAIN_FORM);
    let before = bytes(&doc);
    assert!(matches!(delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered), Err(LayerError::Damaged(_))));
    assert_eq!(bytes(&doc), before);
}

/// A page that draws form 9, which draws a form of its own, and so on `forms` deep; layer 5 is bound on the page.
/// `annots` is the page's `/Annots` array body.
fn nested(forms: usize, annots: &str) -> Document {
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /Order [5 0 R 6 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Properties << /L1 5 0 R >> /XObject << /F1 9 0 R >> >> /Annots [{annots}] >>"))
        .stream("", "/OC /L1 BDC 0 0 5 5 re f EMC /F1 Do")
        .obj("<< /Type /OCG /Name (One) >>")
        .obj("<< /Type /OCG /Name (Two) >>")
        .obj("<< /Type /OCMD /OCGs 5 0 R >>")
        .obj("null");
    for at in 0..forms {
        let next = 10 + at;
        pdf = pdf.stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << /F {next} 0 R >> >>"), "/F Do");
    }
    pdf = pdf.stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", "0 0 1 1 re f");
    Document::open(Arc::new(pdf.build())).unwrap()
}

#[test]
fn a_scan_that_cannot_finish_refuses_and_leaves_the_file_alone() {
    let ok = nested(5, "");
    let mut fine = ok.clone();
    delete_layer(&mut fine, ONE, ContentPolicy::KeepUnlayered).unwrap();
    for (what, mut doc) in [("forms nested too deeply", nested(40, "")), ("too many annotations", nested(1, &"3 0 R ".repeat(70_000)))] {
        let before = bytes(&doc);
        assert!(matches!(delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered), Err(LayerError::Damaged(_))), "delete: {what}");
        assert!(matches!(merge_layers(&mut doc, ONE, &[TWO]), Err(LayerError::Damaged(_))), "merge: {what}");
        assert_eq!(bytes(&doc), before, "{what}");
    }
}

#[test]
fn delete_and_merge_clean_every_configuration_and_nested_order() {
    let default = "<< /Order [[(Group) 5 0 R 6 0 R]] /ON [5 0 R 6 0 R] /OFF [5 0 R] >>";
    let build = || {
        let mut doc = open_with(&PLAIN, default, PLAIN_FORM);
        let mut ocp = doc.resolve(dict_of(&doc, 1).get(b"OCProperties").unwrap()).as_dict().cloned().unwrap();
        let alt = "<< /Name (Alt) /ON [5 0 R] /OFF [6 0 R 5 0 R] /Locked [5 0 R] /Order [5 0 R [6 0 R]] /RBGroups [[5 0 R 6 0 R]] >>";
        let alt = Document::open(Arc::new(Pdf::new().obj(alt).build())).unwrap().get(ObjRef { num: 1, generation: 0 }).as_dict().cloned().unwrap();
        ocp.set("Configs", Object::Array(vec![Object::Dict(alt)]));
        let mut catalog = dict_of(&doc, 1);
        catalog.set("OCProperties", Object::Dict(ocp));
        doc.set_existing(ObjRef { num: 1, generation: 0 }, Object::Dict(catalog)).unwrap();
        doc
    };
    let lists = |doc: &Document| {
        let ocp = doc.resolve(dict_of(doc, 1).get(b"OCProperties").unwrap()).as_dict().cloned().unwrap();
        format!("{ocp:?}")
    };
    let mut doc = build();
    delete_layer(&mut doc, ONE, ContentPolicy::KeepUnlayered).unwrap();
    assert!(!lists(&doc).contains("num: 5") && lists(&doc).contains("num: 6"), "{}", lists(&doc));
    let mut doc = build();
    merge_layers(&mut doc, ONE, &[TWO]).unwrap();
    assert!(!lists(&doc).contains("num: 6") && lists(&doc).contains("num: 5"), "{}", lists(&doc));
}

#[test]
fn merge_retargets_an_expression_and_a_refused_merge_changes_nothing() {
    let mut doc = open(&Variant { both_rule: true, ..PLAIN });
    let expr = Document::open(Arc::new(Pdf::new().obj("<< /Type /OCMD /VE [/Or 5 0 R [/Not 6 0 R]] >>").build())).unwrap();
    let expr = expr.get(ObjRef { num: 1, generation: 0 }).as_dict().cloned().unwrap();
    doc.set_existing(ObjRef { num: 8, generation: 0 }, Object::Dict(expr)).unwrap();
    merge_layers(&mut doc, ONE, &[TWO]).unwrap();
    let rule = format!("{:?}", dict_of(&doc, 8).get(b"VE"));
    assert!(!rule.contains("num: 6") && rule.contains("num: 5"), "{rule}");
    assert_eq!(rule.matches("num: 5").count(), 2, "the Not now names the survivor too: {rule}");
    let mut doc = open(&PLAIN);
    let before = bytes(&doc);
    assert!(merge_layers(&mut doc, ONE, &[ONE]).is_err() && merge_layers(&mut doc, ONE, &[ObjRef { num: 3, generation: 0 }]).is_err());
    assert_eq!(bytes(&doc), before);
}
