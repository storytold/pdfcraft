//! `stored_password_values` reads the saved file with the passwords it was saved under.

use std::sync::Arc;

use crate::{Edit, Protection, Session};

/// A one-page form whose password field `pin` stores a value.
fn form_with_stored_password() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 8192 /T (pin) /Rect [10 10 100 30] /P 3 0 R /V (hunter2) >>",
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref_at = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for off in offs {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    out
}

fn encrypted_copy() -> Arc<Vec<u8>> {
    let mut s = Session::new();
    let id = s.open("f.pdf", None, Arc::new(form_with_stored_password()), None).expect("opens");
    s.apply(id, Edit::Protect(Protection { open_password: Some("secret".into()), ..Protection::default() })).expect("protects");
    s.save_bytes(id).expect("saves")
}

#[test]
fn removing_protection_without_saving_does_not_hide_the_saved_files_values() {
    let mut s = Session::new();
    let id = s.open("f.pdf", None, encrypted_copy(), Some("secret")).expect("opens with its password");
    let before = s.get(id).unwrap().stored_password_values();
    assert_eq!((before.revisions, before.unreadable_revisions), (1, 0), "a save withholds the value, but the file reads: {before:?}");
    s.apply(id, Edit::RemoveProtection).expect("removes protection");
    let after = s.get(id).unwrap().stored_password_values();
    assert_eq!(after, before, "the saved file is still the encrypted one");
}
