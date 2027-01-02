//! Field actions written back through the tool table keep a script `form_actions` didn't read
//! (#8000): an agent changes one trigger and gives the rest back as listed.

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

fn pdf_of(objs: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A button that runs one 33 MiB script on Mouse Up and again on Blur: reading its actions, the
/// second is past the script allowance.
fn form() -> Vec<u8> {
    let js = " ".repeat(33 << 20);
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (btn) /Rect [20 250 180 270] /P 3 0 R /A 5 0 R /AA << /Bl 5 0 R >> >>".into(),
        "<< /S /JavaScript /JS 6 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{js}\nendstream", js.len()),
    ])
}

/// Checks that `form_set_actions` declares every key of each item `form_actions` listed, with
/// the value's type among those it allows, so an MCP client that checks arguments against the
/// schema sends the list back as it was given.
fn assert_schema_takes(listed: &Value) {
    let tool = pdfcraft_automation::tools().into_iter().find(|t| t.name == "form_set_actions").unwrap();
    let props = &tool.input_schema["properties"]["actions"]["items"]["properties"];
    for item in listed["actions"].as_array().unwrap() {
        for (key, value) in item.as_object().unwrap() {
            let declared = &props[key.as_str()]["type"];
            let types: Vec<&str> = match declared {
                Value::Array(t) => t.iter().filter_map(Value::as_str).collect(),
                other => other.as_str().into_iter().collect(),
            };
            let kind = match value {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "integer",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            assert!(types.contains(&kind), "form_set_actions doesn't take {key}: {kind} as form_actions lists it");
        }
    }
}

fn trigger<'a>(listed: &'a Value, id: &str) -> &'a Value {
    listed["actions"].as_array().and_then(|a| a.iter().find(|x| x["trigger"] == id)).unwrap_or(&Value::Null)
}

#[test]
fn writing_back_listed_actions_keeps_a_script_that_was_not_read() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-form-actions-not-read-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("form.pdf"), form()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = tool(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let listed = tool(&mut a, "form_actions", json!({ "doc": doc, "field": "btn" }));
    assert_eq!(trigger(&listed, "on_blur")["not_read"], true, "the Blur script is listed as not read, not as an empty one");
    assert_schema_takes(&listed);
    // Mouse Up becomes a link; everything else goes back as listed.
    let actions: Vec<Value> = listed["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| if x["trigger"] == "mouse_up" { json!({ "trigger": "mouse_up", "url": "https://example.com/" }) } else { x.clone() })
        .collect();
    tool(&mut a, "form_set_actions", json!({ "doc": doc, "field": "btn", "actions": actions }));
    tool(&mut a, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
    let saved = tool(&mut a, "doc_open", json!({ "path": "out.pdf" }))["doc"].as_u64().unwrap();
    let reread = tool(&mut a, "form_actions", json!({ "doc": saved, "field": "btn" }));
    assert_eq!(trigger(&reread, "mouse_up")["url"], "https://example.com/", "Mouse Up is the new link");
    // Mouse Up no longer spends the allowance, so the Blur script now reads whole.
    let blur = trigger(&reread, "on_blur")["javascript"].as_str().map(str::len);
    assert_eq!(blur, Some(33 << 20), "the Blur script is still in the file");
    std::fs::remove_dir_all(&dir).ok();
}

/// An action of a type the Actions tab doesn't edit (Launch) is listed as `other`; given back as
/// listed while another trigger changes, it stays as it is.
#[test]
fn writing_back_listed_actions_keeps_an_action_of_another_type() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-form-actions-other-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let form = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (btn) /Rect [20 250 180 270] /P 3 0 R /A << /S /Launch /F (notes.txt) >> >>".into(),
    ]);
    std::fs::write(dir.join("form.pdf"), form).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = tool(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let listed = tool(&mut a, "form_actions", json!({ "doc": doc, "field": "btn" }));
    assert_eq!(trigger(&listed, "mouse_up")["other"], "Launch");
    assert_schema_takes(&listed);
    let mut actions = listed["actions"].as_array().unwrap().clone();
    actions.push(json!({ "trigger": "mouse_enter", "url": "https://example.com/" }));
    tool(&mut a, "form_set_actions", json!({ "doc": doc, "field": "btn", "actions": actions }));
    tool(&mut a, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
    let saved = tool(&mut a, "doc_open", json!({ "path": "out.pdf" }))["doc"].as_u64().unwrap();
    let reread = tool(&mut a, "form_actions", json!({ "doc": saved, "field": "btn" }));
    assert_eq!(trigger(&reread, "mouse_up")["other"], "Launch", "the Launch action is kept");
    assert_eq!(trigger(&reread, "mouse_enter")["url"], "https://example.com/", "the new trigger is written");
    // The reader names the action's type alone, so its file is looked up in the saved widget.
    let bytes = std::fs::read(dir.join("out.pdf")).unwrap();
    let file = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    let widget = file.get(pdfcraft_cos::ObjRef::new(4, 0));
    let action = widget.as_dict().and_then(|d| d.get(b"A")).map(|a| file.resolve(a));
    let target = action.as_ref().and_then(|a| a.as_dict()?.get(b"F")?.as_string().map(pdfcraft_cos::PdfString::to_text));
    assert_eq!(target.as_deref(), Some("notes.txt"), "the Launch action keeps its file");
    std::fs::remove_dir_all(&dir).ok();
}
