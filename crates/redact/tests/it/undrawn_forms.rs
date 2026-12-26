//! Forms and images a redacted page lists but no longer draws (#10986). Opening grouped text for
//! editing and ungrouping it copy a form's content into the page and stop drawing the form, which
//! the page still names: a word redacted from the copy must not stay in the original. Each test
//! reads the saved file back, its streams decoded.

use std::sync::Arc;

use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style, add_annotation, rect_quad};
use pdfcraft_cos::{Document, Object, SaveOptions, write_full};
use pdfcraft_edit::{ImageChange, change_image, text::forms::prepare};
use pdfcraft_redact::{RedactError, apply};
use pdfcraft_testkit::{Pdf, stream_obj};

const SECRET: &[u8] = b"SECRETWORD";
const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";
const FONT: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
/// The grouped text: a line to keep, and the word to redact, under [`AREA`].
const GROUP: &[u8] = b"BT /F1 20 Tf 40 250 Td (KEEPTOP) Tj ET\nBT /F1 20 Tf 40 120 Td (SECRETWORD) Tj ET";
/// An image of 11 bytes.
const IMAGE: &str = "/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
const AREA: [f64; 4] = [30.0, 105.0, 215.0, 150.0];

fn open(objs: Vec<Vec<u8>>) -> Document {
    Document::open(Arc::new(Pdf::new().objs(objs).build())).unwrap()
}

/// A page dictionary drawing the stream `content`, with `more` entries.
fn page(content: u32, more: &str) -> Vec<u8> {
    format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {content} 0 R {more} >>").into_bytes()
}

/// A form's dictionary entries, with `more`.
fn form(more: &str) -> String {
    format!("/Type /XObject /Subtype /Form /BBox [0 0 300 300] {more}")
}

/// Marks [`AREA`] on the first page and applies.
fn redact(doc: &mut Document) -> Result<(), RedactError> {
    redact_on(doc, 0)
}

fn redact_on(doc: &mut Document, page: usize) -> Result<(), RedactError> {
    let shape = Shape::Redact { quads: vec![rect_quad(AREA)], overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    add_annotation(doc, &NewAnnotation { page, shape, style, contents: String::new(), author: "Synthetic test".into() }, &Meta::default()).unwrap();
    apply(doc, None).map(|_| ())
}

/// Whether a full save of `doc` has `needle` in a decoded stream.
fn saved_holds(doc: &Document, needle: &[u8]) -> bool {
    let saved = Document::open(Arc::new(write_full(doc, &SaveOptions::default()).unwrap())).unwrap();
    saved.scan_objects().into_iter().any(|(_, o)| {
        matches!(&*o, Object::Stream(s) if saved.with_direct_parms(s).decoded().unwrap_or_default().windows(needle.len()).any(|w| w == needle))
    })
}

/// How many XObjects page `index` lists.
fn listed(doc: &Document, index: usize) -> usize {
    let page = pdfcraft_model::pages(doc).swap_remove(index);
    let resources = doc.resolve(page.dict.get(b"Resources").unwrap());
    let table = doc.resolve(resources.as_dict().unwrap().get(b"XObject").unwrap());
    table.as_dict().unwrap().iter().count()
}

/// One page whose text is all in the form `/Fm0`, drawn by `content`.
fn grouped(content: &[u8]) -> Document {
    open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page(4, "/Resources << /XObject << /Fm0 5 0 R >> >>"),
        stream_obj("", content),
        stream_obj(&form("/Resources << /Font << /F1 6 0 R >> >>"), GROUP),
        FONT.into(),
    ])
}

/// Both edits that take a form's content into the page: the word goes, the other line stays.
#[test]
fn a_word_redacted_from_an_opened_group_leaves_the_original_form_too() {
    type Edit = fn(&mut Document);
    let edits: [(&str, Edit); 2] = [
        ("opened for editing", |doc| assert_eq!(prepare(doc, 0).unwrap().expanded, 1)),
        ("ungrouped", |doc| change_image(doc, 0, 0, &ImageChange::Ungroup).unwrap()),
    ];
    for (what, edit) in edits {
        let mut doc = grouped(b"q /Fm0 Do Q");
        edit(&mut doc);
        assert!(saved_holds(&doc, SECRET), "{what}: the fixture must hold the word");
        redact(&mut doc).unwrap();
        assert!(!saved_holds(&doc, SECRET), "{what}: the word is still in the form nothing draws");
        assert!(saved_holds(&doc, b"KEEPTOP"), "{what}: the line outside the mark stays");
    }
}

/// The word and an image are in a form inside the group, and each level calls its form `/Fm0`, as
/// writers do. The outer form nothing draws keeps both reachable.
#[test]
fn what_a_nested_group_held_leaves_with_the_outer_form() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page(4, "/Resources << /XObject << /Fm0 5 0 R >> >>"),
        stream_obj("", b"q /Fm0 Do Q"),
        stream_obj(
            &form("/Resources << /Font << /F1 7 0 R >> /XObject << /Fm0 6 0 R >> >>"),
            b"BT /F1 20 Tf 40 200 Td (KEEPOUTER) Tj ET q /Fm0 Do Q",
        ),
        stream_obj(
            &form("/Resources << /Font << /F1 7 0 R >> /XObject << /Im0 8 0 R >> >>"),
            [GROUP, b"\nq 50 0 0 20 150 115 cm /Im0 Do Q"].concat(),
        ),
        FONT.into(),
        stream_obj(IMAGE, b"IMAGESECRET"),
    ]);
    assert_eq!(prepare(&mut doc, 0).unwrap().expanded, 2);
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET), "the word is still in the nested form");
    assert!(!saved_holds(&doc, b"IMAGESECRET"), "the image is still drawn by the nested form");
    assert!(saved_holds(&doc, b"KEEPTOP") && saved_holds(&doc, b"KEEPOUTER"));
}

/// The page inherits its resources, so after the edit the page tree still lists the form for the
/// other page, which doesn't draw it. That page keeps what it does draw.
#[test]
fn a_form_only_the_page_tree_still_lists_leaves() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /Resources << /XObject << /Fm0 7 0 R /Fm1 8 0 R >> >> >>".to_vec(),
        page(5, ""),
        page(6, ""),
        stream_obj("", b"q /Fm0 Do Q"),
        stream_obj("", b"q /Fm1 Do Q"),
        stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
        stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), b"BT /F1 20 Tf 40 120 Td (OTHERPAGE) Tj ET"),
        FONT.into(),
    ]);
    prepare(&mut doc, 0).unwrap();
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET), "the page tree's resources keep the form");
    assert!(saved_holds(&doc, b"OTHERPAGE"), "the other page still draws its form");
}

/// A form something still draws stays: on another page, through a form without resources of its
/// own there, or a second time on the redacted page, clear of the mark.
#[test]
fn a_form_still_drawn_stays() {
    for (what, second, more) in [("another page", b"q /Fm0 Do Q", ""), ("a form on another page", b"q /Fm1 Do Q", "/Fm1 9 0 R")] {
        let mut doc = open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, "/Resources 7 0 R"),
            page(6, "/Resources 7 0 R"),
            stream_obj("", b"q /Fm0 Do Q"),
            stream_obj("", second),
            format!("<< /XObject << /Fm0 8 0 R {more} >> >>").into_bytes(),
            stream_obj(&form("/Resources << /Font << /F1 10 0 R >> >>"), GROUP),
            stream_obj(&form(""), b"q /Fm0 Do Q"),
            FONT.into(),
        ]);
        prepare(&mut doc, 0).unwrap();
        let before = listed(&doc, 1);
        redact(&mut doc).unwrap();
        assert!(saved_holds(&doc, SECRET), "{what} still draws the form");
        assert_eq!(listed(&doc, 1), before, "{what}: a page without marks keeps its resources");
        assert_eq!(listed(&doc, 0), 0, "{what}: the redacted page draws no form any more");
    }

    let mut doc = grouped(b"q /Fm0 Do Q q 0.2 0 0 0.2 200 200 cm /Fm0 Do Q");
    change_image(&mut doc, 0, 0, &ImageChange::Ungroup).unwrap();
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, SECRET), "the page still draws the form clear of the mark");
}

/// A page without marks keeps an image it lists and doesn't draw: the redaction has nothing to do
/// with it.
#[test]
fn what_only_an_unmarked_page_lists_stays() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page(5, "/Resources << /Font << /F1 7 0 R >> >>"),
        page(6, "/Resources << /XObject << /Im0 8 0 R >> >>"),
        stream_obj("", GROUP),
        stream_obj("", b""),
        FONT.into(),
        stream_obj("/Type /XObject /Subtype /Image /Width 9 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"UNRELATED"),
    ]);
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"UNRELATED"));
}

/// Where something the page shows, or another page that lists the form, can't be read, whether the
/// form is drawn can't be told: Apply refuses and changes nothing. Without such a form the same
/// file redacts.
#[test]
fn a_form_that_may_still_be_drawn_refuses_the_redaction() {
    // The first page draws the text and shows a stamp whose appearance has no resources of its own;
    // the second page shares the resources. `/Fm0` is the group the text came from.
    let build = |group: &str, stamp: &str, second: &str| {
        open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, "/Resources 7 0 R /Annots [9 0 R]"),
            page(6, "/Resources 7 0 R"),
            stream_obj("", GROUP),
            stream_obj(second, b"0 0 10 10 re f"),
            format!("<< /Font << /F1 11 0 R >> /XObject << {group} >> >>").into_bytes(),
            stream_obj(&form("/Resources << /Font << /F1 11 0 R >> >>"), GROUP),
            b"<< /Type /Annot /Subtype /Stamp /Rect [250 250 290 290] /AP << /N 10 0 R >> >>".to_vec(),
            stream_obj(&form(stamp), b"0 0 10 10 re f"),
            FONT.into(),
        ])
    };
    const UNREADABLE: &str = "/Filter /NoSuchFilter";
    for (what, stamp, second, refused) in [("a stamp on the page", UNREADABLE, "", 1), ("another page", "", UNREADABLE, 2)] {
        let mut doc = build("/Fm0 8 0 R", stamp, second);
        match redact(&mut doc) {
            Err(RedactError::PageRefused { page, .. }) => assert_eq!(page, refused, "{what}"),
            other => panic!("{what} can't be read, so the form may still hold the word: {other:?}"),
        }
        assert_eq!(pdfcraft_redact::marks(&doc).len(), 1, "{what}: nothing was changed");

        let mut doc = build("", stamp, second);
        redact(&mut doc).unwrap_or_else(|e| panic!("{what}: nothing is left over, so nothing is refused: {e}"));
        assert!(!saved_holds(&doc, SECRET), "{what}");
    }
}

/// Two pages sharing the resources `/Font /F1` and `listed`: the first shows the text, already out
/// of its group `/Fm0` (object 8), with `first` in its dictionary; the second shows `second`.
/// `more` are the objects from 10 on.
fn opened(listed: &str, first: &str, second: Vec<u8>, more: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page(5, &format!("/Resources 7 0 R {first}")),
        page(6, "/Resources 7 0 R"),
        stream_obj("", GROUP),
        second,
        format!("<< /Font << /F1 9 0 R >> {listed} >>").into_bytes(),
        stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
        FONT.into(),
    ];
    objs.extend(more);
    open(objs)
}

/// The dictionary of a stamp clear of the mark, showing the object `look`.
fn stamp(look: u32) -> Vec<u8> {
    format!("<< /Type /Annot /Subtype /Stamp /Rect [250 250 290 290] /AP << /N {look} 0 R >> >>").into_bytes()
}

/// Apply refuses over page `page` (1-based) and changes nothing.
#[track_caller]
fn assert_refused(doc: &mut Document, page: usize, what: &str) {
    match redact(doc) {
        Err(RedactError::PageRefused { page: refused, .. }) => assert_eq!(refused, page, "{what}"),
        other => panic!("{what}: whether the form is drawn can't be told: {other:?}"),
    }
    assert_eq!(pdfcraft_redact::marks(doc).len(), 1, "{what}: nothing was changed");
}

/// Type 3 fonts often share the page's own resources, which list all of them: each is looked at
/// once, not once for every order they can be reached in, which would never end. The same for
/// fonts written in place, which have no object to know them by.
#[test]
fn fonts_that_share_the_pages_resources_are_looked_at_once() {
    const TYPE3: &str = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 /LastChar 65 /Widths [1] /Encoding << /Differences [65 /A] >> /CharProcs << /A 6 0 R >> /Resources 5 0 R >>";
    for direct in [false, true] {
        let fonts: String = (0..14).map(|i| if direct { format!("/T{i} {TYPE3} ") } else { format!("/T{i} {} 0 R ", 9 + i) }).collect();
        let shown: String = (0..14).map(|i| format!("BT /T{i} 5 Tf {} 270 Td (A) Tj ET ", 10 + 10 * i)).collect();
        let mut objs = vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            page(4, "/Resources 5 0 R"),
            stream_obj("", [GROUP, format!("\nq 9 0 0 9 9 9 cm /Im0 Do Q {shown}").as_bytes()].concat()),
            format!("<< /Font << /F1 8 0 R {fonts} >> /XObject << /Im0 7 0 R >> >>").into_bytes(),
            stream_obj("", b"1 0 d0 0 0 1 1 re f"),
            stream_obj(IMAGE, b"DRAWNIMAGE!"),
            FONT.into(),
        ];
        objs.extend((0..14).map(|_| TYPE3.into()));
        let mut doc = open(objs);
        redact(&mut doc).unwrap();
        assert!(!saved_holds(&doc, SECRET) && saved_holds(&doc, b"DRAWNIMAGE!"), "direct fonts: {direct}");
    }
}

/// A page without marks shares the resources and still draws the form, but past something that
/// can't be read: a string without an end, an inline image without one, or the damage in a
/// compressed form. What is read of it isn't all it draws, so the form isn't taken from it.
#[test]
fn content_read_only_in_part_does_not_make_a_form_undrawn() {
    let mut noise = b"0 0 1 1 re f\n".repeat(400);
    noise.extend_from_slice(b"q /Fm0 Do Q");
    let whole = pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), &noise);
    let cut = &whole.raw[..whole.raw.len() / 2];
    let cases = [
        ("a string without an end", stream_obj("", b"(no end q /Fm0 Do Q")),
        ("an inline image without an end", stream_obj("", b"BI /W 4 /H 4 /BPC 8 /CS /G ID abc q /Fm0 Do Q")),
        ("a damaged form", stream_obj("", b"/Fm1 Do")),
    ];
    for (what, second) in cases {
        let mut doc = opened("/XObject << /Fm0 8 0 R /Fm1 10 0 R >>", "", second, vec![stream_obj(&form("/Filter /FlateDecode"), cut)]);
        assert_refused(&mut doc, 2, what);
    }
}

/// An image drawn only by the glyph of a Type 3 font that a graphics state sets, clear of the
/// mark: it is still drawn, so it stays.
#[test]
fn what_a_font_set_by_a_graphics_state_draws_stays() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page(4, "/Resources << /Font << /F1 5 0 R >> /XObject << /Im0 6 0 R >> /ExtGState << /G << /Font [7 0 R 10] >> >> >>"),
        stream_obj("", [GROUP, b"\nBT /G gs 200 270 Td (A) Tj ET"].concat()),
        FONT.into(),
        stream_obj(IMAGE, b"DRAWNIMAGE!"),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 /LastChar 65 /Widths [1] /Encoding << /Differences [65 /A] >> /CharProcs << /A 8 0 R >> >>".to_vec(),
        stream_obj("", b"1 0 d0 /Im0 Do"),
    ]);
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "the glyph still draws the image");
}

/// A stamp that can't be read lists the group's form in resources of its own: it may draw it, or
/// only list it, so Apply can't say the word is gone.
#[test]
fn an_unreadable_stamp_that_lists_the_form_refuses_the_redaction() {
    let look = stream_obj(&form("/Resources 7 0 R /Filter /NoSuchFilter"), b"0 0 10 10 re f");
    let mut doc = opened("/XObject << /Fm0 8 0 R >>", "/Annots [10 0 R]", stream_obj("", b""), vec![stamp(11), look]);
    assert_refused(&mut doc, 1, "the stamp");
}

/// A stamp's appearance shares the page's old resources and draws none of what they list: it
/// loses the form as the pages do. One that draws the form keeps it.
#[test]
fn a_form_only_a_stamps_resources_still_list_leaves() {
    for (draws, content) in [(false, b"0 0 10 10 re f".as_slice()), (true, b"q /Fm0 Do Q")] {
        let look = stream_obj(&form("/Resources 7 0 R"), content);
        let mut doc = opened("/XObject << /Fm0 8 0 R >>", "/Annots [10 0 R]", stream_obj("", b""), vec![stamp(11), look]);
        redact(&mut doc).unwrap();
        assert_eq!(saved_holds(&doc, SECRET), draws, "the stamp draws the form: {draws}");
    }
}

/// A tiling pattern's resources share the page's XObject resources and its cell draws nothing from
/// them: the form leaves those too, and the pattern stays.
#[test]
fn a_form_only_a_patterns_resources_still_list_leaves() {
    let cell = "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << /XObject 11 0 R >>";
    let mut doc = opened(
        "/XObject 11 0 R /Pattern << /P0 10 0 R >>",
        "",
        stream_obj("", b"/Pattern cs /P0 scn 200 200 50 50 re f"),
        vec![stream_obj(cell, b"0 0 5 5 re f"), b"<< /Fm0 8 0 R >>".to_vec()],
    );
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET), "the pattern keeps the form");
    assert!(saved_holds(&doc, b"0 0 5 5 re f"), "the other page still paints with the pattern");
}

/// The marked page has a stamp that can't be read, but the other page draws the form: it stays in
/// the file whatever the stamp does, so there is nothing to refuse over.
#[test]
fn a_form_another_page_draws_is_not_in_doubt() {
    let look = stream_obj(&form("/Filter /NoSuchFilter"), b"");
    let mut doc = opened("/XObject << /Fm0 8 0 R >>", "/Annots [10 0 R]", stream_obj("", b"q /Fm0 Do Q"), vec![stamp(11), look]);
    redact(&mut doc).unwrap();
    assert_eq!(listed(&doc, 1), 1, "the other page keeps the form it draws");
}

/// An image whose `/Subtype` is given by reference is an image: its data isn't content that can't
/// be read.
#[test]
fn an_image_with_its_subtype_by_reference_refuses_nothing() {
    let image = "/Type /XObject /Subtype 11 0 R /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode";
    let mut doc = opened(
        "/XObject << /Fm0 8 0 R /Im0 10 0 R >>",
        "",
        stream_obj("", b"q 9 0 0 9 9 9 cm /Im0 Do Q"),
        vec![stream_obj(image, b"NOTCONTENT"), b"/Image".to_vec()],
    );
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET));
    assert_eq!(listed(&doc, 1), 1, "the other page keeps the image it draws");
}

/// The other page reaches the form only through a form of its own: one that draws it keeps it,
/// one that doesn't, or that nothing draws, loses it, and one that can't be read refuses, naming
/// that page.
#[test]
fn a_form_another_pages_form_lists_is_judged_by_what_that_form_draws() {
    let build = |shown: &[u8], filter: &str, content: &[u8]| {
        open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, "/Resources << /Font << /F1 9 0 R >> /XObject << /Fm0 8 0 R >> >>"),
            page(6, "/Resources << /XObject << /Fm1 7 0 R >> >>"),
            stream_obj("", GROUP),
            stream_obj("", shown),
            stream_obj(&form(&format!("/Resources << /XObject << /Fm0 8 0 R >> >> {filter}")), content),
            stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
            FONT.into(),
        ])
    };
    const SHOWN: &[u8] = b"/Fm1 Do";
    for (what, shown, content, stays) in [
        ("draws it", SHOWN, b"/Fm0 Do".as_slice(), true),
        ("only lists it", SHOWN, b"0 0 1 1 re f", false),
        ("draws it, but nothing draws that form", b"", b"/Fm0 Do", false),
    ] {
        let mut doc = build(shown, "", content);
        redact(&mut doc).unwrap();
        assert_eq!(saved_holds(&doc, SECRET), stays, "the other page's form {what}");
    }
    assert_refused(&mut build(SHOWN, "/Filter /NoSuchFilter", b""), 2, "the other page's form");
}

/// A form on the page draws `/Fm0`, which its own resources don't have and the page's do. Readers
/// disagree on whether that draws the page's, so it is neither removed nor left without a word.
#[test]
fn a_name_only_the_pages_resources_have_refuses_the_redaction() {
    let mut doc =
        opened("/XObject << /Fm0 8 0 R /Fm1 10 0 R >>", "", stream_obj("", b"/Fm1 Do"), vec![stream_obj(&form("/Resources << >>"), b"/Fm0 Do")]);
    assert_refused(&mut doc, 2, "the form's name");
}

/// The group shows its text in a Type 3 font, each glyph with a program of its own: the program of
/// the redacted glyph leaves too, although the form that is left over shows it.
#[test]
fn a_redacted_glyphs_program_leaves_with_the_form_that_showed_it() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page(4, "/Resources << /Font << /T0 6 0 R >> /XObject << /Fm0 5 0 R >> >>"),
        stream_obj("", b"q /Fm0 Do Q"),
        stream_obj(&form("/Resources << /Font << /T0 6 0 R >> >>"), b"BT /T0 20 Tf 40 250 Td (K) Tj ET BT /T0 20 Tf 40 120 Td (S) Tj ET"),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 75 /LastChar 83 /Widths [1 0 0 0 0 0 0 0 1] /Encoding << /Differences [75 /K 83 /S] >> /CharProcs << /K 7 0 R /S 8 0 R >> /Resources << >> >>".to_vec(),
        stream_obj("", b"1 0 d0 0 0 0.71 0.72 re f"),
        stream_obj("", b"1 0 d0 0 0 0.81 0.82 re f"),
    ]);
    change_image(&mut doc, 0, 0, &ImageChange::Ungroup).unwrap();
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, b"0.81 0.82"), "the redacted glyph's program is still in the font");
    assert!(saved_holds(&doc, b"0.71 0.72"), "the other glyph is still shown");
}

/// A hidden page template, which forms add pages from, shares the resources of both pages: it keeps the
/// image it draws, and doesn't keep the form it only lists. One without resources is given the first
/// page's when a form shows it, so it is no different. One that can't be read refuses.
#[test]
fn a_page_template_keeps_what_it_draws() {
    let build = |resources: &str, filter: &str| {
        open(vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Kids [10 0 R] >> >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 12 0 R] /Count 2 >>".to_vec(),
            page(4, "/Resources 7 0 R"),
            stream_obj("", GROUP),
            format!("<< /Type /Template /MediaBox [0 0 300 300] /Contents 6 0 R {resources} >>").into_bytes(),
            stream_obj(filter, b"q 9 0 0 9 9 9 cm /Im0 Do Q"),
            b"<< /Font << /F1 9 0 R >> /XObject << /Fm0 8 0 R /Im0 11 0 R >> >>".to_vec(),
            stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
            FONT.into(),
            b"<< /Limits [(More) (More)] /Names [(More) 5 0 R] >>".to_vec(),
            stream_obj(IMAGE, b"DRAWNIMAGE!"),
            page(13, "/Resources 7 0 R"),
            stream_obj("", b""),
        ])
    };
    for resources in ["/Resources 7 0 R", ""] {
        let mut doc = build(resources, "");
        redact(&mut doc).unwrap();
        assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "the template still draws the image: {resources:?}");
        assert!(!saved_holds(&doc, SECRET), "the template doesn't draw the form: {resources:?}");
    }

    let mut doc = build("/Resources 7 0 R", "/Filter /NoSuchFilter");
    let refused = redact(&mut doc);
    assert!(matches!(refused, Err(RedactError::Refused(_))), "whether the template draws the form can't be told: {refused:?}");
}

/// A shading pattern can set a graphics state of its own, whose soft mask draws: here a form that
/// nothing else draws.
#[test]
fn what_a_shading_patterns_soft_mask_draws_stays() {
    let pattern = "/P0 << /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 9 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >> /ExtGState << /SMask << /S /Luminosity /G 10 0 R >> >> >>";
    let mut doc = opened(
        &format!("/XObject 12 0 R /Pattern << {pattern} >>"),
        "",
        stream_obj("", b"/Pattern cs /P0 scn 200 200 50 50 re f"),
        vec![
            stream_obj(&form("/Group << /S /Transparency /CS /DeviceGray >> /Resources << /XObject 12 0 R >>"), b"/Fm1 Do"),
            stream_obj(&form("/Resources << >>"), b"0 0 71 72 re f"),
            b"<< /Fm1 11 0 R >>".to_vec(),
        ],
    );
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"0 0 71 72 re f"), "the pattern's soft mask still draws the form");
}

/// Glyphs that no page shows draw nothing, nor does what another kind of font calls its glyphs: a
/// form that only those draw leaves.
#[test]
fn a_form_only_unshown_glyphs_draw_leaves() {
    for (what, subtype) in [("a glyph no page shows", "Type3"), ("a font without glyph programs", "Type1")] {
        let font = format!(
            "<< /Type /Font /Subtype /{subtype} /BaseFont /Helvetica /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 /LastChar 66 /Widths [1 1] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 6 0 R /B 7 0 R >> >>"
        );
        let mut doc = open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            page(4, "/Resources << /Font << /F1 8 0 R /T0 5 0 R >> /XObject << /Fm0 9 0 R >> >>"),
            stream_obj("", [GROUP, b"\nBT /T0 9 Tf 200 270 Td (A) Tj ET"].concat()),
            font.into_bytes(),
            stream_obj("", b"1 0 d0 0 0 1 1 re f"),
            stream_obj("", b"1 0 d0 /Fm0 Do"),
            FONT.into(),
            stream_obj(&form("/Resources << /Font << /F1 8 0 R >> >>"), GROUP),
        ]);
        redact(&mut doc).unwrap();
        assert!(!saved_holds(&doc, SECRET), "{what} keeps the form");
    }
}

/// A Type 3 font of the glyphs A, the program `a`, and B, the program `b`, that draws through the
/// resources around it.
fn type3(a: u32, b: u32) -> Vec<u8> {
    format!("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 /LastChar 66 /Widths [1 1] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A {a} 0 R /B {b} 0 R >> >>").into_bytes()
}

/// A glyph on another page is all that draws the form: it leaves when that page doesn't show the
/// glyph, and stays when it does.
#[test]
fn a_form_another_pages_glyph_draws_stays_only_while_the_glyph_is_shown() {
    for (shown, stays) in [("A", false), ("AB", true)] {
        let mut doc = open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, "/Resources << /Font << /F1 8 0 R >> /XObject << /Fm0 7 0 R >> >>"),
            page(6, "/Resources << /Font << /T0 9 0 R >> /XObject << /Fm0 7 0 R >> >>"),
            stream_obj("", GROUP),
            stream_obj("", format!("BT /T0 9 Tf 20 20 Td ({shown}) Tj ET")),
            stream_obj(&form("/Resources << /Font << /F1 8 0 R >> >>"), GROUP),
            FONT.into(),
            type3(10, 11),
            stream_obj("", b"1 0 d0 0 0 1 1 re f"),
            stream_obj("", b"1 0 d0 /Fm0 Do"),
        ]);
        redact(&mut doc).unwrap();
        assert_eq!(saved_holds(&doc, SECRET), stays, "the other page shows {shown}");
        assert_eq!(listed(&doc, 0), 0, "the redacted page draws no form any more");
    }
}

/// An unshown glyph is all that draws `/Fm1`, which is all that shows the glyph that draws
/// `/Fm0`: each leaves once what comes before it has.
#[test]
fn a_form_that_only_other_leftovers_lead_to_leaves() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page(4, "/Resources << /Font << /F1 5 0 R /T0 6 0 R /T1 7 0 R >> /XObject << /Fm0 8 0 R /Fm1 9 0 R >> >>"),
        stream_obj("", [GROUP, b"\nBT /T0 9 Tf 200 270 Td (A) Tj /T1 9 Tf (A) Tj ET"].concat()),
        FONT.into(),
        type3(10, 11),
        type3(10, 12),
        stream_obj(&form("/Resources << /Font << /F1 5 0 R >> >>"), GROUP),
        stream_obj(&form("/Resources << /Font << /T1 7 0 R >> >>"), b"BT /T1 9 Tf 20 20 Td (B) Tj ET"),
        stream_obj("", b"1 0 d0 0 0 1 1 re f"),
        stream_obj("", b"1 0 d0 /Fm1 Do"),
        stream_obj("", b"1 0 d0 /Fm0 Do"),
    ]);
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET));
}

/// The leftover draws a form that another page lists and doesn't draw: that leaves with it.
#[test]
fn a_form_inside_the_leftover_leaves_other_pages_too() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page(5, "/Resources << /Font << /F1 9 0 R >> /XObject << /Fm0 7 0 R >> >>"),
        page(6, "/Resources << /XObject << /Fm5 8 0 R >> >>"),
        stream_obj("", GROUP),
        stream_obj("", b""),
        stream_obj(&form("/Resources << /XObject << /Fm1 8 0 R >> >>"), b"/Fm1 Do"),
        stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
        FONT.into(),
    ]);
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET), "the other page keeps the inner form");
}

/// Redacting the second page takes an image off it that the first page lists too, and leaves a form
/// over. A template without resources draws through the first page's: neither stays in the file for
/// it, even if it names the image, and the form it draws does.
#[test]
fn a_template_without_resources_keeps_nothing_that_was_removed() {
    for content in [b"/Fm1 Do".as_slice(), b"/Fm1 Do /Im0 Do"] {
        let mut doc = open(vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(More) 10 0 R] >> >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, "/Resources 7 0 R"),
            page(6, "/Resources 7 0 R"),
            stream_obj("", b""),
            stream_obj("", [GROUP, b"\nq 100 0 0 30 40 110 cm /Im0 Do Q"].concat()),
            b"<< /Font << /F1 9 0 R >> /XObject << /Fm0 8 0 R /Fm1 12 0 R /Im0 13 0 R >> >>".to_vec(),
            stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
            FONT.into(),
            b"<< /Type /Template /MediaBox [0 0 300 300] /Contents 11 0 R >>".to_vec(),
            stream_obj("", content),
            stream_obj(&form("/Resources << >>"), b"0 0 71 72 re f"),
            stream_obj(IMAGE, b"IMAGESECRET"),
        ]);
        redact_on(&mut doc, 1).unwrap();
        assert!(!saved_holds(&doc, b"IMAGESECRET"), "the removed image is still in the file");
        assert!(!saved_holds(&doc, SECRET), "the form left over is still in the file");
        assert!(saved_holds(&doc, b"0 0 71 72 re f"), "the template still draws its form");
    }
}

/// The glyph that draws the form with the word is there only because a form that nothing draws
/// shows it: the redacted page's leftover, one only the other page lists, or one whose drawn copy
/// lost that glyph to the redaction. No page shows the glyph, so the form leaves.
#[test]
fn a_form_whose_glyph_only_an_undrawn_form_shows_leaves() {
    for (what, draws, first, second) in [
        ("the leftover", "", "/Fm1 12 0 R", ""),
        ("a form the other page lists", "", "", "/Fm1 12 0 R"),
        ("a form redacted on the page", "/Fm1 Do", "/Fm1 12 0 R", "/Fm1 12 0 R"),
    ] {
        let mut doc = open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, &format!("/Resources << /Font << /F1 8 0 R >> /XObject << /Fm0 7 0 R {first} >> >>")),
            page(6, &format!("/Resources << /Font << /T0 9 0 R >> /XObject << /Fm0 7 0 R {second} >> >>")),
            stream_obj("", [GROUP, b"\n", draws.as_bytes()].concat()),
            stream_obj("", b"BT /T0 9 Tf 20 20 Td (A) Tj ET"),
            stream_obj(&form("/Resources << /Font << /F1 8 0 R >> >>"), GROUP),
            FONT.into(),
            type3(10, 11),
            stream_obj("", b"1 0 d0 0 0 1 1 re f"),
            stream_obj("", b"1 0 d0 /Fm0 Do"),
            stream_obj(&form("/Resources << /Font << /T0 9 0 R >> >>"), b"BT /T0 9 Tf 40 120 Td (B) Tj ET"),
        ]);
        redact(&mut doc).unwrap();
        assert!(!saved_holds(&doc, SECRET), "{what} keeps the glyph, and that the form");
    }
}

/// Two glyphs share the program that draws the image, one that the page shows and one that only a form
/// nothing draws does: the image is still drawn, so it stays.
#[test]
fn an_image_that_a_shown_glyph_draws_too_stays() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page(4, "/Resources << /Font << /F1 5 0 R /T0 6 0 R >> /XObject << /Im0 8 0 R /Fm1 9 0 R >> >>"),
        stream_obj("", [GROUP, b"\nBT /T0 9 Tf 200 270 Td (A) Tj ET"].concat()),
        FONT.into(),
        type3(7, 7),
        stream_obj("", b"1 0 d0 /Im0 Do"),
        stream_obj(IMAGE, b"DRAWNIMAGE!"),
        stream_obj(&form("/Resources << /Font << /T0 6 0 R >> >>"), b"BT /T0 9 Tf 20 20 Td (B) Tj ET"),
    ]);
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "the shown glyph still draws the image");
}

/// The redacted page leaves over a form that lists another, and an unshown glyph on the other page
/// draws that inner one, which holds the word: it leaves too.
#[test]
fn a_form_inside_the_leftover_that_an_unshown_glyph_draws_leaves() {
    let mut doc = open(vec![
        CATALOG.into(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page(5, "/Resources << /Font << /F1 9 0 R >> /XObject << /Outer 7 0 R >> >>"),
        page(6, "/Resources << /Font << /T0 10 0 R >> /XObject << /Inner 8 0 R >> >>"),
        stream_obj("", GROUP),
        stream_obj("", b"BT /T0 9 Tf 20 20 Td (A) Tj ET"),
        stream_obj(&form("/Resources << /XObject << /Inner 8 0 R >> >>"), b"/Inner Do"),
        stream_obj(&form("/Resources << /Font << /F1 9 0 R >> >>"), GROUP),
        FONT.into(),
        type3(11, 12),
        stream_obj("", b"1 0 d0 0 0 1 1 re f"),
        stream_obj("", b"1 0 d0 /Inner Do"),
    ]);
    redact(&mut doc).unwrap();
    assert!(!saved_holds(&doc, SECRET), "the other page keeps the inner form");
}

/// The page shows text in a Type 3 font, whose glyphs paint a shape and an image. The font has
/// resources of its own, and the group opened for editing shows text in it too, or it has none and
/// the page lists the image. The word leaves, and the glyphs and the image stay.
#[test]
fn a_group_opened_in_a_document_with_type3_text_is_redacted() {
    for (font, listed, grouped) in [("/Resources << /XObject << /Im0 11 0 R >> >>", "", "BT /T0 9 Tf 200 200 Td (AB) Tj ET"), ("", "/Im0 11 0 R", "")]
    {
        let font = String::from_utf8(type3(9, 10)).unwrap().replacen("<<", &format!("<< {font}"), 1);
        let mut doc = open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(5, &format!("/Resources << /Font << /T0 8 0 R >> /XObject << /Fm0 6 0 R {listed} >> >>")),
            page(12, &format!("/Resources << /Font << /T0 8 0 R >> /XObject << {listed} >> >>")),
            stream_obj("", b"BT /T0 9 Tf 200 270 Td (AB) Tj ET q /Fm0 Do Q"),
            stream_obj(&form("/Resources << /Font << /F1 7 0 R /T0 8 0 R >> >>"), [GROUP, b"\n", grouped.as_bytes()].concat()),
            FONT.into(),
            font.into_bytes(),
            stream_obj("", b"1 0 d0 0 0 0.71 0.72 re f"),
            stream_obj("", b"1 0 d0 /Im0 Do"),
            stream_obj(IMAGE, b"GLYPHIMAGE!"),
            stream_obj("", b"BT /T0 9 Tf 200 270 Td (AB) Tj ET"),
        ]);
        assert_eq!(prepare(&mut doc, 0).unwrap().expanded, 1);
        redact(&mut doc).unwrap();
        assert!(!saved_holds(&doc, SECRET), "the word is still in the form nothing draws");
        for kept in [b"KEEPTOP".as_slice(), b"0.71 0.72", b"GLYPHIMAGE!"] {
            assert!(saved_holds(&doc, kept), "{} is still shown", String::from_utf8_lossy(kept));
        }
    }
}

/// The page tree has a page that the model's list of pages stops short of: here its `/Kids` is a
/// reference to a reference, as short a cause as there is. It draws the image the redacted page
/// only lists, so Apply refuses rather than take that from it. A page listed twice refuses nothing.
#[test]
fn a_page_the_model_does_not_list_refuses_the_redaction() {
    let build = |kids: &str| {
        open(vec![
            CATALOG.into(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page(6, "/Resources << /Font << /F1 9 0 R >> /XObject << /Im0 10 0 R >> >>"),
            format!("<< /Type /Pages /Parent 2 0 R /Kids {kids} /Count 1 >>").into_bytes(),
            page(7, "/Resources << /XObject << /Im0 10 0 R >> >>"),
            stream_obj("", GROUP),
            stream_obj("", b"q 9 0 0 9 9 9 cm /Im0 Do Q"),
            b"12 0 R".to_vec(),
            FONT.into(),
            stream_obj(IMAGE, b"DRAWNIMAGE!"),
            b"null".to_vec(),
            b"[5 0 R]".to_vec(),
        ])
    };
    let mut doc = build("8 0 R");
    assert_eq!(pdfcraft_model::pages(&doc).len(), 1, "the model stops short of the second page");
    let refused = redact(&mut doc);
    assert!(matches!(refused, Err(RedactError::Refused(_))), "the page left out draws the image: {refused:?}");
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"));

    let mut doc = build("[5 0 R 5 0 R 3 0 R]");
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "the page listed twice draws the image");
}

/// Two pages: the first, with the mark, lists `/Im0` (object 10) and doesn't draw it. The second has
/// `second` in its resources and shows `content`. `/T1` is object 9, a font of the glyphs A, object
/// 11, and B, the program object 12 that draws `/Im0`. `more` are the objects from 13 on.
fn image_left_over(catalog: &str, second: &str, content: &[u8], more: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page(5, "/Resources << /Font << /F1 7 0 R >> /XObject << /Im0 10 0 R >> >>"),
        page(6, &format!("/Resources << {second} >>")),
        stream_obj("", GROUP),
        stream_obj("", content),
        FONT.into(),
        b"null".to_vec(),
        type3(11, 12),
        stream_obj(IMAGE, b"DRAWNIMAGE!"),
        stream_obj("", b"1 0 d0 0 0 1 1 re f"),
        stream_obj("", b"1 0 d0 /Im0 Do"),
    ];
    objs.extend(more);
    open(objs)
}

/// The other page draws the image through a glyph that its own text doesn't show: a form shows it,
/// which another glyph's program draws, or the soft mask of a shading pattern does. The image stays.
#[test]
fn an_image_drawn_through_a_glyph_inside_a_glyph_or_a_soft_mask_stays() {
    let outer = stream_obj(&form("/Resources 14 0 R"), b"BT /T1 9 Tf 20 20 Td (B) Tj ET");
    let resources = b"<< /Font << /T1 9 0 R >> /XObject << /Im0 10 0 R >> >>".to_vec();
    let mut doc = image_left_over(
        "",
        "/Font << /T2 15 0 R >> /XObject << /Outer 13 0 R >>",
        b"BT /T2 9 Tf 20 20 Td (A) Tj ET",
        vec![outer.clone(), resources.clone(), type3(16, 11), stream_obj("", b"1 0 d0 /Outer Do")],
    );
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "a glyph draws the form whose glyph draws the image");
    assert!(saved_holds(&doc, b"/Im0 Do"), "the inner glyph is still there");

    let pattern =
        "/PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 9 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >>";
    let mask = "/ExtGState << /SMask << /S /Luminosity /G 15 0 R >> >>";
    let mut doc = image_left_over(
        "",
        &format!("/Pattern << /P0 << {pattern} {mask} >> >> /XObject << /Outer 13 0 R >>"),
        b"/Pattern cs /P0 scn 200 200 50 50 re f",
        vec![outer.clone(), resources, outer],
    );
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "the pattern's soft mask shows the glyph that draws the image");
}

/// A page template shows the glyph that draws the image. A form that the other page only lists
/// shows it too, so the font keeps it, and the image stays for the template.
#[test]
fn an_image_that_a_page_templates_glyph_draws_stays() {
    let mut doc = image_left_over(
        "/Names << /Templates << /Names [(More) 14 0 R] >> >>",
        "/XObject << /Fm1 13 0 R >>",
        b"",
        vec![
            stream_obj(&form("/Resources << /Font << /T1 9 0 R >> >>"), b"BT /T1 9 Tf 20 20 Td (B) Tj ET"),
            b"<< /Type /Template /MediaBox [0 0 300 300] /Contents 15 0 R /Resources << /Font << /T1 9 0 R >> /XObject 16 0 R >> >>".to_vec(),
            stream_obj("", b"BT /T1 9 Tf 20 20 Td (B) Tj ET"),
            b"<< /Im0 10 0 R >>".to_vec(),
        ],
    );
    redact(&mut doc).unwrap();
    assert!(saved_holds(&doc, b"/Im0 Do"), "the font keeps the glyph");
    assert!(saved_holds(&doc, b"DRAWNIMAGE!"), "the template's glyph draws the image");
}
