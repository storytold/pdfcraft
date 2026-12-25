//! Combine Files and Insert Pages from File bring along the document-level scripts that the
//! copied fields call (#8731).

use std::sync::Arc;

use pdfcraft_engine::{DocId, Edit, EditNotice, FieldConflicts, FieldValue, Session};

/// A PDF of `objs`, numbered from 1, with object 1 its catalog.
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

/// One page with the text field `field`, whose Format script calls `function`, and a
/// document-level script named "helpers" that defines it: it writes `prefix` before the value.
fn form(field: &str, function: &str, prefix: &str) -> Arc<Vec<u8>> {
    form_with(field, function, prefix, "")
}

/// [`form`] with `acroform` added to its form dictionary.
fn form_with(field: &str, function: &str, prefix: &str, acroform: &str) -> Arc<Vec<u8>> {
    pdf(&form_objects(field, function, prefix, acroform))
}

fn form_objects(field: &str, function: &str, prefix: &str, acroform: &str) -> Vec<String> {
    vec![
        format!(
            "<< /Type /Catalog /Pages 2 0 R /Names << /JavaScript << /Names [(helpers) 6 0 R] >> >> /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> {acroform} >> >>"
        ),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into(),
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T ({field}) /Rect [20 100 280 120] /P 3 0 R /F 4 /AA << /F << /S /JavaScript /JS (event.value = {function}\\(event.value\\);) >> >> >>"
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        format!("<< /S /JavaScript /JS (app.alert\\('ran {function}'\\); function {function}\\(v\\) {{ return '{prefix} ' + v; }}) >>"),
    ]
}

fn plain() -> Arc<Vec<u8>> {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
    ])
}

/// Set `field` and return the text its page then shows.
fn fill(s: &mut Session, id: DocId, field: &str, value: &str) -> String {
    s.apply(id, Edit::SetFieldValue { name: field.into(), value: FieldValue::Text(value.into()) }).unwrap();
    let doc = s.get(id).unwrap();
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), Default::default());
    (0..doc.info.pages.len())
        .filter_map(|p| {
            r.render(pdfcraft_render::RenderRequest { page: p, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() })
                .text
                .map(|t| t.plain_text())
        })
        .collect()
}

fn insert(name: &str, bytes: Arc<Vec<u8>>) -> Edit {
    Edit::InsertPagesFrom { name: name.into(), bytes, pages: None, at: 1, field_conflicts: FieldConflicts::Rename, document_scripts: true }
}

fn sources(files: &[(&str, Arc<Vec<u8>>)]) -> Vec<pdfcraft_engine::CombineSource> {
    files.iter().map(|(n, b)| (n.to_string(), b.clone(), None)).collect()
}

#[test]
fn a_combined_forms_field_still_calls_its_files_document_script() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let bytes = s.combine_ranges(&sources(&[("plain", plain()), ("order", form("Total", "money", "USD"))])).unwrap();
    let id = s.open("combined.pdf", None, bytes, None).unwrap();
    let shown = fill(&mut s, id, "Total", "2.50");
    let out = s.take_js_output(id);
    assert!(shown.contains("USD 2.50"), "formatted by the document script's function: {shown:?} {:?}", out.errors);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
}

/// Both files name their script "helpers". The names only order the scripts, so both must stay.
#[test]
fn scripts_of_the_same_name_from_two_files_both_work_after_combining() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let files = sources(&[("a", form("Total", "money", "USD")), ("b", form("Weight", "mass", "KG"))]);
    let grouped = s.combine_grouped(&files, &[1, 2], &[]).unwrap();
    for bytes in [s.combine_ranges(&files).unwrap(), grouped] {
        let id = s.open("combined.pdf", None, bytes, None).unwrap();
        fill(&mut s, id, "Total", "2.50");
        let shown = fill(&mut s, id, "Weight", "7");
        assert!(shown.contains("USD 2.50") && shown.contains("KG 7"), "{shown:?}");
    }
}

#[test]
fn an_inserted_forms_field_calls_its_files_document_script_until_the_insert_is_undone() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("a.pdf", None, form("Total", "money", "USD"), None).unwrap();
    let before = s.get(id).unwrap().document_scripts();
    s.apply(id, insert("b.pdf", form("Weight", "mass", "KG"))).unwrap();
    fill(&mut s, id, "Total", "2.50");
    let shown = fill(&mut s, id, "Weight", "7");
    assert!(shown.contains("USD 2.50") && shown.contains("KG 7"), "both files' scripts work: {shown:?}");
    for _ in 0..3 {
        s.undo(id).unwrap();
    }
    assert_eq!(s.get(id).unwrap().document_scripts(), before, "undo takes the inserted file's script away again");
}

/// Bringing a script along runs nothing by itself, and with JavaScript off nothing of it runs
/// later either; the insert still says that it came.
#[test]
fn an_inserted_document_script_is_told_and_does_not_run_with_javascript_off() {
    for on in [true, false] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        s.set_javascript(on);
        let id = s.open("plain.pdf", None, plain(), None).unwrap();
        s.apply(id, insert("b.pdf", form("Weight", "mass", "KG"))).unwrap();
        let notices = &s.get(id).unwrap().edit_notices;
        let told = notices.iter().any(|n| matches!(n, EditNotice::DocumentScripts { name, scripts } if name == "b.pdf" && scripts.carried == 1));
        assert!(told, "{notices:?}");
        assert!(s.take_js_output(id).alerts.is_empty(), "the insert runs no script");
        let shown = fill(&mut s, id, "Weight", "7");
        assert_eq!((shown.contains("KG 7"), !s.take_js_output(id).alerts.is_empty()), (on, on), "JavaScript on: {on}; {shown:?}");
    }
}

/// The document-level scripts of a file PdfCraft laid out from its XFA form are for viewers that
/// can't show the form ("open this in another program"), and the app never runs them. Its pages
/// are no XFA form once combined, so there they would run.
#[test]
fn a_laid_out_xfa_forms_fallback_scripts_stay_behind() {
    let laid_out = format!("/XFA [] /{} << /Pages 1 /Fields 1 >>", String::from_utf8_lossy(pdfcraft_xfa::LAYOUT_KEY));
    let s = Session::new();
    let files = sources(&[("xfa", form_with("Total", "money", "USD", &laid_out))]);
    let combined = s.combine_unlocked_reporting(&files, &[], FieldConflicts::Rename).unwrap();
    let said = &combined.document_scripts[0].1;
    assert_eq!((said.carried, said.left_behind), (0, 1));
    let mut s = Session::new();
    let id = s.open("combined.pdf", None, combined.bytes, None).unwrap();
    assert!(s.get(id).unwrap().document_scripts().is_empty());
}

/// [`form`] with a plain second page.
fn form_and_plain_page() -> Arc<Vec<u8>> {
    let mut objects = form_objects("Weight", "mass", "KG", "");
    objects[1] = "<< /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 /MediaBox [0 0 300 300] >>".into();
    objects.push("<< /Type /Page /Parent 2 0 R >>".into());
    pdf(&objects)
}

/// The commonest field, one widget that is its own field, has its Format script moved to a
/// parent field when its page is copied.
#[test]
fn one_page_of_a_form_brings_the_script_its_field_calls() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let file = form_and_plain_page();
    let combined = s.combine_ranges(&[("plain".into(), plain(), None), ("order".into(), file.clone(), Some("1".into()))]).unwrap();
    let combined = s.open("combined.pdf", None, combined, None).unwrap();
    let inserted = s.open("plain.pdf", None, plain(), None).unwrap();
    let mut edit = insert("b.pdf", file);
    if let Edit::InsertPagesFrom { pages, .. } = &mut edit {
        *pages = Some(vec![0]);
    }
    s.apply(inserted, edit).unwrap();
    for id in [combined, inserted] {
        let shown = fill(&mut s, id, "Weight", "7");
        assert!(shown.contains("KG 7"), "{shown:?} {:?}", s.take_js_output(id).errors);
    }
}

/// The app runs none of a document's scripts, its fields' included, once its document-level
/// scripts are more than the script runtime takes. A file that would push them past that leaves
/// its own behind; one that fits comes along.
#[test]
fn an_insert_never_brings_more_scripts_than_can_run() {
    let library = |scripts: usize, padding: usize| {
        let names: Vec<String> =
            (0..scripts).map(|i| format!("(s{i:05}) << /S /JavaScript /JS (var v{i} = '{}';) >>", "x".repeat(padding))).collect();
        pdf(&[
            format!("<< /Type /Catalog /Pages 2 0 R /Names << /JavaScript << /Names [{}] >> >> >>", names.join(" ")),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
        ])
    };
    for (scripts, padding, comes) in [(1_023, 0, true), (1_024, 0, false), (5, 250_000, false)] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("a.pdf", None, form("Total", "money", "USD"), None).unwrap();
        s.apply(id, insert("library.pdf", library(scripts, padding))).unwrap();
        let notices = s.get(id).unwrap().edit_notices.clone();
        let told = notices.iter().find_map(|n| match n {
            EditNotice::DocumentScripts { scripts, .. } => Some((scripts.carried, scripts.left_behind)),
            _ => None,
        });
        let shown = fill(&mut s, id, "Total", "2.50");
        assert!(shown.contains("USD 2.50"), "{scripts} scripts: the document's own still work: {shown:?} {:?}", s.take_js_output(id).errors);
        assert_eq!(told, Some(if comes { (scripts, 0) } else { (0, scripts) }));
    }
}

/// An XFA form that PdfCraft would lay out when opened doesn't run its container's scripts, in a
/// file it has not laid out yet too.
#[test]
fn an_xfa_form_not_laid_out_yet_leaves_its_fallback_scripts_behind() {
    let shell = pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template());
    let mut cos = pdfcraft_cos::Document::open(Arc::new(shell)).unwrap();
    pdfcraft_forms::set_document_script(&mut cos, "fallback", Some("app.alert('Use another viewer');")).unwrap();
    let bytes = Arc::new(pdfcraft_cos::write_full(&cos, &Default::default()).unwrap());
    let s = Session::new();
    let combined = s.combine_unlocked_reporting(&sources(&[("xfa", bytes)]), &[], FieldConflicts::Rename).unwrap();
    let said = &combined.document_scripts[0].1;
    assert_eq!((said.carried, said.left_behind), (0, 1));
}

/// Remove Hidden Information later in the same step takes the scripts out again, and nothing says
/// they came. What it had no part in is still told: scripts that a file inserted after it brought,
/// and scripts that stayed behind.
#[test]
fn scripts_removed_again_in_the_same_step_are_not_told_as_brought() {
    let remove = || Edit::RemoveHidden { which: vec![pdfcraft_engine::Hidden::LinksActionsScripts] };
    let removed = || insert("removed.pdf", form("Weight", "mass", "KG"));
    let mut left = insert("left.pdf", form_and_plain_page());
    if let Edit::InsertPagesFrom { pages, .. } = &mut left {
        *pages = Some(vec![1]);
    }
    let later = insert("later.pdf", form("Total", "money", "USD"));
    for (edits, expected) in [(vec![removed(), remove()], vec![]), (vec![left, removed(), remove(), later], vec!["left.pdf", "later.pdf"])] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("plain.pdf", None, plain(), None).unwrap();
        s.apply(id, Edit::Batch { label: "Insert and clean".into(), edits }).unwrap();
        let doc = s.get(id).unwrap();
        assert_eq!(doc.document_scripts().is_empty(), expected.is_empty());
        let told: Vec<&str> = doc
            .edit_notices
            .iter()
            .filter_map(|n| match n {
                EditNotice::DocumentScripts { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(told, expected);
    }
}

/// A password that allows adding pages but not changing the document doesn't allow adding a
/// document-level script, so an insert is no way round that: the pages come, the scripts stay
/// behind, and that is told.
#[test]
fn a_document_that_may_not_be_changed_takes_pages_without_their_document_scripts() {
    let mut cos = pdfcraft_cos::Document::open(plain()).unwrap();
    let changes = pdfcraft_engine::Changes::Pages;
    let protection = pdfcraft_engine::Protection { permissions_password: Some("boss".into()), changes, ..Default::default() };
    cos.set_encryption_legacy(&pdfcraft_cos::NewEncryption {
        algorithm: protection.algorithm,
        user_password: "",
        owner_password: "boss",
        permissions: protection.permission_bits(),
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .unwrap();
    let protected = Arc::new(pdfcraft_cos::write_full(&cos, &Default::default()).unwrap());
    let one = insert("form.pdf", form("Total", "money", "USD"));
    let batch = Edit::Batch { label: "Insert".into(), edits: vec![one.clone()] };
    for (password, comes) in [(None, false), (Some("boss"), true)] {
        for edit in [&one, &batch] {
            let mut s = Session::new().with_clock(|| 1_700_000_000);
            let id = s.open("locked.pdf", None, protected.clone(), password).unwrap();
            assert_eq!(s.get(id).unwrap().permissions().is_none_or(|p| p.modify()), comes, "the fixture");
            s.apply(id, edit.clone()).unwrap();
            let doc = s.get(id).unwrap();
            assert_eq!(doc.info.pages.len(), 2, "the pages come either way");
            assert_eq!(doc.document_scripts().is_empty(), !comes);
            let told = doc.edit_notices.iter().find_map(|n| match n {
                EditNotice::DocumentScripts { scripts, .. } => Some((scripts.carried, scripts.left_behind)),
                _ => None,
            });
            assert_eq!(told, Some(if comes { (1, 0) } else { (0, 1) }));
        }
    }
}
