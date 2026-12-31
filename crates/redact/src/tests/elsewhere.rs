//! #2539 review: what applying leaves as it is but still holds the removed text is counted in
//! [`Report::still_holding`], and nothing of it is changed.

use super::*;

const XMP_BLUEFIN: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:description>Photo for Bluefin</dc:description></rdf:Description></rdf:RDF></x:xmpmeta>"#;
const XMP_OTHER: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Annual figures</dc:title></rdf:Description></rdf:RDF></x:xmpmeta>"#;

/// The objects whose text the check reads, by number.
const HELD: [u32; 20] = [7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26];

/// A page showing "Codename BLUEFIN report" (BLUEFIN at x 55–90) with `font`, and the word, or
/// other text, in a bookmark, attachments, comments and XMP the mark doesn't touch:
/// - bookmarks: "Bluefin plans", "Annual figures", and under it "BLUEFIN appendix";
/// - attachments: one named `bluefin.txt`, one described "About Bluefin", one with neither, and
///   a file attachment annotation for `Bluefin.pdf`;
/// - comments: one whose text mentions it, one by "Bluefin Team", one whose rich text does, one
///   that doesn't, and a pop-up repeating it (pop-ups aren't counted);
/// - XMP: an image's mentions it, a font's doesn't.
fn page_with_places(font: &str) -> Document {
    let annot = |rest: &str| format!("<< /Type /Annot /Rect [200 200 220 220] {rest} >>").into_bytes();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 7 0 R /Names << /EmbeddedFiles 11 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im 24 0 R >> >> /Annots [16 0 R 17 0 R 18 0 R 19 0 R 20 0 R 21 0 R] >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (Codename BLUEFIN report) Tj ET q 10 0 0 10 200 250 cm /Im Do Q"),
        format!("{} /Metadata 26 0 R >>", font.replace("95 0 R", "6 0 R").strip_suffix(">>").unwrap()).into_bytes(),
        widths(),
        // 7–10: the outline.
        b"<< /Type /Outlines /First 8 0 R /Last 9 0 R /Count 3 >>".to_vec(),
        b"<< /Title (Bluefin plans) /Parent 7 0 R /Next 9 0 R >>".to_vec(),
        b"<< /Title (Annual figures) /Parent 7 0 R /Prev 8 0 R /First 10 0 R /Last 10 0 R /Count 1 >>".to_vec(),
        b"<< /Title (BLUEFIN appendix) /Parent 9 0 R >>".to_vec(),
        // 11–15: the attachments' name tree and file specifications.
        b"<< /Kids [12 0 R] >>".to_vec(),
        b"<< /Limits [(a.txt) (bluefin.txt)] /Names [(a.txt) 13 0 R (b.txt) 14 0 R (bluefin.txt) 15 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (a.txt) /UF (a.txt) >>".to_vec(),
        b"<< /Type /Filespec /F (b.txt) /Desc (About Bluefin) >>".to_vec(),
        b"<< /Type /Filespec /F (c.txt) >>".to_vec(),
        // 16–21: the annotations.
        annot("/Subtype /Text /Contents (Ask about bluefin) /T (Ada)"),
        annot("/Subtype /Text /Contents (Seen) /T (Bluefin Team)"),
        annot("/Subtype /FreeText /Contents (plain) /RC (<body><p>BLUEFIN</p></body>) /DA (/F1 10 Tf)"),
        annot("/Subtype /Text /Contents (Looks good) /T (Ada) /Popup 21 0 R"),
        annot("/Subtype /FileAttachment /Contents (Attached) /T (Ada) /FS << /Type /Filespec /UF (Bluefin.pdf) >>"),
        annot("/Subtype /Popup /Parent 19 0 R /Contents (bluefin)"),
        // 22–23: unused.
        b"null".to_vec(),
        b"null".to_vec(),
        // 24–26: an image with XMP that mentions it, and the two packets.
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Metadata 25 0 R", b"\x80"),
        stream("/Type /Metadata /Subtype /XML", XMP_BLUEFIN.as_bytes()),
        stream("/Type /Metadata /Subtype /XML", XMP_OTHER.as_bytes()),
    ];
    pdf(objs)
}

fn held(doc: &Document) -> Vec<Object> {
    HELD.iter().map(|&n| (*doc.get(ObjRef::new(n, 0))).clone()).collect()
}

#[test]
fn places_apply_leaves_that_still_hold_the_removed_text_are_counted_and_kept() {
    let mut doc = page_with_places(FONT);
    let before = held(&doc);
    mark(&mut doc, 0, &[[55.0, 95.0, 90.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 7, "{r:?}");
    assert_eq!(r.still_holding, Elsewhere { bookmarks: 2, attachments: 3, comments: 3, xmp: 1, unsearched: false }, "{r:?}");
    assert_eq!(r.still_holding.total(), 9);
    assert_eq!(held(&doc), before, "counting changes nothing");
    let catalog = doc.get(doc.root().unwrap()).as_dict().cloned().unwrap();
    assert!(catalog.contains(b"Outlines") && catalog.contains(b"Names"));
    assert_eq!(annots_of(&doc, &pdfcraft_model::pages(&doc)[0].dict).len(), 6, "the comments stay");
}

/// Removed text that is unrelated to every place counts nothing.
#[test]
fn places_without_the_removed_text_are_not_counted() {
    let mut doc = page_with_places(FONT);
    // "Codename" alone, at x 10–50.
    mark(&mut doc, 0, &[[8.0, 95.0, 50.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 8, "{r:?}");
    assert_eq!(r.still_holding, Elsewhere::default(), "{r:?}");
}

/// When the removed text can't be known (a removed glyph whose text isn't known), every place
/// that holds any text counts, and says why.
#[test]
fn places_count_whenever_they_hold_text_if_the_removed_text_is_unknown() {
    let unnamed = FONT.replace(" /Widths", " /Encoding << /Differences [66 /g17 /g18 /g19 /g20 /g21 /g22 /g23 /g24 /g25 /g26 /g27 /g28 /g29 /g30 /g31 /g32 /g33 /g34 /g35 /g36 /g37 /g38 /g39 /g40 /g41 /g42] >> /Widths");
    let mut doc = page_with_places(&unnamed);
    let before = held(&doc);
    mark(&mut doc, 0, &[[55.0, 95.0, 90.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    // Every bookmark title, every attachment (each has a name), every comment but the pop-up,
    // and both XMP packets (the font's too).
    assert_eq!(r.still_holding, Elsewhere { bookmarks: 3, attachments: 4, comments: 5, xmp: 2, unsearched: true }, "{r:?}");
    assert_eq!(held(&doc), before);
}

/// A bookmark list that loops back on itself is walked once.
#[test]
fn a_looping_outline_is_read_once() {
    let mut doc = page_with_places(FONT);
    // The last item's /Next goes back to the first.
    doc.update_dict(ObjRef::new(9, 0), |d| d.set(b"Next".to_vec(), Object::Ref(ObjRef::new(8, 0)))).unwrap();
    doc.update_dict(ObjRef::new(10, 0), |d| d.set(b"First".to_vec(), Object::Ref(ObjRef::new(7, 0)))).unwrap();
    mark(&mut doc, 0, &[[55.0, 95.0, 90.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.still_holding.bookmarks, 2, "{r:?}");
}

/// An embedded file's contents are searched, whatever its name says: one whose contents hold the
/// removed text counts, one whose contents don't does not, and one that can't be read in full
/// counts, since it may hold it.
#[test]
fn attachments_are_searched_by_their_contents() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 7 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (Codename BLUEFIN report) Tj ET"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        b"<< /Names [(a.bin) 8 0 R (b.bin) 9 0 R (c.bin) 10 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (a.bin) /EF << /F 11 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (b.bin) /EF << /F 12 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (c.bin) /EF << /F 13 0 R >> >>".to_vec(),
        stream("", b"Draft of the BLUEFIN plan"),
        stream("", b"Quarterly figures"),
        stream("/Filter /FlateDecode", b"not compressed data"),
    ];
    let mut doc = pdf(objs);
    mark(&mut doc, 0, &[[55.0, 95.0, 90.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.still_holding, Elsewhere { attachments: 2, ..Default::default() }, "{r:?}");
}

/// An attachment whose contents are UTF-16 (marked by its byte order) and hold a non-ASCII run
/// is found by that run, in either byte order: read as UTF-8 the characters would never match.
#[test]
fn utf16_attachments_with_non_ascii_text_are_found_in_either_byte_order() {
    let utf16 = |mark: [u8; 2], be: bool| -> Vec<u8> {
        let mut out = mark.to_vec();
        for u in "Plan du Projet Ünïcode".encode_utf16() {
            out.extend(if be { u.to_be_bytes() } else { u.to_le_bytes() });
        }
        out
    };
    for (contents, label) in [(utf16([0xFE, 0xFF], true), "big-endian"), (utf16([0xFF, 0xFE], false), "little-endian")] {
        let doc = pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 3 0 R >> >>".to_vec(),
            b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
            b"<< /Names [(notes.txt) 4 0 R] >>".to_vec(),
            b"<< /Type /Filespec /F (notes.txt) /EF << /F 5 0 R >> >>".to_vec(),
            stream("", &contents),
        ]);
        // The non-ASCII word alone: "Projet" is ASCII, and would match on its own.
        let found = crate::elsewhere::find(&doc, &["Ünïcode".to_string()], true);
        assert_eq!(found.attachments, 1, "{label}: {found:?}");
    }
}

/// A one-page document whose page lists `annots` (the text of its `/Annots` array), with `rest` as
/// objects 5 onward.
fn annotated(annots: &str, rest: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [{annots}] >>").into_bytes(),
        stream("", b"BT ET"),
    ];
    objs.extend(rest);
    pdf(objs)
}

/// The text the embedded-file tests look for.
fn zephyrus() -> Vec<String> {
    vec!["Zephyrus".to_string()]
}

/// A file attachment annotation whose `/Subtype` is an indirect name is a file attachment, and the
/// contents of its file are searched.
#[test]
fn an_indirect_file_attachment_subtype_has_its_file_searched() {
    let doc = annotated(
        "5 0 R",
        vec![
            b"<< /Type /Annot /Subtype 6 0 R /Rect [0 0 50 50] /FS 7 0 R >>".to_vec(),
            b"/FileAttachment".to_vec(),
            b"<< /Type /Filespec /F (a.bin) /EF << /F 8 0 R >> >>".to_vec(),
            stream("", b"Zephyrus plan"),
        ],
    );
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// The embedded data of a movie, a 3D model and a rich media asset is searched however its annotation
/// names it: a movie's file, a 3D model's stream, and a rich media asset named in its assets.
#[test]
fn multimedia_embedded_data_is_searched() {
    let movie = annotated(
        "5 0 R",
        vec![
            b"<< /Type /Annot /Subtype /Movie /Rect [0 0 50 50] /Movie << /F 6 0 R >> >>".to_vec(),
            b"<< /Type /Filespec /F (clip.mp4) /EF << /F 7 0 R >> >>".to_vec(),
            stream("", b"Zephyrus clip"),
        ],
    );
    assert_eq!(crate::elsewhere::find(&movie, &zephyrus(), true).attachments, 1, "a movie's file");

    let model = annotated("5 0 R", vec![b"<< /Type /Annot /Subtype /3D /Rect [0 0 50 50] /3DD 6 0 R >>".to_vec(), stream("", b"Zephyrus model")]);
    assert_eq!(crate::elsewhere::find(&model, &zephyrus(), true).attachments, 1, "a 3D model's stream");

    let rich = annotated(
        "5 0 R",
        vec![
            b"<< /Type /Annot /Subtype /RichMedia /Rect [0 0 50 50] /RichMediaContent << /Assets << /Names [(clip.mp4) 6 0 R] >> >> >>".to_vec(),
            b"<< /Type /Filespec /F (clip.mp4) /EF << /F 7 0 R >> >>".to_vec(),
            stream("", b"Zephyrus asset"),
        ],
    );
    assert_eq!(crate::elsewhere::find(&rich, &zephyrus(), true).attachments, 1, "a rich media asset");
}

/// A malformed or unreadable reference is unknown, so it counts: a name list entry that isn't a file
/// specification, a specification whose `/EF` isn't a dictionary, and a file attachment whose `/FS`
/// isn't one each count once. A specification with no `/EF` has no contents and counts nothing.
#[test]
fn malformed_references_count_as_unknown_not_as_absent() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [6 0 R] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Names [(broken.bin) 7 0 R (spec.bin) 8 0 R (plain.bin) 9 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 50 50] /FS 10 0 R >>".to_vec(),
        b"42".to_vec(),
        b"<< /Type /Filespec /F (spec.bin) /EF 42 >>".to_vec(),
        b"<< /Type /Filespec /F (plain.bin) >>".to_vec(),
        b"42".to_vec(),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 3);
}

/// One large attachment that doesn't hold the removed text uses up the work of its own search, not
/// the work the comments are searched with: an unrelated comment is not counted. The attachment, which
/// the search can't clear within its work, counts as holding the text.
#[test]
fn a_large_attachment_does_not_starve_the_comment_search() {
    let words: Vec<String> = (0..40u8).map(|i| format!("{}{}xyz", char::from(b'a' + i / 26), char::from(b'a' + i % 26))).collect();
    let removed = vec![words.join(" ")];
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [6 0 R] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Names [(big.bin) 7 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Text /Rect [0 0 50 50] /Contents (Unrelated note) >>".to_vec(),
        b"<< /Type /Filespec /F (big.bin) /EF << /F 8 0 R >> >>".to_vec(),
        stream("", &vec![b'x'; 4 << 20]),
    ]);
    let found = crate::elsewhere::find(&doc, &removed, true);
    assert_eq!(found.comments, 0, "{found:?}");
    assert_eq!(found.attachments, 1, "{found:?}");
}

/// An embedded file whose `/EF` holds no stream is unknown, not absent: it counts as holding the text,
/// as a malformed `/EF` does. A file specification with no `/EF` has no contents and counts nothing.
#[test]
fn an_empty_embedded_file_entry_is_unknown_not_absent() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Names [(empty.bin) 6 0 R (plain.bin) 7 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (empty.bin) /EF << >> >>".to_vec(),
        b"<< /Type /Filespec /F (plain.bin) >>".to_vec(),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// A 3D model (`/3DD`) that is neither a stream nor a file specification, and has no `/EF`, is an
/// unknown place: it may carry embedded data this reader doesn't know. A file specification with no
/// `/EF` has no embedded contents and counts for nothing.
#[test]
fn a_model_that_is_no_file_specification_is_unknown() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R 7 0 R] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Annot /Subtype /3D /Rect [0 0 50 50] /3DD 6 0 R >>".to_vec(),
        b"<< /Foo 1 >>".to_vec(),
        b"<< /Type /Annot /Subtype /3D /Rect [0 0 50 50] /3DD 8 0 R >>".to_vec(),
        b"<< /Type /Filespec /F (model.u3d) >>".to_vec(),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// A name that matches the removed text doesn't keep the file's specification from being recorded and
/// its contents read: a file whose name and contents both hold the text is one hit, not two.
#[test]
fn an_attachment_whose_name_and_contents_both_hold_the_text_is_one_hit() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 3 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
        b"<< /Names [(Zephyrus.txt) 4 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (Zephyrus.txt) /EF << /F 5 0 R >> >>".to_vec(),
        stream("", b"Zephyrus plan"),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// A file specification written inside another specified file (here, in its `/Kids`) is searched
/// even though that specification's own `/EF` was searched: the nested one's text counts.
#[test]
fn a_file_specification_nested_in_a_searched_one_is_searched() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 3 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
        b"<< /Names [(a.bin) 4 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (a.bin) /EF << /F 5 0 R >> /Kids [<< /Type /Filespec /F (b.bin) /EF << /F 6 0 R >> >>] >>".to_vec(),
        stream("", b"Quarterly figures"),
        stream("", b"Zephyrus nested"),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// Related files (`/RF`) of an embedded file are searched with its contents: a related file that holds
/// the text is one place, and the file it belongs to is not counted again for its `/EF`.
#[test]
fn a_related_file_of_an_attachment_is_searched() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Names [(main.txt) 6 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (main.txt) /EF << /F 7 0 R >> /RF << /F [(rel.txt) 8 0 R] >> >>".to_vec(),
        stream("", b"Quarterly figures"),
        stream("", b"Zephyrus related"),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// A file specification whose related files (`/RF`) are malformed (a group of names with no streams, or
/// a null value) holds unknown contents, so the search counts it as one place, never as empty. A
/// specification with no `/RF` at all still counts nothing.
#[test]
fn a_malformed_related_file_value_is_unknown_not_empty() {
    let with_spec = |spec: &str| {
        pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Names [(main.txt) 6 0 R] >>".to_vec(),
            format!("<< /Type /Filespec /F (main.txt) {spec} >>").into_bytes(),
            b"null".to_vec(),
        ])
    };
    for spec in ["/RF << /DOS [(x.txt)] >>", "/RF 7 0 R"] {
        assert_eq!(crate::elsewhere::find(&with_spec(spec), &zephyrus(), true).attachments, 1, "{spec} counted as empty");
    }
    assert_eq!(crate::elsewhere::find(&with_spec(""), &zephyrus(), true).attachments, 0, "an absent related file counted as unknown");
}

/// A related-file group that names a file and then gives a string where its stream belongs (`/F [(rel.txt)
/// (broken)]`) is malformed, so the search counts it as one unknown place. The specification's own `/EF`
/// stream does not hold the text, so only the malformed related file can make the count.
#[test]
fn a_string_in_a_related_file_stream_position_is_unknown() {
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Names [(main.txt) 6 0 R] >>".to_vec(),
        b"<< /Type /Filespec /F (main.txt) /EF << /F 7 0 R >> /RF << /F [(rel.txt) (broken)] >> >>".to_vec(),
        stream("", b"Nothing to see"),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// A file specification whose related files name one array of 500 name-and-stream pairs (1,000 items) from each
/// of 200 groups: the product is past the walk's `/RF` budget, so the value counts as one unknown place. Without
/// the budget the walk reads all 100,000 streams, and the stream they name (which holds no text) counts for nothing.
#[test]
fn related_files_past_the_walk_budget_are_one_unknown_place() {
    let groups: String = (0..200).map(|i| format!("/G{i} 7 0 R ")).collect();
    let items = "(rel.txt) 8 0 R ".repeat(500);
    let doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Names [(main.txt) 6 0 R] >>".to_vec(),
        format!("<< /Type /Filespec /F (main.txt) /RF << {groups}>> >>").into_bytes(),
        format!("[{items}]").into_bytes(),
        stream("", b"Nothing to see"),
    ]);
    assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1);
}

/// A catalog `/Names` that is present but isn't a dictionary, a null included, may hold the embedded files,
/// so it counts as one unknown place rather than as an empty name list.
#[test]
fn a_malformed_catalog_names_entry_counts_as_unknown() {
    for names in ["42", "5 0 R"] {
        let doc = pdf(vec![
            format!("<< /Type /Catalog /Pages 2 0 R /Names {names} >>").into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"null".to_vec(),
        ]);
        assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, 1, "/Names {names}");
    }
}

/// The related files (`/RF`) of a specification alternate a file name (a string) with its stream: each stream
/// follows its name. A stream with no name before it, two streams in a row, and a name left without its stream
/// are malformed, so the search counts one unknown place. Two well-formed pairs are read, and their streams
/// hold no text here, so they count nothing.
#[test]
fn related_file_pairs_must_alternate_a_name_and_its_stream() {
    let with_rf = |rf: &str| {
        pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Names [(main.txt) 6 0 R] >>".to_vec(),
            format!("<< /Type /Filespec /F (main.txt) /EF << /F 7 0 R >> /RF << /F {rf} >> >>").into_bytes(),
            stream("", b"Nothing to see"),
            stream("", b"Nothing to see"),
            stream("", b"Nothing to see"),
        ])
    };
    for rf in ["[8 0 R]", "[(rel.txt) 8 0 R 9 0 R]", "[(rel.txt) 8 0 R (rel2.txt)]"] {
        assert_eq!(crate::elsewhere::find(&with_rf(rf), &zephyrus(), true).attachments, 1, "{rf} counted as well formed");
    }
    assert_eq!(
        crate::elsewhere::find(&with_rf("[(rel.txt) 8 0 R (rel2.txt) 9 0 R]"), &zephyrus(), true).attachments,
        0,
        "a well-formed pair of related files counted as unknown"
    );
}

/// A file name (`/F`, `/UF`) must be a text string, directly or through an indirect reference. Any other type
/// (a name, a number, a dictionary, an array, a stream, a null) is malformed, so the specification is one unknown
/// place rather than a name that is ignored. An absent name stays absent, and a valid string still counts its hit.
#[test]
fn a_file_name_that_is_not_a_string_is_unknown() {
    let with_spec = |names: &str| {
        pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Names [(main.txt) 6 0 R] >>".to_vec(),
            format!("<< /Type /Filespec {names} /EF << /F 7 0 R >> >>").into_bytes(),
            stream("", b"Nothing to see"),
            stream("", b"Nothing to see"),
            b"null".to_vec(),
            b"(Zephyrus name)".to_vec(),
        ])
    };
    let cases: [(&str, usize); 12] = [
        ("", 0),
        ("/F (main.txt)", 0),
        ("/F (main.txt) /UF 10 0 R", 1),
        ("/F 10 0 R", 1),
        ("/F /main.txt", 1),
        ("/F 42", 1),
        ("/F << /S (main.txt) >>", 1),
        ("/F [(main.txt)]", 1),
        ("/F 8 0 R", 1),
        ("/F 9 0 R", 1),
        ("/F (main.txt) /UF 42", 1),
        ("/F (main.txt) /UF /main.txt", 1),
    ];
    for (names, expected) in cases {
        assert_eq!(crate::elsewhere::find(&with_spec(names), &zephyrus(), true).attachments, expected, "{names:?}");
    }
}

/// A 3D model's file specification with no `/EF` counts for nothing only when its name is a text string. A
/// `/F` or `/UF` that isn't one (a number, a name, or an indirect number) is malformed, so the model is one
/// unknown place, never taken for a specification with no name.
#[test]
fn a_model_file_specification_with_a_malformed_name_is_unknown() {
    for (spec, expected) in [
        ("<< /Type /Filespec /F (model.u3d) >>", 0),
        ("<< /Type /Filespec /F 42 >>", 1),
        ("<< /F /model.u3d >>", 1),
        ("<< /F (model.u3d) /UF 42 >>", 1),
        ("<< /F 7 0 R >>", 1),
    ] {
        let doc = pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R] >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Type /Annot /Subtype /3D /Rect [0 0 50 50] /3DD 6 0 R >>".to_vec(),
            spec.as_bytes().to_vec(),
            b"42".to_vec(),
        ]);
        assert_eq!(crate::elsewhere::find(&doc, &zephyrus(), true).attachments, expected, "{spec}");
    }
}
