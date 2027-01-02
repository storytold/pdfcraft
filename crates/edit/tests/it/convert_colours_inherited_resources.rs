//! Convert colours: a Form XObject that omits `/Resources` (or sets it to `null`) inherits
//! its enclosing page's or parent Form XObject's `/ColorSpace` resources (ISO 32000-1 §7.8.3,
//! §8.10.2 Table 95), while a Form XObject with its own `/Resources` uses its own definitions.

use pdfcraft_cos::{Document, ObjRef, Object, Stream};
use pdfcraft_edit::{ColourTarget, ConvertColours, convert_colours};
use std::sync::Arc;

/// A document of `objs` (object k is `k + 1 0 obj`; object 1 is the catalog). A `>>stream:`
/// entry is written as a stream holding the text after the colon, with its `/Length`.
fn pdf(objs: &[&str]) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        let body = match o.split_once(">>stream:") {
            Some((dict, data)) => format!("{dict} /Length {} >>\nstream\n{data}\nendstream", data.len()),
            None => (*o).to_string(),
        };
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn flat(b: &[u8]) -> String {
    String::from_utf8_lossy(b).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn stream_text(doc: &Document, r: ObjRef) -> String {
    match &*doc.get(r) {
        Object::Stream(s) => flat(&s.decoded().unwrap()),
        _ => panic!("not a stream"),
    }
}

fn form_of(doc: &Document, page: usize, name: &[u8]) -> ObjRef {
    let p = pdfcraft_model::pages(doc).swap_remove(page);
    let res = doc.resolve(p.dict.get(b"Resources").unwrap());
    let xo = doc.resolve(res.as_dict().unwrap().get(b"XObject").unwrap());
    xo.as_dict().unwrap().get(name).and_then(Object::as_ref).unwrap()
}

fn no_images(_: &Document, _: &Stream, _: ColourTarget) -> Option<Stream> {
    None
}

/// A Form XObject without `/Resources` (or with `/Resources null`) resolves named colour spaces
/// from its parent page's `/Resources /ColorSpace` dictionary.
#[test]
fn form_without_resources_inherits_page_color_space() {
    let tint = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 0 0] /N 1 >>";
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
         /Resources << /ColorSpace << /CS1 [/CalRGB << /WhitePoint [0.9505 1 1.089] >>] \
         /Spot [/Separation /Red /DeviceRGB {tint}] >> \
         /XObject << /Fm1 5 0 R /FmNull 6 0 R >> >> >>"
    );
    let mut doc = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &page,
        "<< >>stream:/Fm1 Do /FmNull Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 1 0 0 scn 0 0 10 10 re f",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources null >>stream:/Spot cs 1 scn 0 0 10 10 re f",
    ]);

    let done = convert_colours(&mut doc, &[0], &ConvertColours::default(), &mut no_images).unwrap();
    assert_eq!(done.colours, 4);

    let fm1 = stream_text(&doc, ObjRef { num: 5, generation: 0 });
    assert!(fm1.contains("0.299 g 0 0 10 10 re f"), "CalRGB red should convert to 0.299 g: {fm1}");
    assert!(!fm1.contains("1 g"), "must not fall back to DeviceGray white: {fm1}");

    let fm_null = stream_text(&doc, ObjRef { num: 6, generation: 0 });
    assert!(fm_null.contains("0.299 g 0 0 10 10 re f"), "Separation red should convert to 0.299 g: {fm_null}");
    assert!(!fm_null.contains("1 g"), "must not fall back to DeviceGray white: {fm_null}");
}

/// Nested Form XObjects without `/Resources` inherit `/ColorSpace` from their enclosing Form
/// XObject or from the page (including page-tree-inherited `/Resources`).
#[test]
fn nested_form_without_resources_inherits_enclosing_color_space() {
    // Page -> Outer (defines /CS1 = /DeviceRGB and /XObject /Inner) -> Inner (no /Resources).
    let mut doc = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Outer 5 0 R >> >> >>",
        "<< >>stream:/Outer Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /ColorSpace << /CS1 /DeviceRGB >> /XObject << /Inner 6 0 R >> >> >>stream:/Inner Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 0 1 0 scn 0 0 5 5 re f",
    ]);

    convert_colours(&mut doc, &[0], &ConvertColours::default(), &mut no_images).unwrap();
    let inner = stream_text(&doc, ObjRef { num: 6, generation: 0 });
    assert!(inner.contains("0.587 g 0 0 5 5 re f"), "inner form should inherit outer form's /CS1: {inner}");

    // Page inherits /Resources from /Pages -> Outer (no /Resources, draws /Inner) -> Inner (no /Resources).
    let mut inherited_page = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] /Resources << /ColorSpace << /CS1 /DeviceRGB >> /XObject << /Outer 5 0 R /Inner 6 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>",
        "<< >>stream:/Outer Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/Inner Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 0 0 1 scn 0 0 5 5 re f",
    ]);

    convert_colours(&mut inherited_page, &[0], &ConvertColours::default(), &mut no_images).unwrap();
    let inner_blue = stream_text(&inherited_page, ObjRef { num: 6, generation: 0 });
    assert!(inner_blue.contains("0.114 g 0 0 5 5 re f"), "inner form should inherit page-tree /CS1: {inner_blue}");
}

/// A Form XObject with its own `/Resources` uses its own `/ColorSpace` entry rather than the
/// parent page's entry of the same name.
#[test]
fn form_with_own_resources_shadows_parent_color_space() {
    let mut doc = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /ColorSpace << /CS1 /DeviceCMYK >> /XObject << /Fm 5 0 R >> >> >>",
        "<< >>stream:/Fm Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /ColorSpace << /CS1 /DeviceRGB >> >> >>stream:/CS1 cs 1 0 0 scn 0 0 10 10 re f",
    ]);

    convert_colours(&mut doc, &[0], &ConvertColours::default(), &mut no_images).unwrap();
    let fm = stream_text(&doc, ObjRef { num: 5, generation: 0 });
    // DeviceRGB (1, 0, 0) -> 0.299 g; DeviceCMYK (1, 0, 0, 0) would be cyan -> 0.701 g.
    assert!(fm.contains("0.299 g 0 0 10 10 re f"), "form's own /CS1 must shadow parent's: {fm}");
    assert!(!fm.contains("0.701 g"), "parent's /DeviceCMYK must not override form's /DeviceRGB: {fm}");
}

/// A self-referencing Form XObject without `/Resources` terminates cleanly and converts using
/// the inherited `/ColorSpace`.
#[test]
fn self_referencing_form_without_resources_terminates() {
    let mut doc = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /ColorSpace << /CS1 /DeviceRGB >> /XObject << /Fm 5 0 R >> >> >>",
        "<< >>stream:/Fm Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 1 0 0 scn 0 0 10 10 re f /Fm Do",
    ]);

    let done = convert_colours(&mut doc, &[0], &ConvertColours::default(), &mut no_images).unwrap();
    assert_eq!(done.colours, 2);
    let fm = stream_text(&doc, ObjRef { num: 5, generation: 0 });
    assert!(fm.contains("0.299 g 0 0 10 10 re f /Fm Do"), "{fm}");
}

/// A Form XObject without `/Resources` shared across two pages that define `/CS1` differently
/// is converted independently for each page's inherited `/ColorSpace` (and left untouched for
/// unconverted pages).
#[test]
fn shared_form_without_resources_converts_per_page_color_space() {
    let shared_doc = || {
        pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 100 100] >>",
            "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /ColorSpace << /CS1 /DeviceRGB >> /XObject << /Fm 6 0 R >> >> >>",
            "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /ColorSpace << /CS1 /DeviceCMYK >> /XObject << /Fm 6 0 R >> >> >>",
            "<< >>stream:/Fm Do",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 1 0 0 scn 0 0 10 10 re f",
        ])
    };

    // Converting both pages gives each page its own converted form.
    let mut both = shared_doc();
    convert_colours(&mut both, &[0, 1], &ConvertColours::default(), &mut no_images).unwrap();
    let p0 = form_of(&both, 0, b"Fm");
    let p1 = form_of(&both, 1, b"Fm");
    assert_ne!(p0, p1, "pages with different inherited /ColorSpace must not share one rewritten form");
    assert!(stream_text(&both, p0).contains("0.299 g 0 0 10 10 re f"), "{}", stream_text(&both, p0));
    assert!(stream_text(&both, p1).contains("0.701 g 0 0 10 10 re f"), "{}", stream_text(&both, p1));

    // Converting only page 0 leaves page 1's shared form untouched.
    let mut first_only = shared_doc();
    convert_colours(&mut first_only, &[0], &ConvertColours::default(), &mut no_images).unwrap();
    let kept = form_of(&first_only, 1, b"Fm");
    let copy = form_of(&first_only, 0, b"Fm");
    assert_ne!(copy, kept);
    assert_eq!(stream_text(&first_only, kept), "/CS1 cs 1 0 0 scn 0 0 10 10 re f");
    assert!(stream_text(&first_only, copy).contains("0.299 g 0 0 10 10 re f"), "{}", stream_text(&first_only, copy));

    // When one page leaves the form unchanged (/Separation /None) and the other rewrites it,
    // both page orders keep the unchanged page's original stream and convert the other.
    let tint = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 1] /N 1 >>";
    let none_page = format!(
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R \
         /Resources << /ColorSpace << /CS1 [/Separation /None /DeviceCMYK {tint}] >> /XObject << /Fm 6 0 R >> >> >>"
    );
    let mixed_doc = || {
        pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 100 100] >>",
            &none_page,
            "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /ColorSpace << /CS1 /DeviceRGB >> /XObject << /Fm 6 0 R >> >> >>",
            "<< >>stream:/Fm Do",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 1 scn 0 0 10 10 re f",
        ])
    };
    for order in [[0, 1], [1, 0]] {
        let mut doc = mixed_doc();
        convert_colours(&mut doc, &order, &ConvertColours::default(), &mut no_images).unwrap();
        let kept_none = form_of(&doc, 0, b"Fm");
        let conv_rgb = form_of(&doc, 1, b"Fm");
        assert_ne!(kept_none, conv_rgb, "order {order:?}");
        assert_eq!(stream_text(&doc, kept_none), "/CS1 cs 1 scn 0 0 10 10 re f", "order {order:?}");
        assert!(stream_text(&doc, conv_rgb).contains("0.299 g 0 0 10 10 re f"), "order {order:?}: {}", stream_text(&doc, conv_rgb));
    }
}

/// Shared resource-less Form XObjects whose rewritten bytes are identical across pages with
/// differing `/ColorSpace` dictionaries (extra unused entries, different key order, or absent vs
/// present) reuse a single converted object and count `Converted.colours` once.
#[test]
fn shared_form_without_resources_reuses_identical_conversion_across_color_space_dicts() {
    let mut doc = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 100 100] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /XObject << /Fm 7 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /ColorSpace << /Unused /DeviceRGB >> /XObject << /Fm 7 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /ColorSpace << /Other /DeviceCMYK /Unused /DeviceRGB >> /XObject << /Fm 7 0 R >> >> >>",
        "<< >>stream:/Fm Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:1 0 0 rg 0 0 10 10 re f",
    ]);
    let done = convert_colours(&mut doc, &[0, 1, 2], &ConvertColours::default(), &mut no_images).unwrap();
    let p0 = form_of(&doc, 0, b"Fm");
    let p1 = form_of(&doc, 1, b"Fm");
    let p2 = form_of(&doc, 2, b"Fm");
    assert_eq!(p0, p1, "pages with unused /ColorSpace differences share one converted form");
    assert_eq!(p1, p2, "third page also reuses the single converted form");
    assert_eq!(done.colours, 1, "shared form's colour operator is counted once");
    assert!(stream_text(&doc, p0).contains("0.299 g 0 0 10 10 re f"), "{}", stream_text(&doc, p0));

    // When page 0 rewrites the form in place via /CS1 and pages 1 and 2 both leave it unchanged
    // under different /ColorSpace dictionaries, pages 1 and 2 share one copy of the original.
    let tint = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 1] /N 1 >>";
    let unchanged_p1 = format!(
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R \
         /Resources << /ColorSpace << /CS1 [/Separation /None /DeviceCMYK {tint}] >> /XObject << /Fm 7 0 R >> >> >>"
    );
    let unchanged_p2 = format!(
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R \
         /Resources << /ColorSpace << /Extra /DeviceRGB /CS1 [/Separation /None /DeviceCMYK {tint}] >> /XObject << /Fm 7 0 R >> >> >>"
    );
    let mut unchanged = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 100 100] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /ColorSpace << /CS1 /DeviceRGB >> /XObject << /Fm 7 0 R >> >> >>",
        &unchanged_p1,
        &unchanged_p2,
        "<< >>stream:/Fm Do",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>stream:/CS1 cs 1 scn 0 0 10 10 re f",
    ]);
    convert_colours(&mut unchanged, &[0, 1, 2], &ConvertColours::default(), &mut no_images).unwrap();
    let c0 = form_of(&unchanged, 0, b"Fm");
    let u1 = form_of(&unchanged, 1, b"Fm");
    let u2 = form_of(&unchanged, 2, b"Fm");
    assert_ne!(c0, u1);
    assert_eq!(u1, u2, "unchanged pages reuse one single copy of the original stream");
}
