//! Which layers a page uses (Layers panel: list the layers of the current page only).

use pdfcraft_testkit::Pdf;

use super::*;

const FORM: &str = "/Type /XObject /Subtype /Form /BBox [0 0 10 10]";

fn open(pdf: &Pdf) -> (Session, DocId) {
    let mut s = Session::new();
    let id = s.open("layers.pdf", None, Arc::new(pdf.build()), None).unwrap();
    (s, id)
}

/// The names of the layers `page` (0-based) uses, in the order the list gives them.
fn on_page(s: &Session, id: DocId, page: usize) -> Vec<String> {
    let doc = s.get(id).unwrap();
    let used = doc.layers_on_page(page).unwrap();
    assert!(used.complete, "page {page} was read in full");
    used.layers.iter().map(|&i| doc.info.layers[i].name.clone()).collect()
}

/// Page 1 draws on A; page 2 on B (and declares A without drawing on it); C is drawn nowhere. The
/// catalog lists the groups C, A, B, so the layer order is not the order of use.
fn two_pages() -> Pdf {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [9 0 R 7 0 R 8 0 R] /D << >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /A 7 0 R >> >> >>")
        .stream("", "/OC /A BDC 0 0 10 10 re f EMC")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Properties << /B 8 0 R /A 7 0 R >> >> >>")
        .stream("", "/OC /B BDC 0 0 10 10 re f EMC")
        .obj("<< /Type /OCG /Name (A) >>")
        .obj("<< /Type /OCG /Name (B) >>")
        .obj("<< /Type /OCG /Name (C) >>")
}

#[test]
fn each_page_lists_only_the_layers_its_content_draws_on() {
    let (s, id) = open(&two_pages());
    let all: Vec<_> = s.get(id).unwrap().info.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(all, ["C", "A", "B"]);
    assert_eq!(on_page(&s, id, 0), ["A"]);
    // A is in page 2's resources but never drawn on: it isn't one of the page's layers.
    assert_eq!(on_page(&s, id, 1), ["B"]);
}

#[test]
fn the_pages_layers_keep_the_documents_layer_order() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R /Q 6 0 R >> >> >>")
        .stream("", "/OC /Q BDC 0 0 1 1 re f EMC /OC /P BDC 0 0 1 1 re f EMC")
        .obj("<< /Type /OCG /Name (First) >>")
        .obj("<< /Type /OCG /Name (Second) >>");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["First", "Second"]);
}

#[test]
fn a_page_past_the_end_is_refused() {
    let (s, id) = open(&two_pages());
    let doc = s.get(id).unwrap();
    assert_eq!(doc.layers_on_page(2), Err(PageLayersError::PageOutOfRange { page: 2, pages: 2 }));
}

#[test]
fn a_page_in_a_file_without_layers_has_none() {
    let (s, id) = session_with(2);
    assert_eq!(on_page(&s, id, 1), Vec::<String>::new());
}

#[test]
fn a_layer_drawn_only_inside_a_form_counts_and_an_undrawn_form_does_not() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R 7 0 R 8 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Drawn 5 0 R /Idle 9 0 R >> >> >>")
        .stream("", "/Drawn Do")
        // The form draws on A, itself (a cycle), and a nested form that draws on B.
        .stream(
            &format!("{FORM} /Resources << /Properties << /A 6 0 R >> /XObject << /Again 5 0 R /Inner 10 0 R >> >>"),
            "/OC /A BDC 0 0 5 5 re f EMC /Again Do /Inner Do",
        )
        .obj("<< /Type /OCG /Name (A) >>")
        .obj("<< /Type /OCG /Name (B) >>")
        .obj("<< /Type /OCG /Name (C) >>")
        // Never drawn: its layer, C, isn't the page's.
        .stream(&format!("{FORM} /Resources << /Properties << /C 8 0 R >> >>"), "/OC /C BDC 0 0 5 5 re f EMC")
        // The nested form, which draws on B.
        .stream(&format!("{FORM} /Resources << /Properties << /B 7 0 R >> >>"), "/OC /B BDC 0 0 5 5 re f EMC");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["A", "B"]);
}

#[test]
fn an_object_or_annotation_that_names_a_layer_puts_the_page_on_it() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R 7 0 R 8 0 R 9 0 R 10 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [11 0 R] /Resources << /XObject << /Img 5 0 R /Group 12 0 R >> /Properties << /M 13 0 R >> >> >>")
        .stream("", "/Img Do /OC /M BDC 0 0 1 1 re f EMC /Group Do")
        // An image on layer Image.
        .stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /OC 6 0 R", [0u8])
        .obj("<< /Type /OCG /Name (Image) >>")
        .obj("<< /Type /OCG /Name (Marked) >>")
        .obj("<< /Type /OCG /Name (Note) >>")
        .obj("<< /Type /OCG /Name (Unused) >>")
        .obj("<< /Type /OCG /Name (Form) >>")
        // An annotation on layer Note.
        .obj("<< /Type /Annot /Subtype /Text /Rect [0 0 10 10] /OC 8 0 R >>")
        // A form on layer Form (the layer is on the form, not on content inside it).
        .stream(&format!("{FORM} /OC 10 0 R"), "0 0 1 1 re f")
        // A membership dictionary: the page is on the layer it names.
        .obj("<< /Type /OCMD /OCGs [7 0 R] /P /AnyOn >>");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["Image", "Marked", "Note", "Form"]);
}

#[test]
fn a_page_whose_forms_nest_too_deep_says_it_is_incomplete() {
    // Forms that each draw the next: the walk stops at its depth limit and says so.
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /F 6 0 R >> >> >>")
        .stream("", "/F Do")
        .obj("<< /Type /OCG /Name (Deep) >>");
    for i in 0..2_000 {
        let next = 7 + i;
        pdf = pdf.stream(&format!("{FORM} /Resources << /XObject << /F {next} 0 R >> >>"), "/F Do");
    }
    let (s, id) = open(&pdf);
    let used = s.get(id).unwrap().layers_on_page(0).unwrap();
    assert!(!used.complete);
}

#[test]
fn a_form_cut_by_the_depth_limit_can_still_be_read_from_the_page() {
    // Forms 6 through 17 draw the next, so the first visit to form 18 is cut.
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /F 6 0 R /Retry 18 0 R >> >> >>")
        .stream("", "/F Do /Retry Do")
        .obj("<< /Type /OCG /Name (Deep) >>");
    for next in 7..=18 {
        pdf = pdf.stream(&format!("{FORM} /Resources << /XObject << /F {next} 0 R >> >>"), "/F Do");
    }
    let pdf = pdf.stream(&format!("{FORM} /Resources << /Properties << /P 5 0 R >> >>"), "/OC /P BDC EMC");
    let (s, id) = open(&pdf);
    let used = s.get(id).unwrap().layers_on_page(0).unwrap();
    assert!(!used.complete);
    assert_eq!(used.layers, [0]);
}

#[test]
fn one_form_can_draw_layers_from_two_inherited_resource_scopes() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R >> /XObject << /F 7 0 R /Outer 8 0 R >> >> >>")
        .stream("", "/F Do /Outer Do")
        .obj("<< /Type /OCG /Name (Page) >>")
        .obj("<< /Type /OCG /Name (Outer) >>")
        .stream(FORM, "/OC /P BDC EMC")
        .stream(&format!("{FORM} /Resources 9 0 R"), "/F Do /F Do")
        .obj("<< /Properties 10 0 R /XObject << /F 7 0 R >> >>")
        .obj("<< /P 6 0 R >>");
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, Default::default());
    assert!(used.complete);
    assert_eq!(used.layers, [0, 1]);
    assert_eq!(work.ops, 8, "one scan of the shared form per scope");
}

#[test]
fn surplus_leading_operands_do_not_hide_marked_content_or_forms() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R >> /XObject << /F 7 0 R >> >> >>")
        .stream("", "(extra) /OC /P BDC EMC /Missing /F Do")
        .obj("<< /Type /OCG /Name (Marked) >>")
        .obj("<< /Type /OCG /Name (Form) >>")
        .stream(&format!("{FORM} /OC 6 0 R"), "q Q");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["Marked", "Form"]);
}

#[test]
fn a_form_uses_decode_parameters_given_by_reference() {
    // PNG Up with one-byte rows. Without the predictor, the row tags and deltas obscure the operators.
    let mut rows = Vec::new();
    let mut above = 0u8;
    for &byte in b"/OC /P BDC EMC" {
        rows.extend([2, byte.wrapping_sub(above)]);
        above = byte;
    }
    let encoded = pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), &rows);
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R >> /XObject << /F 6 0 R >> >> >>")
        .stream("", "/F Do")
        .obj("<< /Type /OCG /Name (Predicted) >>")
        .stream(&format!("{FORM} /Filter /FlateDecode /DecodeParms 7 0 R"), &encoded.raw[..])
        .obj("<< /Predictor 12 /Columns 1 >>");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["Predicted"]);
}

#[test]
fn damage_after_readable_content_makes_page_and_form_walks_incomplete() {
    // A zlib header, a readable stored block, then a deflate block of the reserved type.
    let content = b"/OC /P BDC EMC ";
    let len = content.len() as u16;
    let mut damaged = vec![0x78, 0x01, 0x00];
    damaged.extend_from_slice(&len.to_le_bytes());
    damaged.extend_from_slice(&(!len).to_le_bytes());
    damaged.extend_from_slice(content);
    damaged.push(0x07);

    for in_form in [false, true] {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R >> /XObject << /F 6 0 R >> >> >>");
        let pdf = if in_form {
            pdf.stream("", "/F Do").obj("<< /Type /OCG /Name (Readable) >>").stream(&format!("{FORM} /Filter /FlateDecode"), &damaged)
        } else {
            pdf.stream("/Filter /FlateDecode", &damaged).obj("<< /Type /OCG /Name (Readable) >>").stream(FORM, "")
        };
        let (s, id) = open(&pdf);
        let used = s.get(id).unwrap().layers_on_page(0).unwrap();
        assert!(!used.complete, "stream in form: {in_form}");
        assert_eq!(used.layers, [0]);
    }
}

#[test]
fn malformed_content_reports_an_incomplete_scan_and_keeps_layers_already_found() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R /Q 6 0 R >> >> >>")
        .stream("", "/OC /P BDC EMC <zz> /OC /Q BDC EMC")
        .obj("<< /Type /OCG /Name (Before) >>")
        .obj("<< /Type /OCG /Name (After) >>");
    let (s, id) = open(&pdf);
    let used = s.get(id).unwrap().layers_on_page(0).unwrap();
    assert_eq!(used.layers, [0]);
    assert!(!used.complete);
}

#[test]
fn a_comment_at_the_end_of_one_contents_stream_does_not_hide_the_next() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents [4 0 R 6 0 R] /Resources << /Properties << /P 5 0 R >> >> >>")
        .stream("", "q Q % no end of line")
        .obj("<< /Type /OCG /Name (Next stream) >>")
        .stream("", "/OC /P BDC EMC");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["Next stream"]);
}

#[test]
fn unsupported_or_unresolved_oc_properties_make_the_scan_incomplete() {
    for operand in ["17", "/Missing", "/Dangling"] {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R /Dangling 99 0 R >> >> >>")
            .stream("", format!("/OC {operand} BDC EMC /OC /P BDC EMC"))
            .obj("<< /Type /OCG /Name (Readable) >>");
        let (s, id) = open(&pdf);
        let used = s.get(id).unwrap().layers_on_page(0).unwrap();
        assert!(!used.complete, "{operand}");
        assert_eq!(used.layers, [0]);
    }
}

#[test]
fn missing_and_non_stream_xobjects_make_the_scan_incomplete_but_images_do_not() {
    for (name, complete) in [("Missing", false), ("NotStream", false), ("Image", true)] {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R >> /XObject << /NotStream 6 0 R /Image 7 0 R >> >> >>")
            .stream("", format!("/OC /P BDC EMC /{name} Do"))
            .obj("<< /Type /OCG /Name (Readable) >>")
            .obj("<< >>")
            .stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", [0u8]);
        let (s, id) = open(&pdf);
        let used = s.get(id).unwrap().layers_on_page(0).unwrap();
        assert_eq!(used.complete, complete, "{name}");
        assert_eq!(used.layers, [0]);
    }
}

#[test]
fn page_layer_scan_reports_missing_contents_and_bounds_operands() {
    let mut scans = Vec::new();
    for contents in ["4 0 R", "[6 0 R 99 0 R 4 0 R]", "6 0 R", "99 0 R"] {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
            .obj(format!("<< /Type /Page /Parent 2 0 R /Contents {contents} /Resources << /Properties << /P 5 0 R >> >> >>"))
            .stream("", format!("{}/OC /P BDC EMC", "0 ".repeat(512)))
            .obj("<< /Type /OCG /Name (Readable) >>")
            .obj("<< >>");
        let (s, id) = open(&pdf);
        let (used, work) = walked(&s, id, 0, crate::layers::Limits::default());
        scans.push((contents, used.layers, used.complete, work.max_operands <= 256));
    }
    assert_eq!(
        scans,
        [
            ("4 0 R", vec![0], true, true),
            ("[6 0 R 99 0 R 4 0 R]", vec![0], false, true),
            ("6 0 R", vec![], false, true),
            ("99 0 R", vec![], false, true),
        ]
    );
}

/// Run the page walk on `page` (0-based) with `limits`: what it found and what it cost.
fn walked(s: &Session, id: DocId, page: usize, limits: crate::layers::Limits) -> (crate::layers::PageLayers, crate::layers::Work) {
    let doc = s.get(id).unwrap();
    let editor = doc.editor.as_ref().unwrap();
    let leaf = pdfcraft_model::page_at(&editor.cos, page).unwrap();
    crate::layers::page_layers_with(&editor.cos, &leaf, &doc.info.layers, limits)
}

#[test]
fn many_forms_inherit_one_prepared_resource_scope() {
    use std::fmt::Write as _;

    let mut xobjects = String::new();
    let mut content = String::new();
    for i in 0..128 {
        write!(xobjects, "/F{i} {} 0 R ", 6 + i).unwrap();
        write!(content, "/F{i} Do ").unwrap();
    }
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R >> /XObject << {xobjects} >> >> >>"))
        .stream("", &content)
        .obj("<< /Type /OCG /Name (Inherited) >>");
    for _ in 0..128 {
        pdf = pdf.stream(FORM, "/OC /P BDC EMC");
    }
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, Default::default());
    assert!(used.complete);
    assert_eq!(used.layers, [0]);
    assert_eq!(work.ops, 128 * 3);
    assert_eq!(work.resource_scopes, 1);
}

/// A page of `bdcs` marked-content sections that all name the property `/P`, which is `membership`.
fn marked_with(membership: &str, bdcs: usize, pdf: Pdf) -> Pdf {
    let content = "/OC /P BDC EMC\n".repeat(bdcs);
    pdf.obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P {membership} >> >> >>"))
        .stream("", content.as_str())
        .obj("<< /Type /OCG /Name (A) >>")
}

#[test]
fn a_layer_named_only_by_a_visibility_expression_counts() {
    let pdf = marked_with("6 0 R", 1, Pdf::new()).obj("<< /Type /OCMD /VE [/Not 5 0 R] >>");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["A"]);
}

#[test]
fn a_membership_chain_past_the_depth_limit_is_incomplete() {
    let mut pdf = marked_with("6 0 R", 1, Pdf::new()).obj("<< /Type /OCMD /VE 7 0 R >>");
    for next in 8..=15 {
        pdf = pdf.obj(format!("[/Not {next} 0 R]"));
    }
    let pdf = pdf.obj("[/Not 5 0 R]");
    let (s, id) = open(&pdf);
    let (used, _) = walked(&s, id, 0, Default::default());
    assert!(!used.complete);
    assert!(used.layers.is_empty());

    let expression = format!("{} 5 0 R {}", "[/Not ".repeat(9), "]".repeat(9));
    let pdf = marked_with("6 0 R", 1, Pdf::new()).obj(format!("<< /Type /OCMD /VE {expression} >>"));
    let (s, id) = open(&pdf);
    let (used, _) = walked(&s, id, 0, Default::default());
    assert!(!used.complete);
    assert!(used.layers.is_empty());
}

#[test]
fn one_membership_dictionary_used_by_many_sections_is_read_once() {
    // Object 6 is the dictionary, 7 its array of groups: 1,000 entries, all the one layer.
    let array = format!("[{}]", "5 0 R ".repeat(1_000));
    let pdf = marked_with("6 0 R", 500, Pdf::new()).obj("<< /Type /OCMD /OCGs 7 0 R >>").obj(&array);
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, Default::default());
    assert!(used.complete);
    assert_eq!(used.layers, [0]);
    // The dictionary and its array are each read once, whatever the number of sections naming them,
    // and each entry of the array is charged once (plus the two objects).
    assert_eq!(work.expansions, 2);
    assert_eq!(work.entries, 1_002);
}

#[test]
fn an_array_shared_by_every_entry_of_the_one_above_is_read_once() {
    // Five arrays that each list the next one 50 times; the last holds the layer. Read once each,
    // the entries charged are 50 per array, not 50 to the power of the depth.
    let mut pdf = marked_with("6 0 R", 200, Pdf::new()).obj("<< /Type /OCMD /OCGs 7 0 R >>");
    for i in 0..4 {
        pdf = pdf.obj(format!("[{}]", format!("{} 0 R ", 8 + i).repeat(50)));
    }
    pdf = pdf.obj("[5 0 R]");
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, Default::default());
    assert!(used.complete);
    assert_eq!(used.layers, [0]);
    assert_eq!(work.expansions, 6, "the dictionary and five arrays");
    // The dictionary, the first array's reference, and 50 items in each of the first four arrays
    // (all but the first of which are skipped as already read), and the last array's one layer.
    assert_eq!(work.entries, 2 + 4 * 50 + 1);
}

#[test]
fn an_entry_allowance_that_runs_out_is_charged_for_layers_named_directly_and_says_so() {
    let array = format!("[{}]", "5 0 R ".repeat(1_000));
    let pdf = marked_with("6 0 R", 1, Pdf::new()).obj("<< /Type /OCMD /OCGs 7 0 R >>").obj(&array);
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, crate::layers::Limits { entries: 100, ..Default::default() });
    assert!(!used.complete);
    assert_eq!(used.layers, [0], "what was read before the allowance ran out still counts");
    assert_eq!(work.entries, 100);
    assert_eq!(work.membership_visits, 100);
}

#[test]
fn a_page_with_more_operators_than_the_allowance_says_so_and_stops() {
    let pdf = marked_with("5 0 R", 500, Pdf::new());
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, crate::layers::Limits { ops: 100, ..Default::default() });
    assert!(!used.complete);
    assert_eq!(work.ops, 100);
    let (used, _) = walked(&s, id, 0, crate::layers::Limits { ops: 2_000, ..Default::default() });
    assert!(used.complete);
    assert_eq!(used.layers, [0]);
}

#[test]
fn an_inline_membership_dictionary_names_layers() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
        .stream("", "/OC << /Type /OCMD /OCGs [5 0 R] /VE [/And 5 0 R 6 0 R] >> BDC EMC")
        .obj("<< /Type /OCG /Name (Member) >>")
        .obj("<< /Type /OCG /Name (Expression) >>");
    let (s, id) = open(&pdf);
    assert_eq!(on_page(&s, id, 0), ["Member", "Expression"]);
}

#[test]
fn skipped_bytes_mid_stream_report_incomplete() {
    for damaged in ["/OC ) /P BDC EMC", "/OC /Bad#2 /P BDC EMC"] {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /P 5 0 R /Q 6 0 R >> >> >>")
            .stream("", format!("{damaged} /OC /Q BDC EMC"))
            .obj("<< /Type /OCG /Name (Skipped) >>")
            .obj("<< /Type /OCG /Name (Read) >>");
        let (s, id) = open(&pdf);
        let used = s.get(id).unwrap().layers_on_page(0).unwrap();
        assert_eq!(used.layers, [1]);
        assert!(!used.complete, "{damaged}");
    }
}

#[test]
fn a_form_with_a_depth_cut_child_can_be_read_shallower() {
    // Retry form 17, whose child was cut off during the first visit.
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /F 6 0 R /Retry 17 0 R >> >> >>")
        .stream("", "/F Do /Retry Do")
        .obj("<< /Type /OCG /Name (Deep) >>");
    for next in 7..=18 {
        pdf = pdf.stream(&format!("{FORM} /Resources << /XObject << /F {next} 0 R >> >>"), "/F Do");
    }
    let pdf = pdf.stream(&format!("{FORM} /Resources << /Properties << /P 5 0 R >> >>"), "/OC /P BDC EMC");
    let (s, id) = open(&pdf);
    let used = s.get(id).unwrap().layers_on_page(0).unwrap();
    assert!(!used.complete);
    assert_eq!(used.layers, [0]);
}

#[test]
fn a_form_that_skipped_an_active_ancestor_can_be_read_shallower() {
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /F 6 0 R /Retry 17 0 R >> >> >>")
        .stream("", "/F Do /Retry Do /Retry Do")
        .obj("<< /Type /OCG /Name (Deep) >>");
    for next in 7..=16 {
        pdf = pdf.stream(&format!("{FORM} /Resources << /XObject << /F {next} 0 R >> >>"), "/F Do");
    }
    // Form 17 first skips its active ancestor 16, whose other branch cuts off form 19.
    let pdf = pdf
        .stream(&format!("{FORM} /Resources << /XObject << /Back 17 0 R /Branch 18 0 R >> >>"), "/Back Do /Branch Do")
        .stream(&format!("{FORM} /Resources << /XObject << /Ancestor 16 0 R >> >>"), "/Ancestor Do")
        .stream(&format!("{FORM} /Resources << /XObject << /Leaf 19 0 R >> >>"), "/Leaf Do")
        .stream(&format!("{FORM} /Resources << /Properties << /P 5 0 R >> >>"), "/OC /P BDC EMC");
    let (s, id) = open(&pdf);
    let (used, work) = walked(&s, id, 0, Default::default());
    assert!(!used.complete);
    assert_eq!(used.layers, [0]);
    assert_eq!(work.ops, 23, "the second page-level draw of form 17 uses its cached scan");
}
