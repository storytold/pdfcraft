//! What the session reads again after an import: the comments alone when the file brought in
//! nothing else, the whole document otherwise.

use super::*;

/// A one-page PDF of `objs` (object 1 is the catalog, 2 the page tree, 3 the page).
fn pdf_of(objs: &[&str]) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

const PAGES: &str = "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>";
const NOTE: &str = "<< /Type /Annot /Subtype /Text /NM (kept) /Rect [150 250 170 270] /Contents (already here) /P 3 0 R >>";
const LINK: &str = "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /A << /S /URI /URI (https://example.com/) >> /P 3 0 R >>";

/// A page with a comment and a link, to import into.
fn reviewed() -> Vec<u8> {
    pdf_of(&["<< /Type /Catalog /Pages 2 0 R >>", PAGES, "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>", NOTE, LINK])
}

/// A PDF whose page has the comment `annot` (object 4), with `more` objects after it and `catalog`
/// entries.
fn source(annot: &str, catalog: &str, more: &[&str]) -> Vec<u8> {
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>");
    let mut objs = vec![catalog.as_str(), PAGES, "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>", annot];
    objs.extend_from_slice(more);
    pdf_of(&objs)
}

const XFDF: &str = r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><text page="0" rect="10,10,30,30" name="n1"><contents>brought in</contents><popup page="0" rect="40,40,140,100" open="yes"/></text></annots></xfdf>"#;
const FDF: &[u8] = b"%FDF-1.2\n1 0 obj\n<< /FDF << /Annots [<< /Subtype /Text /NM (n1) /Page 0 /Rect [10 10 30 30] /Contents (brought in) >>] >> >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";

fn import(s: &mut Session, id: DocId, name: &str, bytes: &[u8]) {
    s.apply(id, Edit::ImportData { name: name.into(), bytes: Arc::new(bytes.to_vec()) }).unwrap();
}

/// The lists the panels show of document `id`, and the same lists as an inspection of its whole
/// file reads them.
fn shown_and_read(s: &Session, id: DocId) -> (String, String) {
    let d = s.get(id).unwrap();
    let read = pdfcraft_render::inspect(d.bytes.clone(), None).unwrap();
    let lists = |i: &pdfcraft_render::DocInfo| {
        let more = (&i.fonts, &i.attachments, &i.outline, &i.warnings, i.has_javascript, i.file_size);
        format!("{:#?}", (&i.pages, &i.annotations, &i.fields, &i.links, &i.annots_3d, &i.layers, &i.layer_order, more))
    };
    (lists(&d.info), lists(&read))
}

fn contents(s: &Session, id: DocId) -> Vec<String> {
    s.get(id).unwrap().info.annotations.iter().filter_map(|a| a.contents.clone()).collect()
}

/// A file that holds comments and nothing else, as XFDF, FDF or a PDF: the import, its Undo and its
/// Redo read the comments again and not the whole document, and what the panels show is what an
/// inspection of the whole file would give.
#[test]
fn an_import_of_comments_alone_does_not_inspect_the_document_again() {
    let pdf = source("<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /P 3 0 R >>", "", &[]);
    // A comment that is drawn brings objects along that are no annotations.
    let drawn = source(
        "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /AP << /N 5 0 R >> /P 3 0 R >>",
        "",
        &[
            "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources 6 0 R /Length 0 >>\nstream\n\nendstream",
            "<< /ExtGState << /G 7 0 R >> /Font << /F 8 0 R >> >>",
            "<< /Type /ExtGState /CA 0.5 >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        ],
    );
    // A pop-up whose comment is not in the file is still a pop-up.
    let orphan = source(
        "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /Popup 5 0 R /P 3 0 R >>",
        "",
        &["<< /Type /Annot /Subtype /Popup /Rect [40 40 140 100] /Parent 9 0 R >>"],
    );
    let files =
        [("notes.xfdf", XFDF.as_bytes()), ("notes.fdf", FDF), ("review.pdf", &pdf[..]), ("drawn.pdf", &drawn[..]), ("orphan.pdf", &orphan[..])];
    for (name, file) in files {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
        take_full_refreshes();
        import(&mut s, id, name, file);
        assert_eq!(take_full_refreshes(), 0, "{name}: the import");
        assert_eq!(contents(&s, id), ["already here", "brought in"], "{name}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{name}: after the import");
        s.undo(id).unwrap();
        assert_eq!(contents(&s, id), ["already here"], "{name}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{name}: after Undo");
        s.redo(id).unwrap();
        assert_eq!(contents(&s, id), ["already here", "brought in"], "{name}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{name}: after Redo");
        assert_eq!(take_full_refreshes(), 0, "{name}: Undo and Redo");
    }
}

/// A comment that attaches a file is in the Attachments list, which is read from the whole
/// document: brought in, replaced, taking the place of another comment, or moved on its page by a
/// comment that comes in, it is listed with the place it has on the page.
#[test]
fn an_import_shows_the_files_that_comments_attach() {
    let attached = "<< /Type /Annot /Subtype /FileAttachment /NM (clip) /Rect [10 10 30 30] /Contents (see the file) /FS 5 0 R /P 3 0 R >>";
    let files = ["<< /Type /Filespec /F (a.txt) /EF << /F 6 0 R >> >>", "<< /Length 5 >>\nstream\nhello\nendstream"];
    let brings_file = source(attached, "", &files);
    let places = |s: &Session, id: DocId| s.get(id).unwrap().info.attachments.iter().map(|a| (a.name.clone(), a.source.clone())).collect::<Vec<_>>();

    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
    import(&mut s, id, "review.pdf", &brings_file);
    assert_eq!(places(&s, id).len(), 1, "the file the comment brought in: {:?}", places(&s, id));
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);
    s.undo(id).unwrap();
    assert!(places(&s, id).is_empty(), "Undo takes it off the list");

    // A comment of the same name replaces the one that attaches the file: taken off the page and
    // added again from XFDF, in the same object from a PDF.
    let plain = r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><text page="0" rect="10,10,30,30" name="clip"><contents>no file now</contents></text></annots></xfdf>"#;
    let plain_pdf = source("<< /Type /Annot /Subtype /Text /NM (clip) /Rect [10 10 30 30] /Contents (no file now) /P 3 0 R >>", "", &[]);
    for (name, file) in [("notes.xfdf", plain.as_bytes()), ("review.pdf", &plain_pdf[..])] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("has-file.pdf", None, Arc::new(brings_file.clone()), None).unwrap();
        assert_eq!(places(&s, id).len(), 1);
        import(&mut s, id, name, file);
        assert_eq!(contents(&s, id), ["no file now"], "{name}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{name}: the list follows the comments: {:?}", places(&s, id));
    }

    // And the other way round: the comment that attaches a file takes the place of a plain one.
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
    import(&mut s, id, "review.pdf", &source(&attached.replace("(clip)", "(kept)"), "", &files));
    assert_eq!(contents(&s, id), ["see the file"]);
    assert_eq!(places(&s, id).len(), 1, "{:?}", places(&s, id));
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);

    // A comment listed before the one that attaches the file is replaced from XFDF, which lists it
    // last: the file's comment moves up.
    let page = "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>";
    let both = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        PAGES,
        page,
        NOTE,
        &attached.replace("/FS 5 0 R", "/FS 6 0 R"),
        files[0].replace("6 0 R", "7 0 R").as_str(),
        files[1],
    ]);
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("both.pdf", None, Arc::new(both), None).unwrap();
    let before = places(&s, id);
    import(&mut s, id, "notes.xfdf", plain.replace("\"clip\"", "\"kept\"").as_bytes());
    assert_eq!(contents(&s, id), ["see the file", "no file now"]);
    assert_ne!(places(&s, id), before, "the file's comment has another place");
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);
}

/// A comment of a PDF brings its layer along: the layer list shows it after the import.
#[test]
fn an_import_shows_the_layer_a_comment_brought_along() {
    let layered = "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (on a layer) /OC 5 0 R /P 3 0 R >>";
    let file = source(layered, "/OCProperties << /OCGs [5 0 R] /D << /Order [5 0 R] >> >>", &["<< /Type /OCG /Name (Review) >>"]);
    let layers = |s: &Session, id: DocId| s.get(id).unwrap().info.layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
    assert!(layers(&s, id).is_empty());
    import(&mut s, id, "review.pdf", &file);
    assert_eq!(layers(&s, id), ["Review"]);
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);
    s.undo(id).unwrap();
    assert!(layers(&s, id).is_empty(), "Undo takes the layer off the list");
}

/// A file with a field value beside its comment fills the field in the Fields list too.
#[test]
fn an_import_of_comments_and_field_values_shows_both() {
    let both = r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><text page="0" rect="10,10,30,30" name="n1"><contents>brought in</contents></text></annots><fields><field name="name"><value>Ada</value></field></fields></xfdf>"#;
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    import(&mut s, id, "data.xfdf", both.as_bytes());
    let name = |s: &Session| s.get(id).unwrap().info.fields.iter().find(|f| f.name == "name").and_then(|f| f.value.clone());
    assert_eq!(name(&s).as_deref(), Some("Ada"));
    assert_eq!(contents(&s, id), ["brought in"]);
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);
    s.undo(id).unwrap();
    assert_eq!(name(&s), None, "Undo empties the field in the list");
}

/// An import in a batch shows what the batch's other edits changed too: here the title, which
/// goes into the trailer of a file that had no document properties.
#[test]
fn an_import_in_a_batch_shows_what_the_other_edits_changed() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
    let edits = vec![
        Edit::ImportData { name: "notes.xfdf".into(), bytes: Arc::new(XFDF.as_bytes().to_vec()) },
        Edit::SetInfo { key: "Title".into(), value: "Reviewed".into() },
    ];
    s.apply(id, Edit::Batch { label: "Import and name".into(), edits }).unwrap();
    assert_eq!(contents(&s, id), ["already here", "brought in"]);
    assert_eq!(s.get(id).unwrap().info.title.as_deref(), Some("Reviewed"));
}

/// The comment list of a comment edit and the inspection of the whole file do not agree on every
/// dictionary a PDF can hold as a comment: one whose `/Subtype` is behind a reference, one whose
/// `/Type` is not `/Annot`. Brought in, replacing a comment, or on the page that a comment comes
/// to, such a comment is shown as the whole inspection has it.
#[test]
fn an_import_shows_an_unusual_comment_as_a_whole_inspection_does() {
    let indirect = |name: &str| format!("<< /Type /Annot /Subtype 5 0 R /NM ({name}) /Rect [10 10 30 30] /Contents (brought in) /P 3 0 R >>");
    let mistyped = |name: &str| format!("<< /Type /Note /Subtype /Text /NM ({name}) /Rect [10 10 30 30] /Contents (brought in) /P 3 0 R >>");
    let plain = source("<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /P 3 0 R >>", "", &[]);
    // `kept` is the name of the comment that is there: the import replaces it in its object.
    for name in ["n1", "kept"] {
        for (what, file) in [("indirect", source(&indirect(name), "", &["/Text"])), ("mistyped", source(&mistyped(name), "", &[]))] {
            let mut s = Session::new().with_clock(|| 1_700_000_000);
            let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
            import(&mut s, id, "review.pdf", &file);
            let (shown, read) = shown_and_read(&s, id);
            assert_eq!(shown, read, "{what}, as {name}");
        }
    }
    // The document's own.
    for (what, own, more) in [("indirect", indirect("own"), "/Text"), ("mistyped", mistyped("own"), "null")] {
        let page = "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>";
        let doc = pdf_of(&["<< /Type /Catalog /Pages 2 0 R >>", PAGES, page, &own, more]);
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("doc.pdf", None, Arc::new(doc), None).unwrap();
        import(&mut s, id, "review.pdf", &plain);
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{what}, in the document");
    }
}

/// A comment of a PDF may name a link as its pop-up. The import copies the link with it, and the
/// links the document lists are the ones a whole inspection finds.
#[test]
fn an_import_shows_a_link_that_a_comment_names_as_its_pop_up() {
    let names_link = "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /Popup 5 0 R /P 3 0 R >>";
    let file =
        source(names_link, "", &["<< /Type /Annot /Subtype /Link /Rect [50 50 90 70] /A << /S /URI /URI (https://example.org/) >> /Parent 4 0 R >>"]);
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
    let listed = s.get(id).unwrap().info.links.len();
    import(&mut s, id, "review.pdf", &file);
    assert_eq!(contents(&s, id), ["already here", "brought in"]);
    assert!(s.get(id).unwrap().info.links.len() > listed, "the link came along");
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);
}

/// A comment named like one already there replaces it, and the replaced comment's pop-up goes.
/// With the link and the form field listed before them, nothing but comments changed: no whole
/// inspection, in Undo and Redo neither. Listed after them, the link and the field move up on the
/// page. Either way the panels show what a whole inspection gives.
#[test]
fn an_import_that_replaces_a_comment_shows_what_moved_on_the_page() {
    let field = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada) /Rect [20 100 120 120] /P 3 0 R >>";
    let doc = |annots: &str, note: usize, popup: usize| {
        let page = format!("<< /Type /Page /Parent 2 0 R /Annots [{annots}] >>");
        let (note, popup) = (
            format!("<< /Type /Annot /Subtype /Text /NM (kept) /Rect [150 250 170 270] /Contents (already here) /Popup {popup} 0 R /P 3 0 R >>"),
            format!("<< /Type /Annot /Subtype /Popup /Rect [100 200 190 240] /Parent {note} 0 R /P 3 0 R >>"),
        );
        pdf_of(&["<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>", PAGES, &page, LINK, field, &note, &popup])
    };
    let xfdf = r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><text page="0" rect="10,10,30,30" name="kept"><contents>replaced</contents></text></annots></xfdf>"#;
    let fdf = b"%FDF-1.2\n1 0 obj\n<< /FDF << /Annots [<< /Subtype /Text /NM (kept) /Page 0 /Rect [10 10 30 30] /Contents (replaced) >>] >> >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
    let pdf = source("<< /Type /Annot /Subtype /Text /NM (kept) /Rect [10 10 30 30] /Contents (replaced) /P 3 0 R >>", "", &[]);
    for (annots, comments_alone) in [("4 0 R 5 0 R 6 0 R 7 0 R", true), ("6 0 R 7 0 R 4 0 R 5 0 R", false)] {
        for (name, file) in [("notes.xfdf", xfdf.as_bytes()), ("notes.fdf", &fdf[..]), ("review.pdf", &pdf[..])] {
            let mut s = Session::new().with_clock(|| 1_700_000_000);
            let id = s.open("doc.pdf", None, Arc::new(doc(annots, 6, 7)), None).unwrap();
            take_full_refreshes();
            import(&mut s, id, name, file);
            assert_eq!(contents(&s, id), ["replaced"], "{name}, {annots}");
            let (shown, read) = shown_and_read(&s, id);
            assert_eq!(shown, read, "{name}, {annots}: after the import");
            s.undo(id).unwrap();
            assert_eq!(contents(&s, id), ["already here"], "{name}, {annots}");
            let (shown, read) = shown_and_read(&s, id);
            assert_eq!(shown, read, "{name}, {annots}: after Undo");
            s.redo(id).unwrap();
            let (shown, read) = shown_and_read(&s, id);
            assert_eq!(shown, read, "{name}, {annots}: after Redo");
            if comments_alone {
                assert_eq!(take_full_refreshes(), 0, "{name}, {annots}");
            }
        }
    }
}

/// A comment of a PDF may name a comment of another page as its pop-up, directly or by a reference
/// to a reference, which lists that comment on both pages: a new one, or the document's own of that
/// name. It is shown once, as a whole inspection has it, also after Undo and Redo.
#[test]
fn an_import_shows_a_comment_listed_on_two_pages_once() {
    let two_pages = |first: &str, second: &str| {
        pdf_of(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [5 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [6 0 R] >>",
            first,
            second,
            "6 0 R",
        ])
    };
    let doc = two_pages(
        "<< /Type /Annot /Subtype /Text /NM (own1) /Rect [150 250 170 270] /Contents (already here) /P 3 0 R >>",
        "<< /Type /Annot /Subtype /Text /NM (own2) /Rect [150 250 170 270] /Contents (here too) /P 4 0 R >>",
    );
    let new = ["already here", "and its pop-up", "brought in", "here too"].as_slice();
    let replaced = ["already here", "and its pop-up", "brought in"].as_slice();
    // Object 7 is a reference to the second page's comment.
    for (second, popup, after) in [("n2", 6, new), ("own2", 6, replaced), ("n2", 7, new), ("own2", 7, replaced)] {
        let file = two_pages(
            &format!("<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /Popup {popup} 0 R /P 3 0 R >>"),
            &format!("<< /Type /Annot /Subtype /Text /NM ({second}) /Rect [10 10 30 30] /Contents (and its pop-up) /P 4 0 R >>"),
        );
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("doc.pdf", None, Arc::new(doc.clone()), None).unwrap();
        import(&mut s, id, "review.pdf", &file);
        // In whatever order: the pop-up's comment is on two pages.
        let mut all = contents(&s, id);
        all.sort();
        assert_eq!(all, after, "{second}, pop-up {popup}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{second}, pop-up {popup}: after the import");
        s.undo(id).unwrap();
        assert_eq!(contents(&s, id), ["already here", "here too"], "{second}, pop-up {popup}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{second}, pop-up {popup}: after Undo");
        s.redo(id).unwrap();
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{second}, pop-up {popup}: after Redo");
    }
}

/// A comment of a PDF may name its pop-up by a reference to a reference. The pop-up is shown as a
/// whole inspection has it, also after Undo and Redo.
#[test]
fn an_import_shows_a_pop_up_behind_a_second_reference() {
    let file = source(
        "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /Popup 5 0 R /P 3 0 R >>",
        "",
        &["6 0 R", "<< /Type /Annot /Subtype /Popup /Rect [40 40 140 100] /Open true /Parent 4 0 R >>"],
    );
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(reviewed()), None).unwrap();
    import(&mut s, id, "review.pdf", &file);
    let popup = |s: &Session| s.get(id).unwrap().info.annotations.iter().any(|a| a.popup.as_ref().is_some_and(|p| p.open));
    assert!(popup(&s), "after the import");
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read, "after the import");
    s.undo(id).unwrap();
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read, "after Undo");
    s.redo(id).unwrap();
    assert!(popup(&s), "after Redo");
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read, "after Redo");
}

/// A page may list an annotation that is not in the file. An object that an import adds can take
/// its number, and is then on the page: a link here, which a comment names as its pop-up.
#[test]
fn an_import_shows_what_took_the_number_of_a_missing_annotation() {
    let names_link = "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /Popup 5 0 R /P 3 0 R >>";
    let link = "<< /Type /Annot /Subtype /Link /Rect [50 50 90 70] /A << /S /URI /URI (https://example.org/) >> /Parent 4 0 R >>";
    let file = source(names_link, "", &[link]);
    // Objects 6 and 7 are the next two numbers: one of them goes to the link.
    for missing in [6, 7] {
        let page = format!("<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R {missing} 0 R] >>");
        let doc = pdf_of(&["<< /Type /Catalog /Pages 2 0 R >>", PAGES, &page, NOTE, LINK]);
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("doc.pdf", None, Arc::new(doc), None).unwrap();
        import(&mut s, id, "review.pdf", &file);
        assert_eq!(contents(&s, id), ["already here", "brought in"], "object {missing}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "object {missing}");
    }
}

/// The missing annotation may be on a page that the import leaves alone, and the link one that the
/// comment names in an entry of its own: no page that changed lists it.
#[test]
fn an_import_shows_a_link_that_took_a_number_on_another_page() {
    let names_link = "<< /Type /Annot /Subtype /Text /NM (n1) /Rect [10 10 30 30] /Contents (brought in) /See 5 0 R /P 3 0 R >>";
    let link = "<< /Type /Annot /Subtype /Link /Rect [50 50 90 70] /A << /S /URI /URI (https://example.org/) >> >>";
    let file = source(names_link, "", &[link]);
    let pages = "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 200 300] >>";
    let first = "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>";
    // Object 8 is the number the link gets.
    let second = "<< /Type /Page /Parent 2 0 R /Annots [8 0 R] >>";
    let doc = pdf_of(&["<< /Type /Catalog /Pages 2 0 R >>", pages, first, NOTE, LINK, second]);
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(doc), None).unwrap();
    import(&mut s, id, "review.pdf", &file);
    assert_eq!(contents(&s, id), ["already here", "brought in"]);
    let d = s.get(id).unwrap();
    let read = pdfcraft_render::inspect(d.bytes.clone(), None).unwrap();
    assert!(read.links.iter().any(|l| l.page == 1), "the link is on the second page");
    let (shown, read) = shown_and_read(&s, id);
    assert_eq!(shown, read);
}

/// A form field can have the subtype of a comment or of a pop-up, and so can a child of one, which
/// has its type from its parent. A value set in it shows in the Fields list.
#[test]
fn an_import_shows_the_value_of_a_field_that_looks_like_a_comment() {
    let field = "<< /Type /Annot /Subtype /Text /FT /Tx /T (name) /Rect [20 100 120 120] /Contents (odd) /P 3 0 R >>";
    let child = "<< /Type /Annot /Subtype /Text /T (name) /Parent 5 0 R /Rect [20 100 120 120] /Contents (odd) /P 3 0 R >>";
    let data = |field: &str| {
        format!(
            r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><text page="0" rect="10,10,30,30" name="n1"><contents>brought in</contents></text></annots><fields>{field}</fields></xfdf>"#
        )
    };
    let popup = field.replace("/Text", "/Popup");
    let popup_child = child.replace("/Text", "/Popup");
    let form = "<< /FT /Tx /T (form) /Kids [4 0 R] >>";
    let form_name = data(r#"<field name="form"><field name="name"><value>Ada</value></field></field>"#);
    for (name, fields, annot, more, values) in [
        ("name", "4 0 R", field, "null", data(r#"<field name="name"><value>Ada</value></field>"#)),
        ("name", "4 0 R", popup.as_str(), "null", data(r#"<field name="name"><value>Ada</value></field>"#)),
        ("form.name", "5 0 R", child, form, form_name.clone()),
        ("form.name", "5 0 R", popup_child.as_str(), form, form_name),
    ] {
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{fields}] >> >>");
        let doc = pdf_of(&[&catalog, PAGES, "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>", annot, more]);
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("form.pdf", None, Arc::new(doc), None).unwrap();
        import(&mut s, id, "data.xfdf", values.as_bytes());
        let value = s.get(id).unwrap().info.fields.iter().find(|f| f.name == name).and_then(|f| f.value.clone());
        assert_eq!(value.as_deref(), Some("Ada"), "{name}");
        let (shown, read) = shown_and_read(&s, id);
        assert_eq!(shown, read, "{name}");
    }
}
