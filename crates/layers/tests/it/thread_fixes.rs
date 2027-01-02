//! Marked content the reader does not begin, `/State` entries counted against the read budget,
//! and the children of a layer that goes out of `/Order`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use pdfcraft_cos::{Document, Object};
use pdfcraft_layers::{ContentPolicy, LayerError, delete_layer};
use pdfcraft_testkit::Pdf;

use super::delete_safety::{at, build, stream_text};

/// What stays of `content` (the page's one stream) once layer One and what it draws are gone.
fn remove_one(content: &str) -> String {
    let (mut doc, one, _) = build(&[content], "", "", &[]);
    delete_layer(&mut doc, one, ContentPolicy::RemoveContent).unwrap();
    stream_text(&doc, 4)
}

#[test]
fn a_bmc_without_a_name_does_not_keep_the_layer_open_past_its_emc() {
    let out = remove_one("/OC /L1 BDC 42 BMC 0 0 5 5 re f EMC 10 10 5 5 re f EMC");
    assert!(out.contains("10 10 5 5 re f"), "{out}");
    assert!(!out.contains("0 0 5 5 re f"), "{out}");
}

#[test]
fn a_bdc_without_a_tag_name_does_not_keep_the_layer_open_past_its_emc() {
    let out = remove_one("/OC /L1 BDC 1 2 BDC 0 0 5 5 re f EMC 10 10 5 5 re f EMC");
    assert!(out.contains("10 10 5 5 re f"), "{out}");
    assert!(!out.contains("0 0 5 5 re f"), "{out}");
}

#[test]
fn a_named_bmc_inside_the_layer_still_pairs_with_its_emc() {
    let out = remove_one("/OC /L1 BDC /Span BMC 0 0 5 5 re f EMC 3 3 5 5 re f EMC 10 10 5 5 re f");
    assert!(out.contains("10 10 5 5 re f") && !out.contains("3 3 5 5 re f") && !out.contains("0 0 5 5 re f"), "{out}");
}

#[test]
fn state_entries_count_against_the_read_budget() {
    // 100 visits of one action, each naming 20,000 other objects: two million checks in all.
    let state: String = (0..20_000).map(|_| "3 0 R ").collect();
    let annot = format!("<< /Type /Annot /Subtype /Link /Rect [0 0 1 1] /A << /S /SetOCGState /State [/OFF {state}] >> >>");
    let annots: String = (0..100).map(|_| "7 0 R ").collect();
    let (mut doc, one, _) = build(&["q Q"], "", &annots, &[(&annot, None)]);
    let started = Instant::now();
    let result = delete_layer(&mut doc, one, ContentPolicy::KeepUnlayered);
    assert!(matches!(result, Err(LayerError::Damaged(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(60));
}

/// A document whose layers are 4 (A), 5 (D), 6 (B) and 7 (C), its `/Order` as given, and `more` objects from 8 on.
fn ordered(order: &str, more: &[&str]) -> Document {
    let mut pdf = Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R 5 0 R 6 0 R 7 0 R] /D << /Order {order} >> >> >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] >>");
    for name in ["A", "D", "B", "C"] {
        pdf = pdf.obj(format!("<< /Type /OCG /Name ({name}) >>"));
    }
    for m in more {
        pdf = pdf.obj(*m);
    }
    Document::open(Arc::new(pdf.build())).unwrap()
}

/// The default configuration's `/Order`, written out.
fn order_of(doc: &Document) -> String {
    fn show(doc: &Document, o: &Object) -> String {
        match &*doc.resolve(o) {
            Object::Array(items) => format!("[{}]", items.iter().map(|i| show(doc, i)).collect::<Vec<_>>().join(" ")),
            Object::String(s) => format!("({})", s.to_text()),
            Object::Null => "null".into(),
            _ => o.as_ref().map_or("?".into(), |r| r.num.to_string()),
        }
    }
    let root = doc.root().unwrap();
    let catalog = doc.get(root);
    let props = doc.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap());
    let d = doc.resolve(props.as_dict().unwrap().get(b"D").unwrap());
    show(doc, d.as_dict().unwrap().get(b"Order").unwrap())
}

#[test]
fn a_group_with_a_label_stays_whole_when_the_layer_before_it_goes() {
    let mut doc = ordered("[4 0 R 5 0 R [(Group) 6 0 R] 7 0 R]", &[]);
    delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered).unwrap();
    assert_eq!(order_of(&doc), "[4 [(Group) 6] 7]");
}

#[test]
fn the_children_of_a_layer_that_goes_still_take_its_place() {
    let mut doc = ordered("[4 0 R 5 0 R [6 0 R] 7 0 R]", &[]);
    delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered).unwrap();
    assert_eq!(order_of(&doc), "[4 6 7]");
}

#[test]
fn an_order_that_hands_the_same_group_up_again_is_refused_not_looped() {
    let mut doc = ordered("[5 0 R 8 0 R]", &["[5 0 R 8 0 R null null null]"]);
    let result = delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered);
    assert!(matches!(&result, Err(LayerError::Damaged(m)) if m.contains("again and again")), "{result:?}");
}

#[test]
fn a_large_group_handed_up_again_ends_with_an_error_at_once() {
    let padding: String = (0..65_534).map(|_| "null ").collect();
    let group = format!("[5 0 R 8 0 R {padding}]");
    let mut doc = ordered("[5 0 R 8 0 R]", &[&group]);
    let started = Instant::now();
    let result = delete_layer(&mut doc, at(5), ContentPolicy::KeepUnlayered);
    assert!(matches!(result, Err(LayerError::Damaged(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_section_inside_another_of_the_same_layer_ends_only_itself() {
    let out = remove_one("/OC /L1 BDC /OC /L1 BDC 0 0 5 5 re f EMC 3 3 5 5 re f EMC 10 10 5 5 re f");
    assert!(!out.contains("0 0 5 5 re f") && !out.contains("3 3 5 5 re f"), "{out}");
    assert!(out.contains("10 10 5 5 re f"), "{out}");
}
