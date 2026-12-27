use std::sync::Arc;

use pdfcraft_engine::{Edit, Session};

const CONTENT: &str = "BT /F1 20 Tf 40 310 Td (Direct page stream) Tj ET";

/// A one-page file whose content stream is written inside the page dictionary, with no cross-reference table.
fn direct_contents() -> Arc<Vec<u8>> {
    Arc::new(
        format!(
            "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
             2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
             3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 4 0 R >> >> \
             /Contents << /Length {} >>\nstream\n{CONTENT}\nendstream\n>>\nendobj\n\
             4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n\
             trailer\n<< /Size 5 /Root 1 0 R >>\n%%EOF\n",
            CONTENT.len()
        )
        .into_bytes(),
    )
}

fn words(bytes: Arc<Vec<u8>>) -> Vec<String> {
    let mut session = Session::new();
    let id = session.open("page.pdf", None, bytes, None).expect("opens");
    session.get(id).expect("open").words_on_pages(&[]).into_iter().map(|w| w.text).collect()
}

/// Saving an edit keeps the content of a page that holds it directly, as stored: decoding it could cut a long stream
/// at the decoder's limit.
#[test]
fn an_edit_keeps_content_written_inside_the_page() {
    let bytes = direct_contents();
    let before = words(bytes.clone());
    assert_eq!(before, ["Direct", "page", "stream"], "the reader shows the page");
    let mut session = Session::new();
    let id = session.open("page.pdf", None, bytes, None).expect("opens");
    session.apply(id, Edit::AddBookmark { parent: vec![], index: 0, title: "Start".into(), page: 0, left: None, top: None }).expect("edits");
    let saved = session.save_bytes(id).expect("saves");
    assert!(saved.windows(CONTENT.len()).any(|w| w == CONTENT.as_bytes()), "the stored bytes are unchanged");
    assert_eq!(words(saved), before);
}
