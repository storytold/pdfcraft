use std::sync::Arc;

use pdfcraft_cos::{Document, SaveOptions, write_incremental};

use crate::{EditError, MAX_HIDDEN_FORMS, hide_text};

/// A 200 × 200 page with Helvetica as /F1, `content` as its content and `forms` as its forms
/// (`/Fm0`, `/Fm1`…, each drawing with the page's resources unless it names its own).
fn page(content: &str, forms: &[&str]) -> Document {
    let names: String = (0..forms.len()).map(|k| format!("/Fm{k} {} 0 R ", 5 + k)).collect();
    let stream = |dict: &str, data: &str| format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len());
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> /XObject << {names}>> >> >>"
        ),
        stream("", content),
    ];
    objs.extend(forms.iter().map(|f| stream("/Type /XObject /Subtype /Form /BBox [0 0 200 200]", f)));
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

/// `doc` drawn at 1 pixel a point: a pixel's colour at (x, y), y down.
fn render(doc: &Document) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let page = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(page.error.is_none(), "{:?}", page.error);
    move |x, y| {
        let i = ((y * page.width + x) * 4) as usize;
        [page.rgba[i], page.rgba[i + 1], page.rgba[i + 2]]
    }
}

/// How many pixels of the box (x0, y0)–(x1, y1) (y down) are dark.
fn dark(px: &impl Fn(u32, u32) -> [u8; 3], [x0, y0, x1, y1]: [u32; 4]) -> usize {
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| px(x, y).iter().all(|c| *c < 128)).count()
}

const LETTERS: &str = "BT /F1 24 Tf 20 150 Td (HHHH) Tj ET";
const BAR: &str = "20 20 m 20 60 l 60 60 80 40 60 20 c h f";

/// Text the page shows, and text its forms show in a mode of their own (a filled mode, a
/// clipping one), is drawn invisibly; the paths the page and its forms paint, curves included,
/// still are, in the colour a text object set before them, and text that clips still clips.
#[test]
fn hidden_text_leaves_the_drawing() {
    let content = format!("{LETTERS} BT 0 0 0.4 rg /F1 1 Tf ET {BAR} /Fm0 Do");
    let form = "0 0 0 rg 120 100 60 30 re f BT /F1 24 Tf 0 Tr 20 100 Td (HHHH) Tj ET \
                q BT 5 Tr /F1 24 Tf 120 20 Td (HH) Tj ET 0 0 0 rg 100 0 100 60 re f Q";
    let mut doc = page(&content, &[form]);
    let before = render(&doc);
    // Boxes on the raster (y down: the page's y 150 is row 50).
    let (letters, form_letters, bar, form_box, clipped) =
        ([20, 30, 100, 50], [20, 80, 100, 100], [25, 145, 55, 175], [125, 75, 175, 95], [100, 140, 200, 200]);
    assert!(dark(&before, letters) > 50 && dark(&before, form_letters) > 50, "the text shows before");
    hide_text(&mut doc, 0).unwrap();
    let after = render(&doc);
    assert_eq!(dark(&after, letters), 0, "the page's text is hidden");
    assert_eq!(dark(&after, form_letters), 0, "a form's text is hidden");
    assert!(dark(&after, bar) > 500, "the curved shape is drawn");
    assert_eq!(dark(&after, bar), dark(&before, bar));
    assert_eq!(after(40, 160), [0, 0, 102], "the shape keeps the colour set in the text object before it");
    assert_eq!(dark(&after, form_box), dark(&before, form_box), "a form's box is drawn");
    // The box painted after the clipping text shows only through its letters.
    assert!(dark(&after, clipped) > 50 && dark(&after, clipped) < 100 * 60 / 2, "the clip still holds");
}

/// The page's content that can't be read in full is refused, and the document is left as it was.
#[test]
fn hiding_text_refuses_unreadable_content() {
    let mut doc = page(LETTERS, &[]);
    let page_dict = pdfcraft_model::pages(&doc)[0].clone();
    let Some(pdfcraft_cos::Object::Ref(contents)) = page_dict.dict.get(b"Contents").cloned() else { panic!("contents") };
    let mut dict = pdfcraft_cos::Dict::new();
    dict.set(b"Filter".to_vec(), pdfcraft_cos::Object::Name(b"FlateDecode".to_vec()));
    doc.set(contents, pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream { dict, raw: b"not flate data".to_vec().into() }));
    let modified = doc.modified_objects();
    assert!(matches!(hide_text(&mut doc, 0), Err(EditError::Invalid(_))));
    assert_eq!(doc.modified_objects(), modified, "nothing changed");
    assert!(matches!(hide_text(&mut doc, 7), Err(EditError::NoSuchPage(7))));
}

/// Hostile content stays bounded: a form drawing itself, `Tr` with odd operands (none, a name,
/// NaN-like and huge numbers), an empty page, and a page drawing more distinct forms than are
/// walked.
#[test]
fn hiding_text_survives_hostile_content() {
    // A form that draws itself, and itself again from inside.
    let mut doc = page("/Fm0 Do", &["Tr /X Tr 1e999 Tr -5 Tr 99999999999 Tr BT /F1 9 Tf (a) Tj ET /Fm0 Do"]);
    hide_text(&mut doc, 0).unwrap();
    let mut empty = page("", &[]);
    hide_text(&mut empty, 0).unwrap();
    // As many forms as are walked, each setting a mode, every one drawn twice: all rewritten.
    let forms: Vec<String> = (0..MAX_HIDDEN_FORMS).map(|k| format!("BT {} Tr /F1 9 Tf (a) Tj ET", k % 8)).collect();
    let content: String = (0..MAX_HIDDEN_FORMS).map(|k| format!("/Fm{k} Do ")).collect::<String>().repeat(2);
    let mut many = page(&content, &forms.iter().map(String::as_str).collect::<Vec<_>>());
    let before = many.modified_objects().len();
    hide_text(&mut many, 0).unwrap();
    let changed = many.modified_objects().len() - before;
    // The forms, the page and its new content.
    assert!(changed <= MAX_HIDDEN_FORMS + 2, "{changed} objects changed");
}

/// A page drawing more distinct forms than are walked can't be drawn without its text: a form
/// past the cap keeps its own text rendering mode, so its text would still show. The page is
/// refused and left as it was, rather than reported as text-free.
#[test]
fn hiding_text_refuses_forms_past_the_cap() {
    let count = MAX_HIDDEN_FORMS + 1;
    let forms: Vec<String> = (0..count).map(|k| format!("BT 0 Tr /F1 9 Tf {} 20 Td (a) Tj ET", k % 150)).collect();
    let content: String = (0..count).map(|k| format!("/Fm{k} Do ")).collect();
    let mut many = page(&content, &forms.iter().map(String::as_str).collect::<Vec<_>>());
    let modified = many.modified_objects();
    assert!(matches!(hide_text(&mut many, 0), Err(EditError::Invalid(_))));
    assert_eq!(many.modified_objects(), modified, "nothing changed");
}

/// A form left unread by the walk's other limits (forms nested deeper than are read) refuses the
/// page too.
#[test]
fn hiding_text_refuses_forms_nested_past_the_limit() {
    let depth = crate::MAX_FORM_DEPTH + 2;
    let forms: Vec<String> =
        (0..depth).map(|k| if k + 1 < depth { format!("/Fm{} Do", k + 1) } else { "BT 0 Tr /F1 9 Tf (a) Tj ET".into() }).collect();
    let mut nested = page("/Fm0 Do", &forms.iter().map(String::as_str).collect::<Vec<_>>());
    let modified = nested.modified_objects();
    assert!(matches!(hide_text(&mut nested, 0), Err(EditError::Invalid(_))));
    assert_eq!(nested.modified_objects(), modified, "nothing changed");
}
