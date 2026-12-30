use super::*;
use std::sync::Arc;

fn face() -> Vec<u8> {
    let mut bytes = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf").to_vec();
    bytes.resize(MIN_PROGRAM + 1, 7);
    bytes
}

/// A page that shows `text` in the loaded face; the font's object.
fn document(text: &str) -> (Document, ObjRef) {
    let mut doc = Document::open(Arc::new(pdfcraft_model_blank())).unwrap();
    let name = crate::text::register_text_font(&mut doc, 0, &face()).unwrap();
    let page = pdfcraft_model::pages(&doc).remove(0);
    let font = page_fonts(&doc, 0).unwrap().reference(name.as_bytes()).unwrap();
    let codes = pdfcraft_fonts::pdf::Metrics::from_dict(&doc, doc.get(font).as_dict().unwrap()).encode(text).unwrap();
    let hex: String = codes.iter().map(|b| format!("{b:02X}")).collect();
    let content = doc.add(Object::Stream(Stream::flate(Dict::new(), format!("BT /{name} 12 Tf 20 50 Td <{hex}> Tj ET").as_bytes())));
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Ref(content))).unwrap();
    (doc, font)
}

fn pdfcraft_model_blank() -> Vec<u8> {
    let mut doc = Document::new_empty();
    let pages = doc.add(Object::Dict(Dict::new()));
    let mut page = Dict::new();
    page.set(b"Type".to_vec(), Object::name("Page"));
    page.set(b"Parent".to_vec(), Object::Ref(pages));
    page.set(b"MediaBox".to_vec(), Object::Array([0, 0, 200, 100].map(Object::Int).to_vec()));
    let page = doc.add(Object::Dict(page));
    let mut tree = Dict::new();
    tree.set(b"Type".to_vec(), Object::name("Pages"));
    tree.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
    tree.set(b"Count".to_vec(), Object::Int(1));
    doc.set(pages, Object::Dict(tree));
    let mut root = Dict::new();
    root.set(b"Type".to_vec(), Object::name("Catalog"));
    root.set(b"Pages".to_vec(), Object::Ref(pages));
    let root = doc.add(Object::Dict(root));
    doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(root));
    pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap()
}

fn is_whole(doc: &Document, font: ObjRef) -> bool {
    large_program(doc, &Object::Ref(font)).is_some()
}

#[test]
fn a_reduced_font_is_completed_by_its_own_file_only() {
    let (mut doc, font) = document("Ab");
    let before = doc.get(font);
    let done = trim(&mut doc, false).unwrap();
    assert_eq!((done.removed, done.reduced, done.programs.len()), (0, 1, 1));
    let metrics = |doc: &Document| pdfcraft_fonts::pdf::Metrics::from_dict(doc, doc.get(font).as_dict().unwrap());
    let small = metrics(&doc);
    assert_eq!(small.encode("Q"), None);
    assert!(small.encode("bA").is_some());

    // Without the font file: what is there can be typed again; more is refused, by the font's name.
    assert_eq!(restore(&mut doc, 0, |_| None).unwrap(), 0);
    let mut copy = doc.clone();
    crate::rewrite_block(&mut copy, 0, 0, Some("bAA"), &crate::BlockStyle::default()).unwrap();
    assert_eq!(crate::text_lines(&copy, 0).unwrap()[0].text, "bAA");
    for edited in [
        crate::rewrite_block(&mut copy, 0, 0, Some("bQ"), &crate::BlockStyle::default()).map(|_| ()),
        crate::replace_line(&mut copy, 0, 0, "bQ").map(|_| ()),
    ] {
        let message = edited.unwrap_err().to_string();
        assert!(message.contains("\"Q\"") && message.contains("Install Inter-Regular"), "{message}");
    }
    let mut other = face();
    other.push(0);
    assert_eq!(restore(&mut doc, 0, |_| Some(Arc::new(other.clone()))).unwrap(), 0, "another file is not used");
    assert_eq!(metrics(&doc).encode("Q"), None);

    assert_eq!(restore(&mut doc, 0, |_| Some(Arc::new(face()))).unwrap(), 1);
    let whole = metrics(&doc);
    assert_eq!(whole.encode("bA"), small.encode("bA"), "the codes on the page keep their meaning");
    assert!(whole.encode("Q").is_some());
    assert_eq!(doc.get(font).as_dict().unwrap().name(b"BaseFont"), before.as_dict().unwrap().name(b"BaseFont"));
    assert!(reduced(&doc, 0).is_empty());
}

#[test]
fn fonts_with_uses_that_are_not_followed_stay_whole() {
    // A form field default, a graphics state, a Type 3 glyph and a private use.
    let uses: [fn(ObjRef) -> Dict; 4] = [
        |font| {
            let mut fonts = Dict::new();
            fonts.set(b"F".to_vec(), Object::Ref(font));
            let mut dr = Dict::new();
            dr.set(b"Font".to_vec(), Object::Dict(fonts));
            let mut form = Dict::new();
            form.set(b"DR".to_vec(), Object::Dict(dr));
            form
        },
        |font| {
            let mut state = Dict::new();
            state.set(b"Font".to_vec(), Object::Array(vec![Object::Ref(font), Object::Int(12)]));
            state
        },
        |font| {
            let mut fonts = Dict::new();
            fonts.set(b"F".to_vec(), Object::Ref(font));
            let mut resources = Dict::new();
            resources.set(b"Font".to_vec(), Object::Dict(fonts));
            let mut glyphs = Dict::new();
            glyphs.set(b"Subtype".to_vec(), Object::name("Type3"));
            glyphs.set(b"Resources".to_vec(), Object::Dict(resources));
            glyphs
        },
        |font| {
            let mut private = Dict::new();
            private.set(b"Private".to_vec(), Object::Ref(font));
            private
        },
    ];
    for (i, used) in uses.into_iter().enumerate() {
        let (mut doc, font) = document("Ab");
        doc.add(Object::Dict(used(font)));
        let done = trim(&mut doc, false).unwrap();
        assert_eq!(done.removed + done.reduced, 0, "use {i}");
        assert!(is_whole(&doc, font), "use {i}");
    }
}

#[test]
fn text_in_forms_and_templates_counts_as_use() {
    for template in [false, true] {
        let (mut doc, font) = document("Ab");
        let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(&doc, doc.get(font).as_dict().unwrap());
        let hex: String = metrics.encode("Q").unwrap().iter().map(|b| format!("{b:02X}")).collect();
        let mut fonts = Dict::new();
        fonts.set(b"X".to_vec(), Object::Ref(font));
        let mut resources = Dict::new();
        resources.set(b"Font".to_vec(), Object::Dict(fonts));
        let mut d = Dict::new();
        d.set(b"Resources".to_vec(), Object::Dict(resources));
        let content = format!("BT /X 9 Tf [<{hex}> 20] TJ ET");
        if template {
            let content = doc.add(Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
            d.set(b"Type".to_vec(), Object::name("Page"));
            d.set(b"Contents".to_vec(), Object::Ref(content));
            doc.add(Object::Dict(d));
        } else {
            d.set(b"Subtype".to_vec(), Object::name("Form"));
            doc.add(Object::Stream(Stream::flate(d, content.as_bytes())));
        }
        assert_eq!(trim(&mut doc, false).unwrap().reduced, 1);
        let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(&doc, doc.get(font).as_dict().unwrap());
        assert!(metrics.encode("AbQ").is_some());
        assert_eq!(metrics.encode("z"), None);
    }
}

#[test]
fn content_that_cannot_be_followed_keeps_every_font() {
    // A form without resources that names the page's font, and one with resources of its own that
    // shows text with the font of whatever draws it once its own is restored away.
    for (own, content) in [(false, "BT /PCFull0 9 Tf <0001> Tj ET"), (true, "q BT /Other 9 Tf (x) Tj ET Q BT <0001> Tj ET")] {
        let (mut doc, font) = document("Ab");
        let mut d = Dict::new();
        d.set(b"Subtype".to_vec(), Object::name("Form"));
        if own {
            d.set(b"Resources".to_vec(), Object::Dict(Dict::new()));
        }
        doc.add(Object::Stream(Stream::flate(d, content.as_bytes())));
        let done = trim(&mut doc, false).unwrap();
        assert_eq!(done.removed + done.reduced, 0, "{content}");
        assert!(is_whole(&doc, font), "{content}");
    }
}

#[test]
fn fonts_that_share_a_character_map_stay_whole() {
    let (mut doc, font) = document("Ab");
    let twin = doc.add((*doc.get(font)).clone());
    let mut fonts = Dict::new();
    fonts.set(b"T".to_vec(), Object::Ref(twin));
    let mut resources = Dict::new();
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    let mut form = Dict::new();
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    form.set(b"Resources".to_vec(), Object::Dict(resources));
    doc.add(Object::Stream(Stream::flate(form, b"BT /T 9 Tf <0007> Tj ET")));
    assert_eq!(trim(&mut doc, false).unwrap().reduced, 0);
    assert!(is_whole(&doc, font));
}

#[test]
fn a_font_is_reduced_until_its_own_page_is_completed() {
    let (mut doc, font) = document("Ab");
    // Another page's font with the same program.
    let twin = parts(&doc, doc.get(font).as_dict().unwrap()).unwrap();
    let cid = doc.add((*doc.get(twin.cid)).clone());
    let mut top = doc.get(font).as_dict().unwrap().clone();
    top.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Ref(cid)]));
    let top = doc.add(Object::Dict(top));
    let mut fonts = Dict::new();
    fonts.set(b"T".to_vec(), Object::Ref(top));
    let mut resources = Dict::new();
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    let mut form = Dict::new();
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    form.set(b"Resources".to_vec(), Object::Dict(resources));
    doc.add(Object::Stream(Stream::flate(form, b"BT /T 9 Tf <0007> Tj ET")));
    assert_eq!(trim(&mut doc, false).unwrap().reduced, 2);
    assert_eq!(restore(&mut doc, 0, |_| Some(Arc::new(face()))).unwrap(), 1);
    let check = |r: ObjRef| check_shown(&doc, doc.get(r).as_dict().unwrap(), "Q");
    assert!(check(font).is_ok());
    assert!(check(top).unwrap_err().to_string().contains("Install Inter-Regular"));
}

#[test]
fn text_that_needs_shaping_names_the_missing_font() {
    let (mut doc, _) = document("Ab");
    let item = |text: &str| {
        crate::added::Content::Text(crate::AddedText {
            rect: [20.0, 10.0, 180.0, 30.0],
            text: text.into(),
            font_resource: Some("PCFull0".into()),
            ..crate::AddedText::default()
        })
    };
    trim(&mut doc, false).unwrap();
    let mut without = doc.clone();
    let message = crate::add_content(&mut without, 0, &item("A\u{301}")).unwrap_err().to_string();
    assert!(message.contains("Install Inter-Regular"), "{message}");
    restore(&mut doc, 0, |_| Some(Arc::new(face()))).unwrap();
    crate::add_content(&mut doc, 0, &item("A\u{301}")).unwrap();
}

#[test]
fn a_signed_file_keeps_the_fonts_it_was_signed_with() {
    let (doc, font) = document("Ab");
    let bytes = Arc::new(pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap());
    let mut signed = Document::open(bytes.clone()).unwrap();
    assert_eq!(trim(&mut signed, true).unwrap().reduced, 0);
    assert!(is_whole(&signed, font));
    assert!(!signed.full_save_required());
    let mut unsigned = Document::open(bytes).unwrap();
    assert_eq!(trim(&mut unsigned, false).unwrap().reduced, 1);
    assert!(unsigned.full_save_required());
}
