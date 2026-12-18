//! Invisible format characters in typed or pasted text are left out of a rewrite, as they are
//! when the page is read, instead of failing it for want of a glyph no font has (#7971).
use std::sync::Arc;

use pdfcraft_cos::{Document, SaveOptions, write_incremental};

use super::*;

fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn reopened_text(doc: &Document) -> String {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    let doc = Document::open(Arc::new(bytes)).unwrap();
    text_blocks(&doc, 0).unwrap().swap_remove(0).editor_text
}

#[test]
fn a_paragraph_with_zero_width_characters_is_rewritten_without_them() {
    let mut doc = page("BT /F1 10 Tf 100 700 Td (one two) Tj ET");
    rewrite_block(&mut doc, 0, 0, Some("one\u{200B}two\u{2060} \u{202D}three\u{202C}\u{FEFF}"), &BlockStyle::default())
        .expect("characters that draw nothing don't stop the edit");
    assert_eq!(reopened_text(&doc), "onetwo three");
}

#[test]
fn a_line_with_zero_width_characters_is_replaced_without_them() {
    let mut doc = page("BT /F1 10 Tf 100 700 Td (one two) Tj ET");
    replace_line(&mut doc, 0, 0, "\u{FEFF}one\u{200B}two").expect("characters that draw nothing don't stop the edit");
    assert_eq!(reopened_text(&doc), "onetwo");
}
