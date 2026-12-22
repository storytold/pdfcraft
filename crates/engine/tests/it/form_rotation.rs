//! Rendering checks for form fields. They live here, not in pdfcraft-forms, because forms and
//! render are both layer 3 and may not depend on each other, not even for tests.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, Object, SaveOptions, write_incremental};
use pdfcraft_forms::{FieldProps, FieldValue, NewField, add_field, paste_field, set_props, set_value};
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

fn one_page() -> Document {
    let mut doc = Document::new_empty();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let mut p = Dict::new();
    p.set(b"Type".to_vec(), Object::name("Page"));
    p.set(b"Parent".to_vec(), Object::Ref(pages));
    p.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 600.into(), 800.into()]));
    let r = doc.add(p);
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(r)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    doc
}

/// Width and height of the dark pixels on page 1: the black text, not the field's grey (0.55)
/// border, which would give the field's own outline.
fn ink_span(doc: &Document) -> (u32, u32) {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    let mut r = PageRenderer::new(Arc::new(bytes), RenderConfig::default());
    let p = r.render(RenderRequest { page: 0, kind: RequestKind::Pixels, tile: None, scale: 2.0, tag: 0, preview: false });
    assert!(p.error.is_none(), "{:?}", p.error);
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    let mut ink = false;
    for y in 0..p.height {
        for x in 0..p.width {
            let i = ((y * p.width + x) * 4) as usize;
            if p.rgba[i] < 100 {
                ink = true;
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
    }
    assert!(ink, "the field drew no text");
    (x1 - x0, y1 - y0)
}

/// A tall, narrow field turned 90 degrees stays where it is and its text runs up its long side
/// (#4296), rather than the field turning into a short, wide one that cuts the text off.
#[test]
fn a_rotated_field_draws_along_the_vertical_edge() {
    let mut doc = one_page();
    add_field(&mut doc, 0, [10.0, 40.0, 30.0, 120.0], &NewField::Text { multiline: false }, Some("tall")).unwrap();
    set_value(&mut doc, "tall", &FieldValue::Text("MMMMMM".into())).unwrap();
    set_props(&mut doc, "tall", &FieldProps { font_size: Some(12.0), ..FieldProps::default() }).unwrap();
    let (wide, tall) = ink_span(&doc);
    assert!(wide > tall, "upright text is a horizontal run: {wide}x{tall}");
    set_props(&mut doc, "tall", &FieldProps { rotation: Some((0, 90)), ..FieldProps::default() }).unwrap();
    let (wide, tall) = ink_span(&doc);
    // Six 12 pt M's are about 60 pt, 120 px at scale 2; the field is 20 pt (40 px) wide.
    assert!(tall >= 100 && wide < 40, "the text does not run up the field: {wide}x{tall} px");
}

/// #10756: a field copied onto a page shown turned looks the same there and is where it was, also
/// when its look is drawn again.
#[test]
fn a_field_copied_onto_a_turned_page_looks_the_same() {
    let drawn = |doc: &Document, page: usize| -> Vec<bool> {
        let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
        let mut r = PageRenderer::new(Arc::new(bytes), RenderConfig::default());
        let p = r.render(RenderRequest { page, kind: RequestKind::Pixels, tile: None, scale: 1.0, tag: 0, preview: false });
        p.rgba.chunks(4).map(|p| p[0] < 200).collect()
    };
    for rotation in [90, 180, 270] {
        let mut doc = one_page();
        // Shown as large as the first page.
        let first = pdfcraft_model::pages(&doc).swap_remove(0);
        let parent = first.dict.reference(b"Parent").unwrap();
        let mut page = first.dict.clone();
        page.set(b"Rotate".to_vec(), Object::Int(rotation));
        if rotation % 180 != 0 {
            page.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 800.into(), 600.into()]));
        }
        let turned = doc.add(page);
        doc.update_dict(parent, |d| {
            d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(first.obj), Object::Ref(turned)]));
            d.set(b"Count".to_vec(), Object::Int(2));
        })
        .unwrap();
        add_field(&mut doc, 0, [50.0, 600.0, 250.0, 630.0], &NewField::Text { multiline: false }, Some("name")).unwrap();
        set_value(&mut doc, "name", &FieldValue::Text("Value".into())).unwrap();
        add_field(&mut doc, 0, [50.0, 550.0, 70.0, 570.0], &NewField::CheckBox, Some("tick")).unwrap();
        set_value(&mut doc, "tick", &FieldValue::Check(true)).unwrap();
        let copy = paste_field(&mut doc, "name", &[], 1, [0.0, 0.0]).unwrap();
        paste_field(&mut doc, "tick", &[], 1, [0.0, 0.0]).unwrap();
        let same = |doc: &Document, what: &str| {
            let (was, now) = (drawn(doc, 0), drawn(doc, 1));
            let (marks, changed) = (was.iter().filter(|d| **d).count(), was.iter().zip(&now).filter(|(a, b)| a != b).count());
            assert!(
                was.len() == now.len() && marks > 0 && changed * 10 < marks,
                "/Rotate {rotation}, {what}: {changed} of {marks} drawn pixels differ"
            );
        };
        same(&doc, "copied");
        for field in ["name", copy.as_str()] {
            set_value(&mut doc, field, &FieldValue::Text("Another".into())).unwrap();
        }
        same(&doc, "filled again");
    }
}
