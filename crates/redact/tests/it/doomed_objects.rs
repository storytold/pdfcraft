//! An image or form that a redaction clears, rewrites or drops leaves the saved file whatever else
//! names it, unless a page still draws it (#9795).

use std::sync::Arc;

use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style, add_annotation, rect_quad};
use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_redact::sanitize::{Hidden, remove_hidden};
use pdfcraft_redact::{RedactError, apply};
use pdfcraft_testkit::{Pdf, stream_obj};

/// The form page 1 draws: `SECRETFORM` under the mark, `KEEPFORM` outside it.
const FORM: u32 = 8;
/// The image page 1 draws, whose samples spell `PIXSECRET`.
const IMAGE: u32 = 9;
const PAGE_ONE: &[u8] = b"q /Fm Do Q q 100 0 0 100 0 0 cm /Im Do Q";
/// Over `SECRETFORM` and the left half of the image, which is then cleared.
const PARTLY: [[f64; 4]; 2] = [[90.0, 190.0, 200.0, 215.0], [0.0, 0.0, 50.0, 100.0]];
/// Over `SECRETFORM` and all of the image, which is then dropped.
const WHOLLY: [[f64; 4]; 2] = [[90.0, 190.0, 200.0, 215.0], [0.0, 0.0, 100.0, 100.0]];
const DRAWS_BOTH: &str = "/XObject << /Fm 8 0 R /Im 9 0 R >>";

/// Names given to the form and the image beside page 1's resources, in one file.
#[derive(Default)]
struct Named<'a> {
    catalog: &'a str,
    page_one: &'a str,
    /// Page 2's resources, keys and content: it isn't marked.
    resources_two: &'a str,
    page_two: &'a str,
    content_two: &'a [u8],
    /// Keys of the image's dictionary.
    image: &'a str,
    /// Objects 10 onwards.
    extra: Vec<Vec<u8>>,
}

impl Named<'_> {
    fn open(self) -> Document {
        let Self { catalog, page_one, resources_two, page_two, content_two, image, extra } = self;
        let page = "/Type /Page /Parent 2 0 R /MediaBox [0 0 300 300]";
        let mut objs = vec![
            format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            format!("<< {page} /Contents 5 0 R /Resources << {DRAWS_BOTH} >> {page_one} >>").into_bytes(),
            format!("<< {page} /Contents 6 0 R /Resources << {resources_two} >> {page_two} >>").into_bytes(),
            stream_obj("", PAGE_ONE),
            stream_obj("", content_two),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            stream_obj(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 7 0 R >> >>",
                b"BT /F1 10 Tf 100 200 Td (SECRETFORM) Tj ET BT /F1 10 Tf 100 250 Td (KEEPFORM) Tj ET",
            ),
            stream_obj(
                &format!("/Type /XObject /Subtype /Image /Width 8 /Height 9 /ColorSpace /DeviceGray /BitsPerComponent 8 {image}"),
                b"PIXSECRET".repeat(8),
            ),
        ];
        objs.extend(extra);
        Document::open(Arc::new(Pdf::new().objs(objs).build())).unwrap()
    }
}

fn mark(doc: &mut Document, areas: &[[f64; 4]]) {
    let shape = Shape::Redact { quads: areas.iter().map(|a| rect_quad(*a)).collect(), overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    add_annotation(doc, &NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Synthetic test".into() }, &Meta::default())
        .unwrap();
}

fn reopened(doc: &Document) -> Document {
    Document::open(Arc::new(write_full(doc, &SaveOptions::default()).unwrap())).unwrap()
}

/// Whether a full save of `doc` holds `text` in the file's bytes or a decoded stream.
fn holds(doc: &Document, text: &str) -> bool {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let found = |data: &[u8]| data.windows(text.len()).any(|w| w == text.as_bytes());
    let saved = Document::open(Arc::new(bytes.clone())).unwrap();
    found(&bytes) || saved.scan_objects().into_iter().any(|(_, o)| matches!(&*o, Object::Stream(s) if s.decoded().is_ok_and(|d| found(&d))))
}

/// `doc`'s value at `path`, from the catalog: a key of a dictionary or a place in an array.
fn at(doc: &Document, path: &[&str]) -> Object {
    path.iter().fold(Object::Ref(doc.root().unwrap()), |o, step| match &*doc.resolve(&o) {
        Object::Array(items) => items[step.parse::<usize>().unwrap()].clone(),
        o => o.as_dict().and_then(|d| d.get(step.as_bytes()).cloned()).unwrap_or(Object::Null),
    })
}

fn subtype(doc: &Document, path: &[&str]) -> Option<Vec<u8>> {
    doc.resolve(&at(doc, path)).as_dict().and_then(|d| d.name(b"Subtype").map(<[u8]>::to_vec))
}

/// Both originals must be gone, and `KEEPFORM` still there.
fn assert_gone(case: &str, doc: &Document) {
    for secret in ["SECRETFORM", "PIXSECRET"] {
        assert!(!holds(doc, secret), "{case}: {secret} is still in the saved file");
    }
    assert!(holds(doc, "KEEPFORM"), "{case}: the text outside the mark is gone");
}

#[test]
fn an_original_named_outside_the_page_resources_leaves_the_saved_file() {
    type Case = (&'static str, fn() -> Document);
    let cases: [Case; 9] = [
        ("a private catalog key", || Named { catalog: "/VPriv << /F 8 0 R /I 9 0 R >>", ..Named::default() }.open()),
        ("page /PieceInfo", || {
            let info = "/PieceInfo << /PCApp << /LastModified (D:20260101) /Private << /F 8 0 R /I 9 0 R >> >> >>";
            Named { page_one: info, ..Named::default() }.open()
        }),
        ("an indirect holder", || {
            let extra = vec![b"<< /F 8 0 R /I 9 0 R >>".to_vec()];
            Named { catalog: "/VPriv 10 0 R", extra, ..Named::default() }.open()
        }),
        ("nested arrays", || Named { catalog: "/VPriv [1 [[8 0 R] [2 [9 0 R]]] << /A [9 0 R 8 0 R] >>]", ..Named::default() }.open()),
        ("objects that are only references", || {
            let extra = vec![b"8 0 R".to_vec(), b"9 0 R".to_vec()];
            Named { catalog: "/VPriv [10 0 R 11 0 R]", extra, ..Named::default() }.open()
        }),
        ("a stream's dictionary", || {
            let extra = vec![stream_obj("/F 8 0 R /I 9 0 R", b"private")];
            Named { catalog: "/VPriv 10 0 R", extra, ..Named::default() }.open()
        }),
        ("resources outside the page tree", || {
            Named { catalog: "/VPriv << /Resources << /XObject << /Fm 8 0 R /Im 9 0 R >> >> >>", ..Named::default() }.open()
        }),
        ("an unmarked page that lists them without drawing them", || {
            Named { catalog: "/VPriv [8 0 R 9 0 R]", resources_two: DRAWS_BOTH, ..Named::default() }.open()
        }),
        ("a form an unmarked page lists without drawing it", || {
            let extra = vec![stream_obj(&format!("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << {DRAWS_BOTH} >>"), PAGE_ONE)];
            Named { resources_two: "/XObject << /Outer 10 0 R >>", extra, ..Named::default() }.open()
        }),
    ];
    for (case, open) in cases {
        for (how, areas) in [("cleared", PARTLY), ("dropped", WHOLLY)] {
            let mut doc = open();
            mark(&mut doc, &areas);
            let report = apply(&mut doc, None).unwrap();
            assert_eq!((report.forms_rewritten, report.images_cleared + report.images_removed), (1, 1), "{case}, {how}: what was redacted");
            assert_gone(&format!("{case}, image {how}"), &doc);
            assert_gone(&format!("{case}, image {how}, saved twice"), &reopened(&doc));
        }
    }
}

/// Private data keeps its shape: what named an original names its redacted copy, or nothing when it
/// has none, and what has nothing to do with the redaction stays.
#[test]
fn private_data_that_names_an_original_names_its_redacted_copy_and_the_rest_stays() {
    let open = || {
        let catalog = "/VPriv << /F 8 0 R /I 9 0 R /List [1 9 0 R 3] /Note (UNRELATED) /Own 10 0 R >>";
        let image = "/Type /XObject /Subtype /Image /Width 9 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
        Named { catalog, extra: vec![stream_obj(image, b"OWNPIXELS")], ..Named::default() }.open()
    };
    for (areas, image) in [(PARTLY, Some(&b"Image"[..])), (WHOLLY, None)] {
        let mut doc = open();
        mark(&mut doc, &areas);
        apply(&mut doc, None).unwrap();
        assert_gone("private data", &doc);
        let saved = reopened(&doc);
        assert_eq!(subtype(&saved, &["VPriv", "F"]).as_deref(), Some(&b"Form"[..]), "the form's redacted copy");
        assert_eq!(subtype(&saved, &["VPriv", "I"]).as_deref(), image, "the image's redacted copy, if it has one");
        assert_eq!(subtype(&saved, &["VPriv", "List", "1"]).as_deref(), image, "the same in an array");
        assert_eq!(at(&saved, &["VPriv", "List", "2"]).as_int(), Some(3), "the array keeps its places");
        assert_eq!(at(&saved, &["VPriv", "Note"]).as_string().map(|s| s.to_text()).as_deref(), Some("UNRELATED"));
        assert!(holds(&saved, "OWNPIXELS"), "an image that wasn't redacted left the file");
    }
}

/// An unmarked page that draws the originals keeps them as they were, however it draws them, and
/// with them every other reference to them.
#[test]
fn an_original_an_unmarked_page_draws_stays_as_it_was() {
    type Case = (&'static str, fn() -> Document);
    const PRIVATE: &str = "/VPriv << /F 8 0 R /I 9 0 R >>";
    let cases: [Case; 5] = [
        ("in its content", || Named { catalog: PRIVATE, resources_two: DRAWS_BOTH, content_two: PAGE_ONE, ..Named::default() }.open()),
        ("through a form", || {
            let extra = vec![stream_obj(&format!("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << {DRAWS_BOTH} >>"), PAGE_ONE)];
            Named { catalog: PRIVATE, resources_two: "/XObject << /Outer 10 0 R >>", content_two: b"/Outer Do", extra, ..Named::default() }.open()
        }),
        ("in an annotation's appearance", || {
            let extra = vec![
                b"<< /Type /Annot /Subtype /Stamp /Rect [0 0 300 300] /AP << /N 11 0 R >> >>".to_vec(),
                stream_obj(&format!("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << {DRAWS_BOTH} >>"), PAGE_ONE),
            ];
            Named { catalog: PRIVATE, page_two: "/Annots [10 0 R]", extra, ..Named::default() }.open()
        }),
        ("as another image's soft mask", || {
            let image = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 9 0 R";
            let resources_two = "/XObject << /Fm 8 0 R /Other 10 0 R >>";
            Named { catalog: PRIVATE, resources_two, content_two: b"/Fm Do /Other Do", extra: vec![stream_obj(image, b"x")], ..Named::default() }
                .open()
        }),
        // What can't be read there says nothing against what is seen to be drawn.
        ("in content with bytes that can't be read", || {
            Named { catalog: PRIVATE, resources_two: DRAWS_BOTH, content_two: b"/Fm Do ) /Im Do", ..Named::default() }.open()
        }),
    ];
    for (case, open) in cases {
        for areas in [PARTLY, WHOLLY] {
            let mut doc = open();
            let page_two = pdfcraft_model::pages(&doc)[1].obj;
            let before = [page_two, ObjRef::new(FORM, 0), ObjRef::new(IMAGE, 0)].map(|r| doc.get(r));
            mark(&mut doc, &areas);
            apply(&mut doc, None).unwrap();
            let after = [page_two, ObjRef::new(FORM, 0), ObjRef::new(IMAGE, 0)].map(|r| doc.get(r));
            assert!(before == after, "{case}: the unmarked page or what it draws changed");
            assert!(holds(&doc, "SECRETFORM") && holds(&doc, "PIXSECRET"), "{case}: the saved file lost what the unmarked page draws");
            assert_eq!(at(&doc, &["VPriv", "I"]).as_ref(), Some(ObjRef::new(IMAGE, 0)), "{case}: the private key changed");
        }
    }
}

/// Whether an unmarked page shows the image can't be told: Apply refuses and changes nothing.
#[test]
fn an_original_a_page_may_or_may_not_draw_refuses_the_redaction() {
    let cell = "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 /YStep 100 /Resources << /XObject << /Im 9 0 R >> >>";
    for (case, mut doc) in [
        (
            "a tiling pattern that is selected",
            Named {
                resources_two: "/Pattern << /P 10 0 R >>",
                content_two: b"/Pattern cs /P scn 0 0 300 300 re f",
                extra: vec![stream_obj(cell, b"/Im Do")],
                ..Named::default()
            }
            .open(),
        ),
        (
            "content that can't all be read, with a private key",
            Named { catalog: "/VPriv << /XObject << /I 9 0 R >> >>", content_two: b"0 0 5 5 re f )", ..Named::default() }.open(),
        ),
    ] {
        mark(&mut doc, &PARTLY);
        let before = write_full(&doc, &SaveOptions::default()).unwrap();
        let out = apply(&mut doc, None);
        assert!(matches!(out, Err(RedactError::Refused(_))), "{case}: {out:?}");
        assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "{case}: a refused redaction changes nothing");
    }
}

/// A redacted image takes along what masks it, which holds its shapes (the text of a scan,
/// say), and its alternates, unless a page draws an image that uses them.
#[test]
fn the_images_a_redacted_image_was_shown_with_leave_with_it() {
    let gray = |keys: &str, bytes: &[u8]| {
        let size = format!("/Width {} /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", bytes.len());
        stream_obj(&format!("/Type /XObject /Subtype /Image {size} {keys}"), bytes)
    };
    for keys in ["/SMask 10 0 R", "/Mask 10 0 R", "/Alternates [<< /Image 10 0 R /DefaultForPrinting true >>]"] {
        for (content_two, areas, stays) in
            [(&b""[..], WHOLLY, false), (b"", PARTLY, false), (b"/Other Do", WHOLLY, true), (b"/Other Do", PARTLY, true)]
        {
            let resources_two = "/XObject << /Other 11 0 R >>";
            let extra = vec![gray("", b"PARTSECRET"), gray(keys, b"x")];
            let mut doc = Named { catalog: "/VPriv [10 0 R]", image: keys, resources_two, content_two, extra, ..Named::default() }.open();
            mark(&mut doc, &areas);
            apply(&mut doc, None).unwrap();
            assert_gone(keys, &doc);
            assert_eq!(holds(&doc, "PARTSECRET"), stays, "{keys}, whether it stays");
        }
    }
}

/// A figure tagged through an object reference (`/OBJR`) names the redacted copy of a form, and
/// loses its reference to an image that was dropped, as it does for a removed comment.
#[test]
fn a_figure_that_tags_an_original_doesnt_keep_it() {
    let mut doc = Named {
        catalog: "/StructTreeRoot 10 0 R",
        extra: vec![
            b"<< /Type /StructTreeRoot /K [11 0 R 12 0 R] >>".to_vec(),
            b"<< /Type /StructElem /S /Figure /P 10 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 8 0 R >> >>".to_vec(),
            b"<< /Type /StructElem /S /Figure /P 10 0 R /Pg 3 0 R /Alt (ALTSECRET) /K [<< /Type /OBJR /Obj 9 0 R >>] >>".to_vec(),
        ],
        ..Named::default()
    }
    .open();
    mark(&mut doc, &WHOLLY);
    apply(&mut doc, None).unwrap();
    assert_gone("a tagged figure", &doc);
    let saved = reopened(&doc);
    assert_eq!(subtype(&saved, &["StructTreeRoot", "K", "0", "K", "Obj"]).as_deref(), Some(&b"Form"[..]), "the form's figure");
    let kids = at(&saved, &["StructTreeRoot", "K", "1", "K"]);
    assert!(saved.resolve(&kids).as_array().is_none_or(Vec::is_empty), "the dropped image's figure keeps an empty reference: {kids:?}");
    assert!(!holds(&saved, "ALTSECRET"), "the dropped image's figure keeps its description");
}

/// Remove Hidden Information rewrites a form with hidden text the same way.
#[test]
fn a_form_with_hidden_text_named_elsewhere_leaves_the_saved_file() {
    let hidden = stream_obj(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /Font << /F1 7 0 R >> >>",
        b"BT /F1 10 Tf 3 Tr 100 200 Td (HIDDENWORDS) Tj ET 0 0 5 5 re f",
    );
    let mut doc = Named {
        catalog: "/VPriv [10 0 R]",
        resources_two: "/XObject << /H 10 0 R >>",
        content_two: b"/H Do",
        extra: vec![hidden],
        ..Named::default()
    }
    .open();
    remove_hidden(&mut doc, &[Hidden::HiddenText]).unwrap();
    assert!(!holds(&doc, "HIDDENWORDS"), "the hidden text is still in the saved file");
    assert_eq!(subtype(&reopened(&doc), &["VPriv", "0"]).as_deref(), Some(&b"Form"[..]), "the private key names the cleaned form");
}

/// A form in a hidden layer is dropped. A marked-content reference into it goes whole: left without
/// its `/Stm`, it would name the page's own content.
#[test]
fn a_tag_into_a_dropped_form_doesnt_become_one_of_the_page() {
    let mut doc = Named {
        catalog: "/VPriv [10 0 R] /OCProperties << /OCGs [11 0 R] /D << /OFF [11 0 R] >> >> /StructTreeRoot 12 0 R",
        resources_two: "/XObject << /H 10 0 R >>",
        content_two: b"/P << /MCID 0 >> BDC 0 0 5 5 re f EMC /H Do",
        extra: vec![
            stream_obj(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /OC 11 0 R /Resources << /Font << /F1 7 0 R >> >>",
                b"/P << /MCID 0 >> BDC BT /F1 10 Tf 100 200 Td (LAYERWORDS) Tj ET EMC",
            ),
            b"<< /Type /OCG /Name (Layer) >>".to_vec(),
            b"<< /Type /StructTreeRoot /K 13 0 R >>".to_vec(),
            b"<< /Type /StructElem /S /P /P 12 0 R /Pg 4 0 R /K [<< /Type /MCR /Pg 4 0 R /Stm 10 0 R /MCID 0 >>] >>".to_vec(),
        ],
        ..Named::default()
    }
    .open();
    remove_hidden(&mut doc, &[Hidden::HiddenLayers]).unwrap();
    assert!(!holds(&doc, "LAYERWORDS"), "the hidden layer's text is still in the saved file");
    assert_eq!(at(&reopened(&doc), &["StructTreeRoot", "K", "K", "0"]), Object::Null, "the reference into the form");
}
