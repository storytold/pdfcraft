//! The OCR text layer on a page that already uses the resource name `PCHelv` for a font of its
//! own: that font stays, and the layer draws with a name of its own. Synthetic page only.

use std::sync::Arc;

use pdfcraft_cos::Document;
use pdfcraft_engine::ocr::PlacedWord;
use pdfcraft_engine::{Edit, Session};

const PAGE_TEXT: &str = "BT /PCHelv 12 Tf 20 150 Td (Own) Tj ET";

fn page_with_own_font() -> Vec<u8> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /PCHelv 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{PAGE_TEXT}\nendstream", PAGE_TEXT.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>".into(),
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
    out
}

fn word(text: &str) -> PlacedWord {
    PlacedWord { text: text.into(), origin: [20.0, 40.0], across: [60.0, 0.0], up: [0.0, 20.0], confidence: None, source: "ocrs".into() }
}

/// The base font each page font name maps to, and the page's decoded content streams.
fn read(s: &Session, id: pdfcraft_engine::DocId) -> (Vec<(String, String)>, Vec<String>) {
    let doc = Document::open(Arc::new(s.get(id).unwrap().bytes.to_vec())).unwrap();
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let fonts = doc.resolve(res.get(b"Font").unwrap()).as_dict().cloned().unwrap();
    let bases = fonts
        .iter()
        .map(|(k, v)| {
            let font = doc.resolve(v).as_dict().cloned().unwrap_or_default();
            (String::from_utf8_lossy(k).into_owned(), String::from_utf8_lossy(font.name(b"BaseFont").unwrap_or_default()).into_owned())
        })
        .collect();
    let contents = match doc.resolve(page.dict.get(b"Contents").unwrap()).as_array() {
        Some(a) => a.clone(),
        None => vec![page.dict.get(b"Contents").cloned().unwrap()],
    };
    let streams = contents
        .iter()
        .filter_map(|o| match &*doc.resolve(o) {
            pdfcraft_cos::Object::Stream(st) => st.decoded().ok().map(|d| String::from_utf8_lossy(&d).into_owned()),
            _ => None,
        })
        .collect();
    (bases, streams)
}

fn base_of(bases: &[(String, String)], name: &str) -> Option<String> {
    bases.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}

#[test]
fn the_ocr_text_layer_leaves_the_pages_own_font_alone() {
    for text in ["Hello", "Привет"] {
        let mut s = Session::new();
        let id = s.open("page.pdf", None, Arc::new(page_with_own_font()), None).unwrap();
        s.apply(id, Edit::AddOcrText { page: 0, words: vec![word(text)] }).unwrap();
        let (bases, streams) = read(&s, id);
        assert_eq!(base_of(&bases, "PCHelv").as_deref(), Some("Times-Bold"), "{text}: the page's own font is kept");
        assert!(streams.iter().any(|c| c == PAGE_TEXT), "{text}: the page's own text is not rewritten");
        let layer = streams.iter().find(|c| c.contains("/OCR BMC")).unwrap();
        if text == "Hello" {
            // The layer's Latin words are set in Helvetica, under a name that isn't the page's.
            let words: Vec<&str> = layer.split_whitespace().collect();
            let at = words.iter().position(|w| *w == "Tf").unwrap();
            let name = words[at - 2].trim_start_matches('/');
            assert_ne!(name, "PCHelv", "{layer}");
            assert_eq!(base_of(&bases, name).as_deref(), Some("Helvetica"), "{layer}");
        }
    }
}
