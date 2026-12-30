//! `comment_edit`'s `move` takes a polygon's PDF 2.0 `/Path` along (ISO 32000-2 §12.5.6.9): the
//! entry a reader that knows it draws the outline from, in place of `/Vertices`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_automation::{Automation, Content};
use pdfcraft_cos::{Dict, Document};
use serde_json::{Value, json};

fn workdir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-comment-move-path-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000)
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

/// One page with a polygon whose outline is in `/Path` (a start point, a straight side, a curve and
/// a last straight side) and, for older readers, its corners in `/Vertices`; and its pop-up.
fn polygon_with_a_path() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /Version /2.0 >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R] >>",
        "<< /Type /Annot /Subtype /Polygon /Rect [90 90 330 260] /Popup 5 0 R /Vertices [100 100 300 100 300 250 100 250] \
         /Path [[100 100] [300 100] [320 150 320 200 300 250] [100 250]] >>",
        "<< /Type /Annot /Subtype /Popup /Parent 4 0 R /Rect [340 200 520 300] >>",
    ];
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
    out
}

/// What places the polygon in a saved file: its `/Path` entries, `/Vertices` and `/Rect`.
struct Placed {
    path: Vec<Vec<f64>>,
    vertices: Vec<f64>,
    rect: Vec<f64>,
}

fn placed(file: &Path) -> Placed {
    let doc = Document::open(Arc::new(std::fs::read(file).unwrap())).expect("the saved file opens");
    let numbers = |d: &Dict, key: &[u8]| -> Vec<f64> {
        doc.resolve(d.get(key).expect("the entry")).as_array().expect("an array").iter().map(|v| doc.resolve(v).as_f64().expect("a number")).collect()
    };
    let pages = doc.get(doc.root().expect("a catalog")).as_dict().and_then(|d| d.reference(b"Pages")).expect("/Pages");
    let page = doc.resolve(&doc.resolve(doc.get(pages).as_dict().expect("the page tree").get(b"Kids").expect("/Kids")).as_array().expect("kids")[0]);
    let annots = doc.resolve(page.as_dict().expect("a page").get(b"Annots").expect("/Annots"));
    let polygon = doc.resolve(&annots.as_array().expect("an array")[0]);
    let polygon = polygon.as_dict().expect("the polygon");
    let path = doc.resolve(polygon.get(b"Path").expect("a /Path"));
    let path = path
        .as_array()
        .expect("an array")
        .iter()
        .map(|entry| doc.resolve(entry).as_array().expect("an entry").iter().map(|v| doc.resolve(v).as_f64().expect("a number")).collect())
        .collect();
    Placed { path, vertices: numbers(polygon, b"Vertices"), rect: numbers(polygon, b"Rect") }
}

/// `now` is `was` with every `x` moved by `dx` and every `y` by `dy`.
fn moved_by(now: &[f64], was: &[f64], dx: f64, dy: f64) -> bool {
    now.len() == was.len() && now.iter().zip(was).enumerate().all(|(i, (n, w))| (n - (w + if i % 2 == 0 { dx } else { dy })).abs() < 1e-3)
}

/// Moved through the tool, the path lands where `/Rect` and `/Vertices` land, curve included, in an
/// incremental save and in a full one; undo puts it back and redo moves it again.
#[test]
fn comment_edit_move_takes_the_polygons_path_along_through_undo_redo_and_both_saves() {
    let dir = workdir("polygon");
    std::fs::write(dir.join("a.pdf"), polygon_with_a_path()).unwrap();
    let original = placed(&dir.join("a.pdf"));
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();

    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": 1, "move": [15, -20] }));
    let saved = ok(&mut a, "doc_save", json!({ "doc": doc }));
    assert_eq!(saved["incremental"], true, "saved in place, as an appended revision: {saved}");
    let moved = placed(&dir.join("a.pdf"));
    // The offset in user space, as the rectangle took it.
    let (dx, dy) = (moved.rect[0] - original.rect[0], moved.rect[1] - original.rect[1]);
    assert!(dx.abs() > 1.0 && dy.abs() > 1.0, "the comment moved: ({dx}, {dy})");
    let follows = |now: &Placed, was: &Placed, dx: f64, dy: f64| {
        now.path.len() == was.path.len()
            && now.path.iter().zip(&was.path).all(|(n, w)| moved_by(n, w, dx, dy))
            && moved_by(&now.vertices, &was.vertices, dx, dy)
            && moved_by(&now.rect, &was.rect, dx, dy)
    };
    assert!(follows(&moved, &original, dx, dy), "moved: {:?} from {:?} by ({dx}, {dy})", moved.path, original.path);

    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    let saved = ok(&mut a, "doc_save", json!({ "doc": doc, "path": "undone.pdf" }));
    assert_eq!(saved["incremental"], false, "saved under a new name, written in full: {saved}");
    let undone = placed(&dir.join("undone.pdf"));
    assert!(follows(&undone, &original, 0.0, 0.0), "undone: {:?} against {:?}", undone.path, original.path);

    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "redone.pdf" }));
    let redone = placed(&dir.join("redone.pdf"));
    assert!(follows(&redone, &original, dx, dy), "redone: {:?} from {:?} by ({dx}, {dy})", redone.path, original.path);
    let _ = std::fs::remove_dir_all(dir);
}
