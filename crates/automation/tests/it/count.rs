use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn call(a: &mut Automation, tool: &str, args: Value) -> Value {
    let parts = a.call(tool, &args).unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
    let Some(Content::Json(value)) = parts.into_iter().next() else { panic!("{tool}: expected JSON") };
    value
}

fn plan(a: &mut Automation, pages: u64) -> Value {
    call(a, "doc_create", json!({"from":"blank","pages":pages,"width":200,"height":180}))["doc"].clone()
}

// Synthetic PDF objects written here exercise cases the tools never create themselves.
fn open_plan(a: &mut Automation, dir: &std::path::Path, objects: &[&str]) -> Value {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut xref = String::from("0000000000 65535 f \n");
    for (i, object) in objects.iter().enumerate() {
        use std::fmt::Write as _;
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let start = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n{xref}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").as_bytes());
    std::fs::write(dir.join("plan.pdf"), pdf).unwrap();
    call(a, "doc_open", json!({"path":"plan.pdf"}))["doc"].clone()
}

fn add(a: &mut Automation, doc: &Value, page: u64, name: &str, points: &[[u32; 2]]) -> Value {
    call(a, "count_add", json!({"doc":doc,"page":page,"type":name,"points":points}))
}

fn list(a: &mut Automation, doc: &Value) -> Value {
    call(a, "count_list", json!({"doc":doc}))["types"].clone()
}

fn render(a: &mut Automation, doc: &Value, page: u64) -> (usize, Vec<u8>) {
    let parts = a.call("page_render", &json!({"doc":doc,"page":page,"dpi":72})).unwrap();
    let Content::Png { data, width, .. } = &parts[0] else { panic!("expected page image") };
    (*width as usize, craft_image_codecs::decode(data).unwrap().to_rgba8())
}

fn stored_page_annots(a: &Automation, doc: &Value) -> (pdfcraft_cos::Document, Vec<pdfcraft_cos::Object>) {
    let bytes = a.session().get(pdfcraft_engine::DocId(doc.as_u64().unwrap())).unwrap().bytes.clone();
    let stored = pdfcraft_cos::Document::open(bytes).unwrap();
    let page = &pdfcraft_model::pages(&stored)[0];
    let entries = stored.resolve(page.dict.get(b"Annots").unwrap()).as_array().unwrap().clone();
    (stored, entries)
}

fn stored_appearance(a: &Automation, doc: &Value, index: usize) -> pdfcraft_cos::Object {
    let (stored, entries) = stored_page_annots(a, doc);
    stored.resolve(&entries[index]).as_dict().unwrap().get(b"AP").unwrap().clone()
}

fn ink(img: &(usize, Vec<u8>), x: usize, y: usize) -> bool {
    let i = (y * img.0 + x) * 4;
    img.1[i..i + 3].iter().any(|c| *c < 240)
}

#[track_caller]
fn assert_triangle_up(a: &mut Automation, doc: &Value, page: u64, x: usize, y: usize) {
    let img = render(a, doc, page);
    let row = |dy| (x - 12..=x + 12).filter(|&px| ink(&img, px, dy)).count();
    assert!(row(y - 5) > 0 && row(y - 5) + 3 < row(y + 5), "triangle apex must face up");
}

#[test]
fn count_types_and_totals_survive_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = plan(&mut a, 2);
    add(&mut a, &doc, 1, "  أبواب  ", &[[20, 30], [55, 60]]);
    add(&mut a, &doc, 2, "Door", &[[30, 40]]);
    let before = list(&mut a, &doc);
    assert_eq!(before[0]["name"], "أبواب");
    assert_eq!(before[0]["count"], 2);
    assert_eq!(before[1]["name"], "Door");
    assert_eq!(before[1]["count"], 1);
    call(&mut a, "doc_save", json!({"doc":doc,"path":"saved.pdf"}));
    let reopened = call(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].clone();
    assert_eq!(list(&mut a, &reopened), before);
}

#[test]
fn count_markers_stay_live_when_saved_with_fill_sign_flattened() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = plan(&mut a, 1);
    add(&mut a, &doc, 1, "Door", &[[20, 30], [55, 60]]);
    call(&mut a, "fill_sign_add", json!({"doc":doc,"page":1,"type":"check","at":[100,60]}));
    let before = list(&mut a, &doc);
    call(&mut a, "doc_save", json!({"doc":doc,"path":"flattened.pdf","flatten_fill_sign":true}));
    let reopened = call(&mut a, "doc_open", json!({"path":"flattened.pdf"}))["doc"].clone();
    assert_eq!(list(&mut a, &reopened), before);
    assert_eq!(call(&mut a, "comment_list", json!({"doc":reopened}))["count"], 2);
}

#[test]
fn count_looks_survive_xfdf_and_restylings_on_turned_pages_stay_upright() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let src = plan(&mut a, 1);
    let dst = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] /Rotate 90 >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ],
    );
    call(&mut a, "count_add", json!({"doc":src,"page":1,"type":"أبواب","points":[[50,50]],"symbol":"triangle","size":24,"color":"#224488"}));
    add(&mut a, &src, 1, "Switch", &[[80, 60], [110, 70]]);
    let mut expected = list(&mut a, &src);
    for ty in expected.as_array_mut().unwrap() {
        for marker in ty["markers"].as_array_mut().unwrap() {
            let at = &marker["at"];
            marker["at"] = json!([180.0 - at[1].as_f64().unwrap(), at[0]]);
        }
    }
    call(&mut a, "doc_export_data", json!({"doc":src,"path":"count.xfdf","what":"comments"}));
    call(&mut a, "doc_import_data", json!({"doc":dst,"path":"count.xfdf"}));
    let mut actual = list(&mut a, &dst);
    for types in [&mut actual, &mut expected] {
        for ty in types.as_array_mut().unwrap() {
            for marker in ty["markers"].as_array_mut().unwrap() {
                for axis in marker["at"].as_array_mut().unwrap() {
                    let pt = axis.as_f64().unwrap();
                    *axis = json!((pt * 1_000_000.0).round() / 1_000_000.0);
                }
            }
        }
    }
    assert_eq!(actual, expected);
    let imported = call(&mut a, "comment_list", json!({"doc":dst}));
    assert!(imported["comments"].as_array().unwrap().iter().all(|c| c["popup"].is_null()));
    assert_triangle_up(&mut a, &dst, 1, 130, 50);
    call(&mut a, "count_type_edit", json!({"doc":dst,"type":"أبواب","color":"#882244"}));
    assert_triangle_up(&mut a, &dst, 1, 130, 50);
}

fn check_repeated_marker(first_page: &str, second_page: &str, annots: &str, shared: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 180] >>",
        first_page,
        second_page,
        annots,
        "<< /Type /Annot /Subtype /Stamp /Rect [20 40 34 54] /Name /PCCountCircle /Subj (Door) >>",
        "<< /Type /Annot /Subtype /Text /Rect [80 90 100 110] /Contents (Keep this note) >>",
    ];
    let doc = open_plan(&mut a, dir.path(), &objects);
    let before = list(&mut a, &doc);
    let comments = call(&mut a, "comment_list", json!({"doc":doc}));
    let deleted = call(&mut a, "count_type_delete", json!({"doc":doc,"type":"Door"}));
    assert_eq!((before[0]["count"].clone(), deleted["deleted"].clone(), list(&mut a, &doc)), (json!(1), json!(1), json!([])));
    let first = comments["comments"].as_array().unwrap().iter().find(|c| c["type"] == "Count marker").unwrap_or_else(|| panic!("{comments}"));
    assert_eq!(before[0]["markers"][0]["page"], first["page"]);
    assert_eq!(before[0]["markers"][0]["index"], first["index"]);

    // The post-edit comment refresh reports each page's slots. Check the stored arrays themselves.
    let bytes = a.session().get(pdfcraft_engine::DocId(doc.as_u64().unwrap())).unwrap().bytes.clone();
    let stored = pdfcraft_cos::Document::open(bytes).unwrap();
    for (i, page) in pdfcraft_model::pages(&stored).into_iter().enumerate() {
        let entries = page.dict.get(b"Annots").map(|raw| stored.resolve(raw));
        let entries = entries.as_deref().and_then(pdfcraft_cos::Object::as_array).map(Vec::as_slice).unwrap_or_default();
        if i == 0 || shared {
            let [entry] = entries else { panic!("page {} must keep just the note: {entries:?}", i + 1) };
            let obj = stored.resolve(entry);
            let note = obj.as_dict().unwrap();
            assert_eq!(note.name(b"Subtype"), Some(b"Text".as_slice()));
            assert_eq!(note.get(b"Contents").unwrap().as_string().unwrap().to_text(), "Keep this note");
        } else {
            assert!(entries.is_empty(), "page {} still lists the marker: {entries:?}", i + 1);
        }
    }
}

#[test]
fn count_shared_annotation_array_is_counted_and_rewritten_once() {
    let page = "<< /Type /Page /Parent 2 0 R /Annots 5 0 R >>";
    check_repeated_marker(page, page, "[6 0 R 7 0 R]", true);
}

#[test]
fn count_repeated_annotation_references_are_counted_once_and_all_removed() {
    check_repeated_marker(
        "<< /Type /Page /Parent 2 0 R /Annots 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R] >>",
        "[6 0 R 7 0 R 6 0 R]",
        false,
    );
}

#[test]
fn count_hidden_markers_take_precedence_over_outside_and_can_be_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /CropBox [50 0 200 180] /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [70 40 84 54] /Name /PCCountCircle /Subj (Door) /F 2 >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [20 40 34 54] /Name /PCCountCircle /Subj (Door) /F 32 >>",
        ],
    );
    let added = call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[20,40],[-10,40]]}));
    let ty = &list(&mut a, &doc)[0];
    assert_eq!((&ty["count"], &ty["hidden"], &ty["outside_page"]), (&json!(1), &json!(2), &json!(1)));
    assert_eq!(added["total"], ty["count"]);
    assert_eq!(added["outside_page"], ty["outside_page"]);
    assert_eq!(ty["markers"].as_array().unwrap().len(), 4);
    let deleted = call(&mut a, "count_type_delete", json!({"doc":doc,"type":"Door"}));
    assert_eq!(deleted["deleted"], 4);
    assert_eq!(list(&mut a, &doc), json!([]));
    let comments = call(&mut a, "comment_list", json!({"doc":doc}));
    assert_eq!(comments["count"], 0);
}

#[test]
fn count_unusable_rectangles_do_not_list_or_block_add_and_restyle() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let large = format!("1{}.0", "0".repeat(308));
    let overflow = format!("<< /Type /Annot /Subtype /Stamp /Rect [-{large} 0 {large} 10] /Name /PCCountCircle /Subj (Door) >>");
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Name /PCCountCircle /Subj (Door) >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [70 40 70 54] /Name /PCCountCircle /Subj (Door) >>",
            &overflow,
        ],
    );
    assert_eq!(list(&mut a, &doc), json!([]));
    assert_eq!(add(&mut a, &doc, 1, "Door", &[[20, 40]])["total"], 1);
    let edited = call(&mut a, "count_type_edit", json!({"doc":doc,"type":"Door","size":24}));
    assert_eq!(edited["changed"], 1);
    assert_eq!(list(&mut a, &doc)[0]["count"], 1);
}

#[test]
fn count_listed_colour_and_size_can_be_reused_when_adding_to_a_type() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [100 100 113.7 113.7] /Name /PCCountCircle /Subj (Door) /C [0.5 0 0] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [100 130 113.73 143.73] /Name /PCCountCircle /Subj (Door) /C [0.502 0 0] >>",
        ],
    );
    let before = list(&mut a, &doc);
    let ty = &before[0];
    let added = call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[20,40]],"color":ty["color"],"size":ty["size"]}));
    assert_eq!(added["total"].as_u64().unwrap(), ty["count"].as_u64().unwrap() + 1);
    assert_eq!(ty["mixed"], false);
    assert_eq!(ty["size"], 13.7);
    call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[60,40]],"size":13.73}));
}

#[test]
fn count_no_rotate_marker_stays_upright_when_redrawn_on_a_turned_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] /Rotate 90 >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [50 100 74 124] /Name /PCCountTriangle /Subj (Door) /F 16 >>",
        ],
    );
    assert_triangle_up(&mut a, &doc, 1, 136, 62);
    call(&mut a, "count_type_edit", json!({"doc":doc,"type":"Door","color":"#882244"}));
    assert_triangle_up(&mut a, &doc, 1, 136, 62);
}

#[test]
fn count_individual_delete_uses_comment_indices_and_undo_restores_the_marker() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 2);
    add(&mut a, &doc, 1, "Door", &[[20, 40], [50, 40], [80, 40]]);
    add(&mut a, &doc, 2, "Door", &[[20, 40]]);
    let before = list(&mut a, &doc);
    let middle = &before[0]["markers"][1];
    call(&mut a, "comment_delete", json!({"doc":doc,"page":middle["page"],"index":middle["index"]}));
    let after = list(&mut a, &doc);
    assert_eq!(after[0]["count"].as_u64().unwrap() + 1, before[0]["count"].as_u64().unwrap());
    for (new, old) in [0, 2, 3].into_iter().enumerate() {
        assert_eq!(after[0]["markers"][new]["at"], before[0]["markers"][old]["at"]);
        assert_eq!(after[0]["markers"][new]["page"], before[0]["markers"][old]["page"]);
    }
    call(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(list(&mut a, &doc), before);
}

#[test]
fn count_type_delete_follows_replies_across_shifting_indices_and_undoes_once() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 2);
    let first = add(&mut a, &doc, 1, "Door", &[[25, 40]]);
    let index = &first["markers"][0]["index"];
    add(&mut a, &doc, 1, "Switch", &[[50, 40]]);
    call(&mut a, "comment_reply", json!({"doc":doc,"page":1,"index":index,"text":"Checked"}));
    call(&mut a, "comment_popup", json!({"doc":doc,"page":1,"index":index,"open":true}));
    add(&mut a, &doc, 1, "Door", &[[75, 40]]);
    add(&mut a, &doc, 2, "Door", &[[25, 40]]);
    let before = call(&mut a, "comment_list", json!({"doc":doc}));
    call(&mut a, "count_type_delete", json!({"doc":doc,"type":"Door"}));
    let after = list(&mut a, &doc);
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["name"], "Switch");
    assert_eq!(call(&mut a, "comment_list", json!({"doc":doc}))["count"], 1);
    call(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(call(&mut a, "comment_list", json!({"doc":doc})), before);
}

#[test]
fn count_type_delete_refuses_a_locked_reply_before_mutating() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 2);
    add(&mut a, &doc, 1, "Door", &[[25, 40]]);
    let index = add(&mut a, &doc, 2, "Door", &[[25, 40]])["markers"][0]["index"].clone();
    call(&mut a, "comment_reply", json!({"doc":doc,"page":2,"index":index,"text":"Checked"}));
    let comments = call(&mut a, "comment_list", json!({"doc":doc}));
    call(&mut a, "comment_lock", json!({"doc":doc,"page":2,"index":comments["comments"][1]["replies"][0]["index"]}));
    let before = call(&mut a, "comment_list", json!({"doc":doc}));
    assert!(a.call("count_type_delete", &json!({"doc":doc,"type":"Door"})).is_err());
    assert_eq!(call(&mut a, "comment_list", json!({"doc":doc})), before);
}

#[test]
fn count_type_delete_keeps_a_reply_that_names_a_marker_on_another_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    // Importing two revisions with the same comment names leaves page 1's reply naming page 2's marker.
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [7 0 R 8 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [20 40 34 54] /Name /PCCountCircle /Subj (Door) >>",
            "<< /Type /Annot /Subtype /Text /Rect [20 40 34 54] /IRT 7 0 R /Contents (Door reply) >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [20 40 34 54] /Name /PCCountCircle /Subj (Gate) >>",
            "<< /Type /Annot /Subtype /Text /Rect [20 40 34 54] /IRT 7 0 R /Contents (Gate reply) >>",
        ],
    );
    call(&mut a, "count_type_delete", json!({"doc":doc,"type":"Gate"}));
    let left = call(&mut a, "comment_list", json!({"doc":doc})).to_string();
    assert!(left.contains("Door reply") && !left.contains("Gate reply"), "{left}");
    assert_eq!(list(&mut a, &doc)[0]["name"], "Door");
}

#[test]
fn count_type_names_are_compared_without_surrounding_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    // Imported comments keep a subject as written, spaces included.
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [20 40 34 54] /Name /PCCountCircle /Subj ( Door ) >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [60 40 74 54] /Name /PCCountCircle /Subj (Door) >>",
        ],
    );
    let types = list(&mut a, &doc);
    assert_eq!((types.as_array().unwrap().len(), types[0]["count"].clone()), (1, json!(2)), "{types}");
    let deleted = call(&mut a, "count_type_delete", json!({"doc":doc,"type":types[0]["name"]}));
    assert_eq!((deleted["deleted"].clone(), list(&mut a, &doc)), (json!(2), json!([])));
}

#[test]
fn count_type_delete_reports_a_marker_of_another_type_removed_as_a_reply() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [20 40 34 54] /Name /PCCountCircle /Subj (Door) >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [60 40 74 54] /Name /PCCountSquare /Subj (Gate) /IRT 4 0 R >>",
        ],
    );
    let deleted = call(&mut a, "count_type_delete", json!({"doc":doc,"type":"Door"}));
    assert_eq!((deleted["deleted"].clone(), list(&mut a, &doc)), (json!(2), json!([])));
}

#[test]
fn count_type_edits_and_deletes_refuse_any_locked_marker_before_mutating() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 3);
    add(&mut a, &doc, 1, "Door", &[[25, 40]]);
    for page in [2, 3] {
        let locked = add(&mut a, &doc, page, "Door", &[[25, 40]]);
        call(&mut a, "comment_lock", json!({"doc":doc,"page":page,"index":locked["markers"][0]["index"]}));
    }
    let before = list(&mut a, &doc);
    for (tool, args) in [("count_type_edit", json!({"doc":doc,"type":"Door","name":"Gate"})), ("count_type_delete", json!({"doc":doc,"type":"Door"}))]
    {
        let err = a.call(tool, &args).unwrap_err().to_string();
        assert!(err.contains("page 2"), "{err}");
        assert_eq!(list(&mut a, &doc), before);
    }
    call(&mut a, "edit_undo", json!({"doc":doc}));
    let undone = list(&mut a, &doc);
    assert_eq!(undone[0]["locked"], 1);
    assert_eq!(undone[0]["markers"], before[0]["markers"]);
    assert_eq!(undone[0]["count"], before[0]["count"]);
}

#[test]
fn count_merge_requires_consent_and_adopts_the_receiving_look() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    add(&mut a, &doc, 1, "Door", &[[25, 40]]);
    add(&mut a, &doc, 1, "door", &[[55, 40], [80, 40]]);
    let before = list(&mut a, &doc);
    let edit = json!({"doc":doc,"type":"Door","name":"door"});
    assert!(a.call("count_type_edit", &edit).is_err());
    assert_eq!(list(&mut a, &doc), before);
    let joined = &before[1]["markers"][0];
    call(&mut a, "comment_lock", json!({"doc":doc,"page":joined["page"],"index":joined["index"]}));
    let locked = list(&mut a, &doc);
    let merge = json!({"doc":doc,"type":"Door","name":"door","merge":true});
    assert!(a.call("count_type_edit", &merge).is_err());
    assert_eq!(list(&mut a, &doc), locked);
    call(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(list(&mut a, &doc), before);
    call(&mut a, "count_type_edit", merge);
    let after = list(&mut a, &doc);
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["count"], 3);
    assert_eq!(after[0]["mixed"], false);
    assert_eq!(after[0]["symbol"], before[1]["symbol"]);
}

#[test]
fn count_duplicated_pages_keep_markers_and_restyle_repairs_mixed_types() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    let first = add(&mut a, &doc, 1, "Door", &[[25, 40]]);
    call(&mut a, "page_duplicate", json!({"doc":doc,"pages":[1]}));
    let before = list(&mut a, &doc);
    assert_eq!(before[0]["count"], 2);
    call(&mut a, "comment_edit", json!({"doc":doc,"page":1,"index":first["markers"][0]["index"],"color":"#bb4422"}));
    assert_eq!(list(&mut a, &doc)[0]["mixed"], true);
    call(&mut a, "count_type_edit", json!({"doc":doc,"type":"Door","size":28}));
    let after = list(&mut a, &doc);
    assert_eq!(after[0]["mixed"], false);
    assert_eq!(after[0]["markers"], before[0]["markers"]);
}

#[test]
fn count_cropped_out_centres_are_reported_but_excluded_from_totals() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    add(&mut a, &doc, 1, "Door", &[[12, 40], [80, 40]]);
    call(&mut a, "page_set_box", json!({"doc":doc,"margins":[30,10,15,5]}));
    let after = list(&mut a, &doc);
    assert_eq!(after[0]["outside_page"], 1);
    assert_eq!(after[0]["count"], 1);
}

#[test]
fn count_markers_on_every_crop_corner_are_inside_and_stay_inside_after_saving() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    // Single precision can't hold the first crop's edges, and placement rounds past an edge at 0.
    let pages: Vec<_> = ["0.7 10.2 100.7 90.2", "0 0 200 180"]
        .into_iter()
        .flat_map(|crop| [0, 90, 180, 270].map(|turn| format!("<< /Type /Page /Parent 2 0 R /CropBox [{crop}] /Rotate {turn} >>")))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R] /Count 8 /MediaBox [0 0 200 180] >>",
    ];
    objects.extend(pages.iter().map(String::as_str));
    let doc = open_plan(&mut a, dir.path(), &objects);
    for page in 1..=8 {
        let (w, h) = if page <= 4 { (100, 80) } else { (200, 180) };
        let (w, h) = if page % 2 == 1 { (w, h) } else { (h, w) };
        let added = add(&mut a, &doc, page, "Door", &[[0, 0], [w, 0], [0, h], [w, h]]);
        assert_eq!((added["total"].as_u64(), &added["outside_page"]), (Some(page * 4), &json!(0)), "page {page}");
    }
    call(&mut a, "doc_save", json!({"doc":doc,"path":"corners.pdf"}));
    let saved = call(&mut a, "doc_open", json!({"path":"corners.pdf"}))["doc"].clone();
    assert_eq!(list(&mut a, &saved)[0]["count"], 32);
}

#[test]
fn count_marker_off_the_edge_of_a_scaled_page_is_outside() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    // Centred 0.005 units left of the page: 5 displayed points at this scale.
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 2 2] >>",
            "<< /Type /Page /Parent 2 0 R /UserUnit 1000 /Annots [4 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [-0.012 1 0.002 1.014] /Name /PCCountCircle /Subj (Door) >>",
        ],
    );
    assert_eq!(list(&mut a, &doc)[0]["outside_page"], 1);
}

#[test]
fn count_restyle_leaves_other_stamps_and_fill_sign_marks_alone() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    add(&mut a, &doc, 1, "Door", &[[25, 30]]);
    let stamp = r##"<xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><stamp page="0" rect="90,100,120,115" icon="Approved" subject="Door" color="#112233"/></annots></xfdf>"##;
    call(&mut a, "comments_paste", json!({"doc":doc,"page":1,"xfdf":stamp}));
    call(&mut a, "fill_sign_add", json!({"doc":doc,"page":1,"type":"check","at":[75,130]}));
    let other_comments = |a: &mut Automation| {
        call(a, "comment_list", json!({"doc":doc}))["comments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] != "Count marker")
            .cloned()
            .collect::<Vec<_>>()
    };
    let before = other_comments(&mut a);
    assert_eq!(before.len(), 2);
    assert_eq!(list(&mut a, &doc)[0]["count"], 1);
    call(&mut a, "count_type_edit", json!({"doc":doc,"type":"Door","symbol":"diamond","color":"#993388"}));
    assert_eq!(other_comments(&mut a), before);
}

#[test]
fn count_eight_symbols_have_distinct_silhouettes_through_all_quarter_turns() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 4);
    let symbols = ["circle", "square", "triangle", "diamond", "hexagon", "star", "plus", "x"];
    for (i, degrees) in [0, 90, 180, 270].into_iter().enumerate() {
        let page = i as u64 + 1;
        if degrees != 0 {
            call(&mut a, "page_rotate", json!({"doc":doc,"pages":[page],"degrees":degrees}));
        }
        for (j, symbol) in symbols.iter().enumerate() {
            let x = 25 + j % 4 * 40;
            let y = 30 + j / 4 * 40;
            call(&mut a, "count_add", json!({"doc":doc,"page":page,"type":symbol,"symbol":symbol,"size":24,"points":[[x,y]]}));
        }
        let img = render(&mut a, &doc, page);
        let masks: Vec<Vec<bool>> = (0..symbols.len())
            .map(|j| {
                let x = 25 + j % 4 * 40;
                let y = 30 + j / 4 * 40;
                (y - 12..y + 12).flat_map(|py| (x - 12..x + 12).map(move |px| (px, py))).map(|(px, py)| ink(&img, px, py)).collect()
            })
            .collect();
        for (j, mask) in masks.iter().enumerate() {
            assert!(mask.iter().any(|bit| *bit), "missing {} at {degrees}", symbols[j]);
            for (k, prior) in masks[..j].iter().enumerate() {
                assert!(mask.iter().zip(prior).filter(|(a, b)| a != b).count() > 12, "{} and {} at {degrees}", symbols[j], symbols[k]);
            }
        }
    }
}

#[test]
fn count_pasted_marker_is_upright_without_a_popup_on_a_differently_turned_page() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 2);
    call(&mut a, "page_rotate", json!({"doc":doc,"pages":[2],"degrees":90}));
    let first = call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    let copied = call(&mut a, "comments_copy", json!({"doc":doc,"comments":[[1,first["markers"][0]["index"]]]}));
    call(&mut a, "comments_paste", json!({"doc":doc,"page":2,"xfdf":copied["xfdf"],"at":[60,70]}));
    let after = list(&mut a, &doc);
    assert_eq!(after[0]["pages"], json!([{"page":1,"count":1},{"page":2,"count":1}]));
    let comments = call(&mut a, "comment_list", json!({"doc":doc}));
    assert!(comments["comments"].as_array().unwrap().iter().all(|c| c["popup"].is_null()));
    assert_triangle_up(&mut a, &doc, 2, 60, 70);
}

#[test]
fn count_turned_and_cropped_coordinates_match_the_rendering() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    call(&mut a, "page_set_box", json!({"doc":doc,"margins":[20,15,10,5]}));
    call(&mut a, "page_rotate", json!({"doc":doc,"degrees":90}));
    add(&mut a, &doc, 1, "Door", &[[35, 55]]);
    let after = list(&mut a, &doc);
    let at = &after[0]["markers"][0]["at"];
    assert!((at[0].as_f64().unwrap() - 35.0).abs() < 0.01);
    assert!((at[1].as_f64().unwrap() - 55.0).abs() < 0.01);
    let img = render(&mut a, &doc, 1);
    assert!(ink(&img, 35, 55));
    assert!(!ink(&img, 55, 35));
}

#[test]
fn count_stamp_without_a_usable_rectangle_keeps_an_editable_subject() {
    use pdfcraft_engine::{Edit, Session};

    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [70 40 70 54] /Name /PCCountCircle /Subj (Door) >>",
        ],
    );
    let mut session = Session::default();
    let id = session.open("Plan", None, std::fs::read(dir.path().join("plan.pdf")).unwrap().into(), None).unwrap();
    session.apply(id, Edit::SetAnnotationInfo { page: 0, index: 0, author: None, subject: Some("Gate".into()), icon: None }).unwrap();
    assert_eq!(session.get(id).unwrap().comment_props(0, 0).unwrap().subject, "Gate");
}

#[test]
fn count_subject_can_only_change_via_a_type_edit() {
    use pdfcraft_engine::{DocId, Edit, Session};

    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    let first = add(&mut a, &doc, 1, "Door", &[[30, 50]]);
    let index = first["markers"][0]["index"].as_u64().unwrap() as usize - 1;
    let bytes = a.session().get(DocId(doc.as_u64().unwrap())).unwrap().bytes.clone();
    let mut session = Session::default();
    let id = session.open("Plan", None, bytes, None).unwrap();
    let author = |subject| Edit::SetAnnotationInfo { page: 0, index, author: Some("Reviewer".into()), subject, icon: None };
    let error = session.apply(id, author(Some("Switch".into()))).unwrap_err().to_string();
    assert!(error.contains("type") && error.contains("rename"), "{error}");
    assert_eq!(session.get(id).unwrap().comment_props(0, index).unwrap().subject, "Door");
    session.apply(id, author(None)).unwrap();
    assert_eq!(session.get(id).unwrap().comment_props(0, index).unwrap().author, "Reviewer");
}

#[test]
fn count_markers_stay_upright_when_their_page_rotates() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    let added = call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[50,50],[110,80]],"symbol":"triangle","size":24}));
    call(&mut a, "comment_lock", json!({"doc":doc,"page":1,"index":added["markers"][1]["index"]}));
    let locked_appearance = stored_appearance(&a, &doc, 1);
    let before = list(&mut a, &doc);
    for (degrees, centres) in [(90, [(130, 50), (100, 110)]), (270, [(50, 150), (80, 90)])] {
        call(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":degrees}));
        let turned = list(&mut a, &doc);
        assert_eq!(turned[0]["count"], before[0]["count"]);
        assert_eq!(turned[0]["locked"], before[0]["locked"]);
        for (i, (x, y)) in centres.into_iter().enumerate() {
            let at = &turned[0]["markers"][i]["at"];
            assert!((at[0].as_f64().unwrap() - x as f64).abs() < 0.01);
            assert!((at[1].as_f64().unwrap() - y as f64).abs() < 0.01);
        }
        assert_eq!(stored_appearance(&a, &doc, 1), locked_appearance, "rotation rewrote a locked marker's appearance");
        let (x, y) = centres[0];
        assert_triangle_up(&mut a, &doc, 1, x, y);
        call(&mut a, "edit_undo", json!({"doc":doc}));
        assert_eq!(list(&mut a, &doc), before);
        assert_triangle_up(&mut a, &doc, 1, 50, 50);
        assert_triangle_up(&mut a, &doc, 1, 110, 80);
    }
}

#[test]
fn count_page_rotation_without_annotation_permission_keeps_the_marker_appearance() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = plan(&mut a, 1);
    call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    call(&mut a, "doc_protect", json!({"doc":doc,"permissions_password":"boss","changes":"pages"}));
    call(&mut a, "doc_save", json!({"doc":doc,"path":"restricted.pdf"}));

    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = call(&mut a, "doc_open", json!({"path":"restricted.pdf"}))["doc"].clone();
    let info = call(&mut a, "doc_info", json!({"doc":doc}));
    assert_eq!(info["security"]["assemble"], true);
    assert_eq!(info["security"]["annotate"], false);
    let before = stored_appearance(&a, &doc, 0);

    call(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":90}));
    assert_eq!(stored_appearance(&a, &doc, 0), before, "rotation rewrote a marker's appearance without annotation permission");
}

#[test]
fn count_page_rotation_keeps_the_appearance_of_a_marker_whose_border_style_it_cannot_draw() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    // The cloudy border is given by reference: read as written, PdfCraft can't draw it either.
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [<< /Subtype /Stamp /Rect [38 38 62 62] /Name /PCCountTriangle /Subj (Door) /BE 4 0 R /AP << /N 5 0 R >> >>] >>",
            "<< /S /C /I 1 >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 24 24] /Length 3 >>\nstream\nq Q\nendstream",
        ],
    );
    let before = stored_appearance(&a, &doc, 0);

    call(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":90}));
    assert_eq!(stored_appearance(&a, &doc, 0), before, "rotation drew over a marker's supplied appearance");
}

#[test]
fn count_marker_without_an_appearance_shows_when_its_border_style_is_given_by_reference() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [38 118 62 142] /Name /PCCountTriangle /Subj (Door) /C [1 0 0] /BE 5 0 R >>",
            "<< /S /C /I 1 >>",
        ],
    );
    assert_triangle_up(&mut a, &doc, 1, 50, 50);
}

#[test]
fn count_markers_without_appearances_are_flattened_upright_on_a_turned_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Rotate 90 /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [38 38 62 62] /Name /PCCountTriangle /Subj (Door) /C [1 0 0] >>",
            "<< /Type /Annot /Subtype /Stamp /Rect [98 68 122 92] /Name /PCCountTriangle /Subj (Door) /C [1 0 0] >>",
        ],
    );
    let markers = list(&mut a, &doc)[0]["markers"].clone();

    call(&mut a, "doc_flatten", json!({"doc":doc,"fields":false}));
    assert!(list(&mut a, &doc).as_array().unwrap().is_empty(), "flattened markers are page content");
    for marker in markers.as_array().unwrap() {
        let at = &marker["at"];
        assert_triangle_up(&mut a, &doc, 1, at[0].as_f64().unwrap().round() as usize, at[1].as_f64().unwrap().round() as usize);
    }
}

#[test]
fn count_resized_circle_keeps_its_proportions_when_its_page_rotates() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    let added = call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[60,50]],"symbol":"circle"}));
    call(&mut a, "comment_edit", json!({"doc":doc,"page":1,"index":added["markers"][0]["index"],"rect":[40,40,80,60]}));
    call(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":90}));

    let img = render(&mut a, &doc, 1);
    // The 40 × 20 pt rectangle turns into a 20 × 40 pt rectangle centred at (130, 60).
    let width = (0..img.0).filter(|&x| ink(&img, x, 60)).count();
    let height = (0..img.1.len() / (img.0 * 4)).filter(|&y| ink(&img, 130, y)).count();
    // The stroke and antialiasing can move each edge by a pixel.
    assert!(width > 0 && (1.8..=2.2).contains(&(height as f64 / width as f64)), "expected a 1:2 rendered ellipse, got {width} × {height} pixels");
}

#[test]
fn count_page_rotation_skips_an_undrawable_marker_and_redraws_its_neighbour() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [<< /Type /Annot /Subtype /Stamp /Rect [95 95 119 119] /Name /PCCountCircle /Subj (Switch) /C [1 0] /AP << /N 4 0 R >> >>] >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 3 >>\nstream\nq Q\nendstream",
        ],
    );
    call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    let (_, before) = stored_page_annots(&a, &doc);
    assert!(before[0].as_dict().unwrap().contains(b"AP"));
    assert_eq!(list(&mut a, &doc)[0]["name"], "Switch");

    call(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":90}));

    let (_, after) = stored_page_annots(&a, &doc);
    assert_eq!(after[0], before[0], "the undrawable marker keeps its inline dictionary and appearance");
    assert_triangle_up(&mut a, &doc, 1, 130, 50);
}

#[test]
fn count_markers_stay_upright_when_their_page_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = plan(&mut a, 1);
    let src = plan(&mut a, 1);
    call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    call(&mut a, "page_rotate", json!({"doc":src,"pages":[1],"degrees":90}));
    call(&mut a, "doc_save", json!({"doc":src,"path":"replacement.pdf"}));

    call(&mut a, "page_replace", json!({"doc":doc,"pages":[1],"path":"replacement.pdf"}));

    assert_triangle_up(&mut a, &doc, 1, 130, 50);
    call(&mut a, "edit_undo", json!({"doc":doc}));
    assert_triangle_up(&mut a, &doc, 1, 50, 50);
}

#[test]
fn count_markers_imported_from_pdf_stay_upright_on_a_turned_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let src = plan(&mut a, 1);
    let dst = plan(&mut a, 1);
    call(&mut a, "count_add", json!({"doc":src,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    call(&mut a, "doc_save", json!({"doc":src,"path":"count.pdf"}));
    call(&mut a, "page_rotate", json!({"doc":dst,"pages":[1],"degrees":90}));
    call(&mut a, "doc_import_data", json!({"doc":dst,"path":"count.pdf"}));
    assert_eq!(list(&mut a, &dst)[0]["count"], 1);
    assert_triangle_up(&mut a, &dst, 1, 130, 50);
    call(&mut a, "edit_undo", json!({"doc":dst}));
    assert_eq!(list(&mut a, &dst), json!([]));
}

fn assert_count_import_without_annotation_permission_keeps_appearance(path: &str) {
    use pdfcraft_cos::{Algorithm, Document, NewEncryption, Object, write_full};
    use pdfcraft_engine::DocId;

    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let src = plan(&mut a, 1);
    let dst = plan(&mut a, 1);
    call(&mut a, "count_add", json!({"doc":src,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    if path.ends_with(".pdf") {
        call(&mut a, "doc_save", json!({"doc":src,"path":path}));
    } else {
        call(&mut a, "doc_export_data", json!({"doc":src,"path":path,"what":"comments"}));
    }
    call(&mut a, "page_rotate", json!({"doc":dst,"pages":[1],"degrees":90}));
    // Synthetic protection allowing document modification but withholding annotation (permission bit 6).
    let bytes = a.session().get(DocId(dst.as_u64().unwrap())).unwrap().bytes.clone();
    let mut restricted = Document::open(bytes).unwrap();
    restricted
        .set_encryption(&NewEncryption {
            algorithm: Algorithm::Aes256,
            user_password: "",
            owner_password: "owner",
            permissions: -1 ^ (1 << 5),
            encrypt_metadata: true,
            seed: [3; 32],
        })
        .unwrap();
    std::fs::write(dir.path().join("restricted.pdf"), write_full(&restricted, &Default::default()).unwrap()).unwrap();
    let dst = call(&mut a, "doc_open", json!({"path":"restricted.pdf"}))["doc"].clone();
    let info = call(&mut a, "doc_info", json!({"doc":dst}));
    assert_eq!(info["security"]["modify"], true);
    assert_eq!(info["security"]["annotate"], false);

    call(&mut a, "doc_import_data", json!({"doc":dst,"path":path}));

    assert_eq!(list(&mut a, &dst)[0]["count"], 1);
    let appearance = |doc| {
        let (stored, entries) = stored_page_annots(&a, doc);
        let marker = stored.resolve(&entries[0]);
        let ap = stored.resolve(marker.as_dict().unwrap().get(b"AP").unwrap());
        let normal = stored.resolve(ap.as_dict().unwrap().get(b"N").unwrap());
        let Object::Stream(stream) = normal.as_ref() else { panic!("expected a stamp appearance stream") };
        (stream.dict.get(b"Matrix").cloned(), stream.decoded().unwrap().to_vec())
    };
    assert_eq!(appearance(&dst), appearance(&src), "import rewrote the supplied appearance without annotation permission");
}

#[test]
fn count_marker_xfdf_import_without_annotation_permission_keeps_its_appearance() {
    assert_count_import_without_annotation_permission_keeps_appearance("count.xfdf");
}

#[test]
fn count_marker_pdf_import_without_annotation_permission_keeps_its_appearance() {
    assert_count_import_without_annotation_permission_keeps_appearance("count.pdf");
}

#[test]
fn count_type_edit_names_the_page_of_an_undrawable_marker_before_changing_any_marker() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Annots [<< /Subtype /Stamp /Rect [95 95 119 119] /Name /PCCountCircle /Subj (Door) /BE << /S /C /I 1 >> >>] >>",
        ],
    );
    add(&mut a, &doc, 1, "Door", &[[50, 50]]);
    let before = list(&mut a, &doc);

    let error = a.call("count_type_edit", &json!({"doc":doc,"type":"Door","name":"Gate"})).unwrap_err().to_string();

    assert_eq!(list(&mut a, &doc), before);
    assert!(error.contains("PdfCraft can't draw the count marker on page 2"), "{error}");
}

#[test]
fn count_marker_replaced_by_name_on_reimport_is_redrawn_for_its_turned_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let src = plan(&mut a, 1);
    call(&mut a, "count_add", json!({"doc":src,"page":1,"type":"Door","points":[[50,50]],"symbol":"triangle","size":24}));
    call(&mut a, "doc_save", json!({"doc":src,"path":"count.pdf"}));
    // A later revision of the same plan, turned: re-importing its comments replaces the marker by name.
    let dst = call(&mut a, "doc_open", json!({"path":"count.pdf"}))["doc"].clone();
    call(&mut a, "page_rotate", json!({"doc":dst,"pages":[1],"degrees":90}));
    call(&mut a, "doc_import_data", json!({"doc":dst,"path":"count.pdf"}));
    assert_eq!(list(&mut a, &dst)[0]["count"], 1);
    assert_triangle_up(&mut a, &dst, 1, 130, 50);
}

#[test]
fn count_markers_keep_their_appearances_when_a_sticky_note_is_imported_from_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let src = plan(&mut a, 1);
    let dst = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [<< /Subtype /Stamp /Rect [95 95 119 119] /Name /PCCountTriangle /Subj (Gate) >>] >>",
        ],
    );
    let circle = add(&mut a, &dst, 1, "Door", &[[50, 50]]);
    call(&mut a, "comment_edit", json!({"doc":dst,"page":1,"index":circle["markers"][0]["index"],"rect":[30,40,70,60]}));
    let appearances = |a: &Automation| {
        let (stored, entries) = stored_page_annots(a, &dst);
        entries.iter().take(2).map(|e| stored.resolve(e).as_dict().unwrap().get(b"AP").cloned()).collect::<Vec<_>>()
    };
    let before = appearances(&a);
    assert!(before[0].is_none() && before[1].is_some());
    call(&mut a, "comment_add", json!({"doc":src,"page":1,"type":"note","at":[80,80],"contents":"Imported note"}));
    call(&mut a, "doc_save", json!({"doc":src,"path":"note.pdf"}));

    call(&mut a, "doc_import_data", json!({"doc":dst,"path":"note.pdf"}));

    assert_eq!(appearances(&a), before);
    assert_eq!(call(&mut a, "comment_list", json!({"doc":dst}))["count"], 3);
}

#[test]
fn count_marker_xfdf_import_ignores_a_broken_appearance() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = plan(&mut a, 1);
    call(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":90}));
    // Synthetic XFDF carrying a broken appearance that the count marker does not need.
    std::fs::write(
        dir.path().join("count.xfdf"),
        r#"<xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><stamp page="0" rect="38,118,62,142" icon="PCCountTriangle" subject="Door"><appearance>!invalid!</appearance></stamp></annots></xfdf>"#,
    )
    .unwrap();
    let imported = call(&mut a, "doc_import_data", json!({"doc":doc,"path":"count.xfdf"}));
    assert_eq!(imported["import_repairs"], json!([]));
    assert_eq!(list(&mut a, &doc)[0]["count"], 1);
    assert_triangle_up(&mut a, &doc, 1, 130, 50);
}

#[test]
fn count_zero_opacity_markers_are_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Automation::default().with_root(dir.path()).unwrap();
    let doc = plan(&mut a, 1);
    let added = add(&mut a, &doc, 1, "Door", &[[50, 50]]);
    let before = list(&mut a, &doc);
    call(&mut a, "comment_edit", json!({"doc":doc,"page":1,"index":added["markers"][0]["index"],"opacity":0}));
    let after = list(&mut a, &doc);
    assert_eq!(after[0]["count"].as_u64().unwrap() + 1, before[0]["count"].as_u64().unwrap());
    assert_eq!(after[0]["hidden"].as_u64().unwrap(), before[0]["hidden"].as_u64().unwrap() + 1);

    let negative = open_plan(
        &mut a,
        dir.path(),
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 180] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [<< /Subtype /Stamp /Rect [20 20 44 44] /Name /PCCountCircle /Subj (Door) /CA -0.5 >>] >>",
        ],
    );
    let negative = list(&mut a, &negative);
    assert_eq!(negative[0]["hidden"], after[0]["hidden"]);
    assert_eq!(negative[0]["count"], after[0]["count"]);
}

#[test]
fn count_add_accepts_the_listed_size_of_a_marker_resized_past_the_new_type_limit() {
    let tool = pdfcraft_automation::tools().into_iter().find(|t| t.name == "count_add").unwrap();
    let schema = &tool.input_schema["properties"]["size"];
    for (rect, expected_size) in [([50.0, 50.0, 50.75, 50.75], 0.75), ([-200.0, -200.0, 300.0, 300.0], 500.0)] {
        let mut a = Automation::default();
        let doc = plan(&mut a, 1);
        let added = add(&mut a, &doc, 1, "Door", &[[50, 50]]);
        call(&mut a, "comment_edit", json!({"doc":doc,"page":1,"index":added["markers"][0]["index"],"rect":rect}));
        let before = list(&mut a, &doc);
        let size = before[0]["size"].as_f64().unwrap();
        assert_eq!(size, expected_size);
        let added = call(&mut a, "count_add", json!({"doc":doc,"page":1,"type":"Door","points":[[80,80]],"size":size}));
        assert_eq!(added["total"].as_u64().unwrap(), before[0]["count"].as_u64().unwrap() + 1);
        assert!(a.call("count_add", &json!({"doc":doc,"page":1,"type":"Switch","points":[[80,80]],"size":size})).is_err());
        // Automation checks argument names and presence; clients may also enforce schema bounds.
        assert!(schema["minimum"].as_f64().is_none_or(|min| size >= min), "the advertised minimum must admit {size} pt");
        assert!(schema["maximum"].as_f64().is_none_or(|max| size <= max), "the advertised maximum must admit {size} pt");
    }
}

#[test]
fn count_type_name_limit_is_measured_in_characters() {
    let mut a = Automation::default();
    let doc = plan(&mut a, 1);
    let name = "\u{628}".repeat(200);
    add(&mut a, &doc, 1, &name, &[[50, 50]]);
    assert_eq!(list(&mut a, &doc)[0]["name"], name);
    for invalid in ["   ".to_owned(), "a".repeat(257)] {
        let err = a.call("count_add", &json!({"doc":doc,"page":1,"type":invalid,"points":[[80,80]]})).unwrap_err();
        assert!(err.to_string().contains("non-empty and at most 256 characters after trimming"), "{err}");
    }
    let padded = format!(" {} ", "b".repeat(256));
    let tools = pdfcraft_automation::tools();
    for (tool, arg) in [("count_add", "type"), ("count_type_edit", "name")] {
        let schema = &tools.iter().find(|t| t.name == tool).unwrap().input_schema;
        let maximum = schema["properties"][arg]["maxLength"].as_u64();
        assert!(maximum.is_none_or(|max| padded.chars().count() as u64 <= max), "{tool} must advertise support for padded names");
    }
    call(&mut a, "count_type_edit", json!({"doc":doc,"type":name,"name":padded}));
    assert_eq!(list(&mut a, &doc)[0]["name"], padded.trim());
    // A name pasted with its line break is trimmed like spaces; a control character inside it is still refused.
    add(&mut a, &doc, 1, "Door\n", &[[90, 90]]);
    assert!(list(&mut a, &doc).as_array().unwrap().iter().any(|t| t["name"] == "Door"));
    assert!(a.call("count_add", &json!({"doc":doc,"page":1,"type":"Do\u{7}or","points":[[95,95]]})).is_err());
}
