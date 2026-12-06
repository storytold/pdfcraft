//! Original synthetic XFA inputs, generated here under MIT OR Apache-2.0.
//! Speech selection follows XFA 3.3 pp. 505, 837–838; /TU is the alternate field name.
//! Names, hover text, suppression and group ownership are checked through generated PDF fields.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document};

use crate::{fixtures::shell, layout::Item, layout_xml, render_into};

fn template(contents: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
<pageSet><pageArea name="page"><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
{contents}
</subform></template></xdp:xdp>"#
    )
}

fn generated_field(xml: &str) -> (Document, Dict) {
    let mut doc = Document::open(Arc::new(shell(xml))).unwrap();
    render_into(&mut doc).unwrap();
    let catalog = doc.get(doc.root().unwrap());
    let acro = doc.resolve(catalog.as_dict().unwrap().get(b"AcroForm").unwrap());
    let fields = doc.resolve(acro.as_dict().unwrap().get(b"Fields").unwrap());
    let field = doc.resolve(&fields.as_array().unwrap()[0]).as_dict().unwrap().clone();
    (doc, field)
}

fn alternate_name(doc: &Document, field: &Dict) -> Option<String> {
    field.get(b"TU").and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text()))
}

fn assert_hover_help(xml: &str, expected: &str) {
    let form = layout_xml(xml).unwrap();
    let widget = form
        .pages
        .iter()
        .flat_map(|p| &p.items)
        .find_map(|i| match i {
            Item::Widget(w) => Some(w),
            _ => None,
        })
        .unwrap();
    assert_eq!(widget.tooltip.as_deref(), Some(expected), "speech must not replace hover help");
}

#[test]
fn accessible_name_falls_back_to_caption() {
    let xml = template(
        r#"<field name="internal" w="3in" h="0.4in"><ui><textEdit/></ui>
<caption><value><text>Delivery location</text></value></caption></field>"#,
    );
    let (doc, field) = generated_field(&xml);
    assert_eq!(alternate_name(&doc, &field).as_deref(), Some("Delivery location"));
}

#[test]
fn accessible_name_uses_custom_speech_without_changing_hover_help() {
    let xml = template(
        r#"<field name="internal" w="3in" h="0.4in"><ui><textEdit/></ui>
<caption><value><text>Delivery location</text></value></caption>
<assist><toolTip>Choose a location</toolTip><speak priority="custom">Delivery location, building and room</speak></assist></field>"#,
    );
    assert_hover_help(&xml, "Choose a location");
    let (doc, field) = generated_field(&xml);
    assert_eq!(field.get(b"PCXfaToolTip").unwrap().as_string().unwrap().to_text(), "Choose a location");
    assert_eq!(alternate_name(&doc, &field).as_deref(), Some("Delivery location, building and room"));
}

#[test]
fn accessible_name_disabled_speech_does_not_become_hover_text() {
    let xml = template(
        r#"<field name="internal" w="3in" h="0.4in"><ui><textEdit/></ui>
<caption><value><text>Delivery location</text></value></caption>
<assist><toolTip>Choose a location</toolTip><speak disable="1">Delivery prompt</speak></assist></field>"#,
    );
    assert_hover_help(&xml, "Choose a location");
    let (doc, field) = generated_field(&xml);
    assert_eq!(field.get(b"PCXfaToolTip").unwrap().as_string().unwrap().to_text(), "Choose a location");
    assert_eq!(field.get(b"PCXfaSpeakDisabled"), Some(&pdfcraft_cos::Object::Bool(true)));
    let name = alternate_name(&doc, &field);
    assert!(name.as_deref().is_none_or(str::is_empty), "disabled speech exposed {name:?}");
}

#[test]
fn accessible_name_belongs_to_radio_group_parent() {
    let xml = template(
        r#"<exclGroup name="delivery" layout="tb">
<assist><toolTip>Choose delivery</toolTip><speak priority="custom">Delivery method</speak></assist>
<field name="collect" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>collect</text></items></field>
<field name="courier" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>courier</text></items></field>
</exclGroup>"#,
    );
    let (doc, field) = generated_field(&xml);
    let kids = doc.resolve(field.get(b"Kids").unwrap());
    assert_eq!(kids.as_array().unwrap().len(), 2, "the named field owns both radio widgets");
    assert_eq!(alternate_name(&doc, &field).as_deref(), Some("Delivery method"));
}

#[test]
fn accessible_name_priority_moves_one_source_and_keeps_fallback_order() {
    for (priority, caption, speech, tip, name, expected) in [
        ("tooltip", "Caption", "Speech", "Help", "internal", "Help"),
        ("custom", "Caption", "Prompt", "Help", "internal", "Prompt"),
        ("caption", "Caption", "Prompt", "Help", "internal", "Caption"),
        ("name", "Caption", "Prompt", "Help", "internal", "internal"),
        ("toolTip", "Caption", "Prompt", "Help", "internal", "Help"),
        ("caption", "  ", "Prompt", "Help", "internal", "Prompt"),
        ("name", "Caption", "Prompt", "Help", "", "Prompt"),
        ("toolTip", "Caption", "Prompt", "  ", "internal", "Prompt"),
        ("custom", "Caption", "  ", "Help", "internal", "Help"),
        ("custom", "Caption", "", "", "internal", "Caption"),
        ("custom", "", "", "", "internal", "internal"),
        ("unknown", "Caption", "Prompt", "Help", "internal", "Prompt"),
        ("caption", "", "", "Help", "internal", "Help"),
        ("name", "Caption", "", "Help", "", "Help"),
        ("toolTip", "Caption", "", "", "internal", "Caption"),
    ] {
        let xml = template(&format!(
            r#"<field name="{name}" w="3in" h="0.4in"><ui><textEdit/></ui>
<caption><value><text>{caption}</text></value></caption>
<assist><speak priority="{priority}">{speech}</speak><toolTip>{tip}</toolTip></assist></field>"#
        ));
        let (doc, field) = generated_field(&xml);
        assert_eq!(
            alternate_name(&doc, &field).as_deref(),
            Some(expected),
            "priority={priority}, caption={caption:?}, speak={speech:?}, tip={tip:?}, name={name:?}"
        );
    }
}

#[test]
fn accessible_name_rich_caption_and_hover_survive_serialization() {
    let xml = template(
        r#"<field name="internal" w="3in" h="0.4in"><ui><textEdit/></ui>
<caption><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml"><p>Lieu <b>préféré</b></p></body></exData></value></caption>
<assist><speak priority="caption"/><toolTip>Choisir</toolTip></assist></field>"#,
    );
    let (doc, field) = generated_field(&xml);
    let expected = "Lieu préféré";
    assert_eq!(alternate_name(&doc, &field).as_deref(), Some(expected));
    let bytes = pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(bytes)).unwrap();
    let catalog = reopened.get(reopened.root().unwrap());
    let acro = reopened.resolve(catalog.as_dict().unwrap().get(b"AcroForm").unwrap());
    let fields = reopened.resolve(acro.as_dict().unwrap().get(b"Fields").unwrap());
    let field = reopened.resolve(&fields.as_array().unwrap()[0]);
    let field = field.as_dict().unwrap();
    assert_eq!(alternate_name(&reopened, field).as_deref(), Some(expected));
    assert_eq!(field.get(b"PCXfaToolTip").unwrap().as_string().unwrap().to_text(), "Choisir");
}

#[test]
fn accessible_name_group_caption_is_independent_of_button_assist() {
    let xml = template(
        r#"<exclGroup name="delivery" layout="tb">
<caption><value><text>Delivery method</text></value></caption>
<field name="collect" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>collect</text></items><assist><speak>Collect from depot</speak><toolTip>Collection help</toolTip></assist></field>
<field name="courier" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>courier</text></items><assist><speak disable="1">Courier prompt</speak><toolTip>Courier help</toolTip></assist></field>
</exclGroup>"#,
    );
    let (doc, field) = generated_field(&xml);
    assert_eq!(alternate_name(&doc, &field).as_deref(), Some("Delivery method"));
    let kids = doc.resolve(field.get(b"Kids").unwrap());
    let kids = kids.as_array().unwrap();
    let first = doc.resolve(&kids[0]);
    assert_eq!(alternate_name(&doc, first.as_dict().unwrap()).as_deref(), Some("Collect from depot"));
    let second = doc.resolve(&kids[1]);
    let second = second.as_dict().unwrap();
    assert_eq!(alternate_name(&doc, second), None);
    assert_eq!(second.get(b"PCXfaSpeakDisabled"), Some(&pdfcraft_cos::Object::Bool(true)));
    assert_eq!(second.get(b"PCXfaToolTip").unwrap().as_string().unwrap().to_text(), "Courier help");
}

#[test]
fn accessible_name_repeated_prompts_share_the_metadata_byte_budget() {
    // Two shared prompts exceed the test build's 1 MiB metadata allowance without drawing text.
    let prompt = "p".repeat(600_000);
    let xml = template(&format!(
        r#"<subform name="row" layout="tb"><occur initial="2" min="2" max="2"/>
<field name="entry" w="3in" h="0.3in"><ui><textEdit/></ui><assist><speak>{prompt}</speak></assist></field></subform>"#
    ));
    assert!(matches!(layout_xml(&xml), Err(crate::XfaError::TooLarge(_))));
}

#[test]
fn accessible_name_identifier_source_is_recorded_without_losing_the_spec_fallback() {
    for assist in ["", "<assist><speak priority=\"name\">Custom</speak></assist>"] {
        let (doc, field) = generated_field(&template(&format!(r#"<field name="TextField1" w="2in" h="0.3in"><ui><textEdit/></ui>{assist}</field>"#)));
        assert_eq!(alternate_name(&doc, &field).as_deref(), Some("TextField1"));
        assert_eq!(field.get(b"PCXfaNameIsIdentifier"), Some(&pdfcraft_cos::Object::Bool(true)));
    }
}

#[test]
fn accessible_name_hover_and_group_metadata_use_a_byte_budget() {
    // UTF-8 pointer help, even when speech is disabled, must count each emitted copy.
    let tip = "é".repeat(300_000);
    let xml = template(&format!(
        r#"<subform layout="tb"><occur initial="2" min="2" max="2"/>
<field name="entry" w="2in" h="0.3in"><ui><textEdit/></ui><assist><speak disable="1"/><toolTip>{tip}</toolTip></assist></field></subform>"#
    ));
    assert!(matches!(layout_xml(&xml), Err(crate::XfaError::TooLarge(_))));
    // Group metadata is conservatively charged per option, although its parent is emitted once.
    for element in ["speak", "toolTip"] {
        let disabled = if element == "toolTip" { r#"<speak disable="1"/>"# } else { "" };
        let xml = template(&format!(
            r#"<exclGroup name="group" layout="tb"><assist>{disabled}<{element}>{tip}</{element}></assist>
<field name="one" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><assist><toolTip>Own help</toolTip></assist></field>
<field name="two" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><assist><toolTip>Own help</toolTip></assist></field></exclGroup>"#
        ));
        assert!(matches!(layout_xml(&xml), Err(crate::XfaError::TooLarge(_))), "{element}");
    }
}

#[test]
fn accessible_name_split_undo_restores_metadata_budget() {
    let speech = "p".repeat(600_000);
    let xml = template(&format!(
        r#"
<draw w="7.5in" h="9.9in"><value><text>above</text></value></draw>
<field name="notes" w="7.5in" minH="3in"><ui><textEdit multiLine="1"/></ui>
<caption reserve="0.5in" placement="top"><value><text>Notes</text></value></caption>
<assist><speak>{speech}</speak></assist></field>"#
    ));
    let form = layout_xml(&xml).unwrap();
    assert!(form.pages.len() > 1);
    let widgets: Vec<_> = form.pages.iter().flat_map(|p| &p.items).filter_map(|i| if let Item::Widget(w) = i { Some(w) } else { None }).collect();
    assert_eq!(widgets.len(), 1, "the unsplittable remainder is moved whole");
    assert_eq!(widgets[0].spoken_name.text.as_deref(), Some(speech.as_str()));
}

#[test]
fn accessible_name_replaced_master_releases_only_discarded_metadata() {
    let speech = "p".repeat(600_000);
    let master = |name| {
        format!(
            r#"<pageArea name="{name}"><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/>
<field name="header" w="2in" h="0.3in"><ui><textEdit/></ui><assist><speak>{speech}</speak></assist></field></pageArea>"#
        )
    };
    let xml = format!(
        r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform layout="tb">
<pageSet>{}{}</pageSet><breakBefore targetType="pageArea" target="B"/>
<field name="body" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform></template>"#,
        master("A"),
        master("B")
    );
    let form = layout_xml(&xml).unwrap();
    assert_eq!(form.pages.len(), 1);
    assert_eq!(form.pages[0].area.as_deref(), Some("B"));
    let retained = xml.replace("<breakBefore targetType=\"pageArea\" target=\"B\"/>", "")
        .replace("</subform></template>", r#"<subform><breakBefore targetType="pageArea" target="B"/><field name="next" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform></subform></template>"#);
    assert!(matches!(layout_xml(&retained), Err(crate::XfaError::TooLarge(_))));
}
