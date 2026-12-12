//! Original synthetic XFA, MIT OR Apache-2.0; exercises the public inspection surface.
use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn call(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

#[test]
fn xfa_accessible_names_and_hover_help_reopen_through_tools() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let xml = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb"><pageSet><pageArea><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<field name="entry" w="3in" h="0.3in"><ui><textEdit/></ui><assist><toolTip>Hover help</toolTip><speak>Spoken prompt</speak></assist></field>
<field name="silent" w="3in" h="0.3in"><ui><textEdit/></ui><assist><toolTip>Silent field help</toolTip><speak disable="1">Never spoken</speak></assist></field>
<field name="caption" w="3in" h="0.3in"><ui><textEdit/></ui><caption><value><text>Caption prompt</text></value></caption></field>
<exclGroup name="method" layout="tb"><assist><speak>Delivery method</speak></assist>
<field name="collect" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>collect</text></items><caption><value><text>Collect locally</text></value></caption></field>
</exclGroup></subform></template></xdp:xdp>"#;
    std::fs::write(dir.join("input.pdf"), pdfcraft_xfa::fixtures::shell(xml)).unwrap();
    let mut a = Automation::new().with_root(dir).unwrap();
    let id = call(&mut a, "doc_open", json!({"path":"input.pdf"}))["doc"].as_u64().unwrap();
    call(&mut a, "form_set_props", json!({"doc":id,"field":"entry","tooltip":"New hover help"}));
    let before = call(&mut a, "js_run", json!({"doc":id,"script":"this.getField('entry').userName"}));
    assert_eq!(before["result"], "New hover help");
    let after =
        call(&mut a, "js_run", json!({"doc":id,"script":"this.getField('entry').userName = 'Script hover'; this.getField('entry').userName"}));
    assert_eq!(after["result"], "Script hover");
    call(&mut a, "form_set_props", json!({"doc":id,"field":"method","tooltip":"Choose delivery"}));
    call(&mut a, "js_run", json!({"doc":id,"script":"this.getField('method').userName = 'Group help'"}));
    call(&mut a, "form_add_field", json!({"doc":id,"page":1,"type":"text","rect":[20,200,120,220],"name":"ordinary"}));
    call(&mut a, "form_set_props", json!({"doc":id,"field":"ordinary","tooltip":"Old"}));
    call(
        &mut a,
        "js_run",
        json!({"doc":id,"script":"this.getField('ordinary').userName = 'New'; this.getField('silent').userName = 'Updated silent help'; this.getField('entry').userName = 'Updated hover'"}),
    );
    let form = call(&mut a, "form_fields", json!({"doc":id}));
    let info = call(&mut a, "doc_info", json!({"doc":id}));
    for f in form["fields"].as_array().unwrap() {
        let cached = info["fields"].as_array().unwrap().iter().find(|i| i["name"] == f["name"]).unwrap();
        for key in ["accessible_name", "tooltip", "speech_disabled"] {
            assert_eq!(cached[key], f[key], "{} {key} before saving", f["name"]);
        }
    }
    call(&mut a, "doc_save", json!({"doc":id,"path":"saved.pdf"}));
    let reopened = call(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    for id in [id, reopened] {
        let out = call(&mut a, "form_fields", json!({"doc":id}));
        let fields = out["fields"].as_array().unwrap();
        let find = |name: &str| fields.iter().find(|f| f["name"] == name).unwrap();
        assert_eq!(find("entry")["accessible_name"], "Spoken prompt");
        assert_eq!(find("entry")["speech_disabled"], false);
        assert_eq!(find("entry")["tooltip"], "Updated hover");
        assert_eq!(find("silent")["accessible_name"], "");
        assert_eq!(find("silent")["speech_disabled"], true);
        assert_eq!(find("silent")["tooltip"], "Updated silent help");
        assert_eq!(find("caption")["accessible_name"], "Caption prompt");
        assert!(find("caption")["tooltip"].is_null());
        assert_eq!(find("method")["accessible_name"], "Delivery method");
        assert_eq!(find("method")["widget_names"][0]["accessible_name"], "Collect locally");
        assert_eq!(find("method")["tooltip"], "Group help");
        assert_eq!(find("method")["widget_names"][0]["tooltip"], "Group help");
        let info = call(&mut a, "doc_info", json!({"doc":id}));
        let fields = info["fields"].as_array().unwrap();
        let find = |name: &str| fields.iter().find(|f| f["name"] == name).unwrap();
        assert_eq!(find("entry")["accessible_name"], "Spoken prompt");
        assert_eq!(find("entry")["speech_disabled"], false);
        assert_eq!(find("entry")["tooltip"], "Updated hover");
        assert_eq!(find("silent")["accessible_name"], "");
        assert_eq!(find("silent")["speech_disabled"], true);
        assert_eq!(find("silent")["tooltip"], "Updated silent help");
        assert_eq!(find("caption")["accessible_name"], "Caption prompt");
        assert!(find("caption")["tooltip"].is_null());
        assert_eq!(find("method")["accessible_name"], "Delivery method");
    }
}

#[test]
fn xfa_accessible_names_missing_sources_and_partial_metadata_match_tools() {
    let dir = tempfile::tempdir().unwrap();
    let xml = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform layout="tb"><pageSet><pageArea><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<field w="3in" h="0.3in"><ui><textEdit/></ui></field>
<exclGroup name="silentGroup"><assist><speak disable="1"/><toolTip>Group hover</toolTip></assist>
<field name="choice" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui></field>
<field w="2in" h="0.3in"><ui><checkButton shape="round"/></ui></field></exclGroup>
</subform></template></xdp:xdp>"#;
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdfcraft_xfa::fixtures::shell(xml))).unwrap();
    pdfcraft_xfa::render_into(&mut doc).unwrap();
    let catalog = doc.get(doc.root().unwrap());
    let acro = doc.resolve(catalog.as_dict().unwrap().get(b"AcroForm").unwrap());
    let fs = doc.resolve(acro.as_dict().unwrap().get(b"Fields").unwrap());
    let field = fs.as_array().unwrap()[0].as_ref().unwrap();
    for partial in [false, true] {
        if partial {
            doc.update_dict(field, |d| {
                d.remove(b"PCXfaToolTip");
                d.set(b"PCXfaSpeakDisabled".to_vec(), pdfcraft_cos::Object::Bool(true));
                d.set(b"TU".to_vec(), pdfcraft_cos::PdfString::text("Ordinary alternate name"));
            })
            .unwrap();
        }
        std::fs::write(dir.path().join("form.pdf"), pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()).unwrap();
        let mut a = Automation::new().with_root(dir.path()).unwrap();
        let id = call(&mut a, "doc_open", json!({"path":"form.pdf"}))["doc"].as_u64().unwrap();
        let form = call(&mut a, "form_fields", json!({"doc":id}));
        let info = call(&mut a, "doc_info", json!({"doc":id}));
        for f in form["fields"].as_array().unwrap() {
            let i = info["fields"].as_array().unwrap().iter().find(|i| i["name"] == f["name"]).unwrap();
            assert_eq!(f["accessible_name"], i["accessible_name"]);
            assert_eq!(f["speech_disabled"], i["speech_disabled"]);
            if f["name"] == "silentGroup" {
                assert_eq!(f["speech_disabled"], true);
                assert_eq!(f["widget_names"][0]["accessible_name"], "");
                assert_eq!(f["widget_names"][0]["speech_disabled"], true);
                assert_eq!(f["widget_names"][1]["accessible_name"], "");
                assert_eq!(f["widget_names"][1]["speech_disabled"], true);
            } else {
                assert_eq!(f["speech_disabled"], false);
                assert!(!f["accessible_name"].as_str().unwrap().is_empty());
            }
        }
    }
}

#[test]
fn xfa_accessible_names_joined_buttons_keep_their_help_and_allow_matching_group_edits() {
    let dir = tempfile::tempdir().unwrap();
    let xml = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform layout="tb"><pageSet><pageArea><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<exclGroup name="source" layout="tb"><assist><toolTip>Inherited help</toolTip></assist>
<field name="choice" w="2in" h="0.3in"><ui><checkButton shape="round"/></ui><caption><value><text>Choice prompt</text></value></caption></field>
</exclGroup></subform></template></xdp:xdp>"#;
    std::fs::write(dir.path().join("form.pdf"), pdfcraft_xfa::fixtures::shell(xml)).unwrap();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let id = call(&mut a, "doc_open", json!({"path":"form.pdf"}))["doc"].as_u64().unwrap();
    call(&mut a, "form_add_field", json!({"doc":id,"page":1,"type":"radio","rect":[20,100,34,114],"group":"target","export":"T"}));
    call(&mut a, "form_set_props", json!({"doc":id,"field":"target","tooltip":"Inherited help"}));
    call(&mut a, "form_set_props", json!({"doc":id,"field":"source","name":"target"}));
    call(&mut a, "form_set_props", json!({"doc":id,"field":"target","tooltip":"Updated group help"}));
    call(&mut a, "doc_save", json!({"doc":id,"path":"saved.pdf"}));
    let id = call(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    let out = call(&mut a, "form_fields", json!({"doc":id}));
    let f = out["fields"].as_array().unwrap().iter().find(|f| f["name"] == "target").unwrap();
    let w = f["widget_names"].as_array().unwrap().iter().find(|w| w["accessible_name"] == "Choice prompt").unwrap();
    assert_eq!(w["tooltip"], "Updated group help");
    assert_eq!(f["tooltip"], "Updated group help");
}
