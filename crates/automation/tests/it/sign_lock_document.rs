//! sign_document with `lock_document`: a field filled after signing makes the signature invalid.

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

/// A one-page form with a text field "amount".
const FORM: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DR << /Font << /Helv 5 0 R >> >> /DA (/Helv 10 Tf 0 g) >> >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Annots [4 0 R] >> endobj
4 0 obj << /Type /Annot /Subtype /Widget /FT /Tx /T (amount) /V (100) /Rect [20 200 120 220] /P 3 0 R /F 4 >> endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// An `/XFA` entry that resolves to null is no entry (ISO 32000-1 §7.3.9): the form is an ordinary
/// one, and can be locked.
#[test]
fn a_form_with_a_null_xfa_entry_can_be_locked() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-lock-null-xfa-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let form = std::str::from_utf8(FORM).unwrap();
    // Written directly, as a reference to a null object, and as a reference to no object.
    for (i, xfa) in ["null", "6 0 R", "9 0 R"].into_iter().enumerate() {
        let pdf = form.replace("/AcroForm << ", &format!("/AcroForm << /XFA {xfa} ")).replace("trailer", "6 0 obj null endobj\ntrailer");
        std::fs::write(dir.join(format!("{i}.pdf")), pdf).unwrap();
        let doc = ok(&mut a, "doc_open", json!({ "path": format!("{i}.pdf") }))["doc"].clone();
        let args = json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "lock_document": true, "out": format!("locked-{i}.pdf") });
        let r = ok(&mut a, "sign_document", args);
        assert_ne!(r["signature"]["status"], "invalid", "{xfa}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sign_document_locks_the_document_when_asked() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-lock-document-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("form.pdf"), FORM).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let sign = |doc: &Value, lock: bool, out: &str| json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "lock_document": lock, "out": out });
    // The same fill after signing: permitted without the lock, not with it.
    for (lock, out) in [(false, "open.pdf"), (true, "locked.pdf")] {
        let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].clone();
        let r = ok(&mut a, "sign_document", sign(&doc, lock, out));
        assert_ne!(r["signature"]["status"], "invalid", "{r}");
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "amount": "999" } }));
        let filled = format!("filled-{out}");
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": filled, "full": false }));
        let again = ok(&mut a, "doc_open", json!({ "path": filled }))["doc"].clone();
        let list = ok(&mut a, "sign_list", json!({ "doc": again }));
        assert_eq!(list["signatures"][0]["status"] == "invalid", lock, "lock {lock}: {list}");
    }
    // Certifying sets its own permissions.
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].clone();
    let mut both = sign(&doc, true, "both.pdf");
    both["certify"] = json!("form_fill");
    assert!(matches!(a.call("sign_document", &both), Err(ToolError::InvalidArgs(_))));
    assert!(!dir.join("both.pdf").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
