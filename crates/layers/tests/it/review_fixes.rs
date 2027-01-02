//! Layers a page reaches through soft masks and Type 3 fonts, inherited text clipping, the print
//! setting readers combine, and a layer listed under two generations.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_layers::{ContentPolicy, LayerEdit, LayerError, OutputState, delete_layer, properties, set_properties};
use pdfcraft_testkit::Pdf;

fn at(num: u32) -> ObjRef {
    ObjRef { num, generation: 0 }
}

fn bytes(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

fn text(doc: &Document, num: u32) -> String {
    let object = doc.get(at(num));
    let Object::Stream(s) = &*object else { panic!("object {num} is a stream") };
    String::from_utf8(s.decoded().unwrap().to_vec()).unwrap()
}

const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /Order [6 0 R] >> >> >>";
const BOUND: &str = "/Resources << /Properties << /L1 6 0 R >> >>";

/// A page (object 3) drawing `content` (object 4) with `resources`; object 5 is a stream with `five`,
/// object 6 the layer `One`, and `more` objects follow.
fn page_with(resources: &str, content: &str, five: (&str, &str), more: &[(&str, Option<&str>)]) -> Document {
    let mut pdf = Pdf::new()
        .obj(CATALOG)
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 4 0 R /Resources << {resources} >> >>"))
        .stream("", content)
        .stream(five.0, five.1)
        .obj("<< /Type /OCG /Name (One) >>");
    for (body, stream) in more {
        pdf = match stream {
            Some(s) => pdf.stream(body, s),
            None => pdf.obj(body),
        };
    }
    Document::open(Arc::new(pdf.build())).unwrap()
}

const FORM: &str = "/Type /XObject /Subtype /Form /BBox [0 0 99 99] ";

fn form_page(content: &str) -> Document {
    let five = (&*format!("{FORM}{BOUND}").leak(), "BT /OC /L1 BDC (x) Tj EMC ET");
    page_with("/XObject << /Fm 5 0 R >>", content, five, &[])
}

#[test]
fn a_form_called_under_a_clipping_text_mode_keeps_its_layered_text() {
    let mut doc = form_page("q 7 Tr /Fm Do Q");
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(5, 0, _))), "{result:?}");
    assert_eq!(bytes(&doc), before);
    // Called with the mode back to normal, the text goes.
    let mut doc = form_page("q 7 Tr Q /Fm Do");
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    assert!(!text(&doc, 5).contains("Tj"));
}

/// Whether a stream that can't be read leaves a clipping text mode for the form it calls is not
/// known, so the form's text is not taken out.
#[test]
fn a_form_whose_page_content_cant_be_decoded_keeps_its_layered_text() {
    let build = |content: (&str, &str)| {
        let pdf = Pdf::new()
            .obj(CATALOG)
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 4 0 R /Resources << /XObject << /Fm 5 0 R >> >> >>")
            .stream(content.0, content.1)
            .stream(&format!("{FORM}{BOUND}"), "BT /OC /L1 BDC (x) Tj EMC ET")
            .obj("<< /Type /OCG /Name (One) >>");
        Document::open(Arc::new(pdf.build())).unwrap()
    };
    let mut doc = build(("/Filter /FlateDecode", "/Fm Do"));
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(5, 0, _))), "{result:?}");
    assert_eq!(bytes(&doc), before);
    // The same call in a stream that can be read lets the text go.
    let mut doc = build(("", "/Fm Do"));
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    assert!(!text(&doc, 5).contains("Tj"));
}

/// A page of two content streams (objects 4 and 7), calling the form (object 5) from the second.
fn two_stream_form_page(first: &str, second: &str) -> Document {
    let pdf = Pdf::new()
        .obj(CATALOG)
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents [4 0 R 7 0 R] /Resources << /XObject << /Fm 5 0 R >> /Properties << /L1 6 0 R >> >> >>")
        .stream("", first)
        .stream(&format!("{FORM}{BOUND}"), "BT /OC /L1 BDC (x) Tj EMC ET")
        .obj("<< /Type /OCG /Name (One) >>")
        .stream("", second);
    Document::open(Arc::new(pdf.build())).unwrap()
}

#[test]
fn a_form_called_in_a_later_stream_inherits_the_clipping_mode_an_earlier_one_set() {
    let mut doc = two_stream_form_page("BT 7 Tr ET", "/Fm Do");
    let before = bytes(&doc);
    let result = delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent);
    assert!(matches!(result, Err(LayerError::ContentNotRewritable(5, 0, _))), "{result:?}");
    assert_eq!(bytes(&doc), before);
    // The saved state a `Q` in the next stream restores is the one the first stream saved.
    let mut doc = two_stream_form_page("q BT 7 Tr ET", "Q /Fm Do");
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    assert!(!text(&doc, 5).contains("Tj"));
}

#[test]
fn a_soft_mask_form_on_the_layer_is_cleaned_with_the_rest() {
    let five = (&*format!("{FORM}{BOUND}").leak(), "/OC /L1 BDC 0 0 9 9 re f EMC");
    let gs = "/ExtGState << /G1 << /SMask << /S /Luminosity /G 5 0 R >> >> >>";
    let mut doc = page_with(gs, "/G1 gs 0 0 9 9 re f", five, &[]);
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    let cleaned = text(&doc, 5);
    assert!(!cleaned.contains("BDC") && cleaned.contains(" n"), "{cleaned}");
}

#[test]
fn a_type_3_glyph_on_the_layer_is_cleaned_with_the_rest() {
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] /Resources << /Properties << /L1 6 0 R >> >> >>";
    let proc = ("", Some("1 0 d0 /OC /L1 BDC 0 0 1 1 re f EMC"));
    let mut doc = page_with("/Font << /F1 8 0 R >>", "BT /F1 9 Tf (a) Tj ET", (FORM, ""), &[proc, (font, None)]);
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    let cleaned = text(&doc, 7);
    assert!(!cleaned.contains("BDC") && cleaned.contains(" n"), "{cleaned}");
}

#[test]
fn the_print_setting_reported_is_the_one_printing_uses() {
    let layer = "<< /Type /OCG /Name (One) /Usage << /Print << /PrintState /ON >> /View << /ViewState /OFF >> >> >>";
    let catalog = "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R] /D << /Order [4 0 R] /AS [<< /Event /Print /Category [/Print /View] /OCGs [4 0 R] >>] >> >> >>";
    let pdf = Pdf::new().obj(catalog).obj("<< /Type /Pages /Kids [] /Count 0 >>").obj("<< /Type /Page >>").obj(layer);
    let doc = Document::open(Arc::new(pdf.build())).unwrap();
    assert_eq!(properties(&doc, at(4)).unwrap().print, OutputState::Never);
}

#[test]
fn an_edit_to_a_layer_listed_under_two_generations_is_refused() {
    let objs = [
        (1, 0, "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 1 R 5 0 R] /D << /Order [5 1 R] >> >> >>"),
        (2, 0, "<< /Type /Pages /Kids [] /Count 0 >>"),
        (3, 0, "<< /Type /Page >>"),
        (4, 0, "<< >>"),
        (5, 1, "<< /Type /OCG /Name (One) >>"),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (num, generation, body) in &objs {
        offsets.push(out.len());
        out.extend_from_slice(format!("{num} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut doc = Document::open(Arc::new(out)).unwrap();
    let before = bytes(&doc);
    let edit = LayerEdit { name: Some("Renamed".into()), ..Default::default() };
    let result = set_properties(&mut doc, ObjRef { num: 5, generation: 1 }, &edit);
    assert!(matches!(result, Err(LayerError::Damaged(_))), "{result:?}");
    assert_eq!(bytes(&doc), before);
}

#[test]
fn keeping_the_content_is_not_held_back_by_a_clipping_text_mode() {
    let mut doc = form_page("q 7 Tr /Fm Do Q");
    delete_layer(&mut doc, at(6), ContentPolicy::KeepUnlayered).unwrap();
    assert!(text(&doc, 5).contains("Tj"));
}

#[test]
fn a_form_that_can_not_be_decoded_does_not_block_a_delete_that_needs_no_form_cleaned() {
    let five = ("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >>", "0 0 1 1 re f");
    let more = [("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >> /Filter /FlateDecode", Some("not deflate data"))];
    let resources = "/Properties << /L1 6 0 R >> /XObject << /Fm 5 0 R /Junk 7 0 R >>";
    let mut doc = page_with(resources, "BT /OC /L1 BDC (x) Tj EMC ET /Fm Do", five, &more);
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    assert!(!text(&doc, 4).contains("Tj"));
}

#[test]
fn a_type_3_font_written_directly_with_no_glyph_streams_does_not_block_the_delete() {
    let five = (&*format!("{FORM}{BOUND}").leak(), "BT /OC /L1 BDC (x) Tj EMC ET");
    let resources = "/XObject << /Fm 5 0 R >> /Font << /F1 << /Type /Font /Subtype /Type3 >> >>";
    let mut doc = page_with(resources, "/Fm Do", five, &[]);
    delete_layer(&mut doc, at(6), ContentPolicy::RemoveContent).unwrap();
    assert!(!text(&doc, 5).contains("Tj"));
}
