//! Synthetic regression fixtures for #3211; no external PDF or font assets.
use super::*;

/// Build one original synthetic page with hidden/shown groups, an OCMD and a form.
fn fixture(content: &str, form_oc: &str, config: &str) -> Document {
    fixture_names(content, form_oc, config, "/Form", "/AllOn", FORM_TEXT)
}

const FORM_TEXT: &str = "BT /F1 12 Tf 40 500 Td (FORM_SECRET) Tj ET";

fn fixture_names(content: &str, form_oc: &str, config: &str, subtype: &str, policy: &str, form_text: &str) -> Document {
    let page = stream("", content);
    let form = stream(&format!("/Type /XObject /Subtype {subtype} /BBox [0 0 600 800] {form_oc}"), form_text);
    build(&[
        &format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R 7 0 R] /D << {config} >> >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 5 0 R >> /XObject << /Fm 8 0 R >> /Properties << /Hidden 6 0 R /Shown 7 0 R /Member 9 0 R >> >> /Contents 4 0 R >>",
        &page,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "<< /Type /OCG /Name (Hidden) >>",
        "<< /Type /OCG /Name (Shown) >>",
        &form,
        &format!("<< /Type /OCMD /OCGs [6 0 R 7 0 R] /P {policy} >>"),
        "/Form",
        "/AllOn",
    ])
}

/// Read paragraph text through the same reader Office export uses.
fn texts(doc: &Document) -> Vec<String> {
    text::reading_blocks(doc, 0).unwrap().into_iter().map(|b| b.text).collect()
}

const OFF: &str = "/OFF [6 0 R] /ON [7 0 R]";

/// Checks that hidden optional content is absent from export and edit text.
#[test]
fn hidden_optional_content_is_absent_from_export_and_edit_text() {
    let doc = fixture(
        "BT /F1 12 Tf 40 700 Td (PUBLIC) Tj ET /OC /Hidden BDC BT /F1 12 Tf 40 680 Td (SECRET) Tj ET EMC /OC /Shown BDC BT /F1 12 Tf 40 600 Td (SHOWN) Tj ET EMC",
        "",
        OFF,
    );
    assert_eq!(texts(&doc), ["PUBLIC", "SHOWN"]);
    assert_eq!(text::text_lines(&doc, 0).unwrap().iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["PUBLIC", "SHOWN"]);
    let pages = pdfcraft_model::pages(&doc);
    let glyphs = text::glyph_text_lines(&doc, &pages[0]).unwrap();
    assert!(glyphs.iter().any(|line| line.text == "SECRET"), "the audit still reads retained glyphs");
}

/// Checks that hidden forms and forms called inside hidden spans are not exported.
#[test]
fn hidden_forms_and_forms_called_inside_hidden_spans_are_not_exported() {
    for (content, form_oc, expected) in [
        ("/Fm Do", "/OC 6 0 R", Vec::<&str>::new()),
        ("/OC /Hidden BDC /Fm Do EMC", "", vec![]),
        ("/OC /Shown BDC /Fm Do EMC", "", vec!["FORM_SECRET"]),
        ("/Fm Do", "/OC 7 0 R", vec!["FORM_SECRET"]),
    ] {
        assert_eq!(texts(&fixture(content, form_oc, OFF)), expected);
    }
}

/// Checks that hidden show operators still advance the visible text.
#[test]
fn hidden_show_operators_still_advance_the_visible_text() {
    let hidden = fixture("BT /F1 12 Tf 40 700 Td (BEFORE) Tj /OC /Hidden BDC (SECRET) Tj EMC (AFTER) Tj ET", "", OFF);
    let shown = fixture("BT /F1 12 Tf 40 700 Td (BEFORE) Tj (SECRET) Tj (AFTER) Tj ET", "", OFF);
    let before = text::text_lines(&shown, 0).unwrap();
    let after = text::text_lines(&hidden, 0).unwrap();
    assert!(!after.iter().any(|l| l.text.contains("SECRET")));
    // The final visible run must keep its original PDF position, not close up the hidden gap.
    assert_eq!(after.last().unwrap().rect[2], before.last().unwrap().rect[2]);
}

/// Checks that nested hidden spans do not reveal text when inner scopes end.
#[test]
fn nested_hidden_spans_do_not_reveal_text_when_inner_scopes_end() {
    let doc = fixture(
        "/OC /Hidden BDC /OC /Shown BDC BT /F1 12 Tf 40 700 Td (SECRET) Tj ET EMC /Span BMC BT /F1 12 Tf 40 600 Td (STILL_SECRET) Tj ET EMC EMC BT /F1 12 Tf 40 500 Td (PUBLIC) Tj ET",
        "",
        OFF,
    );
    assert_eq!(texts(&doc), ["PUBLIC"]);
    let open = fixture("BT /F1 12 Tf 40 700 Td (PUBLIC) Tj ET /OC /Hidden BDC BT /F1 12 Tf 40 600 Td (SECRET) Tj ET", "", OFF);
    assert_eq!(texts(&open), ["PUBLIC"]);
}

/// Checks that default off and on off overrides match rendering.
#[test]
fn default_off_and_on_off_overrides_match_rendering() {
    let content = "/OC /Hidden BDC BT /F1 12 Tf 40 700 Td (HIDDEN_GROUP) Tj ET EMC /OC /Shown BDC BT /F1 12 Tf 40 500 Td (SHOWN_GROUP) Tj ET EMC";
    assert_eq!(texts(&fixture(content, "", "/BaseState /OFF /ON [7 0 R]")), ["SHOWN_GROUP"]);
    assert!(texts(&fixture(content, "", "/BaseState /OFF /ON [7 0 R] /OFF [7 0 R]")).is_empty());
    assert_eq!(texts(&fixture(content, "", "")), ["HIDDEN_GROUP", "SHOWN_GROUP"]);
}

/// Checks that membership policies and single group membership are respected.
#[test]
fn membership_policies_and_single_group_membership_are_respected() {
    use pdfcraft_cos::{ObjRef, Object};
    for (groups, policy, visible) in [
        (vec![6, 7], "AnyOn", true),
        (vec![6, 7], "AllOn", false),
        (vec![6, 7], "AnyOff", true),
        (vec![6, 7], "AllOff", false),
        (vec![6], "AnyOn", false),
        (vec![6], "AnyOff", true),
    ] {
        let mut doc = fixture("/OC /Member BDC BT /F1 12 Tf 40 700 Td (MEMBER) Tj ET EMC", "", OFF);
        doc.update_dict(ObjRef::new(9, 0), |d| {
            d.set(b"P".to_vec(), Object::Name(policy.as_bytes().to_vec()));
            let refs: Vec<_> = groups.iter().map(|n| Object::Ref(ObjRef::new(*n, 0))).collect();
            d.set(b"OCGs".to_vec(), if refs.len() == 1 { refs[0].clone() } else { Object::Array(refs) });
        })
        .unwrap();
        assert_eq!(!texts(&doc).is_empty(), visible, "{groups:?} {policy}");
    }
}

/// Default View usage controls display and export even when static ON/OFF disagree.
#[test]
fn view_usage_overrides_static_default_layers_for_text() {
    use pdfcraft_cos::{Dict, ObjRef, Object};
    let content = "/OC /Hidden BDC BT /F1 12 Tf 40 700 Td (VIEW_ON) Tj ET EMC /OC /Shown BDC BT /F1 12 Tf 40 600 Td (VIEW_OFF) Tj ET EMC";
    for (application, expected, static_config) in [
        ("<< /Event /View /Category [/View] /OCGs [6 0 R 7 0 R] >>", "VIEW_ON", "/ON [6 0 R] /OFF [7 0 R]"),
        ("<< /Event /Print /Category [/View] /OCGs [6 0 R 7 0 R] >>", "VIEW_OFF", OFF),
        ("<< /Event /View /Category [/Print] /OCGs [6 0 R 7 0 R] >>", "VIEW_OFF", OFF),
    ] {
        let mut doc = fixture(content, "", &format!("{OFF} /AS [{application}]"));
        for (number, state) in [(6, "ON"), (7, "OFF")] {
            let mut view = Dict::new();
            view.set(b"ViewState".to_vec(), Object::name(state));
            let mut usage = Dict::new();
            usage.set(b"View".to_vec(), Object::Dict(view));
            doc.update_dict(ObjRef::new(number, 0), |d| d.set(b"Usage".to_vec(), Object::Dict(usage))).unwrap();
        }
        assert_eq!(texts(&doc), [expected]);
        assert_eq!(text::text_lines(&doc, 0).unwrap().iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), [expected]);
        // The actual renderer should draw the same page as the equivalent static configuration.
        let rendered = review_state_raster(&doc);
        assert!(rendered.as_chunks::<4>().0.iter().any(|pixel| pixel[..3] != [255, 255, 255]));
        assert_eq!(rendered, review_state_raster(&fixture(content, "", static_config)));
    }
}

/// A hidden adjustment-only show paints no glyph and must not suppress a visible logical replacement.
#[test]
fn hidden_adjustments_do_not_invalidate_actual_text_but_hidden_glyphs_do() {
    for (show, expected) in [("[-100] TJ", "Logical"), ("() Tj", "Logical"), ("[(Hidden)] TJ", "Visible")] {
        let doc =
            fixture(&format!("/Span <</ActualText (Logical)>> BDC BT /F1 12 Tf 40 700 Td (Visible) Tj /OC /Hidden BDC {show} EMC ET EMC"), "", OFF);
        assert_eq!(texts(&doc), [expected]);
        assert_eq!(text::text_lines(&doc, 0).unwrap()[0].text, expected);
    }
}

/// A mixed-font wrapper can contain a layer scope as well as a visible row. Editing
/// the visible row keeps both the hidden glyphs and their optional-content scope.
#[test]
fn replacing_a_visible_line_in_a_mixed_font_wrapper_keeps_hidden_source() {
    let mut doc = fixture("BT /F1 12 Tf 40 700 Td /PCEdLine BMC (Visible) Tj 0 -30 Td /OC /Hidden BDC (Retained) Tj EMC EMC ET", "", OFF);
    assert_eq!(texts(&doc), ["Visible"]);
    text::replace_line(&mut doc, 0, 0, "Edited").unwrap();
    let doc = reopen(&doc);
    assert_eq!(texts(&doc), ["Edited"]);
    let pages = pdfcraft_model::pages(&doc);
    let glyphs = text::glyph_text_lines(&doc, &pages[0]).unwrap();
    assert!(glyphs.iter().any(|line| line.text == "Retained"), "hidden source glyphs are still present");
}

#[test]
fn indirect_membership_policy_requires_both_groups() {
    let doc = fixture_names("BT /F1 12 Tf 40 700 Td (Visible) Tj /OC /Member BDC (Secret) Tj EMC ET", "", OFF, "/Form", "11 0 R", FORM_TEXT);
    assert_eq!(texts(&doc), ["Visible"]);
    assert_eq!(text::text_lines(&doc, 0).unwrap().iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), ["Visible"]);
}

#[test]
fn indirect_form_subtype_invalidates_replacement_over_hidden_glyphs() {
    let content = "/Span <</ActualText (Logical secret)>> BDC BT /F1 12 Tf 40 700 Td (Visible) Tj ET /Fm Do EMC";
    let doc = fixture_names(
        content,
        "/Resources << /Properties << /Hidden 6 0 R >> /Font << /F1 5 0 R >> >>",
        OFF,
        "10 0 R",
        "/AllOn",
        "/OC /Hidden BDC BT /F1 12 Tf 40 500 Td (Secret) Tj ET EMC",
    );
    assert_eq!(texts(&doc), ["Visible"]);
    assert_eq!(text::text_lines(&doc, 0).unwrap().iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), ["Visible"]);
    assert_eq!(texts(&fixture_names("/Fm Do", "", OFF, "10 0 R", "/AllOn", FORM_TEXT)), ["FORM_SECRET"]);
}
