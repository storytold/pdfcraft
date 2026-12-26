// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Find stored password values: `doc_stored_passwords` names the field and the revision that
//! still stores a password field's value, and never returns the value.

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

/// A form with a password field `pin` storing `hunter2`, then an incremental update that
/// withholds the value, as a save by PdfCraft does.
fn fixture() -> Vec<u8> {
    build(Some("hunter2"), true)
}

/// The form with `/V` set to `first` in its first revision; `update` adds the revision that
/// withholds it.
fn build(first: Option<&str>, update: bool) -> Vec<u8> {
    let v = first.map_or(String::new(), |v| format!(" /V ({v})"));
    let field = format!("<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 8192 /T (pin) /Rect [10 10 100 30] /P 3 0 R{v} >>");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>",
        field.as_str(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let prev = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for off in offs {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{prev}\n%%EOF\n").as_bytes());
    if !update {
        return out;
    }
    let off = out.len();
    out.extend_from_slice(b"4 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 8192 /T (pin) /Rect [10 10 100 30] /P 3 0 R >>\nendobj\n");
    let xref_at = out.len();
    out.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \n4 1\n{off:010} 00000 n \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {prev} >>\nstartxref\n{xref_at}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}

fn workdir(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-stored-passwords-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.pdf"), bytes).unwrap();
    dir
}

fn auto(dir: &std::path::Path) -> Automation {
    Automation::new().with_root(dir).unwrap()
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

#[test]
fn an_earlier_revision_that_stores_a_password_value_is_named_and_the_value_is_not() {
    let dir = workdir("named", &fixture());
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "doc_stored_passwords", json!({ "doc": doc }));
    assert_eq!(found["revisions"], 2, "{found}");
    assert_eq!(found["in_superseded"], 1, "{found}");
    assert_eq!(found["in_latest"], 0, "{found}");
    assert_eq!(found["unreadable_revisions"], 0, "{found}");
    assert_eq!(found["stored"], json!([{ "field": "pin", "revision": 1, "latest": false }]));
    assert!(!found.to_string().contains("hunter2"), "the value is never returned: {found}");
}

#[test]
fn a_file_with_one_revision_and_no_password_value_reports_none() {
    let dir = workdir("clean", &build(None, false));
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "doc_stored_passwords", json!({ "doc": doc }));
    assert_eq!(found["revisions"], 1, "{found}");
    assert_eq!(found["stored"], json!([]), "{found}");
    assert_eq!((&found["xfa_revisions"], &found["xfa_in_latest"]), (&json!([]), &json!(false)), "{found}");
}
