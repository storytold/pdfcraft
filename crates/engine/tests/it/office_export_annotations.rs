//! Office export keeps what annotations draw on the printed page: a viewer draws each visible
//! annotation's normal appearance at its `/Rect` (ISO 32000-2 §12.5.5), so a filled-in field, a
//! text box or a check box is part of the page, and a Word export that reads only the page's
//! content streams loses it. Annotations that don't print (no Print flag, or Hidden, §12.5.3)
//! stay out, and the open document is left as it was.

use std::sync::Arc;

use pdfcraft_engine::Session;
use pdfcraft_engine::compare::OfficeFormat;

fn pdf(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

fn stream(dict: &str, data: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

/// An appearance: a form XObject of `w` × `h` points drawing `text` in Helvetica (`/Helv`).
fn appearance(w: u32, h: u32, text: &str) -> String {
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 {w} {h}] /Resources << /Font << /Helv 5 0 R >> >>"),
        &format!("/Tx BMC BT /Helv 12 Tf 2 5 Td ({text}) Tj ET EMC"),
    )
}

/// A page with a filled-in text field, a checked box, a text box, a hidden text box and one that
/// shows on screen only, each drawn by its appearance.
fn form() -> Vec<u8> {
    let free_text = |flags: u32, rect: &str, ap: u32| {
        format!("<< /Type /Annot /Subtype /FreeText /F {flags} /Rect [{rect}] /Contents (note) /DA (/Helv 12 Tf 0 g) /AP << /N {ap} 0 R >> >>")
    };
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R 13 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R /ZaDb 16 0 R >> >> >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R 8 0 R 10 0 R 11 0 R 13 0 R] >>".into(),
        stream("", "BT /F1 12 Tf 72 700 Td (Name:) Tj ET"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Avery Testperson) /F 4 /P 3 0 R /Rect [150 695 400 715] /AP << /N 7 0 R >> >>".into(),
        appearance(250, 20, "Avery Testperson"),
        free_text(4, "72 600 300 630", 9),
        appearance(228, 30, "Typed note"),
        // Hidden: printed only were it not hidden.
        free_text(6, "72 500 300 530", 12),
        // On screen, but without the Print flag.
        free_text(0, "72 400 300 430", 12),
        appearance(228, 30, "Not on paper"),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Yes /AS /Yes /F 4 /P 3 0 R /Rect [72 300 86 314] /AP << /N << /Yes 14 0 R /Off 15 0 R >> >> >>".into(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 14 14] /Resources << /Font << /ZaDb 16 0 R >> >>", "q BT /ZaDb 10 Tf 2 3 Td (4) Tj ET Q"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 14 14]", ""),
        "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>".into(),
    ])
}

/// The text of a Word file's body.
fn word_text(docx: &[u8]) -> String {
    let at = |i: usize, n: usize| docx[i..i + n].iter().rev().fold(0usize, |v, b| v << 8 | *b as usize);
    let mut i = 0;
    while docx[i..].starts_with(b"PK\x03\x04") {
        let (size, name_len) = (at(i + 18, 4), at(i + 26, 2));
        let data = i + 30 + name_len;
        if &docx[i + 30..data] == b"word/document.xml" {
            let mut xml = String::new();
            std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&docx[data..data + size]), &mut xml).unwrap();
            return xml.split("<w:t").skip(1).filter_map(|t| t.split_once('>')?.1.split_once("</w:t>").map(|(s, _)| s)).collect::<Vec<_>>().join(" ");
        }
        i = data + size;
    }
    panic!("word/document.xml missing")
}

#[test]
fn office_export_keeps_what_printing_annotations_draw() {
    let bytes = Arc::new(form());
    let mut s = Session::new();
    let id = s.open("form.pdf", None, bytes.clone(), None).unwrap();
    let d = s.get(id).unwrap();
    let words = word_text(&d.export_office(OfficeFormat::Docx));
    assert!(words.contains("Name:"), "the page's own text: {words}");
    assert!(words.contains("Avery Testperson"), "the field's value: {words}");
    assert!(words.contains("Typed note"), "the text box: {words}");
    // The check is ZapfDingbats `4` (a20). Text reading gives ZapfDingbats no Unicode (its
    // built-in encoding isn't held: `pdfcraft_fonts::pdf`), so the mark is left out, not set as
    // a replacement character or a stray `4`.
    assert!(!words.contains('\u{FFFD}') && !words.contains(" 4"), "the check mark: {words}");
    assert!(!words.contains("Not on paper"), "a comment that doesn't print: {words}");
    let rtf = String::from_utf8(d.export_office(OfficeFormat::Rtf)).unwrap();
    assert!(rtf.contains("Avery Testperson") && rtf.contains("Typed note") && !rtf.contains("Not on paper"), "{rtf}");
    // The open document is as it was: nothing to undo, and its annotations still there.
    assert_eq!(d.can_undo(), None);
    assert_eq!(d.bytes.as_slice(), bytes.as_slice());
    let again = word_text(&d.export_office(OfficeFormat::Docx));
    assert_eq!(again, words, "a second export reads the same document");
}
