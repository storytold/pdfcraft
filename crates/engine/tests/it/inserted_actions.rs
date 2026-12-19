//! Insert Pages from File keeps the scripts and launch actions the pages bring, and says so (#9785).

use std::sync::Arc;

use pdfcraft_engine::{Edit, EditNotice, Session};
use pdfcraft_organize::FieldConflicts;

fn pdf(objs: &[String]) -> Arc<Vec<u8>> {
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
    Arc::new(out)
}

/// One page, with `extra` in its dictionary and the objects after it (from 4 on).
fn page_pdf(extra: &str, objs: &[&str]) -> Arc<Vec<u8>> {
    let mut all: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {extra} >>"),
    ];
    all.extend(objs.iter().map(|o| o.to_string()));
    pdf(&all)
}

/// The page of #9785: a page-open script, a JavaScript link, a Launch link, and a square comment
/// with a page-visible script.
fn scripted() -> Arc<Vec<u8>> {
    page_pdf(
        "/AA << /O << /S /JavaScript /JS (1;) >> >> /Annots [4 0 R 5 0 R 6 0 R]",
        &[
            "<< /Type /Annot /Subtype /Link /Rect [72 650 300 680] /A << /S /JavaScript /JS (2;) >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [72 600 300 630] /A << /S /Launch /F (run.exe) >> >>",
            "<< /Type /Annot /Subtype /Square /Rect [350 600 450 680] /AA << /PV << /S /JavaScript /JS (3;) >> >> >>",
        ],
    )
}

fn insert(s: &mut Session, id: pdfcraft_engine::DocId, bytes: Arc<Vec<u8>>) {
    let edit = Edit::InsertPagesFrom { name: "other.pdf".into(), bytes, pages: None, at: 1, field_conflicts: FieldConflicts::Rename };
    s.apply(id, edit).unwrap();
}

/// The inserted scripted page's actions are a notice of the edit (what the interface shows and
/// tools return), not a repair: the document is no more damaged for carrying them, so the repair
/// log gains no line and the damaged-file bar stays away. A plain file's pages bring no notice.
#[test]
fn inserting_scripted_pages_says_which_actions_came_with_them() {
    let mut s = Session::new();
    let id = s.open("doc.pdf", None, page_pdf("", &[]), None).unwrap();
    let log_before = s.get(id).unwrap().repair_log();
    assert!(!s.get(id).unwrap().structure_repaired(), "{log_before:?}");
    insert(&mut s, id, scripted());
    let doc = s.get(id).unwrap();
    let carried = doc.edit_notices.iter().find_map(|n| match n {
        EditNotice::ActionsCarried(c) => Some(*c),
        _ => None,
    });
    let carried = carried.unwrap_or_else(|| panic!("no notice of the carried actions: {:?}", doc.edit_notices));
    assert_eq!((carried.javascript, carried.launch), (3, 1), "{carried:?}");
    assert_eq!(doc.repair_log(), log_before, "carried actions are not a repair");
    assert!(!doc.structure_repaired(), "{:?}", doc.repair_log());

    insert(&mut s, id, page_pdf("", &[]));
    let doc = s.get(id).unwrap();
    assert!(!doc.edit_notices.iter().any(|n| matches!(n, EditNotice::ActionsCarried(_))), "{:?}", doc.edit_notices);
}
