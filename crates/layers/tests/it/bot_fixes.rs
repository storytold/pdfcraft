//! What a delete or merge reads and refuses: annotations written in place, appearances without
//! resources, pages that share resources, actions that name a layer, `/Order` children, answers
//! to removed comments, and operands a reader takes from the end.

use std::sync::Arc;

use pdfcraft_cos::{Document, Object};
use pdfcraft_layers::{ContentPolicy, LayerError, delete_layer, merge_layers};
use pdfcraft_testkit::Pdf;

use super::delete_safety::{at, build, bytes, stream_text};

const DRAW: &str = "/OC /L1 BDC 0 0 5 5 re f EMC";

fn annot(extra: &str) -> String {
    format!("<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] {extra} >>")
}

#[test]
fn an_annotation_on_the_layer_written_in_the_pages_list_is_refused_not_left_behind() {
    let direct = annot("/OC 5 0 R");
    for (merge, keep) in [(false, true), (false, false), (true, true)] {
        let (mut doc, one, two) = build(&[DRAW], "", &direct, &[]);
        let before = bytes(&doc);
        let result = if merge {
            merge_layers(&mut doc, two, &[one]).map(|_| ())
        } else {
            delete_layer(&mut doc, one, if keep { ContentPolicy::KeepUnlayered } else { ContentPolicy::RemoveContent }).map(|_| ())
        };
        assert!(matches!(result, Err(LayerError::Damaged(_))), "{merge} {keep}: {result:?}");
        assert_eq!(bytes(&doc), before);
    }
    let (mut doc, one, _) = build(&[DRAW], "", &annot("/OC 6 0 R"), &[]);
    delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
}

#[test]
fn an_appearance_without_resources_is_cleaned_with_the_names_of_the_page_it_is_drawn_on() {
    let holder = annot("/AP << /N 8 0 R >>");
    let extra = [(holder.as_str(), None), ("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", Some(DRAW))];
    let (mut doc, one, _) = build(&["x"], "", "7 0 R", &extra);
    delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered).unwrap();
    let text = stream_text(&doc, 8);
    assert!(!text.contains("/L1") && text.contains("re f"), "{text}");
}

#[test]
fn a_page_whose_inherited_resources_cannot_be_traced_up_its_tree_is_refused() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /Order [5 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Properties << /L1 5 0 R >> >> >>")
        .obj("<< /Type /Page /MediaBox [0 0 10 10] /Contents 4 0 R >>")
        .stream("", DRAW)
        .obj("<< /Type /OCG /Name (One) >>");
    let mut doc = Document::open(Arc::new(pdf.build())).unwrap();
    let result = delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered);
    assert!(matches!(result, Err(LayerError::Damaged(_))), "{result:?}");
}

#[test]
fn pages_that_share_one_resource_dictionary_are_read_once() {
    let pages = 10_100u32;
    let first = 5u32;
    let kids: String = (first..first + pages).map(|n| format!("{n} 0 R ")).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R] /D << /Order [4 0 R] >> >> >>")
        .obj(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"))
        .obj("<< /Properties << /L1 4 0 R >> >>")
        .obj("<< /Type /OCG /Name (One) >>");
    for _ in 0..pages {
        pdf = pdf.obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources 3 0 R >>");
    }
    let mut doc = Document::open(Arc::new(pdf.build())).unwrap();
    delete_layer(&mut doc, at(4), ContentPolicy::KeepUnlayered).unwrap();
}

#[test]
fn a_rule_whose_policy_is_an_indirect_name_is_not_taken_for_the_layer() {
    let on_rule = annot("/OC 7 0 R");
    let extra = [("<< /Type /OCMD /OCGs 5 0 R /P 8 0 R >>", None), ("/AllOff", None), (on_rule.as_str(), None)];
    let (mut doc, one, _) = build(&["x"], "", "9 0 R", &extra);
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered);
    assert_eq!(result, Err(LayerError::InMembership(7, 0)));
    assert_eq!(bytes(&doc), before);
}

fn order_doc(order: &str, layers: u32) -> Document {
    let ocgs: String = (4..4 + layers).map(|n| format!("{n} 0 R ")).collect();
    let mut pdf = Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{ocgs}] /D << /Order {order} >> >> >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>");
    for i in 0..layers {
        pdf = pdf.obj(format!("<< /Type /OCG /Name (L{i}) >>"));
    }
    Document::open(Arc::new(pdf.build())).unwrap()
}

fn show(doc: &Document, value: &Object) -> String {
    match value {
        Object::Array(items) => format!("[{}]", items.iter().map(|i| show(doc, i)).collect::<Vec<_>>().join(" ")),
        Object::Ref(_) if doc.resolve(value).as_array().is_some() => show(doc, &doc.resolve(value)),
        Object::Ref(r) => r.num.to_string(),
        Object::String(_) => "(s)".to_string(),
        _ => "?".to_string(),
    }
}

fn order(doc: &Document) -> String {
    let catalog = doc.get(doc.root().unwrap());
    let ocp = doc.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap());
    let d = doc.resolve(ocp.as_dict().unwrap().get(b"D").unwrap());
    show(doc, d.as_dict().unwrap().get(b"Order").unwrap())
}

#[test]
fn the_children_of_a_deleted_layer_take_its_place_in_the_order() {
    let mut doc = order_doc("[4 0 R 5 0 R [6 0 R 7 0 R]]", 4);
    delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered).unwrap();
    assert_eq!(order(&doc), "[4 6 7]");
}

#[test]
fn a_group_left_with_only_its_label_leaves_the_order() {
    let mut doc = order_doc("[4 0 R [(Group) 5 0 R] [(Other) 6 0 R]]", 3);
    delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered).unwrap();
    assert_eq!(order(&doc), "[4 [(s) 6]]");
}

#[test]
fn merging_a_layer_away_promotes_its_children_instead_of_moving_them_under_the_layer_before() {
    let mut doc = order_doc("[4 0 R [5 0 R] 6 0 R [7 0 R]]", 4);
    merge_layers(&mut doc, at(4), &[at(6)]).unwrap();
    assert_eq!(order(&doc), "[4 [5] 7]");
}

#[test]
fn a_marked_section_opened_with_a_surplus_operand_is_found() {
    let (mut doc, one, _) = build(&["(x) /OC /L1 BDC 0 0 5 5 re f EMC"], "", "", &[]);
    delete_layer(&mut doc, one, ContentPolicy::RemoveContent).unwrap();
    let text = stream_text(&doc, 4);
    assert!(text.contains(" n") && !text.contains("re f") && !text.contains("(x)"), "{text}");
}

#[test]
fn a_stream_that_ends_with_operands_for_the_next_stream_refuses_the_removal() {
    let (mut doc, one, _) = build(&["/OC /L1", "BDC 0 0 5 5 re f EMC"], "", "", &[]);
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, one, ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(..))), "{result:?}");
    assert_eq!(bytes(&doc), before);
}

#[test]
fn comments_that_answer_a_removed_comment_go_with_it_and_group_members_stand_alone() {
    let bodies = [annot("/OC 5 0 R"), annot("/IRT 7 0 R"), annot("/IRT 7 0 R /RT /Group"), annot("/IRT 8 0 R"), annot("")];
    let extra: Vec<(&str, Option<&str>)> = bodies.iter().map(|b| (b.as_str(), None)).collect();
    let (mut doc, one, _) = build(&["x"], "", "7 0 R 8 0 R 9 0 R 10 0 R 11 0 R", &extra);
    delete_layer(&mut doc, one, ContentPolicy::RemoveContent).unwrap();
    let page = doc.get(at(3));
    let list = doc.resolve(page.as_dict().unwrap().get(b"Annots").unwrap());
    let left: Vec<u32> = list.as_array().unwrap().iter().filter_map(Object::as_ref).map(|r| r.num).collect();
    assert_eq!(left, vec![9, 11]);
    let member = doc.get(at(9));
    assert!(member.as_dict().unwrap().get(b"IRT").is_none() && member.as_dict().unwrap().get(b"RT").is_none());
}

#[test]
fn an_action_that_shows_or_hides_the_layer_refuses_both_edits_and_one_that_names_another_does_not() {
    let link = annot("/A << /S /GoTo /Next << /S /SetOCGState /State [/Toggle 5 0 R] >> >>");
    let (mut doc, one, two) = build(&["x"], "", "7 0 R", &[(link.as_str(), None)]);
    let before = bytes(&doc);
    assert!(matches!(delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered), Err(LayerError::Damaged(_))));
    assert!(matches!(merge_layers(&mut doc, two, &[one]), Err(LayerError::Damaged(_))));
    assert_eq!(bytes(&doc), before);
    let (mut doc, _, two) = build(&["x"], "", "7 0 R", &[(link.as_str(), None)]);
    delete_layer(&mut doc, two, ContentPolicy::KeepUnlayered).unwrap();
}

#[test]
fn an_open_action_or_a_bookmark_that_names_the_layer_refuses_the_edit() {
    for catalog in ["/OpenAction << /S /SetOCGState /State [/OFF 5 0 R] >>", "/Outlines 6 0 R"] {
        let pdf = Pdf::new()
            .obj(format!("<< /Type /Catalog /Pages 2 0 R {catalog} /OCProperties << /OCGs [5 0 R] /D << /Order [5 0 R] >> >> >>"))
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>")
            .obj("<< >>")
            .obj("<< /Type /OCG /Name (One) >>")
            .obj("<< /Type /Outlines /First 7 0 R /Last 7 0 R >>")
            .obj("<< /Title (b) /Parent 6 0 R /A << /S /SetOCGState /State [/ON 5 0 R] >> >>");
        let mut doc = Document::open(Arc::new(pdf.build())).unwrap();
        let result = delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered);
        assert!(matches!(result, Err(LayerError::Damaged(_))), "{catalog}: {result:?}");
    }
}
