//! A file whose encryption PdfCraft does not read is refused with the reason, in the same words
//! by `info`, `text` and `render`: `render` used to say only that the document could not be
//! parsed. Contributor-original, in-memory fixtures.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

/// A one-page PDF whose trailer names `encrypt` as its `/Encrypt` dictionary.
fn with_encryption_dictionary(encrypt: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << >> >>",
        encrypt,
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R /Encrypt 4 0 R /ID [(a) (b)] >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-cli-unread-encryption-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

#[test]
fn info_text_and_render_give_the_same_reason_for_encryption_that_is_not_read() {
    for (name, encrypt, reason) in [
        ("certificate", "<< /Filter /Adobe.PubSec /SubFilter /adbe.pkcs7.s5 /V 4 /R 4 /Length 128 >>", "encryption method"),
        ("version", "<< /Filter /Standard /V 3 /R 3 /Length 128 /P -1 /O (a) /U (b) >>", "encryption method"),
        ("damaged", "<< /Filter /Standard /V 5 /R 6 /Length 256 /P -1 /O (a) /U (b) /OE () /UE () /Perms () >>", "damaged"),
    ] {
        let path = tmp(&format!("{name}.pdf"));
        std::fs::write(&path, with_encryption_dictionary(encrypt)).unwrap();
        let png = tmp(&format!("{name}.png"));
        for given in [&[][..], &["--password", "secret"][..]] {
            let what = format!("{name} with {given:?}");
            let _ = std::fs::remove_file(&png);
            let run = |args: &[&str]| Command::new(BIN).args(args).args(given).output().unwrap();
            let info = run(&["info", path.to_str().unwrap()]);
            let text = run(&["text", path.to_str().unwrap()]);
            let render = run(&["render", path.to_str().unwrap(), "--page", "1", "--out", png.to_str().unwrap()]);
            let said = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).trim().to_string();
            assert!(!info.status.success() && !text.status.success() && !render.status.success(), "{what}");
            let told = said(&info);
            let told = told.strip_prefix("pdfcraft-cli: ").unwrap_or_else(|| panic!("{what}: {told}"));
            assert!(told.starts_with("encryption not supported: ") && told.contains(reason), "{what}: {told}");
            assert_eq!(said(&render), format!("pdfcraft-cli: {told}"), "{what}: render");
            assert!(said(&text).ends_with(told), "{what}: text says {}", said(&text));
            assert!(!png.exists(), "{what}: no image is written");
        }
    }
}
