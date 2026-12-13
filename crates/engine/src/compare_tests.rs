use std::sync::Arc;

use super::*;

/// A document from its objects (object 1 is the catalog).
fn document(objects: &[String]) -> pdfcraft_cos::Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    pdfcraft_cos::Document::open(Arc::new(out)).unwrap()
}

/// Two check boxes whose shown state is one round appearance stream, read once and shared; with
/// nothing left to read, a widget's shape is the form reader's (a check box is square), so a
/// file of thousands of widgets with appearances of their own can't make the export read them all.
#[test]
fn widget_shapes_are_read_once_per_stream_within_the_exports_budget() {
    let check = |t: &str, x: i32| {
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Btn /T ({t}) /Rect [{x} 10 {} 20] /P 3 0 R /MK << /BC [0] >> /AS /Off /AP << /N << /Off 7 0 R >> >> >>",
            x + 10
        )
    };
    let data = "0 G 5 0 m 7.8 0 10 2.2 10 5 c 10 7.8 7.8 10 5 10 c 2.2 10 0 7.8 0 5 c 0 2.2 2.2 0 5 0 c h S";
    let doc = document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [5 0 R 6 0 R] >>".into(),
        "<< /Length 0 >>\nstream\n\nendstream".into(),
        check("A", 10),
        check("B", 30),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {} >>\nstream\n{data}\nendstream", data.len()),
    ]);
    let fields = pdfcraft_forms::fields(&doc);
    let widgets: Vec<&pdfcraft_forms::Widget> = fields.iter().flat_map(|f| &f.widgets).collect();
    assert_eq!(widgets.len(), 2);

    let mut looks = Looks::new(&doc);
    for w in &widgets {
        assert!(widget_round(&doc, w, &mut looks), "drawn round");
        assert!(widget_look(&doc, w).0.is_some(), "round widgets retain their border");
    }
    assert_eq!(looks.shapes.len(), 1, "one stream, read once");
    assert_eq!(looks.bytes, MAX_LOOKS_BYTES - data.len());

    let mut spent = Looks::within(&doc, 0);
    let square = Some(pdfcraft_export::Stroke { color: [0.0; 3], width: 1.0, dashed: false });
    assert!(!widget_round(&doc, widgets[0], &mut spent), "the reader's shape: a square check box");
    assert_eq!(widget_look(&doc, widgets[0]), (square, None));
}

/// Three pages share one content stream, as a small hostile file can repeat expensive artwork
/// on arbitrarily many pages. Framing boxes must still select positioned layout after the shared
/// point budget is spent; simple underlines still flow and do not report unused artwork.
#[test]
fn word_shape_points_are_bounded_across_pages_without_changing_layout() {
    for framed in [true, false] {
        let mut data = String::from("BT /F1 10 Tf 20 100 Td (Label) Tj ET ");
        for x in 15..21 {
            if framed {
                data.push_str(&format!("{x} 95 60 20 re S "));
            } else {
                data.push_str(&format!("{x} 95 m 75 95 l S "));
            }
        }
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>".into(),
            format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        ]);
        let mut session = Session::new();
        let id = session.open("repeated-art.pdf", None, doc.bytes().clone(), None).unwrap();
        let d = session.get(id).unwrap();
        let cos = &d.editor.as_ref().unwrap().cos;
        let points_per_shape = if framed { 4 } else { 2 };
        // One whole page and one shape on the next page fit; the last page retains no shapes.
        let limit = 7 * points_per_shape;
        let (pages, dropped) = d.export_pages_with(false, 0, &mut pdfcraft_cos::ImageBudget::new(cos), true, limit, MAX_EXPORT_FIELD_BYTES);
        assert!(dropped.is_empty(), "shape omissions are reported by the writer, after choosing layout");
        assert_eq!(pages.iter().map(|p| p.shapes.len()).collect::<Vec<_>>(), [6, 1, 0]);
        let points: usize = pages.iter().flat_map(|p| &p.shapes).flat_map(|s| &s.paths).map(|(p, _)| p.len()).sum();
        assert_eq!(points, limit);
        assert_eq!(pages.iter().map(|p| p.art_truncated).collect::<Vec<_>>(), [false, true, true]);
        assert!(pages.iter().all(|p| p.art_framed == framed));
        assert!(pages.iter().all(|p| p.blocks.iter().any(|b| b.text == "Label")), "a point limit never drops text");
        let (_, dropped) = pdfcraft_export::docx_checked(&pages, "repeated artwork");
        assert_eq!(dropped, if framed { vec![1, 2] } else { vec![] });
    }
}

/// One PDF field can repeat its value or choices in widgets on many pages. The export must
/// charge each prepared copy before cloning, while keeping the layout of pages whose fields
/// no longer fit. A small budget exercises the same boundary without allocating hostile data.
#[test]
fn word_field_payload_is_bounded_across_pages_before_cloning_widgets() {
    for choice in [false, true] {
        let value = "value".repeat(400);
        let props = if choice { format!("/FT /Ch /V (v) /Opt [[(v) ({value})] (other)]") } else { format!("/FT /Tx /V ({value})") };
        let data = "BT /F1 10 Tf 20 100 Td (Label) Tj ET";
        let page = |widget: usize| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R /Annots [{widget} 0 R] >>"
            )
        };
        let widget = |page: usize| format!("<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [20 70 100 85] /P {page} 0 R >>");
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [8 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".into(),
            page(9),
            page(10),
            page(11),
            format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
            format!("<< /T (Repeated) {props} /Kids [9 0 R 10 0 R 11 0 R] >>"),
            widget(3),
            widget(4),
            widget(5),
        ]);
        let fields = pdfcraft_forms::fields(&doc);
        assert_eq!(fields.len(), 1);
        let limit = prepared_field_bytes(&fields[0]).unwrap();
        let mut session = Session::new();
        let id = session.open("repeated-field.pdf", None, doc.bytes().clone(), None).unwrap();
        let d = session.get(id).unwrap();
        let cos = &d.editor.as_ref().unwrap().cos;
        let (pages, dropped) = d.export_pages_with(false, 0, &mut pdfcraft_cos::ImageBudget::new(cos), true, MAX_EXPORT_SHAPE_POINTS, limit);
        assert_eq!(pages.iter().map(|p| p.fields.len()).collect::<Vec<_>>(), [1, 0, 0]);
        assert_eq!(pages.iter().map(|p| p.fields_truncated).collect::<Vec<_>>(), [false, true, true]);
        assert_eq!(dropped, [1, 2]);
        assert!(pages.iter().all(|p| p.blocks.iter().any(|b| b.text == "Label")), "a field limit never drops page text");
        let (_, dropped) = pdfcraft_export::docx_checked(&pages, "repeated field");
        assert_eq!(dropped, [1, 2], "pages with no retained fields still use positioned layout and report their loss");
    }
}

#[test]
fn word_fields_use_each_widgets_default_appearance() {
    let doc = document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /DR << /Font << /Helv 8 0 R /Cour 9 0 R >> >> >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [6 0 R 7 0 R] >>".into(),
        "<< /Length 0 >>\nstream\n\nendstream".into(),
        "<< /FT /Tx /T (Repeated) /DA (/Helv 12 Tf 0.5 g) /Q 1 /Kids [6 0 R 7 0 R] >>".into(),
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [10 10 100 30] /DA (/Cour 9 Tf 1 0 0 rg) /Q 2 >>".into(),
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [10 40 100 60] >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".into(),
    ]);
    let mut session = Session::new();
    let id = session.open("widget-fonts.pdf", None, doc.bytes().clone(), None).unwrap();
    let pages = session.get(id).unwrap().export_pages();
    assert_eq!(pages[0].fields.iter().map(|f| (f.font.as_str(), f.size)).collect::<Vec<_>>(), [("Courier", 9.0), ("Helvetica", 12.0)]);
    assert_eq!(pages[0].fields.iter().map(|f| (f.color, f.alignment)).collect::<Vec<_>>(), [([1.0, 0.0, 0.0], 2), ([0.5; 3], 1)]);
}

#[test]
fn word_widget_looks_decode_escaped_appearance_state_names() {
    for name in ["A#23B", "#FF"] {
        let data = "0 G 0.5 0.5 9 9 re S";
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [5 0 R] >>".into(),
            "<< /Length 0 >>\nstream\n\nendstream".into(),
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 32768 /T (Radio) /Rect [10 10 20 20] /MK << /BC [0] /BG [1] >> /AS /{name} /AP << /N << /{name} 6 0 R >> >> >>"
            ),
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {} >>\nstream\n{data}\nendstream", data.len()),
        ]);
        let fields = pdfcraft_forms::fields(&doc);
        let mut looks = Looks::new(&doc);
        assert!(!widget_round(&doc, &fields[0].widgets[0], &mut looks));
        let (border, background) = widget_look(&doc, &fields[0].widgets[0]);
        assert!(border.is_some(), "the square appearance must override the radio's round fallback: {name}");
        assert_eq!(background, Some([1.0; 3]));
        assert_eq!(looks.shapes.len(), 1);
    }
}

/// Read a deflated XML member of the Office package generated by this test.
fn office_part(zip: &[u8], name: &str) -> String {
    let at = |i: usize, n: usize| zip[i..i + n].iter().rev().fold(0usize, |v, b| v << 8 | *b as usize);
    let mut i = 0;
    while zip[i..].starts_with(b"PK\x03\x04") {
        let (size, name_len, extra_len) = (at(i + 18, 4), at(i + 26, 2), at(i + 28, 2));
        let data = i + 30 + name_len + extra_len;
        if &zip[i + 30..i + 30 + name_len] == name.as_bytes() {
            let bytes = pdfcraft_filters::decode(&[(pdfcraft_filters::Filter::Flate, Default::default())], &zip[data..data + size], 1 << 20).unwrap();
            return String::from_utf8(bytes).unwrap();
        }
        i = data + size;
    }
    panic!("{name} missing")
}

#[test]
fn word_export_omits_password_controls_and_reports_the_page() {
    let doc = document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [5 0 R] >>".into(),
        "<< /Length 0 >>\nstream\n\nendstream".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 8192 /T (Password) /V (never-export-this-secret) /Rect [10 10 100 30] >>".into(),
    ]);
    let mut session = Session::new();
    let id = session.open("password-field.pdf", None, doc.bytes().clone(), None).unwrap();
    let d = session.get(id).unwrap();
    let pages = d.export_pages();
    assert!(pages[0].fields.is_empty());
    assert!(pages[0].fields_truncated, "the page stays positioned even when its only control is omitted");
    let export = d.export_office_checked(OfficeFormat::Docx);
    assert_eq!(export.truncated_pages, [0]);
    let xml = office_part(&export.bytes, "word/document.xml");
    assert!(!xml.contains("never-export-this-secret"), "the saved XML must not disclose the password");
    assert!(!xml.contains("<w:sdt"), "no unmasked control or editable placeholder replaces the password field");
}

fn office_regression_single_field(props: &str, rect: &str, page: &str) -> pdfcraft_cos::Document {
    document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Annots [5 0 R] {page} >>"),
        "<< /Length 0 >>\nstream\n\nendstream".into(),
        format!("<< /Type /Annot /Subtype /Widget /T (Field) /Rect [{rect}] {props} >>"),
    ])
}

#[test]
fn office_regression_unsupported_and_off_crop_widgets_are_not_misrepresented() {
    for (props, rect, page, retained, reported) in [
        ("/FT /Tx /V (outside)", "10 10 30 30", "/CropBox [50 50 150 150]", false, false),
        ("/FT /Tx /V (partial)", "40 60 80 80", "/CropBox [50 50 150 150]", true, false),
        ("/FT /Ch /Ff 2097152 /V [(A) (B)] /Opt [(A) (B)]", "60 60 120 80", "", false, true),
        ("/FT /Tx /V (turned) /MK << /R 90 >>", "60 60 120 80", "", false, true),
        ("/FT /Tx /V (upright) /MK << /R 90 >>", "60 60 120 80", "/Rotate 90", true, false),
    ] {
        let doc = office_regression_single_field(props, rect, page);
        let mut session = Session::new();
        let id = session.open("widgets.pdf", None, doc.bytes().clone(), None).unwrap();
        let d = session.get(id).unwrap();
        let pages = d.export_pages();
        assert_eq!(!pages[0].fields.is_empty(), retained, "{props} {page}");
        assert_eq!(pages[0].fields_truncated, reported, "{props} {page}");
        assert_eq!(!d.export_office_checked(OfficeFormat::Docx).truncated_pages.is_empty(), reported);
    }
}

#[test]
fn office_regression_auto_sizing_fits_the_value_width() {
    for (requested, shrinks) in [(0, true), (10, false)] {
        let props = format!("/FT /Tx /DA (/Helv {requested} Tf 0 g) /V (WWWWWWWW)");
        let doc = office_regression_single_field(&props, "60 60 120 80", "");
        let mut session = Session::new();
        let id = session.open("auto-size.pdf", None, doc.bytes().clone(), None).unwrap();
        let pages = session.get(id).unwrap().export_pages();
        let size = pages[0].fields[0].size;
        if shrinks {
            assert!(size >= 4.0 && pdfcraft_fonts::helvetica_width("WWWWWWWW", size) <= 58.0 + 0.01, "{size}");
        } else {
            assert_eq!(size, 10.0);
        }
    }
}

#[test]
fn office_regression_square_boundaries_survive_curved_check_marks() {
    let ops = pdfcraft_content::parse(b"0 0 10 10 re S 2 3 m 3 1 4 1 5 4 c 6 7 l S").ops;
    assert!(!appearance_round(&ops));
    for background in ["", "1 g 0 0 10 10 re f "] {
        let data = format!("{background}5 0 m 7.8 0 10 2.2 10 5 c 10 7.8 7.8 10 5 10 c 2.2 10 0 7.8 0 5 c 0 2.2 2.2 0 5 0 c h S");
        assert!(appearance_round(&pdfcraft_content::parse(data.as_bytes()).ops), "{background}");
    }
}

#[test]
fn office_regression_choice_preparation_preserves_first_match_and_bounds_values() {
    let doc = office_regression_single_field("/FT /Ch /V [(same) (raw)] /Opt [[(same) (First)] [(same) (Second)]]", "10 10 100 30", "");
    let mut fields = pdfcraft_forms::fields(&doc);
    fields[0].value = vec!["same".into(), "raw".into()];
    let prepared = field_preparation(&fields[0]);
    assert_eq!(prepared.shown, ["First", "raw"]);
    assert!(prepared.bytes.is_some());
    fields[0].options = vec![("same".into(), "x".repeat(1024))];
    fields[0].value = vec!["same".into(); 32_768];
    let prepared = field_preparation(&fields[0]);
    assert!(prepared.bytes.is_none());
    assert!(prepared.shown.is_empty());
}

#[test]
fn review_button_fallback_is_budgeted_once_and_explicit_states_win() {
    let doc = office_regression_single_field("/FT /Btn", "10 10 100 30", "");
    let mut fields = pdfcraft_forms::fields(&doc);
    let f = &mut fields[0];
    f.value = (0..1000).map(|i| i.to_string()).collect();
    f.widgets[0].on_state = Some("999".into());
    let mut other = f.widgets[0].clone();
    other.on_state = Some("missing".into());
    f.widgets.push(other);
    for kind in [pdfcraft_forms::FieldKind::CheckBox, pdfcraft_forms::FieldKind::Radio] {
        f.kind = kind;
        let checked = |f: &pdfcraft_forms::Field| {
            let prepared = field_preparation(f);
            let mut looks = Looks::new(&doc);
            f.widgets
                .iter()
                .map(|w| match export_field(&doc, f, w, &|r| r, 1.0, &mut looks, &prepared).unwrap().kind {
                    pdfcraft_export::FieldKind::Check { checked, .. } | pdfcraft_export::FieldKind::Radio { checked, .. } => checked,
                    _ => panic!("expected a button"),
                })
                .collect::<Vec<_>>()
        };
        for w in &mut f.widgets {
            w.state = None;
        }
        assert_eq!(checked(f), [true, false]);
        let fallback = prepared_field_bytes(f).unwrap();
        f.widgets[0].state = Some("Off".into());
        f.widgets[1].state = Some("missing".into());
        assert_eq!(checked(f), [false, true]);
        let explicit = prepared_field_bytes(f).unwrap();
        assert!(fallback > explicit, "only widgets without /AS need the value index");
        f.widgets[0].state = None;
        assert!(field_preparation_within(f, &mut { explicit }).bytes.is_none());
    }
}

#[test]
fn only_selected_buttons_spend_the_word_export_budget() {
    let doc = office_regression_single_field("/FT /Btn", "10 10 30 30", "");
    let mut session = Session::new();
    let id = session.open("buttons.pdf", None, doc.bytes().clone(), None).unwrap();
    let d = session.docs.iter_mut().find(|d| d.id == id).unwrap();
    let mut field = d.form[0].clone();
    field.value = vec!["One".into(), "Two".into()];
    field.widgets[0].on_state = Some("Yes".into());
    field.widgets[0].state = Some("Yes".into());
    let limit = prepared_field_bytes(&field).unwrap();
    field.widgets.push(field.widgets[0].clone());
    field.widgets[1].tab = 1;

    // Neither an unused /V index nor a longer hidden state name should displace
    // the visible widget. When both are shown, the second needs the /V index.
    for (hidden, state, on, budget, expected) in
        [(true, None, "Two", limit, 1), (true, Some("Off"), "LongerHiddenName", limit, 1), (false, None, "Two", MAX_EXPORT_FIELD_BYTES, 2)]
    {
        field.widgets[1].hidden = hidden;
        field.widgets[1].state = state.map(str::to_owned);
        field.widgets[1].on_state = Some(on.into());
        d.form = vec![field.clone()].into();
        let cos = &d.editor.as_ref().unwrap().cos;
        let (pages, dropped) = d.export_pages_with(false, 0, &mut pdfcraft_cos::ImageBudget::new(cos), true, MAX_EXPORT_SHAPE_POINTS, budget);
        assert!(dropped.is_empty(), "hidden={hidden}, on-state={on}");
        assert_eq!(pages[0].fields.len(), expected);
        assert!(pages[0].fields.iter().all(|f| matches!(f.kind, pdfcraft_export::FieldKind::Check { checked: true, .. })));
    }
}

#[test]
fn office_regression_retained_form_tracks_edit_undo_and_redo() {
    let doc = office_regression_single_field("/FT /Tx /V (before) /DA (/Helv 10 Tf 0 g)", "10 10 150 30", "");
    let mut session = Session::new();
    let id = session.open("edited-field.pdf", None, doc.bytes().clone(), None).unwrap();
    let value = |session: &Session| {
        let pages = session.get(id).unwrap().export_pages();
        match &pages[0].fields[0].kind {
            pdfcraft_export::FieldKind::Text { value, .. } => value.clone(),
            _ => panic!("text field"),
        }
    };
    session.apply(id, Edit::SetFieldValue { name: "Field".into(), value: crate::FieldValue::Text("after".into()) }).unwrap();
    assert_eq!(value(&session), "after");
    session.undo(id).unwrap();
    assert_eq!(value(&session), "before");
    session.redo(id).unwrap();
    assert_eq!(value(&session), "after");
}

#[test]
fn office_regression_simple_html_bakes_flips_into_shared_pixels() {
    let mut source = image::RgbaImage::new(2, 2);
    for (i, pixel) in source.pixels_mut().enumerate() {
        *pixel = image::Rgba([i as u8 * 50, 0, 0, 100 + i as u8]);
    }
    let mut encoded = std::io::Cursor::new(Vec::new());
    source.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
    let bytes: Arc<[u8]> = Arc::from(encoded.into_inner());
    let im =
        |flip, rotation| pdfcraft_export::Image { ext: "png", bytes: bytes.clone(), rect: [0.0, 0.0, 20.0, 20.0], size: [20.0; 2], flip, rotation };
    let mut pages = vec![pdfcraft_export::Page {
        width: 200.0,
        height: 200.0,
        images: vec![im(true, 0.0), im(true, 0.0), im(true, 180.0), im(false, 180.0)],
        ..Default::default()
    }];
    let mut refused = pages.clone();
    let mut refused_pages = Vec::new();
    upright_html_images(&mut refused, &mut refused_pages, &mut pdfcraft_cos::ImageBudget::with_work(0));
    assert!(refused[0].images.is_empty());
    assert!(refused_pages.iter().all(|p| *p == 0) && !refused_pages.is_empty());
    let doc = pdfcraft_cos::Document::new_empty();
    let mut dropped = Vec::new();
    upright_html_images(&mut pages, &mut dropped, &mut pdfcraft_cos::ImageBudget::new(&doc));
    assert!(dropped.is_empty());
    assert!(Arc::ptr_eq(&pages[0].images[0].bytes, &pages[0].images[1].bytes));
    for (index, expected) in [(0, [100, 150, 0, 50]), (2, [50, 0, 150, 100]), (3, [150, 100, 50, 0])] {
        let output = image::load_from_memory(&pages[0].images[index].bytes).unwrap().into_rgba8();
        assert_eq!(output.pixels().map(|p| p[0]).collect::<Vec<_>>(), expected);
        assert!(output.pixels().all(|p| p[3] < 255), "alpha survives");
        assert_eq!(pages[0].images[index].upright_flips(), (false, false));
    }
    assert!(!pdfcraft_export::html_simple(&pages, "flipped").contains("style="));
}

#[test]
fn review_multiline_auto_size_uses_the_full_height() {
    let doc = office_regression_single_field("/FT /Tx /Ff 4096 /V (one\\ntwo\\nthree) /DA (/Helv 0 Tf)", "10 10 190 70", "");
    let mut session = Session::new();
    let id = session.open("multiline.pdf", None, doc.bytes().clone(), None).unwrap();
    let pages = session.get(id).unwrap().export_pages();
    assert_eq!(pages[0].fields[0].size, 12.0);
}

#[test]
fn review_appearance_bounds_use_the_graphics_state() {
    let data = "q 10 0 0 10 0 0 cm 0 0 1 1 re S Q 5 2 m 6.65 2 8 3.35 8 5 c 8 6.65 6.65 8 5 8 c 3.35 8 2 6.65 2 5 c 2 3.35 3.35 2 5 2 c h S";
    assert!(!appearance_round(&pdfcraft_content::parse(data.as_bytes()).ops));
}

#[test]
fn review_rounded_rectangles_are_not_ellipses() {
    let data = "2 0 m 8 0 l 9 0 10 1 10 2 c 10 8 l 10 9 9 10 8 10 c 2 10 l 1 10 0 9 0 8 c 0 2 l 0 1 1 0 2 0 c h S";
    assert!(!appearance_round(&pdfcraft_content::parse(data.as_bytes()).ops));
}

#[test]
fn review_choice_preparation_shares_a_document_budget() {
    let doc = office_regression_single_field("/FT /Ch /V (v) /Opt [[(v) (Shown)]]", "10 10 100 30", "");
    let mut fields = pdfcraft_forms::fields(&doc);
    fields[0].value = vec![String::new(); 1000];
    let mut budget = 25_000;
    let first = field_preparation_within(&fields[0], &mut budget);
    assert!(first.bytes.is_some());
    assert_eq!(first.shown.len(), 1000);
    let second = field_preparation_within(&fields[0], &mut budget);
    assert!(second.bytes.is_none());
    assert!(second.shown.is_empty());
}

#[test]
fn review_appearance_only_rectangles_and_empty_radios_keep_their_boundaries() {
    for (kind, data, border) in [("/FT /Tx", "0 0 10 10 re S", true), ("/FT /Btn /Ff 32768 /BS << /W 0 >>", "", false)] {
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] >>".into(),
            "null".into(),
            format!("<< /Type /Annot /Subtype /Widget {kind} /T (Field) /Rect [10 10 20 20] /P 3 0 R /AS /Off /AP << /N << /Off 6 0 R >> >> >>"),
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {} >>\nstream\n{data}\nendstream", data.len()),
        ]);
        let mut session = Session::new();
        let id = session.open("appearance.pdf", None, doc.bytes().clone(), None).unwrap();
        let pages = session.get(id).unwrap().export_pages();
        assert_eq!(pages[0].fields[0].border.is_some(), border);
        assert_eq!(pages[0].fields[0].round, !border);
    }
}

#[test]
fn review_nested_paths_and_images_share_the_source_paint_order() {
    for image_first in [true, false] {
        let data = if image_first { "/Im Do 0 0 1 1 re S" } else { "0 0 1 1 re S /Im Do" };
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /XObject << /Fm 5 0 R >> >> >>".into(),
            "<< /Length 6 >>\nstream\n/Fm Do\nendstream".into(),
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Im 6 0 R >> >> /Length {} >>\nstream\n{data}\nendstream", data.len()),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode /Length 3 >>\nstream\nFF>\nendstream".into(),
        ]);
        let mut session = Session::new();
        let id = session.open("paint.pdf", None, doc.bytes().clone(), None).unwrap();
        let pages = session.get(id).unwrap().export_pages();
        use pdfcraft_export::Paint::{Image, Shape};
        assert_eq!(pages[0].paint_order, if image_first { vec![Image(0), Shape(0)] } else { vec![Shape(0), Image(0)] });
    }
}

#[test]
fn review_simple_html_uses_one_budget_for_all_final_images() {
    let source = image::RgbaImage::from_pixel(2, 2, image::Rgba([50, 10, 20, 255]));
    let mut encoded = std::io::Cursor::new(Vec::new());
    source.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
    let bytes: Arc<[u8]> = Arc::from(encoded.into_inner());
    for first_flip in [true, false] {
        let im =
            |flip| pdfcraft_export::Image { ext: "png", bytes: bytes.clone(), rect: [0.0, 0.0, 20.0, 20.0], size: [20.0; 2], flip, rotation: 0.0 };
        let mut pages = vec![pdfcraft_export::Page { images: vec![im(first_flip), im(!first_flip)], ..Default::default() }];
        let mut dropped = Vec::new();
        upright_html_images_within(&mut pages, &mut dropped, &mut pdfcraft_cos::ImageBudget::with_work(1 << 20), bytes.len());
        assert_eq!(pages[0].images.len(), 1);
        assert_eq!(dropped, [0]);
    }
}

#[test]
fn review_simple_html_bounds_expanded_rgba_before_decoding() {
    // A grayscale PNG fits the sample limit but would expand to 100 MiB of RGBA.
    // Only its header is needed: the converter must reject before paying for decode work.
    let mut bytes = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut bytes),
        &vec![0; 5120 * 5120],
        5120,
        5120,
        image::ExtendedColorType::L8,
    )
    .unwrap();
    let im = pdfcraft_export::Image { ext: "png", bytes: Arc::from(bytes), rect: [0.0, 0.0, 20.0, 20.0], size: [20.0; 2], flip: true, rotation: 0.0 };
    let mut pages = vec![pdfcraft_export::Page { images: vec![im], ..Default::default() }];
    let mut dropped = Vec::new();
    let mut work = pdfcraft_cos::ImageBudget::with_work(1);
    upright_html_images(&mut pages, &mut dropped, &mut work);
    assert_eq!(work.refused(), 0, "oversized RGBA is rejected before charging decode work");
    assert!(pages[0].images.is_empty());
    assert_eq!(dropped, [0]);
}

fn review_followup_field_doc(props: &str, appearance: &str) -> pdfcraft_cos::Document {
    document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] >>".into(),
        "null".into(),
        format!("<< /Type /Annot /Subtype /Widget /T (Field) /Rect [10 10 110 30] /P 3 0 R /AP << /N 6 0 R >> {props} >>"),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 20] /Length {} >>\nstream\n{appearance}\nendstream", appearance.len()),
    ])
}

#[test]
fn review_followup_formatted_values_and_selected_option_survive() {
    for (props, expected) in [
        ("/FT /Tx /V (1234.5) /AA << /F << /S /JavaScript /JS (AFNumber_Format\\(2, 0, 0, 0, \\\"$\\\", true\\);) >> >>", "$1,234.50"),
        ("/FT /Tx /V (unformatted)", "unformatted"),
        ("/FT /Ch /V (same) /I [1] /Opt [[(same) (First)] [(same) (Second)]]", "Second"),
    ] {
        let doc = review_followup_field_doc(props, "");
        let mut session = Session::new();
        let id = session.open("field.pdf", None, doc.bytes().clone(), None).unwrap();
        let pages = session.get(id).unwrap().export_pages();
        let field = &pages[0].fields[0];
        match &field.kind {
            pdfcraft_export::FieldKind::Text { value, .. } | pdfcraft_export::FieldKind::Choice { value, .. } => assert_eq!(value, expected),
            _ => panic!("wrong field kind"),
        }
        // The field's control shows that value as its text.
        let zip = pdfcraft_export::docx(&pages, "Formatted");
        assert!(office_part(&zip, "word/document.xml").contains(&format!(">{expected}</w:t>")));
    }
}

#[test]
fn review_followup_appearance_backgrounds_and_legacy_width() {
    for (props, appearance, background, border) in [
        ("/FT /Tx", "1 0 0 rg 0 0 100 20 re f", Some([1.0, 0.0, 0.0]), None),
        ("/FT /Tx /MK << /BG [0 1 0] >>", "1 0 0 rg 0 0 100 20 re f", Some([0.0, 1.0, 0.0]), None),
        ("/FT /Tx", "1 0 0 rg 45 5 10 10 re f", None, None),
        ("/FT /Tx /MK << /BC [0] >> /Border [0 0 0]", "", None, None),
        ("/FT /Tx /MK << /BC [0] >> /Border [0 0 0] /BS << /W 2 >>", "", None, Some(2.0)),
    ] {
        let doc = review_followup_field_doc(props, appearance);
        let fields = pdfcraft_forms::fields(&doc);
        let f = &fields[0];
        let exported = export_field(&doc, f, &f.widgets[0], &|r| r, 1.0, &mut Looks::new(&doc), &field_preparation(f)).unwrap();
        assert_eq!(exported.background, background, "{props}: {appearance}");
        assert_eq!(exported.border.map(|s| s.width), border, "{props}");
    }
}

#[test]
fn review_appearance_box_clips_outside_strokes_before_selecting_a_border() {
    for (data, border) in [
        ("120 0 100 20 re S", None),
        ("1 0 0 1 120 0 cm 0 0 100 20 re S", None),
        ("120 0 100 20 re 1 1 m 99 19 l S", None),
        ("q 0 0 300 300 re W n 120 0 100 20 re S Q", None),
        ("1 0 0 RG 120 0 100 20 re S 0 1 0 RG 5 4 90 12 re S", Some([0.0, 1.0, 0.0])),
    ] {
        let doc = review_followup_field_doc("/FT /Tx", data);
        let look = Looks::new(&doc).shape(&doc, ObjRef { num: 6, generation: 0 }).unwrap();
        assert_eq!(look.border.map(|s| s.color), border, "{data}");
    }
}

#[test]
fn review_an_open_stroke_does_not_replace_a_closed_border() {
    for (data, border) in [
        ("1 1 m 99 19 l S", None),
        ("0 1 0 RG 5 4 90 12 re S 1 0 0 RG 1 1 m 99 19 l S", Some([0.0, 1.0, 0.0])),
        ("1 1 m 99 19 l S 0 1 0 RG 5 4 90 12 re S", Some([0.0, 1.0, 0.0])),
    ] {
        let doc = review_followup_field_doc("/FT /Tx", data);
        let look = Looks::new(&doc).shape(&doc, ObjRef { num: 6, generation: 0 }).unwrap();
        assert_eq!(look.border.map(|s| s.color), border, "{data}");
    }
}

/// A border drawn in an appearance is as wide on the page as the appearance's box makes it,
/// wherever in the box it is drawn: the box, through the stream's matrix, is what a viewer fits
/// to the widget's rectangle.
#[test]
fn review_an_appearance_border_scales_with_its_box_not_with_its_own_path() {
    let width = |form: &str, data: &str| {
        let doc = document(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R] >>".into(),
            "null".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Field) /Rect [10 10 110 30] /P 3 0 R /AP << /N 6 0 R >> >>".into(),
            format!("<< /Type /XObject /Subtype /Form {form} /Length {} >>\nstream\n{data}\nendstream", data.len()),
        ]);
        let fields = pdfcraft_forms::fields(&doc);
        let f = &fields[0];
        export_field(&doc, f, &f.widgets[0], &|r| r, 1.0, &mut Looks::new(&doc), &field_preparation(f)).unwrap().border.unwrap().width
    };
    let around = width("/BBox [0 0 100 20]", "1 w 0 0 100 20 re S");
    let inset = width("/BBox [0 0 100 20]", "1 w 20 5 60 10 re S");
    assert!((inset - around).abs() < 1e-9, "an inset border is no wider: {inset} and {around}");
    // Fitting the transformed box to the widget undoes an unequal stretch along either axis.
    for matrix in ["4 0 0 1 0 0", "1 0 0 3 10 5", "0 4 -1 0 0 0"] {
        let bbox = if matrix.starts_with("0 ") { "20 100" } else { "100 20" };
        let scaled = width(&format!("/BBox [0 0 {bbox}] /Matrix [{matrix}]"), &format!("1 w 0 0 {bbox} re S"));
        assert!((scaled - around).abs() < 1e-9, "{matrix}: {scaled} and {around}");
    }
    // A box half the widget's size is drawn twice as large, by the fit or by its matrix.
    for form in ["/BBox [0 0 50 10]", "/BBox [0 0 50 10] /Matrix [2 0 0 2 0 0]"] {
        let doubled = width(form, "1 w 10 2 30 5 re S");
        assert!((doubled - 2.0 * around).abs() < 1e-9, "{form}: {doubled} and {around}");
    }
}

/// A fill is a field's background only when it covers the appearance's box: points that touch
/// every corner without going round it (a bow tie, a side drawn twice) fill part of it.
#[test]
fn review_only_a_fill_that_goes_round_the_box_is_a_background() {
    for (appearance, background) in [
        ("1 0 0 rg 0 0 m 100 0 l 100 20 l 0 20 l f", true),
        ("1 0 0 rg 0 0 m 100 20 l 100 0 l 0 20 l f", false),
        ("1 0 0 rg 0 0 m 100 0 l 0 0 l 0 20 l 100 20 l f", false),
    ] {
        let doc = review_followup_field_doc("/FT /Tx", appearance);
        let fields = pdfcraft_forms::fields(&doc);
        let f = &fields[0];
        let exported = export_field(&doc, f, &f.widgets[0], &|r| r, 1.0, &mut Looks::new(&doc), &field_preparation(f)).unwrap();
        assert_eq!(exported.background.is_some(), background, "{appearance}");
    }
}

/// A radio group has as many buttons as the export keeps of it: one cut by the field budget is
/// not counted, so the button that stays doesn't claim a choice the document doesn't hold.
#[test]
fn review_a_radio_group_counts_the_buttons_the_budget_keeps() {
    let widget = |x: usize, state: &str| {
        format!(
            "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [{x} 70 {} 85] /P 3 0 R /AS /Off /AP << /N << /{state} 8 0 R /Off 8 0 R >> >> >>",
            x + 15
        )
    };
    let doc = document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [6 0 R 7 0 R] >>".into(),
        "null".into(),
        "<< /T (Size) /FT /Btn /Ff 32768 /Kids [6 0 R 7 0 R] >>".into(),
        widget(20, "S"),
        widget(60, "M"),
        "<< /Type /XObject /Subtype /Form /BBox [0 0 15 15] /Length 0 >>\nstream\n\nendstream".into(),
    ]);
    let fields = pdfcraft_forms::fields(&doc);
    let one = prepared_field_bytes(&fields[0]).unwrap();
    let mut session = Session::new();
    let id = session.open("radio.pdf", None, doc.bytes().clone(), None).unwrap();
    let d = session.get(id).unwrap();
    let cos = &d.editor.as_ref().unwrap().cos;
    for (budget, kept) in [(MAX_EXPORT_FIELD_BYTES, 2), (one, 1)] {
        let (pages, _) = d.export_pages_with(false, 0, &mut pdfcraft_cos::ImageBudget::new(cos), true, MAX_EXPORT_SHAPE_POINTS, budget);
        let buttons: Vec<usize> = pages[0]
            .fields
            .iter()
            .map(|f| match f.kind {
                pdfcraft_export::FieldKind::Radio { buttons, .. } => buttons,
                _ => panic!("not a radio button: {f:?}"),
            })
            .collect();
        assert_eq!(buttons, vec![kept; kept]);
    }
}

/// A widget on a layer the default configuration turns off is not shown, so neither it nor its
/// value is exported; the same widget is exported when its layer is on. Nothing was cut short
/// either way, so the page is not listed.
#[test]
fn review_a_widget_on_a_layer_that_is_off_is_not_exported() {
    for (config, membership, names) in [
        ("/OFF [7 0 R]", "7 0 R", vec!["Shown"]),
        ("/ON [7 0 R]", "7 0 R", vec!["Layered", "Shown"]),
        ("/OFF [7 0 R] /Intent []", "7 0 R", vec!["Layered", "Shown"]),
        ("/OFF [7 0 R]", "9 0 R", vec!["Shown"]),
        ("/OFF [7 0 R] /Intent /All", "9 0 R", vec!["Layered", "Shown"]),
    ] {
        let doc = document(&[
            format!(
                "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] >> /OCProperties << /OCGs [7 0 R 8 0 R] /D << {config} >> >> >>"
            ),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R 6 0 R] >>".into(),
            "null".into(),
            format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (Layered) /V (kept from view) /Rect [10 10 110 30] /P 3 0 R /OC {membership} >>"),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Shown) /V (on the page) /Rect [10 50 110 70] /P 3 0 R >>".into(),
            "<< /Type /OCG /Name (Internal) >>".into(),
            "<< /Type /OCG /Name (Layout) /Intent /Design >>".into(),
            "<< /Type /OCMD /OCGs [7 0 R 8 0 R] /P /AnyOn >>".into(),
        ]);
        let mut session = Session::new();
        let id = session.open("layers.pdf", None, doc.bytes().clone(), None).unwrap();
        let d = session.get(id).unwrap();
        let mut exported: Vec<String> = d.export_pages().iter().flat_map(|p| p.fields.iter().map(|f| f.name.clone())).collect();
        exported.sort();
        assert_eq!(exported, names, "{config} {membership}");
        let word = d.export_office_checked(OfficeFormat::Docx);
        assert_eq!(word.truncated_pages, Vec::<usize>::new(), "{config} {membership}");
        assert_eq!(office_part(&word.bytes, "word/document.xml").contains("kept from view"), names.contains(&"Layered"), "{config} {membership}");
    }
}

#[test]
fn review_followup_oversized_direct_and_indirect_widget_colors_are_rejected() {
    use pdfcraft_cos::{Dict, Object};
    let mut doc = review_followup_field_doc("/FT /Tx", "");
    let fields = pdfcraft_forms::fields(&doc);
    let w = &fields[0].widgets[0];
    for indirect in [false, true] {
        let color = Object::Array(vec![Object::Int(0); 100_000]);
        let color = if indirect { Object::Ref(doc.add(color)) } else { color };
        doc.update_dict(w.obj, |d| {
            d.set(b"MK".to_vec(), Object::Dict(Dict::from_iter([(b"BC".to_vec(), color)])));
        })
        .unwrap();
        assert_eq!(widget_look(&doc, w), (None, None));
    }
    assert_eq!(mk_colour(&doc, Some(&Object::Array(vec![Object::Int(0), Object::Int(1), Object::Int(0)]))), Some([0.0, 1.0, 0.0]));
}

#[test]
fn review_positioned_ocr_is_searchable_without_painting_over_the_scan() {
    let data = "q 200 0 0 200 0 0 cm /Scan Do Q BT /F1 12 Tf 10 160 Td 3 Tr (Recognised) Tj 0 Tr 0 -30 Td (Visible) Tj \
                3 Tr (Overlay) Tj 0 -30 Td (Index) Tj 0 Tr (Caption) Tj ET";
    let doc = document(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [7 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 5 0 R >> /XObject << /Scan 6 0 R >> >> /Contents 4 0 R /Annots [7 0 R] >>".into(),
        format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\nX\nendstream".into(),
        "<< /Type /Annot /Subtype /Widget /T (Name) /FT /Tx /Rect [20 20 100 40] /P 3 0 R >>".into(),
    ]);
    let mut session = Session::new();
    let id = session.open("scan.pdf", None, doc.bytes().clone(), None).unwrap();
    let xml = office_part(&session.get(id).unwrap().export_office(OfficeFormat::Docx), "word/document.xml");
    assert!(xml.contains("<pic:pic"));
    for (text, hidden) in [("Recognised", true), ("Visible", false), ("Overlay", true), ("Index", true), ("Caption", false)] {
        let runs: Vec<_> = xml.split("</w:r>").filter(|r| r.contains(text)).collect();
        assert!(!runs.is_empty(), "missing {text}");
        for run in runs {
            assert_eq!(run.contains("<w:vanish"), hidden, "{text}");
        }
    }
}

#[test]
fn review_followup_upright_text_on_rotated_page_has_zero_angle() {
    let data = "BT /F1 12 Tf 0 -1 1 0 100 160 Tm (Upright) Tj ET";
    let doc = document(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Rotate 270 /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ]);
    let mut session = Session::new();
    let id = session.open("upright.pdf", None, doc.bytes().clone(), None).unwrap();
    let pages = session.get(id).unwrap().export_pages();
    assert!(!pages[0].lines.is_empty());
    assert!(pages[0].lines.iter().all(|b| b.rotation.abs() < 0.01));
    assert!(!office_part(&pdfcraft_export::docx(&pages, "Upright"), "word/document.xml").contains("<v:textbox"));
}

#[test]
fn review_followup_only_page_eligible_fields_spend_preparation_bytes() {
    let mut doc = review_followup_field_doc("/FT /Tx /V (fits)", "");
    let mut page = doc.get(pdfcraft_cos::ObjRef { num: 3, generation: 0 }).as_dict().unwrap().clone();
    page.remove(b"Annots");
    let second = doc.add(pdfcraft_cos::Object::Dict(page));
    doc.update_dict(pdfcraft_cos::ObjRef { num: 2, generation: 0 }, |d| {
        d.set(
            b"Kids".to_vec(),
            pdfcraft_cos::Object::Array(vec![
                pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef { num: 3, generation: 0 }),
                pdfcraft_cos::Object::Ref(second),
            ]),
        );
        d.set(b"Count".to_vec(), pdfcraft_cos::Object::Int(2));
    })
    .unwrap();
    let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap());
    let mut session = Session::new();
    let id = session.open("eligible.pdf", None, bytes, None).unwrap();
    let d = session.docs.iter_mut().find(|d| d.id == id).unwrap();
    let mut filler = d.form[0].clone();
    let mut widget = filler.widgets[0].clone();
    filler.widgets = (0..pdfcraft_export::MAX_DOCX_PAGE_SHAPES)
        .map(|tab| {
            let mut w = widget.clone();
            w.tab = tab;
            w
        })
        .collect();
    let mut discarded = d.form[0].clone();
    discarded.widgets[0].tab = pdfcraft_export::MAX_DOCX_PAGE_SHAPES;
    discarded.name = "Discarded".into();
    discarded.kind = pdfcraft_forms::FieldKind::Combo;
    discarded.value = vec!["large".into(); 2000];
    let mut shared = d.form[0].clone();
    shared.name = "Shared".into();
    shared.widgets[0].tab = pdfcraft_export::MAX_DOCX_PAGE_SHAPES + 1;
    widget.page = Some(1);
    widget.tab = 0;
    shared.widgets.push(widget);
    let mut budget = MAX_EXPORT_FIELD_BYTES;
    let first = field_preparation_within(&filler, &mut budget);
    let second = field_preparation_within(&shared, &mut budget);
    let limit = MAX_EXPORT_FIELD_BYTES - budget + first.bytes.unwrap() * pdfcraft_export::MAX_DOCX_PAGE_SHAPES + second.bytes.unwrap();
    d.form = vec![filler, discarded, shared].into();
    let cos = &d.editor.as_ref().unwrap().cos;
    let (pages, dropped) = d.export_pages_with(false, 0, &mut pdfcraft_cos::ImageBudget::new(cos), true, MAX_EXPORT_SHAPE_POINTS, limit);
    assert_eq!(pages[0].fields.len(), pdfcraft_export::MAX_DOCX_PAGE_SHAPES);
    assert_eq!(pages[1].fields.len(), 1);
    assert_eq!(pages[1].fields[0].name, "Shared");
    assert_eq!(dropped, [0]);
}

#[test]
fn review_followup_compound_fill_rule_reaches_the_writer() {
    for (operator, even_odd) in [("f*", true), ("f", false)] {
        let data = format!("10 10 100 100 re 30 30 40 40 re {operator}");
        let mut doc = review_followup_field_doc("/FT /Tx", "");
        let stream = doc.add(pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), data.as_bytes())));
        doc.update_dict(pdfcraft_cos::ObjRef { num: 3, generation: 0 }, |d| d.set(b"Contents".to_vec(), pdfcraft_cos::Object::Ref(stream))).unwrap();
        let mut session = Session::new();
        let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap());
        let id = session.open("hole.pdf", None, bytes, None).unwrap();
        let pages = session.get(id).unwrap().export_pages();
        assert_eq!(pages[0].shapes[0].even_odd, even_odd);
        assert_eq!(pages[0].shapes[0].paths.len(), 2);
    }
}

#[test]
fn mark_differences_marks_each_occurrence() {
    let build = |second: &str| -> Vec<u8> {
        let first_text = "Rate 950";
        let second_text = second;
        let c1 = format!("BT /F1 12 Tf 100 700 Td ({first_text}) Tj ET");
        let c2 = format!("BT /F1 12 Tf 100 700 Td ({second_text}) Tj ET");
        let o1 = "<< /Type /Catalog /Pages 2 0 R >>".to_string();
        let o2 = "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string();
        let o3 = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>".to_string();
        let o4 = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>".to_string();
        let o5 = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string();
        let o6 = format!("<< /Length {} >>\nstream\n{}\nendstream", c1.len(), c1);
        let o7 = format!("<< /Length {} >>\nstream\n{}\nendstream", c2.len(), c2);
        let objects = [o1, o2, o3, o4, o5, o6, o7];
        let mut pdf = String::new();
        pdf.push_str("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for obj in &objects {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", offsets.len(), obj));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 8\n0000000000 65535 f \n");
        for off in offsets {
            pdf.push_str(&format!("{:010} 00000 n \n", off));
        }
        pdf.push_str(&format!("trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", xref));
        pdf.into_bytes()
    };

    let old_bytes = build("Rate 900");
    let new_bytes = build("Rate 950");

    let mut session = Session::new();
    let old = session.open("old.pdf", None, Arc::new(old_bytes), None).unwrap();
    let new = session.open("new.pdf", None, Arc::new(new_bytes), None).unwrap();

    let marked = session.mark_differences_of(old, new, &[]).unwrap();
    assert_eq!(marked, 1);

    let doc = session.get(new).unwrap();
    assert!((0..2).any(|i| doc.comment_props(1, i).is_some()));
    assert!((0..2).all(|i| doc.comment_props(0, i).is_none()));
}
