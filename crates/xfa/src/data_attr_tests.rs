//! Attributes of data values as field values (XFA 3.3 p. 202, "Match Attributes"), and the
//! `matchTemplate` merge mode, where every field has a data node of its own (p. 172, p. 185).

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef};

use super::*;
use crate::data::{DataOp, FieldData, FieldDatum, parse_datasets, read_values, som_to_path, write_data_ops, write_datasets};
use crate::fixtures::shell;
use crate::layout::Item;

/// A registration form (`street`, `apt`, `code`, `city`) whose data keeps the apartment in an
/// attribute of the `street` data value and a code in an attribute of the data group.
fn registration(merge_mode: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="registration" layout="tb" {merge_mode}>
<pageSet><pageArea name="page"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
<field name="street" w="200pt" h="18pt"><ui><textEdit/></ui></field>
<field name="apt" w="200pt" h="18pt"><ui><textEdit/></ui></field>
<field name="code" w="200pt" h="18pt"><ui><textEdit/></ui></field>
<field name="city" w="200pt" h="18pt"><ui><textEdit/></ui></field>
</subform>
</template>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><registration code="G1"><street apt="2" note='kept'>99 Candlestick Lane</street><city>London</city></registration></xfa:data></xfa:datasets>
</xdp:xdp>"#
    )
}

fn fields(apt: &str) -> Vec<FieldDatum> {
    let text = |n: u32, name: &str, t: &str| FieldDatum {
        obj: ObjRef::new(n, 0),
        name: format!("registration[0].{name}[0]"),
        data: FieldData::Text(t.into()),
    };
    vec![text(90, "street", "99 Candlestick Lane"), text(91, "apt", apt), text(92, "code", ""), text(93, "city", "London")]
}

fn value_of<'a>(values: &'a [(String, FieldData)], name: &str) -> Option<&'a FieldData> {
    values.iter().find(|(n, _)| n.ends_with(&format!(".{name}[0]"))).map(|(_, v)| v)
}

fn widget_value(xdp: &str, name: &str) -> Option<String> {
    let form = layout_xml(xdp).unwrap();
    form.pages.iter().flat_map(|p| &p.items).find_map(|i| match i {
        Item::Widget(w) if w.som.ends_with(&format!(".{name}[0]")) => Some(w.value.clone()),
        _ => None,
    })?
}

#[test]
fn an_unbound_field_reads_and_writes_the_attribute_of_a_data_value_it_is_named_after() {
    let xdp = registration("");
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let values = read_values(&doc, &fields(""));
    assert_eq!(value_of(&values, "apt"), Some(&FieldData::Text("2".into())), "{values:?}");
    assert_eq!(widget_value(&xdp, "apt").as_deref(), Some("2"), "the layout shows it");
    // An attribute of a data group binds to nothing (XFA 3.3 p. 181).
    assert_eq!(value_of(&values, "code"), None, "{values:?}");
    assert_eq!(widget_value(&xdp, "code"), None);

    let w = write_datasets(&mut doc, &fields("3 & 'B'")).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let p = read_packets(&doc).unwrap().unwrap();
    let d = parse_datasets(&p.xdp).unwrap();
    assert_eq!(d.text_at(&som_to_path("registration[0].apt[0]")), Some("3 & 'B'"));
    assert!(d.get(&som_to_path("registration[0].apt[0]")).is_none(), "the value went back into the attribute, not a new element");
    // The rest of the data is as it was.
    assert_eq!(d.text_at(&som_to_path("registration[0].street[0]")), Some("99 Candlestick Lane"));
    assert!(p.xdp.contains("note='kept'") && p.xdp.contains(r#"code="G1""#), "{}", p.xdp);
    let values = read_values(&doc, &fields(""));
    assert_eq!(value_of(&values, "apt"), Some(&FieldData::Text("3 & 'B'".into())), "{values:?}");
}

#[test]
fn match_template_gives_a_field_with_no_data_a_node_of_its_own_and_binds_no_attribute() {
    let xdp = registration(r#"mergeMode="matchTemplate""#);
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    // Only direct matches bind: `apt` has no node, so the attribute does not fill it.
    let values = read_values(&doc, &fields(""));
    assert_eq!(value_of(&values, "apt"), None, "{values:?}");
    assert_eq!(widget_value(&xdp, "apt"), None);

    // Saved, every field has its node, empty ones too (XFA 3.3 p. 185); the attribute stays.
    let w = write_datasets(&mut doc, &fields("")).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let p = read_packets(&doc).unwrap().unwrap();
    let d = parse_datasets(&p.xdp).unwrap();
    for name in ["apt", "code"] {
        assert!(d.get(&som_to_path(&format!("registration[0].{name}[0]"))).is_some(), "{name}: {}", p.xdp);
    }
    assert!(p.xdp.contains(r#"apt="2""#), "{}", p.xdp);

    // The same data in the default mode: an empty field adds no node.
    let mut doc = Document::open(Arc::new(shell(&registration("")))).unwrap();
    let _ = write_datasets(&mut doc, &fields("2")).unwrap();
    let p = read_packets(&doc).unwrap().unwrap();
    assert!(parse_datasets(&p.xdp).unwrap().get(&som_to_path("registration[0].code[0]")).is_none(), "{}", p.xdp);
}

/// The registration form with its data's `<street …>…</street>` element replaced by `street`.
fn with_street(street: &str) -> String {
    registration("").replace(r#"<street apt="2" note='kept'>99 Candlestick Lane</street>"#, street)
}

fn saved(doc: &Document) -> String {
    read_packets(doc).unwrap().unwrap().xdp
}

#[test]
fn a_written_attribute_changes_only_its_value_in_the_packet() {
    let mut doc = Document::open(Arc::new(shell(&registration("")))).unwrap();
    let before = saved(&doc);
    let w = write_datasets(&mut doc, &fields("3")).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    assert_eq!(saved(&doc), before.replacen(r#"apt="2""#, r#"apt="3""#, 1));
}

#[test]
fn a_written_attribute_is_escaped_for_its_quotes_and_keeps_line_breaks_and_tabs() {
    let text = "a\nb\tc<\"&'";
    let escaped = "a&#xA;b&#x9;c&lt;&quot;&amp;&apos;";
    let mut doc = Document::open(Arc::new(shell(&registration("")))).unwrap();
    let ops = [
        DataOp::Value { path: som_to_path("registration[0].apt[0]"), text: text.into() },
        DataOp::Value { path: som_to_path("registration[0].note[0]"), text: text.into() },
    ];
    let w = write_data_ops(&mut doc, &ops, None).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let xdp = saved(&doc);
    // Each attribute keeps the quote it was written with.
    assert!(xdp.contains(&format!(r#"apt="{escaped}""#)), "{xdp}");
    assert!(xdp.contains(&format!("note='{escaped}'")), "{xdp}");
    let d = parse_datasets(&xdp).unwrap();
    for name in ["apt", "note"] {
        assert_eq!(d.text_at(&som_to_path(&format!("registration[0].{name}[0]"))), Some(text), "{name}");
    }
}

#[test]
fn an_element_named_after_the_field_wins_over_an_attribute() {
    // A second `street` with an `apt` too: without the element, `apt[1]` would bind its attribute.
    let xdp = registration("").replace("<city>", r#"<street apt="5">1 Other Road</street><apt>7</apt><city>"#);
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    assert_eq!(value_of(&read_values(&doc, &fields("")), "apt"), Some(&FieldData::Text("7".into())));
    let w = write_datasets(&mut doc, &fields("8")).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let xdp = saved(&doc);
    assert!(xdp.contains("<apt>8</apt>") && xdp.contains(r#"apt="2""#), "{xdp}");
    // Past the last `apt` element, the attribute still does not bind: a second instance is a
    // new element.
    assert_eq!(parse_datasets(&xdp).unwrap().text_at(&som_to_path("registration[0].apt[1]")), None);
    let ops = [DataOp::Value { path: som_to_path("registration[0].apt[1]"), text: "9".into() }];
    let w = write_data_ops(&mut doc, &ops, None).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let xdp = saved(&doc);
    assert!(xdp.contains("<apt>8</apt>") && xdp.contains("<apt>9</apt>"), "{xdp}");
    assert!(xdp.contains(r#"apt="2""#) && xdp.contains(r#"apt="5""#), "{xdp}");
}

#[test]
fn the_nth_attribute_so_named_binds_the_nth_instance() {
    let xdp = with_street(r#"<street apt="2">99 Candlestick Lane</street><street apt="5">1 Other Road</street>"#);
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let d = parse_datasets(&saved(&doc)).unwrap();
    assert_eq!(d.text_at(&som_to_path("registration[0].apt[1]")), Some("5"));
    // A script's write in the default mode goes into the attribute too.
    let ops = [DataOp::Value { path: som_to_path("registration[0].apt[1]"), text: "6".into() }];
    let w = write_data_ops(&mut doc, &ops, None).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let xdp = saved(&doc);
    assert!(xdp.contains(r#"<street apt="2">"#) && xdp.contains(r#"<street apt="6">"#), "{xdp}");
}

#[test]
fn a_self_closing_data_value_has_its_attribute_read_and_written() {
    let mut doc = Document::open(Arc::new(shell(&with_street(r#"<street apt="2"/>"#)))).unwrap();
    assert_eq!(value_of(&read_values(&doc, &fields("")), "apt"), Some(&FieldData::Text("2".into())));
    let mut f = fields("3");
    f[0].data = FieldData::Text(String::new());
    let w = write_datasets(&mut doc, &f).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    assert!(saved(&doc).contains(r#"<street apt="3"/>"#), "{}", saved(&doc));
}

#[test]
fn a_control_character_left_out_of_an_attribute_is_reported() {
    let mut doc = Document::open(Arc::new(shell(&registration("")))).unwrap();
    let w = write_datasets(&mut doc, &fields("3\u{1}")).unwrap();
    assert!(w.written, "{w:?}");
    assert!(saved(&doc).contains(r#"apt="3""#), "{}", saved(&doc));
    assert!(w.warnings.iter().any(|m| m.contains("apt[0]") && m.contains("left out")), "{w:?}");
}
