//! Text and marks added to a page keep the fonts the page already draws with: a page that uses
//! the resource name `PCHelv` for a font of its own keeps that font, and what is added draws with
//! a free name that maps to the face it means.

use std::sync::Arc;

use pdfcraft_cos::{Document, Object};
use pdfcraft_edit::{
    Background, Context, HeaderFooter, MarkKind, MarkSource, Watermark, add_background, add_header_footer, add_watermark, remove_marks, stamp,
    stamp_redaction,
};

const PAGE_TEXT: &str = "BT /PCHelv 12 Tf 72 700 Td (Own) Tj ET";

/// Where the page's `/Font` dictionary lives.
#[derive(Clone, Copy, PartialEq)]
enum Fonts {
    /// In the page's own resources.
    Direct,
    /// In the resources of the page tree node above it.
    Inherited,
}

/// One page, drawing with `/PCHelv`, which the page maps to `own` (a font body). Object 9 is a
/// form XObject a picture watermark can use.
fn page_with_own_font(own: &str, fonts: Fonts) -> Document {
    let font_resources = "/Font << /PCHelv 8 0 R >>";
    let (tree, page) = match fonts {
        Fonts::Direct => (String::new(), format!("/Resources << {font_resources} >>")),
        Fonts::Inherited => (format!("/Resources << {font_resources} >>"), String::new()),
    };
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        format!("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] {tree} >>"),
        format!("<< /Type /Page /Parent 2 0 R /Contents 7 0 R {page} >>"),
        "<< >>".into(),
        "<< >>".into(),
        "<< >>".into(),
        format!("<< /Length {} >>\nstream\n{PAGE_TEXT}\nendstream", PAGE_TEXT.len()),
        own.into(),
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\nstream\n\nendstream".into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

const THEIRS: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>";

/// The font dictionary the page's resources map `name` to.
fn base_font(doc: &Document, name: &str) -> Option<String> {
    let page = pdfcraft_model::pages(doc).first().cloned()?;
    let res = doc.resolve(page.dict.get(b"Resources")?);
    let fonts = doc.resolve(res.as_dict()?.get(b"Font")?);
    let font = doc.resolve(fonts.as_dict()?.get(name.as_bytes())?);
    Some(String::from_utf8_lossy(font.as_dict()?.name(b"BaseFont")?).into_owned())
}

fn font_names(doc: &Document) -> Vec<String> {
    let Some(page) = pdfcraft_model::pages(doc).first().cloned() else { return Vec::new() };
    let res = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let fonts = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    fonts.iter().map(|(k, _)| String::from_utf8_lossy(k).into_owned()).collect()
}

/// The page's content streams, in order.
fn streams(doc: &Document) -> Vec<String> {
    let page = pdfcraft_model::pages(doc).first().cloned().unwrap();
    let list = match page.dict.get(b"Contents").map(|c| doc.resolve(c)).as_deref() {
        Some(Object::Array(a)) => a.clone(),
        _ => vec![page.dict.get(b"Contents").cloned().unwrap()],
    };
    list.iter()
        .map(|o| match &*doc.resolve(o) {
            Object::Stream(s) => String::from_utf8_lossy(&s.decoded().unwrap()).into_owned(),
            _ => String::new(),
        })
        .collect()
}

/// The name the stream containing `marker` selects with `Tf`.
fn font_drawn_by(doc: &Document, marker: &str) -> String {
    let stream = streams(doc).into_iter().find(|s| s.contains(marker)).unwrap();
    let words: Vec<&str> = stream.split_whitespace().collect();
    let at = words.iter().position(|w| *w == "Tf").unwrap();
    words[at - 2].trim_start_matches('/').to_string()
}

/// The page's own font is as it was, and `name` is the face `base` that the added text draws with.
fn assert_kept_and_added(doc: &Document, name: &str, base: &str) {
    assert_ne!(name, "PCHelv", "the added text must not use the page's name");
    assert_eq!(base_font(doc, "PCHelv").as_deref(), Some("Times-Bold"), "the page's own font is untouched");
    assert_eq!(base_font(doc, name).as_deref(), Some(base), "the added text's name maps to its face");
    assert!(streams(doc).iter().any(|s| s == PAGE_TEXT), "the page's own text is not rewritten");
}

fn each_layout(test: impl Fn(Fonts)) {
    test(Fonts::Direct);
    test(Fonts::Inherited);
}

#[test]
fn a_text_watermark_draws_in_its_own_font() {
    each_layout(|layout| {
        let mut doc = page_with_own_font(THEIRS, layout);
        let wm = Watermark { text: "DRAFT".into(), ..Watermark::default() };
        add_watermark(&mut doc, &[0], &wm, false).unwrap();
        assert_kept_and_added(&doc, &font_drawn_by(&doc, "/PCMark /Watermark"), "Helvetica");
        // Applying it again, and updating it, reuses the name rather than adding one each time.
        let names = font_names(&doc);
        add_watermark(&mut doc, &[0], &wm, true).unwrap();
        assert_eq!(font_names(&doc), names);
        assert_kept_and_added(&doc, &font_drawn_by(&doc, "/PCMark /Watermark"), "Helvetica");
        remove_marks(&mut doc, &[0], MarkKind::Watermark).unwrap();
        assert_eq!(base_font(&doc, "PCHelv").as_deref(), Some("Times-Bold"));
    });
}

#[test]
fn a_text_watermark_keeps_using_the_name_an_earlier_version_wrote() {
    // The dictionary earlier versions wrote for /PCHelv is ours: the name is reused, not doubled.
    let ours = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let mut doc = page_with_own_font(ours, Fonts::Direct);
    add_watermark(&mut doc, &[0], &Watermark { text: "DRAFT".into(), ..Watermark::default() }, false).unwrap();
    assert_eq!(font_names(&doc), ["PCHelv"]);
    assert_eq!(font_drawn_by(&doc, "/PCMark /Watermark"), "PCHelv");
}

#[test]
fn a_background_leaves_the_pages_fonts_alone() {
    each_layout(|layout| {
        let mut doc = page_with_own_font(THEIRS, layout);
        add_background(&mut doc, &[0], &Background::default(), false).unwrap();
        assert_eq!(base_font(&doc, "PCHelv").as_deref(), Some("Times-Bold"));
        assert_eq!(font_names(&doc), ["PCHelv"], "a background draws no text, so adds no font");
    });
}

#[test]
fn a_picture_watermark_leaves_the_pages_fonts_alone() {
    each_layout(|layout| {
        let mut doc = page_with_own_font(THEIRS, layout);
        let source = MarkSource { xobject: pdfcraft_cos::ObjRef::new(9, 0), size: (10.0, 10.0), image: false };
        let wm = Watermark { source: Some(source), ..Watermark::default() };
        add_watermark(&mut doc, &[0], &wm, false).unwrap();
        assert_eq!(base_font(&doc, "PCHelv").as_deref(), Some("Times-Bold"));
        assert_eq!(font_names(&doc), ["PCHelv"], "a picture draws no text, so adds no font");
    });
}

#[test]
fn a_header_keeps_the_pages_font_too() {
    each_layout(|layout| {
        let mut doc = page_with_own_font(THEIRS, layout);
        let text = ["Header".to_string(), String::new(), String::new(), String::new(), String::new(), String::new()];
        let hf = HeaderFooter { text, ..HeaderFooter::default() };
        add_header_footer(&mut doc, &[0], &hf, false, &Context { date: (2026, 1, 1) }).unwrap();
        assert_kept_and_added(&doc, &font_drawn_by(&doc, "/PCMark /HeaderFooter"), "Helvetica");
    });
}

#[test]
fn stamped_text_draws_in_its_own_font() {
    each_layout(|layout| {
        for redaction in [false, true] {
            let mut doc = page_with_own_font(THEIRS, layout);
            let content = b"/OCR BMC\nq\nBT\n3 Tr\n/PCHelv 1 Tf\n(see /PCHelv 9 Tf here) Tj\nET\nQ\nEMC\n".to_vec();
            if redaction {
                stamp_redaction(&mut doc, 0, "Redaction", content).unwrap();
            } else {
                stamp(&mut doc, 0, "OCR", content).unwrap();
            }
            assert_kept_and_added(&doc, &font_drawn_by(&doc, "/OCR BMC"), "Helvetica");
            let stamped = streams(&doc).into_iter().find(|s| s.contains("/OCR BMC")).unwrap();
            assert!(stamped.contains("(see /PCHelv 9 Tf here)"), "text that looks like a font name is left as it is: {stamped}");
            // Stamping again reuses the name it took, rather than adding one each time.
            let names = font_names(&doc);
            let again = b"BT /PCHelv 1 Tf (More) Tj ET\n".to_vec();
            stamp(&mut doc, 0, "OCR", again).unwrap();
            assert_eq!(font_names(&doc), names);
        }
    });
}

#[test]
fn stamped_content_that_draws_no_text_adds_no_font() {
    each_layout(|layout| {
        let mut doc = page_with_own_font(THEIRS, layout);
        stamp_redaction(&mut doc, 0, "Redaction", b"q 0 0 0 rg 0 0 10 10 re f Q\n".to_vec()).unwrap();
        assert_eq!(base_font(&doc, "PCHelv").as_deref(), Some("Times-Bold"));
        assert_eq!(font_names(&doc), ["PCHelv"]);
    });
}

#[test]
fn stamped_times_and_courier_take_free_names_too() {
    let mut doc = page_with_own_font(THEIRS, Fonts::Direct);
    stamp(&mut doc, 0, "Tag", b"BT /PCTimes 9 Tf (a) Tj /PCCour 9 Tf (b) Tj ET\n".to_vec()).unwrap();
    assert_eq!(base_font(&doc, "PCTimes").as_deref(), Some("Times-Roman"));
    assert_eq!(base_font(&doc, "PCCour").as_deref(), Some("Courier"));
    assert_eq!(base_font(&doc, "PCHelv").as_deref(), Some("Times-Bold"));
}

#[test]
fn stamped_text_keeps_using_the_name_an_earlier_version_wrote() {
    let ours = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let mut doc = page_with_own_font(ours, Fonts::Direct);
    stamp(&mut doc, 0, "OCR", b"/OCR BMC BT /PCHelv 1 Tf (a) Tj ET EMC\n".to_vec()).unwrap();
    assert_eq!(font_names(&doc), ["PCHelv"]);
    assert_eq!(font_drawn_by(&doc, "/OCR BMC"), "PCHelv");
}
