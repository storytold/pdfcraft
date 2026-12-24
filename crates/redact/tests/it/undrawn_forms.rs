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
    let shape = Shape::Redact { quads: vec![rect_quad(AREA)], overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    add_annotation(doc, &NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Synthetic test".into() }, &Meta::default())
        .unwrap();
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
        stream_obj("/Type /XObject /Subtype /Image /Width 11 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"IMAGESECRET"),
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
