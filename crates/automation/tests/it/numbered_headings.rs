//! Bookmarks from tagged headings numbered past H6, which the PDF 2.0 standard structure
//! namespace has: `bookmark_suggest` and `bookmark_from_structure` nest them by their number, and
//! the bookmarks keep their page and their element (`/SE`) through undo, redo, save and reopen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_automation::{Automation, Content};
use pdfcraft_cos::{Dict, Document, Object};
use serde_json::{Value, json};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-numbered-headings-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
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

/// The headings of [`report`] in document order: type, title, 1-based page, and whether the
/// element is in the PDF 2.0 namespace.
const HEADINGS: [(&str, &str, u64, bool); 13] = [
    ("H1", "One", 1, true),
    ("H2", "Two", 1, true),
    ("H3", "Three", 1, true),
    ("H4", "Four", 1, true),
    ("H5", "Five", 1, true),
    ("H6", "Six", 1, true),
    ("H7", "Seven", 2, true),
    ("H8", "Eight", 2, true),
    ("H9", "Nine", 2, true),
    ("H10", "Ten", 2, true),
    ("H8", "Eight again", 2, true),
    // No /NS: the default namespace, PDF 1.7's, where H7 is no heading.
    ("H7", "Not a heading", 2, false),
    ("H1", "Next", 2, true),
];

/// A two-page PDF 2.0 document tagged with [`HEADINGS`].
fn report() -> Vec<u8> {
    let kids: String = (0..HEADINGS.len()).map(|i| format!("{} 0 R ", 8 + i)).collect();
    let elements = HEADINGS.iter().map(|(ty, title, page, pdf2)| {
        let (page, ns) = (page + 2, if *pdf2 { "/NS 7 0 R" } else { "" });
        format!("<< /Type /StructElem /S /{ty} /P 6 0 R /Pg {page} 0 R /ActualText ({title}) {ns} >>")
    });
    pdfcraft_testkit::Pdf::new()
        .version("2.0")
        .obj("<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] >>")
        .obj("<< /Type /Page /Parent 2 0 R >>")
        .obj("<< /Type /Page /Parent 2 0 R >>")
        .obj("<< /Type /StructTreeRoot /K 6 0 R /Namespaces [7 0 R] >>")
        .obj(format!("<< /Type /StructElem /S /Document /NS 7 0 R /P 5 0 R /K [{kids}] >>"))
        .obj("<< /Type /Namespace /NS (http://iso.org/pdf2/ssn) >>")
        .objs(elements)
        .build()
}

/// A bookmark in outline order: how deep it is, its title and its 1-based page.
type Row = (usize, String, Option<u64>);

/// The bookmarks under `nodes` in outline order.
fn rows(nodes: &Value, depth: usize, out: &mut Vec<Row>) {
    for n in nodes.as_array().into_iter().flatten() {
        out.push((depth, n["title"].as_str().unwrap().to_string(), n["page"].as_u64()));
        rows(&n["children"], depth + 1, out);
    }
}

/// The bookmarks of a listing that are under its first bookmark, the "Untitled" one
/// `bookmark_from_structure` adds, as if that one were not there.
fn under_untitled(listing: &Value) -> Vec<Row> {
    let mut all = Vec::new();
    rows(&listing["bookmarks"], 0, &mut all);
    assert_eq!(all.first().map(|r| (r.0, r.1.as_str())), Some((0, "Untitled")), "{listing}");
    all.into_iter().skip(1).map(|(depth, title, page)| (depth - 1, title, page)).collect()
}

/// The headings as bookmarks: each nested under the last one with a smaller number.
fn expected() -> Vec<Row> {
    let row = |depth, title: &str, page| (depth, title.to_string(), Some(page));
    vec![
        row(0, "One", 1),
        row(1, "Two", 1),
        row(2, "Three", 1),
        row(3, "Four", 1),
        row(4, "Five", 1),
        row(5, "Six", 1),
        row(6, "Seven", 2),
        row(7, "Eight", 2),
        row(8, "Nine", 2),
        row(9, "Ten", 2),
        row(7, "Eight again", 2),
        row(0, "Next", 2),
    ]
}

/// The outline item titled `title` in a saved file, found from the catalog's `/Outlines`.
fn outline_item(doc: &Document, title: &str) -> Option<Dict> {
    let catalog = doc.get(doc.root()?);
    let mut stack = vec![catalog.as_dict()?.reference(b"Outlines")?];
    // A written outline has no cycle; the bound keeps a broken one from hanging the test.
    for _ in 0..1000 {
        let item = doc.get(stack.pop()?).as_dict().cloned()?;
        if item.get(b"Title").and_then(Object::as_string).is_some_and(|t| t.to_text() == title) {
            return Some(item);
        }
        stack.extend(item.reference(b"Next"));
        stack.extend(item.reference(b"First"));
    }
    None
}

/// In the file at `path`, each bookmark of a numbered heading names its element in `/SE` and goes
/// to that element's page, and the element is still that heading in its namespace.
fn check_saved(path: &Path) {
    let doc = Document::open(Arc::new(std::fs::read(path).unwrap())).unwrap();
    for (ty, title) in [("H7", "Seven"), ("H10", "Ten"), ("H8", "Eight again")] {
        let item = outline_item(&doc, title).unwrap_or_else(|| panic!("{title}: no bookmark in {}", path.display()));
        let element = item.reference(b"SE").unwrap_or_else(|| panic!("{title}: no /SE"));
        let element = doc.get(element).as_dict().cloned().unwrap();
        assert_eq!(element.name(b"S"), Some(ty.as_bytes()), "{title}: /SE names another element");
        assert_eq!(element.get(b"ActualText").and_then(Object::as_string).map(|t| t.to_text()).as_deref(), Some(title));
        let namespace = doc.resolve(element.get(b"NS").unwrap_or_else(|| panic!("{title}: the element lost its /NS")));
        assert!(namespace.as_dict().and_then(|n| n.get(b"NS")).and_then(Object::as_string).is_some_and(|n| n.text_eq("http://iso.org/pdf2/ssn")));
        let dest = item.get(b"Dest").and_then(Object::as_array).and_then(|d| d.first()).and_then(Object::as_ref);
        assert_eq!(dest, element.reference(b"Pg"), "{title}: goes to another page than its element's");
    }
}

#[test]
fn suggest_nests_numbered_headings_past_h6() {
    let dir = tmp("suggest");
    std::fs::write(dir.join("report.pdf"), report()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "report.pdf" }))["doc"].as_u64().unwrap();
    let s = ok(&mut a, "bookmark_suggest", json!({ "doc": doc }));
    assert_eq!((s["source"].as_str(), s["truncated"].as_bool()), (Some("structure"), Some(false)));
    let mut suggested = Vec::new();
    rows(&s["bookmarks"], 0, &mut suggested);
    assert_eq!(suggested, expected());
    assert_eq!(s["headings"].as_u64(), Some(12));
}

#[test]
fn bookmarks_from_numbered_headings_past_h6_survive_undo_redo_save_and_reopen() {
    let dir = tmp("from-structure");
    std::fs::write(dir.join("report.pdf"), report()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "report.pdf" }))["doc"].as_u64().unwrap();

    let made = ok(&mut a, "bookmark_from_structure", json!({ "doc": doc }));
    assert_eq!(under_untitled(&made), expected());

    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"], json!([]), "undo left bookmarks behind");
    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    assert_eq!(under_untitled(&ok(&mut a, "bookmark_list", json!({ "doc": doc }))), expected());

    // An incremental save to its own file, then a full rewrite to another: both read back the same.
    assert_eq!(ok(&mut a, "doc_save", json!({ "doc": doc }))["incremental"], true);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "full.pdf" }));
    for file in ["report.pdf", "full.pdf"] {
        check_saved(&dir.join(file));
        let reopened = ok(&mut a, "doc_open", json!({ "path": file }))["doc"].as_u64().unwrap();
        assert_eq!(under_untitled(&ok(&mut a, "bookmark_list", json!({ "doc": reopened }))), expected(), "{file}");
    }
}
