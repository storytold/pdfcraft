//! Extract and Split leave out the fonts, patterns and soft masks the part's pages only shared.

use super::*;

/// Two pages sharing resources that list a font, a pattern and a graphics state with a soft mask for
/// each page: page 1 uses `/F1`, `/P1` and `/G1`, page 2 `/F2`, `/P2` and `/G2`. Page 2's pattern
/// and mask show text in `/F2`, and its mask names `/P2`. `extra` goes into page 1, and objects 17
/// on are `more`.
fn doc_shared(extra: &str, more: &[String]) -> Document {
    let content = |n: u8| raw(&format!("/G{n} gs /Pattern cs /P{n} scn 0 0 50 50 re f BT /F{n} 12 Tf 20 20 Td (page {n}) Tj ET"));
    let stream = |dict: &str, text: &str| format!("<< {dict} /Length {} >>\nstream\n{text}\nendstream", text.len());
    let pattern = |text: &str| {
        stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << /Font << /F2 9 0 R >> >>",
            text,
        )
    };
    let group = |text: &str| {
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F2 9 0 R >> >>",
            text,
        )
    };
    let mut b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),                                                              // 1
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] /Resources 7 0 R >>".into(),       // 2
        format!("<< /Type /Page /Parent 2 0 R /Contents 5 0 R {extra} >>"),                                      // 3
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".into(),                                                // 4
        content(1),                                                                                              // 5
        content(2),                                                                                              // 6
        "<< /Font 16 0 R /Pattern << /P1 10 0 R /P2 11 0 R >> /ExtGState << /G1 12 0 R /G2 13 0 R >> >>".into(), // 7
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),                                         // 8
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".into(),                                           // 9
        pattern("0 0 5 5 re f"),                                                                                 // 10
        pattern("BT /F2 5 Tf (SECRET CELL) Tj ET"),                                                              // 11
        "<< /SMask << /S /Luminosity /G 14 0 R >> >>".into(),                                                    // 12
        "<< /SMask << /S /Luminosity /G 15 0 R >> >>".into(),                                                    // 13
        group("0 0 5 5 re f"),                                                                                   // 14
        group("/Pattern cs /P2 scn BT /F2 5 Tf (SECRET MASK) Tj ET"),                                            // 15
        "<< /F1 8 0 R /F2 9 0 R >>".into(),                                                                      // 16
    ];
    b.extend_from_slice(more);
    open(build(&b, "/Root 1 0 R"))
}

/// The names in the resource category `key` of the page `page`, from 0.
fn category(doc: &Document, page: usize, key: &[u8]) -> Vec<String> {
    let pages = crate::walk(doc).unwrap();
    let resources = pages[page].1.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).expect("page resources");
    let category = resources.get(key).and_then(|c| doc.resolve(c).as_dict().cloned()).unwrap_or_default();
    category.iter().map(|(k, _)| String::from_utf8_lossy(k).into_owned()).collect()
}

/// The fonts, patterns and graphics states page 1 of `doc` lists, sorted.
fn listed(doc: &Document) -> Vec<String> {
    listed_on(doc, 0)
}

/// Those of the page `page`, from 0.
fn listed_on(doc: &Document, page: usize) -> Vec<String> {
    let mut names: Vec<String> = [&b"Font"[..], b"Pattern", b"ExtGState"].into_iter().flat_map(|key| category(doc, page, key)).collect();
    names.sort();
    names
}

const ALL: [&str; 6] = ["F1", "F2", "G1", "G2", "P1", "P2"];

/// Page 1's part keeps what page 1 names. What the other page's pattern and mask show, and the
/// names they write themselves, go with them.
#[test]
fn a_part_leaves_the_fonts_patterns_and_masks_of_other_pages() {
    let src = doc_shared("", &[]);
    let part = extract_pages(&src, &[0]).unwrap();
    assert_eq!(listed(&part), ["F1", "G1", "P1"]);
    assert_no_secret(&write_full(&part, &SaveOptions::default()).expect("writes"));
    assert_eq!(listed(&extract_pages(&src, &[0, 1]).unwrap()), ALL, "both pages");
}

/// Nothing page 2's pattern and mask show is in the file `saved`.
fn assert_no_secret(saved: &[u8]) {
    assert!(!saved.windows(6).any(|w| w == b"SECRET"), "page 2's pattern or mask left with page 1");
}

/// The same when page 1 alone goes into another document, whose own pages keep what they list. With
/// all of the file's pages everything comes along.
#[test]
fn a_page_combined_inserted_or_replacing_another_leaves_them_too() {
    let (src, other) = (doc_shared("", &[]), doc_images());
    let insert = |mut into: Document, from: &Document, pages: &[usize]| {
        crate::insert_file_pages(&mut into, from, "from", pages, 0, crate::FieldConflicts::Rename).unwrap();
        into
    };
    let replace = |mut into: Document| {
        crate::replace_pages(&mut into, &[0], &src, &[0]).unwrap();
        into
    };
    let combined = crate::combine_selected(&[("from", &src, Some(&[0])), ("other", &other, None)]).unwrap();
    // As the Combine dialog does it. A file's pages count together, also with another file between them.
    let grouped = |pages: &[&[usize]]| {
        let runs: Vec<crate::Run<'_>> = pages.iter().flat_map(|p| [(0, "from", &src, Some(*p)), (1, "other", &other, None)]).collect();
        crate::combine_grouped(&runs).unwrap()
    };
    assert_eq!(listed(&grouped(&[&[0], &[1]])), ALL, "both pages, in two runs");
    for (case, doc) in
        [("combined", combined), ("grouped", grouped(&[&[0]])), ("inserted", insert(doc_images(), &src, &[0])), ("replacing", replace(doc_images()))]
    {
        assert_eq!(listed(&doc), ["F1", "G1", "P1"], "{case}");
        assert_eq!(category(&doc, 1, b"XObject"), ["ImA", "ImB"], "the other document's page, {case}");
        let options = SaveOptions { drop_unlinked: true, ..SaveOptions::default() };
        assert_no_secret(&pdfcraft_cos::write_incremental(&doc, &options).expect("writes"));
    }

    // The destination's own page names /F2 for itself.
    let inserted = insert(doc_shared("", &[]), &src, &[0]);
    assert_eq!(listed(&inserted), ["F1", "G1", "P1"], "the new page");
    assert_eq!(listed_on(&inserted, 1), ALL, "the page that was there");
    assert_eq!(category(&insert(doc_shared("", &[]), &other, &[0]), 0, b"XObject"), ["ImA"], "pictures");
    assert_eq!(listed(&insert(doc_images(), &src, &[0, 1])), ALL, "both pages");

    // The replaced page's comment stays, and names /F2.
    let note = "<< /Type /Annot /Subtype /FreeText /Rect [0 0 9 9] /DA (/F2 9 Tf) >>".to_string();
    assert_eq!(listed(&replace(doc_shared("/Annots [17 0 R]", &[note]))), ["F1", "F2", "G1", "P1"], "a comment on the page");
}

/// The page draws `/ImA` itself. `/ImB` comes along when a comment's appearance, a pattern or a soft mask of
/// the page draws it, and doesn't when only the other page does.
#[test]
fn an_inserted_page_brings_the_images_its_comments_patterns_and_masks_draw() {
    use pdfcraft_cos::ObjRef;
    let object = |n| ObjRef::new(n, 0);
    let stamp = "<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 18 0 R >> >>".to_string();
    let form = "<< /Subtype /Form /BBox [0 0 9 9] /Length 0 >>\nstream\n\nendstream".to_string();
    for (what, drawn_in, images) in
        [("appearance", 18, &["ImA", "ImB"][..]), ("pattern", 10, &["ImA", "ImB"]), ("mask", 14, &["ImA", "ImB"]), ("other page", 6, &["ImA"])]
    {
        let mut src = doc_shared("/Annots [17 0 R]", &[stamp.clone(), form.clone(), image(1, 1, 1), image(1, 1, 1)]);
        let both = [(b"ImA".to_vec(), Object::Ref(object(19))), (b"ImB".to_vec(), Object::Ref(object(20)))];
        src.update_dict(object(7), |res| res.set(b"XObject".to_vec(), Object::Dict(both.into_iter().collect()))).unwrap();
        for (stream, text) in [(5, "/ImA Do /G1 gs /Pattern cs /P1 scn 0 0 9 9 re f"), (drawn_in, "/ImB Do")] {
            let dict = src.get(object(stream)).as_dict().cloned().unwrap();
            src.set(object(stream), Object::Stream(pdfcraft_cos::Stream::from_raw(dict, text.into())));
        }
        let mut into = doc_images();
        crate::insert_file_pages(&mut into, &src, "from", &[0], 0, crate::FieldConflicts::Rename).unwrap();
        assert_eq!(category(&into, 0, b"XObject"), images, "drawn by the {what}");
    }
}

/// A form that lists the same fonts through resources of its own loses the other page's as well. The font
/// that only its content names stays, here through a reference to a reference.
#[test]
fn a_form_that_shares_the_fonts_leaves_them_too() {
    use pdfcraft_cos::ObjRef;
    let form =
        |text: &str| format!("<< /Subtype /Form /BBox [0 0 9 9] /Resources << /Font 16 0 R >> /Length {} >>\nstream\n{text}\nendstream", text.len());
    let stamp = "<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 18 0 R >> >>".to_string();
    for (text, fonts) in [("BT /F1 5 Tf (a) Tj ET", &["F1"][..]), ("BT /F2 5 Tf (a) Tj ET", &["F1", "F2"])] {
        let mut src = doc_shared("/Annots [17 0 R]", &[stamp.clone(), "19 0 R".into(), form(text)]);
        src.set(ObjRef::new(18, 0), Object::Ref(ObjRef::new(19, 0)));
        let part = extract_pages(&src, &[0]).unwrap();
        assert_eq!(listed(&part).iter().filter(|n| n.starts_with('F')).collect::<Vec<_>>(), fonts, "{text}");
        let under = |of: &Object, key: &[u8]| part.resolve(of).as_dict().and_then(|d| d.get(key).cloned()).expect("an entry");
        let notes = under(&Object::Dict(page_dict(&part, 0)), b"Annots");
        let form = under(&under(&part.resolve(&notes).as_array().unwrap()[0], b"AP"), b"N");
        let own = part.resolve(&under(&under(&form, b"Resources"), b"Font")).as_dict().cloned().unwrap();
        let mut names: Vec<_> = own.iter().map(|(k, _)| k.clone()).collect();
        names.sort();
        assert_eq!(names, fonts.iter().map(|n| n.as_bytes().to_vec()).collect::<Vec<_>>(), "the form's own list, {text}");
    }
}

/// A name written anywhere in the part keeps its entry: in a comment's `/DA` (in UTF-16 too, and
/// with a zero byte after the name), escaped in an appearance stream without resources of its own,
/// or in a stream that can't be read whole.
#[test]
fn a_part_keeps_what_something_else_in_it_may_name() {
    let note = "/Annots [17 0 R]";
    for da in ["(/F2 9 Tf)", "<FEFF002F0046003200200039002000540066>", "<2F46320039205466>"] {
        let da = format!("<< /Type /Annot /Subtype /FreeText /Rect [0 0 9 9] /DA {da} >>");
        assert_eq!(listed(&extract_pages(&doc_shared(note, std::slice::from_ref(&da)), &[0]).unwrap()), ["F1", "F2", "G1", "P1"], "{da}");
    }

    let stamp = "<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 18 0 R >> >>".to_string();
    let look = |dict: &str, text: &str| format!("<< /Subtype /Form /BBox [0 0 9 9] {dict} /Length {} >>\nstream\n{text}\nendstream", text.len());
    let named = extract_pages(&doc_shared(note, &[stamp.clone(), look("", "/#472 gs")]), &[0]).unwrap();
    assert_eq!(listed(&named), ALL, "/G2's mask names /P2 and /F2 in turn");
    let unread = extract_pages(&doc_shared(note, &[stamp, look("/Filter /NoSuchFilter", "x")]), &[0]).unwrap();
    assert_eq!(listed(&unread), ALL, "a stream that can't be read");
}

/// In a damaged file a category of the resources can be an object the page's comment uses, here the comment
/// itself and its appearances: the comment keeps its keys.
#[test]
fn a_comment_that_shares_a_category_keeps_its_keys() {
    use pdfcraft_cos::ObjRef;
    let object = |n| Object::Ref(ObjRef::new(n, 0));
    let more = [
        "<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP 18 0 R /Popup << /Subtype /Popup >> >>",
        "<< /N 19 0 R /D 19 0 R >>",
        "<< /Subtype /Form /BBox [0 0 9 9] /Length 0 >>\nstream\n\nendstream",
    ];
    let mut src = doc_shared("/Annots [17 0 R]", &more.map(String::from));
    src.update_dict(ObjRef::new(7, 0), |res| {
        res.set(b"ExtGState".to_vec(), object(17));
        res.set(b"Font".to_vec(), object(18));
    })
    .unwrap();
    let part = extract_pages(&src, &[0]).unwrap();
    let notes = page_dict(&part, 0).get(b"Annots").and_then(|a| part.resolve(a).as_array().cloned()).expect("comments");
    let keys = |doc: &Document, of: &Object| -> HashSet<Vec<u8>> {
        let of = doc.resolve(of);
        let dicts = [of.as_dict().cloned(), of.as_dict().and_then(|d| doc.resolve(d.get(b"AP")?).as_dict().cloned())];
        dicts.iter().flatten().flat_map(|d| d.iter().map(|(k, _)| k.clone())).filter(|k| k != b"P").collect()
    };
    assert_eq!(keys(&part, &notes[0]), keys(&src, &object(17)));
}
