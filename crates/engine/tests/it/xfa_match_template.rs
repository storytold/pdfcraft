//! A script's value in a `matchTemplate` form (XFA 3.3 p. 172) is shown again after the form
//! is saved and reopened: it goes into a data node of its own, which the form binds, and not
//! into the same-named attribute, which that mode does not bind (pp. 175-176, 185), so the
//! attribute keeps its value.

use std::sync::Arc;

use pdfcraft_engine::{DataFormat, DocId, Session};

/// A `matchTemplate` form whose data keeps `apt` as an attribute of `street`, and a button
/// that sets `apt` to `4`.
fn form() -> Vec<u8> {
    let xdp = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="registration" layout="tb" mergeMode="matchTemplate">
<pageSet><pageArea name="page"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
<field name="street" w="200pt" h="18pt"><ui><textEdit/></ui></field>
<field name="apt" w="200pt" h="18pt"><ui><textEdit/></ui></field>
<field name="set" w="100pt" h="20pt"><ui><button/></ui><caption><value><text>Set</text></value></caption>
<event activity="click"><script contentType="application/x-javascript">apt.rawValue = "4";</script></event></field>
</subform>
</template>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><registration><street apt="2">99 Candlestick Lane</street></registration></xfa:data></xfa:datasets>
</xdp:xdp>"#;
    pdfcraft_xfa::fixtures::shell(xdp)
}

/// The value of the laid-out `apt` field.
fn apt(s: &Session, id: DocId) -> Option<Vec<String>> {
    s.get(id)?.form.iter().find(|f| f.name.contains("apt")).map(|f| f.value.clone())
}

#[test]
fn a_script_value_in_a_match_template_form_shows_again_after_reopening() {
    let mut s = Session::new();
    let id = s.open("form.pdf", None, Arc::new(form()), None).expect("opens");
    assert_eq!(apt(&s, id), Some(vec![]), "matchTemplate binds no attribute");
    let o = s.run_javascript(id, "", Some("set")).expect("the click runs");
    assert_eq!(o.error, None);
    let before = apt(&s, id);
    assert_eq!(before, Some(vec!["4".to_string()]), "before saving");
    let bytes = s.save_bytes(id).expect("saves");
    let doc = pdfcraft_cos::Document::open(bytes.clone()).expect("parses");
    let xdp = pdfcraft_xfa::read_packets(&doc).expect("reads").expect("has XFA").xdp;
    // The value has a data node of its own; the field's own attribute stays as it was.
    assert!(xdp.contains("<apt>4</apt>") && xdp.contains(r#"apt="2""#), "{xdp}");
    let again = s.open("again.pdf", None, bytes, None).expect("reopens");
    assert_eq!(apt(&s, again), before, "after reopening");
    // The value went into a node of its own: the attribute the mode doesn't bind is unchanged.
    let data = String::from_utf8(s.export_data(again, DataFormat::Xml, false, true).expect("exports")).expect("UTF-8");
    assert!(data.contains(r#"apt="2""#) && data.contains("<apt>4</apt>"), "{data}");
}
