//! Attributes of data values as field values (XFA 3.3 p. 202, "Match Attributes"), and the
//! `matchTemplate` merge mode, where every field has a data node of its own (p. 172, p. 185).

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, SaveOptions, write_incremental};

use super::*;
use crate::data::{DataOp, FieldData, FieldDatum, parse_datasets, read_values, som_to_path, write_data_ops, write_data_ops_with, write_datasets};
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

#[test]
fn two_fields_bound_to_one_empty_attribute_keep_one_value_and_warn() {
    let mut doc = Document::open(Arc::new(shell(&with_street(r#"<street apt="">99 Candlestick Lane</street>"#)))).unwrap();
    let mut f = fields("A");
    f.push(FieldDatum { obj: ObjRef::new(94, 0), name: "registration[0].apt[0]".into(), data: FieldData::Text("B".into()) });
    let w = write_datasets(&mut doc, &f).unwrap();
    assert!(w.warnings.iter().any(|m| m.contains("same data node")), "{w:?}");
    let xdp = saved(&doc);
    // One edit of the empty span is kept; the two are not run together.
    assert!(xdp.contains(r#"apt="A""#) || xdp.contains(r#"apt="B""#), "{xdp}");
}

/// Three `apt` fields where the data holds two `apt` attributes, written `zip`-style.
fn apt_fields(values: [&str; 3]) -> Vec<FieldDatum> {
    (0..3)
        .map(|i| FieldDatum {
            obj: ObjRef::new(95 + i as u32, 0),
            name: format!("registration[0].apt[{i}]"),
            data: FieldData::Text(values[i].into()),
        })
        .collect()
}

#[test]
fn an_instance_past_the_attributes_writes_them_all_as_elements() {
    let two = with_street(r#"<street apt="2">99 Candlestick Lane</street><street apt="5">1 Other Road</street>"#);
    let at = |d: &crate::data::DataNode, i: usize| d.text_at(&som_to_path(&format!("registration[0].apt[{i}]"))).map(str::to_string);
    // Fields for all three: each reads back what it wrote.
    let mut doc = Document::open(Arc::new(shell(&two))).unwrap();
    let w = write_datasets(&mut doc, &apt_fields(["101", "201", "300"])).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let d = parse_datasets(&saved(&doc)).unwrap();
    assert_eq!([at(&d, 0), at(&d, 1), at(&d, 2)], [Some("101".into()), Some("201".into()), Some("300".into())], "{}", saved(&doc));
    // A script writing the third alone keeps the first two values.
    let mut doc = Document::open(Arc::new(shell(&two))).unwrap();
    let ops = [DataOp::Value { path: som_to_path("registration[0].apt[2]"), text: "300".into() }];
    let w = write_data_ops(&mut doc, &ops, None).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let d = parse_datasets(&saved(&doc)).unwrap();
    assert_eq!([at(&d, 0), at(&d, 1), at(&d, 2)], [Some("2".into()), Some("5".into()), Some("300".into())], "{}", saved(&doc));
    // The live data a script reads before saving holds the same three values.
    let mut live = parse_datasets(&two).unwrap();
    for op in &ops {
        live.apply(op);
    }
    assert_eq!([at(&live, 0), at(&live, 1), at(&live, 2)], [at(&d, 0), at(&d, 1), at(&d, 2)], "{live:?}");
}

/// The apartment, live and after saving, when one batch writes `ops`, with the `street` data
/// node live and reopened.
fn apt_after(ops: &[DataOp]) -> (Option<String>, Option<String>, String, crate::data::DataNode, crate::data::DataNode) {
    let xdp = registration("");
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let tpl = crate::script::template_of(&doc).unwrap();
    let mut live = parse_datasets(&xdp).unwrap();
    for op in ops {
        live.apply_for(op, &tpl);
    }
    let w = write_data_ops_with(&mut doc, &tpl, ops, None).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let apt = som_to_path("registration[0].apt[0]");
    let street = som_to_path("registration[0].street[0]");
    let read = |d: &crate::data::DataNode| d.text_at(&apt).map(str::to_string);
    let reopened = parse_datasets(&saved(&doc)).unwrap();
    let (a, b) = (live.get(&street).unwrap().clone(), reopened.get(&street).unwrap().clone());
    (read(&live), read(&reopened), saved(&doc), a, b)
}

#[test]
fn a_data_value_given_children_promotes_only_the_attributes_a_field_binds() {
    let line = DataOp::Value { path: som_to_path("registration[0].street[0].line[0]"), text: "Flat 2".into() };
    let apt = DataOp::Value { path: som_to_path("registration[0].apt[0]"), text: "3".into() };
    let note = ("note".to_string(), "kept".to_string());
    // `street` becomes a group (XFA 3.3 p. 181): `apt`, which a field binds, goes beside it as an
    // element; `note`, which no field binds, stays an attribute, live as after reopening.
    for ops in [[line.clone(), apt.clone()], [apt.clone(), line.clone()]] {
        let (live, saved, xdp, live_street, saved_street) = apt_after(&ops);
        assert_eq!((live.as_deref(), saved.as_deref()), (Some("3"), Some("3")), "{xdp}");
        assert!(xdp.contains("<apt>3</apt>") && xdp.contains("<line>Flat 2</line>") && !xdp.contains("apt="), "{xdp}");
        assert!(xdp.contains("note='kept'") && !xdp.contains("<note>"), "{xdp}");
        assert_eq!(live_street.attributes, vec![note.clone()], "live");
        assert_eq!(saved_street.attributes, vec![note.clone()], "reopened");
    }
    // Not written in the batch, the attribute's own value is the one kept.
    let (live, saved, xdp, ..) = apt_after(std::slice::from_ref(&line));
    assert_eq!((live.as_deref(), saved.as_deref()), (Some("2"), Some("2")), "{xdp}");
}

#[test]
fn the_field_save_and_template_less_script_paths_promote_only_the_bound_attributes_too() {
    let xdp = registration("");
    let apt_moved = |packet: &str| {
        assert!(packet.contains("<apt>2</apt>") && packet.contains("<line>Flat 2</line>"), "{packet}");
        assert!(packet.contains("note='kept'") && !packet.contains("<note>") && !packet.contains("apt="), "{packet}");
    };
    // A field saved under the value `street`.
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let typed = [FieldDatum { obj: ObjRef::new(90, 0), name: "registration[0].street[0].line[0]".into(), data: FieldData::Text("Flat 2".into()) }];
    assert!(write_datasets(&mut doc, &typed).unwrap().written);
    apt_moved(&saved(&doc));
    // A script edit through `write_data_ops`, which reads the template from the document.
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let line = DataOp::Value { path: som_to_path("registration[0].street[0].line[0]"), text: "Flat 2".into() };
    assert!(write_data_ops(&mut doc, &[line], None).unwrap().written);
    apt_moved(&saved(&doc));
}

#[test]
fn without_a_template_no_attribute_is_known_bound_so_all_stay() {
    let xdp = registration("");
    let line = DataOp::Value { path: som_to_path("registration[0].street[0].line[0]"), text: "Flat 2".into() };
    let mut live = parse_datasets(&xdp).unwrap();
    live.apply(&line);
    let street = live.get(&som_to_path("registration[0].street[0]")).unwrap();
    assert_eq!(street.attributes.len(), 2, "{street:?}");
    assert_eq!(live.text_at(&som_to_path("registration[0].apt[0]")), None, "a group binds no attribute (p. 181)");
}

/// An address form whose data value `address` carries an `id` no field binds.
fn address_form() -> String {
    r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
<pageSet><pageArea name="page"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
<subform name="address" layout="tb"><field name="street" w="200pt" h="18pt"><ui><textEdit/></ui></field></subform>
</subform>
</template>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><address id="7"/></form></xfa:data></xfa:datasets>
</xdp:xdp>"#
        .to_string()
}

#[test]
fn filling_a_field_under_a_value_keeps_an_attribute_no_field_binds() {
    let xdp = address_form();
    let street = som_to_path("form[0].address[0].street[0]");
    let address = som_to_path("form[0].address[0]");
    let op = DataOp::Value { path: street.clone(), text: "Main St".into() };
    let kept = vec![("id".to_string(), "7".to_string())];
    // A script edit, live and saved.
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let tpl = crate::script::template_of(&doc).unwrap();
    let mut live = parse_datasets(&xdp).unwrap();
    live.apply_for(&op, &tpl);
    assert_eq!(live.get(&address).unwrap().attributes, kept, "live");
    let w = write_data_ops_with(&mut doc, &tpl, std::slice::from_ref(&op), None).unwrap();
    assert!(w.written && w.warnings.is_empty(), "{w:?}");
    let packet = saved(&doc);
    assert!(packet.contains(r#"<address id="7"><street>Main St</street></address>"#) && !packet.contains("<id>"), "{packet}");
    let reopened = parse_datasets(&packet).unwrap();
    assert_eq!(reopened.get(&address).unwrap().attributes, kept, "reopened");
    assert_eq!(reopened.text_at(&street), Some("Main St"));
    // Typing into the field.
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let typed = [FieldDatum { obj: ObjRef::new(90, 0), name: "form[0].address[0].street[0]".into(), data: FieldData::Text("Main St".into()) }];
    assert!(write_datasets(&mut doc, &typed).unwrap().written);
    let packet = saved(&doc);
    assert!(packet.contains(r#"<address id="7"><street>Main St</street></address>"#) && !packet.contains("<id>"), "{packet}");
    // Choosing a picture under it.
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    crate::write_data_image(&mut doc, &som_to_path("form[0].address[0].photo[0]"), "image/png", b"x", None).unwrap();
    let packet = saved(&doc);
    assert!(packet.contains(r#"<address id="7">"#) && !packet.contains("<id>"), "{packet}");
}

#[test]
fn an_empty_value_at_a_missing_node_adds_nothing_live_as_in_the_packet() {
    let xdp = registration("");
    let tpl = crate::script::template_of(&Document::open(Arc::new(shell(&xdp))).unwrap()).unwrap();
    let line = DataOp::Value { path: som_to_path("registration[0].street[0].line[0]"), text: String::new() };
    let apt = som_to_path("registration[0].apt[0]");
    let mut live = parse_datasets(&xdp).unwrap();
    live.apply_for(&line, &tpl);
    assert_eq!(live, parse_datasets(&xdp).unwrap());
    assert_eq!(live.text_at(&apt), Some("2"));
}

#[test]
fn in_match_template_mode_an_empty_value_at_a_missing_node_adds_it_live_as_in_the_packet() {
    // Every value has a node of its own in matchTemplate mode (p. 185), an empty one too.
    let xdp = registration(r#"mergeMode="matchTemplate""#);
    let apt = som_to_path("registration[0].apt[0]");
    let ops = [DataOp::Value { path: apt.clone(), text: String::new() }];
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let tpl = crate::script::template_of(&doc).unwrap();
    let mut live = parse_datasets(&xdp).unwrap();
    assert!(live.get(&apt).is_none());
    live.apply_for(&ops[0], &tpl);
    let w = write_data_ops_with(&mut doc, &tpl, &ops, None).unwrap();
    assert!(w.written, "{w:?}");
    let packet = parse_datasets(&saved(&doc)).unwrap();
    assert!(packet.get(&apt).is_some(), "{}", saved(&doc));
    assert_eq!(live, packet, "{}", saved(&doc));
}

#[test]
fn in_match_template_mode_a_value_goes_to_an_element_not_a_kept_attribute_live_as_in_the_packet() {
    // A tree parsed without the template keeps `street`'s `apt="2"`; matchTemplate mode binds
    // no attribute (p. 185), so the write makes an `apt` element and promotes nothing.
    fn strip(n: &mut crate::data::DataNode) {
        n.attributes.clear();
        n.children.iter_mut().for_each(strip);
    }
    for (som, want) in [("registration[0].apt[0]", 1), ("registration[0].apt[1]", 2)] {
        let path = som_to_path(som);
        let ops = [DataOp::Value { path: path.clone(), text: "3".into() }];
        let xdp = registration(r#"mergeMode="matchTemplate""#);
        let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
        let tpl = crate::script::template_of(&doc).unwrap();
        let mut live = parse_datasets(&registration("")).unwrap();
        live.apply_for(&ops[0], &tpl);
        let w = write_data_ops_with(&mut doc, &tpl, &ops, None).unwrap();
        assert!(w.written, "{som}: {w:?}");
        let packet = parse_datasets(&saved(&doc)).unwrap();
        assert_eq!(live.get(&path).map(|n| n.text.as_str()), Some("3"), "{som}");
        let street = som_to_path("registration[0].street[0]");
        assert!(live.get(&street).is_some_and(|n| n.attributes.iter().any(|(k, v)| k == "apt" && v == "2")), "{som}");
        let apts = live.get(&som_to_path("registration[0]")).map_or(0, |r| r.children.iter().filter(|c| c.name == "apt").count());
        assert_eq!(apts, want, "{som}");
        strip(&mut live);
        assert_eq!(live, packet, "{som}: {}", saved(&doc));
    }
}

#[test]
fn an_empty_value_at_an_existing_node_or_attribute_clears_it_live_as_in_the_packet() {
    // `city` is an element; `apt` is the attribute of the `street` data value.
    for name in ["city", "apt"] {
        let path = som_to_path(&format!("registration[0].{name}[0]"));
        let ops = [DataOp::Value { path: path.clone(), text: String::new() }];
        let xdp = registration("");
        let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
        let tpl = crate::script::template_of(&doc).unwrap();
        let mut live = parse_datasets(&xdp).unwrap();
        live.apply(&ops[0]);
        let w = write_data_ops_with(&mut doc, &tpl, &ops, None).unwrap();
        assert!(w.written, "{name}: {w:?}");
        let packet = parse_datasets(&saved(&doc)).unwrap();
        assert_eq!((live.text_at(&path), packet.text_at(&path)), (Some(""), Some("")), "{name}: {}", saved(&doc));
    }
}

#[test]
fn match_template_rows_added_under_a_data_value_promote_none_of_its_attributes() {
    let xdp = registration(r#"mergeMode="matchTemplate""#);
    let ops = [DataOp::Instances { parent: som_to_path("registration[0].street[0]"), name: "line".into(), count: 1 }];
    let tpl = crate::script::template_of(&Document::open(Arc::new(shell(&xdp))).unwrap()).unwrap();
    let with_tpl = |d: &mut Document| write_data_ops_with(d, &tpl, &ops, None).unwrap();
    let parsing = |d: &mut Document| write_data_ops(d, &ops, None).unwrap();
    for (how, write) in [("with the template", &with_tpl as &dyn Fn(&mut Document) -> _), ("parsing the template", &parsing)] {
        let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
        assert!(write(&mut doc).written, "{how}");
        let xdp = saved(&doc);
        // No field binds an attribute in matchTemplate mode (p. 185), so none is copied out.
        assert!(xdp.contains("<line") && xdp.contains(r#"apt="2""#), "{how}: {xdp}");
        assert!(!xdp.contains("<apt>") && !xdp.contains("<note>"), "{how}: {xdp}");
    }
    // Live, the row is added and nothing is copied out either, as in the saved form. The tree
    // is parsed without the template, so it still holds `street`'s attributes.
    let mut live = parse_datasets(&registration("")).unwrap();
    live.apply_for(&ops[0], &tpl);
    let street = live.get(&som_to_path("registration[0].street[0]")).unwrap();
    assert_eq!(street.children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["line"], "{street:?}");
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    assert!(with_tpl(&mut doc).written);
    // The packet keeps `street`'s text beside the row as mixed content, which reads back as
    // no text; compare the nodes.
    let shape = |d: &crate::data::DataNode| {
        let r = d.get(&som_to_path("registration[0]")).unwrap();
        let s = r.children.iter().find(|c| c.name == "street").unwrap();
        let names = |n: &crate::data::DataNode| n.children.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        (names(r), names(s))
    };
    assert!(street.attributes.iter().any(|(k, v)| k == "apt" && v == "2"), "{street:?}");
    assert_eq!(shape(&live), shape(&parse_datasets(&saved(&doc)).unwrap()), "{}", saved(&doc));
}

#[test]
fn a_promoted_attribute_is_moved_so_removing_its_element_rebinds_nothing_live_as_in_the_packet() {
    // In one batch `street` gains a child and `apt` is set, then the element and the child go.
    // The attribute was moved to the element, so neither the live tree nor the packet has a
    // stale `apt` to bind once `street` is a data value again.
    let line = DataOp::Value { path: som_to_path("registration[0].street[0].line[0]"), text: "Flat 2".into() };
    let apt = DataOp::Value { path: som_to_path("registration[0].apt[0]"), text: "3".into() };
    let gone = [DataOp::Remove(som_to_path("registration[0].apt[0]")), DataOp::Remove(som_to_path("registration[0].street[0].line[0]"))];
    for first in [[line.clone(), apt.clone()], [apt.clone(), line.clone()]] {
        let ops: Vec<DataOp> = first.into_iter().chain(gone.iter().cloned()).collect();
        let (live, saved, xdp, ..) = apt_after(&ops);
        assert_eq!((live, saved), (None, None), "{xdp}");
        assert!(!xdp.contains("apt=") && !xdp.contains("<apt"), "{xdp}");
    }
}

#[test]
fn a_data_group_emptied_by_a_script_binds_its_attributes() {
    let xdp = with_street(r#"<street apt="2"><line>99 Candlestick Lane</line></street>"#);
    let doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    let mut d = parse_datasets(&saved(&doc)).unwrap();
    let apt = som_to_path("registration[0].apt[0]");
    // A group's attribute does not bind (XFA 3.3 p. 181) ...
    assert_eq!(d.text_at(&apt), None);
    // ... until its last child is removed and it is a data value (p. 202).
    d.apply(&DataOp::Remove(som_to_path("registration[0].street[0].line[0]")));
    assert_eq!(d.text_at(&apt), Some("2"));
}

#[test]
fn match_template_inherited_through_a_prototype_binds_no_attribute() {
    let xdp = registration(r##"use="#base""##).replace("<pageSet>", r#"<proto><subform id="base" mergeMode="matchTemplate"/></proto><pageSet>"#);
    let doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    assert_eq!(value_of(&read_values(&doc, &fields("")), "apt"), None);
    assert_eq!(parse_datasets(&saved(&doc)).unwrap().text_at(&som_to_path("registration[0].apt[0]")), None);
}

/// `doc` saved and opened again.
fn reopened(doc: &Document) -> Document {
    Document::open(Arc::new(write_incremental(doc, &SaveOptions::default()).unwrap())).unwrap()
}

/// What the form shows in `apt`: the field value and the laid-out widget's text.
fn apt_shown(doc: &Document) -> (Option<FieldData>, Option<String>) {
    (value_of(&read_values(doc, &fields("")), "apt").cloned(), widget_value(&saved(doc), "apt"))
}

/// `edit` applied to a fresh matchTemplate form, which then shows `4` in `apt` before saving
/// and again after it is saved and reopened, keeping the field's own `apt="2"` attribute.
fn shows_four_again(path: &str, edit: impl FnOnce(&mut Document) -> bool) {
    let mut doc = Document::open(Arc::new(shell(&registration(r#"mergeMode="matchTemplate""#)))).unwrap();
    assert!(edit(&mut doc), "{path}: written");
    let before = apt_shown(&doc);
    assert_eq!(before, (Some(FieldData::Text("4".into())), Some("4".into())), "{path}: before saving");
    let doc = reopened(&doc);
    assert_eq!(apt_shown(&doc), before, "{path}: after reopening: {}", saved(&doc));
    assert!(saved(&doc).contains(r#"apt="2""#), "{path}: {}", saved(&doc));
}

#[test]
fn in_match_template_mode_every_edit_path_shows_its_value_again_after_reopening() {
    let xdp = registration(r#"mergeMode="matchTemplate""#);
    let set = [DataOp::Value { path: som_to_path("registration[0].apt[0]"), text: "4".into() }];
    let tpl = crate::script::template_of(&Document::open(Arc::new(shell(&xdp))).unwrap()).unwrap();
    shows_four_again("field save", |d| write_datasets(d, &fields("4")).unwrap().written);
    shows_four_again("script write", |d| write_data_ops(d, &set, None).unwrap().written);
    shows_four_again("script write with the template", |d| write_data_ops_with(d, &tpl, &set, None).unwrap().written);
}

/// The registration form with a password field `pin` whose value the data holds as an attribute
/// of the `street` data value.
fn with_pin(merge_mode: &str) -> Document {
    let xdp = registration(merge_mode)
        .replace(r#"<field name="city""#, r#"<field name="pin" w="200pt" h="18pt"><ui><passwordEdit/></ui></field><field name="city""#)
        .replace(r#"apt="2""#, r#"apt="2" pin="A-17""#);
    Document::open(Arc::new(shell(&xdp))).unwrap()
}

#[test]
fn clearing_passwords_in_a_match_template_form_leaves_a_same_named_attribute_alone() {
    // matchTemplate fields bind elements only (p. 185): `pin` has no data, so nothing is cleared.
    let mut doc = with_pin(r#"mergeMode="matchTemplate""#);
    let before = saved(&doc);
    assert!(!crate::has_password_values(&doc));
    assert_eq!(crate::clear_password_values(&mut doc).unwrap(), 0);
    assert_eq!(saved(&doc), before);
    // The default mode binds that attribute, so it is a typed password and is cleared.
    let mut doc = with_pin("");
    assert_eq!(crate::clear_password_values(&mut doc).unwrap(), 1);
    assert!(!saved(&doc).contains("A-17"), "{}", saved(&doc));
}

#[test]
fn a_picture_chosen_under_a_data_value_in_a_match_template_form_promotes_none_of_its_attributes() {
    let path = som_to_path("registration[0].street[0].photo[0]");
    let mut doc = Document::open(Arc::new(shell(&registration(r#"mergeMode="matchTemplate""#)))).unwrap();
    crate::write_data_image(&mut doc, &path, "image/png", b"x", None).unwrap();
    assert!(saved(&doc).contains(r#"apt="2""#), "{}", saved(&doc));
    // The default mode moves the attributes a field binds of the data value that becomes a group.
    let mut doc = Document::open(Arc::new(shell(&registration("")))).unwrap();
    crate::write_data_image(&mut doc, &path, "image/png", b"x", None).unwrap();
    assert!(!saved(&doc).contains(r#"apt="2""#), "{}", saved(&doc));
    // Only those a field binds: `note` stays an attribute.
    assert!(saved(&doc).contains("note='kept'") && !saved(&doc).contains("<note>"), "{}", saved(&doc));
}

#[test]
fn in_match_template_mode_an_empty_widget_sharing_a_missing_node_keeps_the_typed_value() {
    let typed = FieldDatum { obj: ObjRef::new(92, 0), name: "registration[0].code[0]".into(), data: FieldData::Text("G2".into()) };
    let empty = FieldDatum { obj: ObjRef::new(94, 0), name: "registration[0].code[0]".into(), data: FieldData::Text(String::new()) };
    for widgets in [[typed.clone(), empty.clone()], [empty.clone(), typed.clone()]] {
        let mut doc = Document::open(Arc::new(shell(&registration(r#"mergeMode="matchTemplate""#)))).unwrap();
        assert!(write_datasets(&mut doc, &widgets).unwrap().written);
        assert!(saved(&doc).contains("<code>G2</code>"), "{}", saved(&doc));
    }
}

/// The registration form with a picture field `photo` after `city`.
fn with_photo_field(merge_mode: &str) -> String {
    registration(merge_mode).replace("</subform>", r#"<field name="photo" w="72pt" h="72pt"><ui><imageEdit/></ui></field></subform>"#)
}

#[test]
fn a_chosen_picture_is_shown_in_its_own_field_after_saving_and_reopening() {
    let path = som_to_path("registration[0].photo[0]");
    let png = crate::fixtures::tiny_png();
    for mode in ["", r#"mergeMode="matchTemplate""#] {
        let mut doc = Document::open(Arc::new(shell(&with_photo_field(mode)))).unwrap();
        let w = crate::write_data_image(&mut doc, &path, "image/png", &png, None).unwrap();
        assert!(w.written, "{mode}: {w:?}");
        let doc = reopened(&doc);
        let xdp = saved(&doc);
        let form = layout_xml(&xdp).unwrap();
        let items = &form.pages[0].items;
        let field = items.iter().find_map(|i| match i {
            Item::Widget(w) if w.som.ends_with(".photo[0]") => Some(w.rect),
            _ => None,
        });
        let field = field.unwrap_or_else(|| panic!("{mode}: no photo field in {xdp}"));
        let pictures: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                Item::Image { rect, data, content_type } => Some((*rect, data.to_vec(), content_type.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(pictures.len(), 1, "{mode}: {xdp}");
        let (rect, data, _) = &pictures[0];
        // The laid-out picture carries no content type of its own; the packet does (below).
        assert_eq!(data, &png, "{mode}: the picture the user chose");
        assert!(xdp.contains(r#"contentType="image/png""#), "{mode}: {xdp}");
        // Drawn inside the photo field's box, not beside another field.
        let eps = 1e-6;
        assert!(rect.x >= field.x - eps && rect.y >= field.y - eps, "{mode}: {rect:?} in {field:?}");
        assert!(rect.x + rect.w <= field.x + field.w + eps && rect.y + rect.h <= field.y + field.h + eps, "{mode}: {rect:?} in {field:?}");
        // The text fields keep what they showed.
        // The default mode binds `apt` to the attribute; `matchTemplate` binds no attribute.
        let apt = if mode.is_empty() { Some("2") } else { None };
        assert_eq!(widget_value(&xdp, "apt").as_deref().filter(|v| !v.is_empty()), apt, "{mode}");
        assert_eq!(widget_value(&xdp, "city").as_deref(), Some("London"), "{mode}");
        assert!(xdp.contains(r#"apt="2""#), "{mode}: {xdp}");
    }
}
