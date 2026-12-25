//! Document-level scripts carried by Combine and Insert Pages from File (#8731).

use super::*;

/// One plain page (object 3), with `names` as the catalog's `/Names`, and `more` from object 4 on.
fn with_names(names: &str, more: &[String]) -> Document {
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /Names << {names} >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R >>".to_string(),
    ];
    objs.extend_from_slice(more);
    open(build(&objs, "/Root 1 0 R"))
}

fn insert(dst: &mut Document, src: &Document) -> crate::DocumentScripts {
    insert_file_pages(dst, src, "src", &[0], 0, FieldConflicts::Rename, Some(true)).unwrap().document_scripts
}

/// The document-level scripts as another program would read them: name and source.
fn scripts(doc: &Document) -> Vec<(String, String)> {
    pdfcraft_forms::document_scripts_named(doc)
}

/// A name tree that loops, lists its nodes many times and shares one `/Names` array among
/// thousands of them, holding one long script under many names: each entry comes once, the
/// script is stored once, and the work ends.
#[test]
fn a_hostile_script_tree_brings_each_entry_once() {
    let nodes = 3_000;
    let kids: Vec<String> = (0..nodes).flat_map(|i| [format!("{} 0 R", i + 7), "4 0 R".into(), "4 7 R".into()]).collect();
    let entries: Vec<String> = (0..500).map(|i| format!("(n{i:03}) 6 0 R")).collect();
    let mut more = vec![
        format!("<< /Kids [{}] >>", kids.join(" ")),
        format!("[{}]", entries.join(" ")),
        format!("<< /S /JavaScript /JS (var pad = '{}';) >>", "x".repeat(2_000)),
    ];
    more.extend((0..nodes).map(|_| "<< /Names 5 0 R /Kids [4 0 R] >>".to_string()));
    let src = with_names("/JavaScript 4 0 R", &more);
    let out = combine_with(&[("a", &src)], FieldConflicts::Rename).unwrap();
    assert_eq!(out.document_scripts[0].1.carried, entries.len());
    let stored: usize = every_dict(&out.doc)
        .iter()
        .filter_map(|d| match d.get(b"JS") {
            Some(Object::String(js)) => Some(js.bytes.len()),
            _ => None,
        })
        .sum();
    assert!((2_000..4_000).contains(&stored), "one copy of the script, not one per name: {stored} bytes");
}

/// A document whose own script tree is longer than is read keeps it as it is: writing back only
/// what was read would delete the rest.
#[test]
fn a_document_whose_script_tree_is_too_long_to_read_keeps_it() {
    let nodes = 10_500;
    let kids: Vec<String> = (0..nodes).map(|i| format!("{} 0 R", i + 5)).collect();
    let mut more = vec![format!("<< /Kids [{}] >>", kids.join(" "))];
    more.extend((0..nodes).map(|i| format!("<< /Names [(n{i}) << /S /JavaScript /JS (1;) >>] >>")));
    let mut dst = with_names("/JavaScript 4 0 R", &more);
    let src = with_names("/JavaScript << /Names [(lib) << /S /JavaScript /JS (2;) >>] >>", &[]);
    let before = scripts(&dst);
    let said = insert(&mut dst, &src);
    assert_eq!((said.carried, said.left_behind), (0, 1), "said, not silent");
    assert_eq!(scripts(&dst), before);
}

/// The document's own scripts and other name trees are left as they were, a name both files use
/// is numbered for the newcomer only, and nothing but the script itself comes along: an action
/// chained after it could launch a file.
#[test]
fn an_insert_adds_to_the_documents_scripts_without_changing_them() {
    let own = "<< /S /JavaScript /JS (own\\(\\);) /Next << /S /Named /N /NextPage >> >>".to_string();
    let mut dst = with_names(
        "/Dests << /Names [(spot) [3 0 R /Fit]] >> /JavaScript << /Kids [4 0 R] >>",
        &["<< /Names [(lib) 5 0 R (zlib) 5 0 R] >>".to_string(), own],
    );
    let src = with_names(
        "/JavaScript << /Names [(lib) << /S /JavaScript /JS 4 0 R /Next << /S /Launch /F (run.exe) >> >> (go) << /S /Launch /JS (no) >>] >>",
        &[stream_text("theirs();")],
    );
    let said = insert(&mut dst, &src);
    assert_eq!((said.carried, said.left_behind, said.renamed.len()), (1, 0, 1), "the Launch action is no script: {said:?}");
    let (old, new) = said.renamed[0].clone();
    assert_eq!(old, "lib");
    let dst = full_roundtrip(&dst);
    let text = |s: &str| s.to_string();
    let mut expected = vec![(text("lib"), text("own();")), (new, text("theirs();")), (text("zlib"), text("own();"))];
    expected.sort();
    assert_eq!(scripts(&dst), expected);
    let has = |key: &[u8], name: &[u8]| every_dict(&dst).iter().any(|d| d.get(key).and_then(Object::as_name) == Some(name));
    assert!(has(b"N", b"NextPage"), "the document's own chained action stays");
    assert!(!has(b"S", b"Launch"), "no action comes along with a script");
    let names = dst.get(dst.root().unwrap()).as_dict().and_then(|c| c.get(b"Names")).map(|n| dst.resolve(n)).unwrap();
    assert!(names.as_dict().is_some_and(|n| n.contains(b"Dests")), "the document's other name trees stay");
}

/// A tree with something in it that can't be read is kept as the file has it: written again from
/// what was read, that part would be gone without a word.
#[test]
fn a_documents_damaged_script_tree_is_not_rewritten() {
    let script = "<< /S /JavaScript /JS (own\\(\\);) >>";
    let src = with_names("/JavaScript << /Names [(lib) << /S /JavaScript /JS (theirs\\(\\);) >>] >>", &[]);
    for damaged in [
        format!("<< /Names [(lib) {script} (odd)] >>"),
        format!("<< /Names [(lib) {script} /NoString {script}] >>"),
        "<< /Names (no array) /Kids [5 0 R] >>".to_string(),
        "<< /Kids [5 0 R 99 0 R] >>".to_string(),
        "<< /Kids [5 0 R (no node)] >>".to_string(),
        "<< /Kids << /Names [] >> >>".to_string(),
    ] {
        let mut dst = with_names("/JavaScript 4 0 R", &[damaged.clone(), format!("<< /Names [(lib) {script}] >>")]);
        let tree = |doc: &Document| format!("{:?}", doc.get(doc.root().unwrap()).as_dict().and_then(|c| c.get(b"Names")).map(|n| doc.resolve(n)));
        let before = tree(&dst);
        let said = insert(&mut dst, &src);
        assert_eq!(tree(&dst), before, "{damaged}");
        assert_eq!((said.carried, said.left_behind), (0, 1), "said, not silent: {damaged}");
        let stored = every_dict(&dst).iter().any(|d| matches!(d.get(b"JS"), Some(Object::String(js)) if js.to_text().contains("theirs")));
        assert!(!stored, "a script told as left behind is not in the file: {damaged}");
    }
}

/// The names of a document's scripts are read up to a limit in all. New ones that sort first must
/// not push the document's own past it.
#[test]
fn new_scripts_do_not_push_the_documents_own_past_what_is_read() {
    let script = "<< /S /JavaScript /JS (1;) >>";
    let own = 63;
    let mut dst =
        with_names(&format!("/JavaScript << /Names [{}] >>", format!("4 0 R {script} ").repeat(own)), &[format!("({})", "z".repeat(256 << 10))]);
    let src = with_names(&format!("/JavaScript << /Names [({}) {script}] >>", "a".repeat(400 << 10)), &[]);
    let before = scripts(&dst);
    assert_eq!(before.len(), own);
    insert(&mut dst, &src);
    let after = scripts(&dst);
    assert_eq!(after.iter().filter(|(name, _)| name.starts_with('z')).count(), own);
}

/// What an insert of only the first of two pages does with the file's one document-level script,
/// that page having `key` set to object 4 of `more`.
fn insert_first_page(key: &str, more: &[String]) -> crate::DocumentScripts {
    let mut src = with_names("/JavaScript << /Names [(lib) << /S /JavaScript /JS (1;) >>] >>", more);
    let page = pages(&src).unwrap()[0].obj;
    src.update_dict(page, |p| p.set(key.as_bytes().to_vec(), Object::Ref(ObjRef::new(4, 0)))).unwrap();
    insert_blank_page(&mut src, 1, 100.0, 100.0).unwrap();
    insert(&mut with_names("", &[]), &src)
}

/// `/JS` can be the name of a font or an image too, or a key of a page's own data. Only a script
/// that an action runs makes some of a file's pages bring its document-level scripts.
#[test]
fn a_js_key_outside_an_action_is_no_script() {
    for resources in [
        "/Font << /JS << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>",
        "/XObject << /JS 5 0 R >>",
        "/Properties << /P << /JS (text) >> >>",
    ] {
        let said = insert_first_page("Resources", &[format!("<< {resources} >>"), stream_text("q Q")]);
        assert_eq!((said.carried, said.left_behind), (0, 1), "{resources}");
    }
}

/// Wherever a page's field keeps a script the app runs, its page brings the document-level
/// scripts: the app reads a field's `/JS` as text or a stream, whatever type its action has.
#[test]
fn a_fields_script_brings_the_document_scripts_however_it_is_written() {
    for field in [
        "/AA << /F << /JS 6 0 R >> >>",
        "/AA << /K << /S /JavaScript /JS 6 0 R >> >>",
        "/AA << /C << /JS (lib\\(\\);) >> >>",
        "/A << /S /Named /N /NextPage /Next [<< /S /JavaScript /JS (lib\\(\\);) >>] >>",
        "/Parent 7 0 R",
    ] {
        let more = [
            "[5 0 R]".to_string(),
            format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (a) /Rect [0 0 9 9] {field} >>"),
            stream_text("lib();"),
            "<< /T (top) /Kids [5 0 R] /AA << /V << /S /JavaScript /JS (lib\\(\\);) >> >> >>".to_string(),
        ];
        let said = insert_first_page("Annots", &more);
        assert_eq!((said.carried, said.left_behind), (1, 0), "{field}");
    }
}

/// One object can be an action and also the list of actions or the annotation it was met as first.
#[test]
fn an_action_that_is_something_else_too_is_read_as_one() {
    let script = "/S /JavaScript /JS (lib\\(\\);)";
    let listed = insert_first_page("AA", &[format!("<< /O 4 0 R {script} >>")]);
    let annotation = insert_first_page(
        "Annots",
        &[
            "[5 0 R 6 0 R]".to_string(),
            "<< /Type /Annot /Subtype /Screen /Rect [0 0 9 9] /AA << /U 6 0 R >> >>".to_string(),
            format!("<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] {script} >>"),
        ],
    );
    assert_eq!([listed.carried, annotation.carried], [1, 1]);
}

/// A script's stream comes along as the script alone. Whatever else its dictionary names could be
/// part of a page left out, and would be in the result unseen.
#[test]
fn a_script_stream_brings_nothing_but_its_script() {
    for extra in ["/Foo 6 0 R", "/DecodeParms << /Predictor 1 /Foo 6 0 R >>"] {
        let text = "lib('\u{e9}');";
        let more = [
            format!("<< /Length {} {extra} >>\nstream\n{text}\nendstream", text.len()),
            "<< /S /JavaScript /JS 4 0 R >>".to_string(),
            "<< /Marker (left out) >>".to_string(),
        ];
        let src = with_names("/JavaScript << /Names [(a) 5 0 R (b) 5 0 R (c) << /S /JavaScript /JS 4 0 R >>] >>", &more);
        let mut protected = src.clone();
        protected
            .set_encryption_legacy(&pdfcraft_cos::NewEncryption {
                algorithm: pdfcraft_cos::Algorithm::Aes256,
                user_password: "",
                owner_password: "boss",
                permissions: -1,
                encrypt_metadata: true,
                seed: [7; 32],
            })
            .unwrap();
        let protected = Document::open_with_password(Arc::new(write_full(&protected, &SaveOptions::default()).unwrap()), None).unwrap();
        for src in [src, protected] {
            let mut dst = with_names("", &[]);
            assert_eq!(insert(&mut dst, &src).carried, 3);
            let dst = full_roundtrip(&dst);
            assert_eq!(scripts(&dst), ["a", "b", "c"].map(|name| (name.to_string(), text.to_string())), "{extra}");
            assert!(!every_dict(&dst).iter().any(|d| d.contains(b"Marker")), "{extra}");
        }
    }
}

/// An object can be nothing but a reference to another. The app follows those to a script and runs
/// it, so it comes along, and the result holds the script itself.
#[test]
fn a_script_reached_through_several_references_comes_along() {
    let more = [
        "5 0 R".to_string(),
        "<< /S /JavaScript /JS 6 0 R >>".to_string(),
        "7 0 R".to_string(),
        "8 0 R".to_string(),
        stream_text("lib();"),
        "<< /S /JavaScript /JS 10 0 R >>".to_string(),
        "11 0 R".to_string(),
        "(text\\(\\);)".to_string(),
    ];
    let src = with_names("/JavaScript << /Names [(a) 4 0 R (b) 9 0 R] >>", &more);
    let expected = [("a", "lib();"), ("b", "text();")].map(|(name, js)| (name.to_string(), js.to_string()));
    assert_eq!(scripts(&src), expected, "the app runs them in the file itself");
    let mut dst = with_names("", &[]);
    let said = insert(&mut dst, &src);
    assert_eq!((said.carried, said.left_behind), (2, 0));
    let dst = full_roundtrip(&dst);
    assert_eq!(scripts(&dst), expected);
    let chained = dst.object_numbers().into_iter().any(|num| matches!(&*dst.get(ObjRef::new(num, 0)), Object::Ref(_)));
    assert!(!chained, "no reference to a reference is left");
}

/// A script the app can't read isn't copied as something else, nor dropped without a word.
#[test]
fn a_file_with_a_script_that_cannot_be_read_keeps_its_scripts() {
    for unread in ["/Filter 5 0 R", "/Filter /ASCIIHexDecode /DecodeParms 5 0 R", "/Filter /DCTDecode"] {
        let more = [format!("<< /Length 3 {unread} >>\nstream\n31>\nendstream"), "/ASCIIHexDecode".to_string()];
        let src = with_names("/JavaScript << /Names [(a) << /S /JavaScript /JS (1;) >> (b) << /S /JavaScript /JS 4 0 R >>] >>", &more);
        let mut dst = with_names("", &[]);
        let said = insert(&mut dst, &src);
        assert_eq!((said.carried, said.left_behind), (0, 2), "{unread}");
        assert!(!every_dict(&dst).iter().any(|d| d.contains(b"JS")), "{unread}");
    }
}

/// Every dictionary the document holds, those written inside others included.
fn every_dict(doc: &Document) -> Vec<Dict> {
    let mut todo: Vec<Object> = doc.object_numbers().into_iter().map(|num| (*doc.get(ObjRef::new(num, 0))).clone()).collect();
    let mut out = Vec::new();
    while let Some(object) = todo.pop() {
        match object {
            Object::Array(items) => todo.extend(items),
            Object::Dict(d) => {
                todo.extend(d.iter().map(|(_, v)| v.clone()));
                out.push(d);
            }
            Object::Stream(s) => todo.push(Object::Dict(s.dict.clone())),
            _ => {}
        }
    }
    out
}

fn stream_text(body: &str) -> String {
    format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len())
}
