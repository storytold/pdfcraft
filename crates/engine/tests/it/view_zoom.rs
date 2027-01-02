//! The zoom a script reads back is the view's, up to 64,000 %; a script may set no more than 6400 %.

use std::sync::Arc;

use pdfcraft_engine::{DocId, Session};

/// One empty page.
fn page() -> Vec<u8> {
    let bodies =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>", "<< /Type /Page /Parent 2 0 R >>"];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", bodies.len() + 1).as_bytes());
    out
}

fn open() -> (Session, DocId) {
    let mut s = Session::new();
    let id = s.open("page.pdf", None, Arc::new(page()), None).expect("opens");
    (s, id)
}

#[test]
fn a_script_reads_back_the_views_zoom_up_to_64000_percent() {
    for (shown, read) in [(100.0, "100"), (6400.0, "6400"), (20_000.0, "20000"), (64_000.0, "64000"), (1.0e9, "64000")] {
        let (mut s, id) = open();
        s.set_javascript_view(id, shown, false, 0);
        let o = s.run_javascript(id, "console.println(this.zoom);", None).unwrap();
        assert_eq!((o.error, o.console), (None, vec![read.to_string()]), "a view at {shown} %");
    }
}

#[test]
fn a_script_cannot_write_back_a_zoom_above_6400_percent() {
    let (mut s, id) = open();
    s.set_javascript_view(id, 20_000.0, false, 0);
    let o = s.run_javascript(id, "this.zoom = this.zoom;", None).unwrap();
    assert!(o.error.is_some_and(|e| e.contains("zoom must be between 1 and 6400")));
}
