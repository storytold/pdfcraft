//! XFA forms (#60): a dynamic form is laid out from its template and says so; a static one takes
//! its values from the XFA data; one whose template can't be read says that instead of silently
//! showing a placeholder page.

use craft::ui::runtime::{env::WindowKey, toast};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
// PLAN: assumed `pdfcraft_ui_egui::JsDialog` with `Console` (pdf-forms-w17)
use pdfcraft_ui_egui::{JsDialog, PdfCraftApp};

/// A one-page PDF with a proper xref; `acroform` is the catalog's /AcroForm (or empty), `extra`
/// more catalog entries, `objects` extra objects numbered from 5.
fn pdf(acroform: &str, extra: &str, objects: &[&str]) -> Vec<u8> {
    let mut objs: Vec<String> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {acroform} {extra} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R >>".into(),
        "<< /Length 0 >>\nstream\n\nendstream".into(),
    ];
    objs.extend(objects.iter().map(ToString::to_string));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

const XFA_PACKET: &str = "<< /Length 52 >>\nstream\n<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"></xdp:xdp>\nendstream";

fn open(bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, bytes).expect("opens");
            app
        }
    });
    h.run_steps(4);
    h
}

fn xfa(h: &Harness<'static, PdfCraftApp>) -> Option<pdfcraft_render::Xfa> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().info.xfa
}

#[test]
fn a_dynamic_xfa_form_is_laid_out_and_filled() {
    let h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template(2)));
    assert_eq!(xfa(&h), Some(pdfcraft_render::Xfa::Dynamic));
    h.get_by_label_contains("laid out from its template: 2 pages, 11 fields");
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert_eq!(doc.info.pages.len(), 2);
    assert!(doc.form.iter().any(|f| f.name == "familyName"));
    // The notice offers the highlight toggle, like any form; highlights are on by default.
    h.get_by_label("Hide field highlights");
}

#[test]
fn a_dynamic_xfa_form_says_when_laying_it_out_took_its_usage_rights_off() {
    let xdp = pdfcraft_xfa::fixtures::template(2);
    let h = open(pdfcraft_xfa::fixtures::usage_rights_shell(&xdp, "", false));
    // The note starts its own sentence after the layout's.
    h.get_by_label_contains("laid out from its template: 2 pages, 11 fields. The form's usage rights were removed");
}

#[test]
fn a_dynamic_xfa_form_says_its_page_is_a_placeholder() {
    // No fields, the form lives in the XFA packets (an array of name/stream pairs here), but
    // the packets hold no template: the placeholder page stays, with a notice.
    let h = open(pdf("/AcroForm << /Fields [] /XFA [(template) 5 0 R] >>", "/NeedsRendering true", &[XFA_PACKET]));
    assert_eq!(xfa(&h), Some(pdfcraft_render::Xfa::Dynamic));
    h.get_by_label_contains("dynamic XFA form");
    // Without /NeedsRendering, no fields still means nothing to fill but the placeholder.
    let h = open(pdf("/AcroForm << /Fields [] /XFA 5 0 R >>", "", &[XFA_PACKET]));
    assert_eq!(xfa(&h), Some(pdfcraft_render::Xfa::Dynamic));
}

#[test]
fn a_static_xfa_form_is_filled_from_its_data_and_says_so() {
    let field = "<< /FT /Tx /T (name) /Rect [20 20 200 40] /Type /Annot /Subtype /Widget /P 3 0 R >>";
    let h = open(pdf("/AcroForm << /Fields [6 0 R] /XFA 5 0 R >>", "", &[XFA_PACKET, field]));
    assert_eq!(xfa(&h), Some(pdfcraft_render::Xfa::Static));
    h.get_by_label_contains("XFA data are kept in step");
    // Values saved in the datasets by another viewer show up in the fields.
    let h = open(pdfcraft_xfa::fixtures::static_shell("<form1><page1><name>Ada</name><agree>1</agree></page1></form1>"));
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert_eq!(doc.form.iter().find(|f| f.name == "form1[0].page1[0].name[0]").unwrap().value, vec!["Ada".to_string()]);
    assert_eq!(doc.form.iter().find(|f| f.name == "form1[0].page1[0].agree[0]").unwrap().value, vec!["1".to_string()]);
    assert!(!doc.dirty);
    // The highlight toggle (on by default, so it reads "Hide") is still in the notice.
    h.get_by_label("Hide field highlights");
}

#[test]
fn ordinary_forms_and_documents_have_no_xfa_notice() {
    let field = "<< /FT /Tx /T (name) /Rect [20 20 200 40] /Type /Annot /Subtype /Widget /P 3 0 R >>";
    let h = open(pdf("/AcroForm << /Fields [5 0 R] >>", "", &[field]));
    assert_eq!(xfa(&h), None);
    assert!(h.query_by_label_contains("XFA").is_none());
    h.get_by_label_contains("interactive form fields");
    // A malformed /XFA (a number) still counts as XFA; it never crashes the open.
    let h = open(pdf("/AcroForm << /Fields [] /XFA 42 >>", "", &[]));
    assert_eq!(xfa(&h), Some(pdfcraft_render::Xfa::Dynamic));
}

/// Click the centre of a field's widget.
fn click_field(h: &mut Harness<'static, PdfCraftApp>, name: &str) {
    let p = {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        let f = doc.form.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}"));
        pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[0], &doc.info, f, 0).expect("on screen").center()
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(4);
}

/// Clicking an XFA check box or radio button in the app runs its click script after its change
/// script; the script's message shows.
#[test]
fn xfa_check_box_and_radio_clicks_run_their_click_scripts_in_the_app() {
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::toggle_template()));
    crate::support::settle(&mut h);
    // What the scripts have written to the form's log field so far.
    let log = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == "log").and_then(|f| f.value.first().cloned()).unwrap_or_default()
    };
    click_field(&mut h, "agree");
    assert_eq!(log(&h), "change 1;click 1;", "console: {:?}", h.state().js_console.log);
    assert!(h.query_by_label_contains("Agreed").is_some(), "the click script's message shows");
    // The second radio button of the group.
    let p = {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        let f = doc.form.iter().find(|f| f.name == "answer").expect("the radio group");
        pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[0], &doc.info, f, 1).expect("on screen").center()
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(4);
    assert!(log(&h).ends_with("group click;no click;no exit;group exit;"), "{}", log(&h));
}

/// Clicking an XFA button in the app runs its click script: one adds a row, another shows its
/// message as a notice.
#[test]
fn xfa_buttons_run_their_scripts_in_the_app() {
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template()));
    crate::support::settle(&mut h);
    let names = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().map(|f| f.name.clone()).collect::<Vec<_>>()
    };
    assert!(!names(&h).iter().any(|n| n == "amount_2"));
    click_field(&mut h, "addRow");
    until(&mut h, "the row is added", |h| names(h).iter().any(|n| n == "amount_2"));
    // The message box shows in a dialog, as an AcroForm script's app.alert does, and OK closes it.
    click_field(&mut h, "hello");
    until(&mut h, "the message is shown", |h| h.query_by_label("Hello 2").is_some());
    h.get_by_label("OK").click();
    until(&mut h, "OK closes it", |h| h.query_by_label("Hello 2").is_none());
}

/// Run frames until `done`, for a script running on its worker (the app goes on drawing).
fn until(h: &mut Harness<'static, PdfCraftApp>, what: &str, done: impl Fn(&Harness<'static, PdfCraftApp>) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        h.run_steps(1);
        if done(h) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{what}: timed out; script console: {:?}", h.state().js_console.log);
}

/// An XFA button that asks Yes or No shows the question in a dialog while its script waits, and
/// branches on the button the user picks (#4291): nothing changes while it asks, and Escape
/// answers No.
#[test]
fn an_xfa_buttons_question_is_asked_and_its_answer_used() {
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(
        r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
        r#"qty.rawValue = xfa.host.messageBox("Clear the order?", "Order form", 2, 2) == 4 ? 0 : 7;"#,
    );
    let mut h = open(pdfcraft_xfa::fixtures::shell(&tpl));
    crate::support::settle(&mut h);
    let qty = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        doc.form.iter().find(|f| f.name == "qty").and_then(|f| f.value.first().cloned()).unwrap_or_default()
    };
    assert_eq!(qty(&h), "2");
    for (answer, before, want) in [("Yes", "2", "0"), ("No", "0", "7")] {
        click_field(&mut h, "hello");
        until(&mut h, "the question is shown", |h| h.query_by_label("Clear the order?").is_some());
        assert!(h.query_by_label("Order form").is_some());
        assert_eq!(qty(&h), before, "nothing changes while it asks");
        h.get_by_label(answer).click();
        until(&mut h, answer, |h| qty(h) == want);
        assert!(h.query_by_label("Clear the order?").is_none(), "{answer} closes it");
    }
    let id = h.state().views[0].id;
    h.state_mut()
        .session
        .apply(id, pdfcraft_engine::Edit::SetFieldValue { name: "qty".into(), value: pdfcraft_engine::FieldValue::Text("5".into()) })
        .unwrap();
    h.run_steps(2);
    click_field(&mut h, "hello");
    until(&mut h, "the question is shown again", |h| h.query_by_label("Clear the order?").is_some());
    h.key_press(egui::Key::Escape);
    until(&mut h, "Escape answers No", |h| qty(h) == "7");
    assert!(h.query_by_label("Clear the order?").is_none());
}

/// An XFA click reads no view state: zooming or moving to another page while it asks doesn't
/// drop it, as it drops an AcroForm script that read them.
#[test]
fn an_xfa_click_is_kept_when_the_view_changes_while_it_asks() {
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(
        r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
        r#"qty.rawValue = xfa.host.messageBox("Clear the order?", "Order form", 2, 2) == 4 ? 0 : 7;"#,
    );
    let mut h = open(pdfcraft_xfa::fixtures::shell(&tpl));
    crate::support::settle(&mut h);
    let qty = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        doc.form.iter().find(|f| f.name == "qty").and_then(|f| f.value.first().cloned()).unwrap_or_default()
    };
    click_field(&mut h, "hello");
    until(&mut h, "the question is shown", |h| h.query_by_label("Clear the order?").is_some());
    let zoom = h.state().views[0].zoom();
    h.state_mut().views[0].view.zoom = zoom * 1.5;
    h.run_steps(2);
    h.get_by_label("Yes").click();
    until(&mut h, "the answer is used", |h| qty(h) == "0");
}

/// A laid-out XFA form tabs through its read-only field, which typing leaves alone, and passes
/// over its protected field and the protected button of its exclusion group, both ways: XFA
/// keeps a read-only field in the tab order and leaves a protected one out of it, and another
/// viewer tabs a probe form that way.
#[test]
fn tab_stops_on_read_only_xfa_fields_and_passes_over_protected_ones() {
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::access_template()));
    crate::support::settle(&mut h);
    let focused = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.forms.focus.as_ref().map(|f| (f.name.clone(), f.widget));
    let value = |h: &Harness<'static, PdfCraftApp>, name: &str| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == name).map(|f| f.value.clone())
    };
    click_field(&mut h, "first");
    assert_eq!(focused(&h), Some(("first".into(), 0)));
    for (name, widget) in [("locked", 0), ("pick", 0), ("last", 0), ("first", 0)] {
        h.key_press(egui::Key::Tab);
        h.run_steps(3);
        assert_eq!(focused(&h), Some((name.into(), widget)), "Tab");
        if name == "locked" {
            h.event(egui::Event::Text("Changed".into()));
            h.run_steps(2);
        }
    }
    assert_eq!(value(&h, "locked"), Some(vec!["Fixed".to_string()]), "typing left the read-only field alone");
    for (name, widget) in [("last", 0), ("pick", 0), ("locked", 0), ("first", 0)] {
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
        h.run_steps(3);
        assert_eq!(focused(&h), Some((name.into(), widget)), "Shift+Tab");
    }
}

/// The arrows move within an exclusion group as Tab does: they never land on, or select, its
/// protected button.
#[test]
fn arrows_in_an_xfa_exclusion_group_pass_over_its_protected_button() {
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::access_template()));
    crate::support::settle(&mut h);
    let focused = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.forms.focus.as_ref().map(|f| (f.name.clone(), f.widget));
    let picked_b = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == "pick").is_some_and(|f| f.value.iter().any(|v| v == "B"))
    };
    click_field(&mut h, "first");
    for _ in 0..2 {
        h.key_press(egui::Key::Tab);
        h.run_steps(3);
    }
    assert_eq!(focused(&h), Some(("pick".into(), 0)));
    for key in [egui::Key::ArrowRight, egui::Key::ArrowLeft, egui::Key::ArrowDown, egui::Key::ArrowUp] {
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(focused(&h), Some(("pick".into(), 0)), "{key:?}");
        assert!(!picked_b(&h), "{key:?} selected the protected button");
    }
}

/// A read-only button in an open exclusion group is a Tab stop, but the arrows from its
/// open neighbours pass over it, so they never choose it.
#[test]
fn arrows_in_an_xfa_exclusion_group_pass_over_its_read_only_button() {
    let xml = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form1" layout="tb"><pageSet><pageArea><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<subform name="page" layout="position" w="7.5in" h="10in">
<field name="first" x="0in" y="0in" w="2in" h="0.35in"><ui><textEdit/></ui></field>
<exclGroup name="pick" x="0in" y="0.5in" w="3in" h="0.35in" layout="lr-tb">
<field name="a" w="0.5in" h="0.35in"><ui><checkButton/></ui><items><text>A</text></items></field>
<field name="b" w="0.5in" h="0.35in" access="readOnly"><ui><checkButton/></ui><items><text>B</text></items></field>
<field name="c" w="0.5in" h="0.35in"><ui><checkButton/></ui><items><text>C</text></items></field>
</exclGroup></subform></subform></template></xdp:xdp>"#;
    let mut h = open(pdfcraft_xfa::fixtures::shell(xml));
    crate::support::settle(&mut h);
    let focused = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.forms.focus.as_ref().map(|f| (f.name.clone(), f.widget));
    let picked = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == "pick").map(|f| f.value.clone()).unwrap_or_default()
    };
    click_field(&mut h, "first");
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert_eq!(focused(&h), Some(("pick".into(), 0)));
    for (key, widget, value) in [(egui::Key::ArrowRight, 2, "C"), (egui::Key::ArrowRight, 0, "A"), (egui::Key::ArrowLeft, 2, "C")] {
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(focused(&h), Some(("pick".into(), widget)), "{key:?}");
        assert_eq!(picked(&h), [value], "{key:?}");
    }
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    h.run_steps(3);
    assert_eq!(focused(&h), Some(("pick".into(), 1)), "the read-only button is still a Tab stop");
}

/// Tab lands on a read-only button of an open exclusion group; an arrow from there passes on to the
/// next (or, backward, the previous) open button and chooses it, instead of dead-ending.
#[test]
fn arrows_from_a_tabbed_to_read_only_xfa_radio_button_reach_an_open_one() {
    let xml = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form1" layout="tb"><pageSet><pageArea><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<subform name="page" layout="position" w="7.5in" h="10in">
<field name="first" x="0in" y="0in" w="2in" h="0.35in"><ui><textEdit/></ui></field>
<exclGroup name="pick" x="0in" y="0.5in" w="3in" h="0.35in" layout="lr-tb">
<field name="a" w="0.5in" h="0.35in"><ui><checkButton/></ui><items><text>A</text></items></field>
<field name="b" w="0.5in" h="0.35in" access="readOnly"><ui><checkButton/></ui><items><text>B</text></items></field>
<field name="c" w="0.5in" h="0.35in"><ui><checkButton/></ui><items><text>C</text></items></field>
</exclGroup></subform></subform></template></xdp:xdp>"#;
    let mut h = open(pdfcraft_xfa::fixtures::shell(xml));
    crate::support::settle(&mut h);
    let focused = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.forms.focus.as_ref().map(|f| (f.name.clone(), f.widget));
    let picked = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == "pick").map(|f| f.value.clone()).unwrap_or_default()
    };
    let to_read_only = |h: &mut Harness<'static, PdfCraftApp>| {
        click_field(h, "first");
        for _ in 0..2 {
            h.key_press(egui::Key::Tab);
            h.run_steps(3);
        }
        assert_eq!(focused(h), Some(("pick".into(), 1)), "Tab stops on the read-only button");
    };
    for (key, widget, value) in
        [(egui::Key::ArrowRight, 2, "C"), (egui::Key::ArrowDown, 2, "C"), (egui::Key::ArrowLeft, 0, "A"), (egui::Key::ArrowUp, 0, "A")]
    {
        to_read_only(&mut h);
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(focused(&h), Some(("pick".into(), widget)), "{key:?}");
        assert_eq!(picked(&h), [value], "{key:?}");
    }
}

/// Every way the focus moves (a click, Tab, Shift+Tab, Escape) runs the field it left's exit
/// script and the field it reached's enter script, changed or not; typing a change and tabbing
/// out runs the exit once, not twice. A script's message shows as a notice.
#[test]
fn xfa_enter_and_exit_scripts_run_whenever_the_focus_moves() {
    use egui::{Key, Modifiers};
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::focus_template()));
    crate::support::settle(&mut h);
    let counts = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        let v = |n: &str| doc.form.iter().find(|f| f.name == n).and_then(|f| f.value.first().cloned()).unwrap_or_default();
        (v("enters"), v("exits"))
    };
    let focus = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.forms.focus.as_ref().map(|f| f.name.clone());
    let press = |h: &mut Harness<'static, PdfCraftApp>, modifiers, key| {
        h.key_press_modifiers(modifiers, key);
        h.run_steps(4);
    };
    click_field(&mut h, "probe");
    assert_eq!(counts(&h), ("1".into(), "0".into()), "a click in runs the enter");
    for _ in 0..2 {
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert_eq!(focus(&h).as_deref(), Some("quiet"));
        press(&mut h, Modifiers::SHIFT, Key::Tab);
        assert_eq!(focus(&h).as_deref(), Some("probe"));
    }
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(focus(&h), None);
    assert_eq!(counts(&h), ("3".into(), "3".into()), "three unchanged visits, three exits; console: {:?}", h.state().js_console.log);
    // A change typed in: tabbing out runs the exit once.
    click_field(&mut h, "probe");
    h.event(egui::Event::Text("typed".into()));
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(counts(&h), ("4".into(), "4".into()));
    // Leaving `quiet` shows its message.
    assert_eq!(focus(&h).as_deref(), Some("quiet"));
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label_contains("left quiet").is_some(), "console: {:?}", h.state().js_console.log);
}

/// An enter script that changes the field it enters (clearing a "Type here") shows in the editor,
/// so leaving the field keeps the script's value rather than writing the old one back; typing
/// after it is kept as usual. When the exit of the field left changed it first (`relay` puts the
/// "Type here" back), the editor follows both scripts and ends on the enter script's value.
#[test]
fn an_enter_script_that_changes_its_field_shows_in_the_editor() {
    use egui::{Key, Modifiers};
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::focus_template()));
    crate::support::settle(&mut h);
    let value = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == "hint").and_then(|f| f.value.first().cloned()).unwrap_or_default()
    };
    assert_eq!(value(&h), "Type here");
    click_field(&mut h, "hint");
    assert_eq!(value(&h), "", "the enter script cleared it");
    assert_eq!(h.state().views[0].session.forms.focus.as_ref().map(|f| f.text.clone()).as_deref(), Some(""), "and the editor shows that");
    h.key_press_modifiers(Modifiers::NONE, Key::Tab);
    h.run_steps(4);
    assert_eq!(value(&h), "", "leaving it doesn't write \"Type here\" back");
    click_field(&mut h, "hint");
    for c in "Ann".chars() {
        crate::support::input::native_input(&mut h, [egui::Event::Text(c.to_string())]);
    }
    assert_eq!(h.state().views[0].session.forms.focus.as_ref().map(|f| f.text.as_str()), Some("Ann"), "native typing reaches the active field");
    h.key_press_modifiers(Modifiers::NONE, Key::Tab);
    h.run_steps(4);
    assert_eq!(value(&h), "Ann");
    // From `relay` back to `hint`: relay's exit puts "Type here" back over "Ann", then hint's enter
    // clears it. The editor follows both, so it holds the last value, and Tab keeps it.
    click_field(&mut h, "relay");
    click_field(&mut h, "hint");
    assert_eq!(value(&h), "", "relay's exit, then hint's enter");
    assert_eq!(
        h.state().views[0].session.forms.focus.as_ref().map(|f| f.text.clone()).as_deref(),
        Some(""),
        "the editor holds the enter script's value"
    );
    h.key_press_modifiers(Modifiers::NONE, Key::Tab);
    h.run_steps(4);
    assert_eq!(value(&h), "");
}

/// A message an initialize script shows on opening appears at once, and a print request from it
/// is refused (only a click may print).
#[test]
fn messages_from_scripts_run_on_open_show_right_away() {
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace("if (qty.rawValue === null) qty.rawValue = 2;", r#"xfa.host.messageBox("Welcome to the form"); xfa.host.print();"#);
    let mut h = open(pdfcraft_xfa::fixtures::shell(&tpl));
    h.run_steps(2);
    assert!(h.query_by_label_contains("Welcome to the form").is_some(), "script console: {:?}", h.state().js_console.log);
    assert!(!crate::support::dialog_open(&h), "an initialize script can't open the Print dialog");
    let id = h.state().views[0].id;
    assert!(h.state_mut().session.take_js_output(id).is_empty(), "nothing waits for the next edit");
}

/// A script the engine's own limits don't stop (its loops are in nested calls): it runs until
/// it is abandoned, which turns the form's scripts off.
const RUNAWAY: &str = "function f() { for (var j = 0; j &lt; 99999; j++) {} } for (var k = 0; k &lt; 5000; k++) f();";
const SCRIPTS_OFF: &str = "This form's scripts are turned off because one ran too long";

/// The text of every notice card on screen: its title and its message.
fn shown_notices(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    toast::cards(&h.ctx, &WindowKey::main())
        .into_iter()
        .flat_map(|card| {
            let title = card.toast.title.as_ref().map(|t| t.as_str().to_owned());
            title.into_iter().chain(std::iter::once(card.toast.message.as_str().to_owned()))
        })
        .collect()
}

/// Whether a notice card says the form's scripts are off.
fn says_scripts_are_off(h: &Harness<'static, PdfCraftApp>) -> bool {
    shown_notices(h).iter().any(|text| text.contains(SCRIPTS_OFF))
}

/// The user's close action on every notice card, then the passes that act on it.
fn dismiss_notices(h: &mut Harness<'static, PdfCraftApp>) {
    for card in toast::cards(&h.ctx, &WindowKey::main()) {
        toast::dismiss(&h.ctx, card.id);
    }
    h.run_steps(2);
}

#[test]
fn a_form_whose_scripts_were_turned_off_at_open_says_so() {
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace("if (qty.rawValue === null) qty.rawValue = 2;", RUNAWAY);
    let mut h = open(pdfcraft_xfa::fixtures::shell(&tpl));
    let id = h.state().views[0].id;
    assert!(h.state().session.get(id).unwrap().xfa_scripts_off(), "script console: {:?}", h.state().js_console.log);
    // A toast says so as it happens; the notice bar keeps saying so after the toast is gone.
    assert!(says_scripts_are_off(&h), "{:?}", shown_notices(&h));
    dismiss_notices(&mut h);
    assert!(h.query_by_label_contains(SCRIPTS_OFF).is_some());
    // The bar leads to the console, where the script's error is.
    h.get_by_label("JavaScript Console").click();
    h.run_steps(2);
    assert_eq!(h.state().js_dialog, Some(JsDialog::Console));
    assert!(h.state().js_console.log.iter().any(|l| l.contains("abandoned")), "{:?}", h.state().js_console.log);
}

#[test]
fn scripts_turned_off_by_a_click_bring_a_closed_notice_bar_back() {
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(r#"xfa.host.messageBox("Hello " + qty.rawValue);"#, RUNAWAY);
    let mut h = open(pdfcraft_xfa::fixtures::shell(&tpl));
    crate::support::settle(&mut h);
    // The form opens with its scripts on, and the user closes the notice bar.
    let id = h.state().views[0].id;
    assert!(!h.state().session.get(id).unwrap().xfa_scripts_off());
    assert!(h.query_by_label_contains(SCRIPTS_OFF).is_none() && !says_scripts_are_off(&h));
    h.get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.state().views[0].notice_dismissed);
    // The button's script runs away (on its worker): a toast says the scripts are off and the
    // bar is back.
    click_field(&mut h, "hello");
    until(&mut h, "the scripts are off", |h| h.state().session.get(id).unwrap().xfa_scripts_off());
    assert!(says_scripts_are_off(&h), "{:?}", shown_notices(&h));
    assert!(!h.state().views[0].notice_dismissed);
    dismiss_notices(&mut h);
    assert!(h.query_by_label_contains(SCRIPTS_OFF).is_some());
    // It is said once: closed again, the bar stays closed through what the user does next.
    h.get_by_label("Dismiss").click();
    h.run_steps(2);
    click_field(&mut h, "addRow");
    assert!(h.state().views[0].notice_dismissed);
    assert!(!says_scripts_are_off(&h), "{:?}", shown_notices(&h));
}

/// On an encrypted dynamic XFA form that allows filling, the notice bar shows the layout note and
/// the security sentence together, with both the field-highlight and Security settings buttons.
#[test]
fn a_secured_dynamic_xfa_form_shows_its_layout_and_its_security() {
    // Changing and assembling withheld, filling allowed.
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template(2)))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1036,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    let h = open(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap());
    h.get_by_label_contains("laid out from its template: 2 pages, 11 fields. This document is secured.");
    h.get_by_label("Hide field highlights");
    h.get_by_label("Security settings");
}

/// Opening another document doesn't change the field highlight the document in front's scripts
/// read: the new one opens with the remembered Highlight fields in its own open context. Before,
/// the open set the session's value, so an edit of the first document handled before the next
/// frame read the new document's default as `app.runtimeHighlight`.
#[test]
fn opening_another_document_keeps_the_highlight_the_one_in_front_reads() {
    let script = |js: &str| format!(r#"<event activity="click"><script contentType="application/x-javascript">{js}</script></event>"#);
    let xdp = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="look" w="1in" h="0.3in"><ui><button/></ui>{look}</field>
 <field name="seen" w="2in" h="0.3in"><ui><textEdit/></ui></field>
</subform>
</template>
</xdp:xdp>
"##,
        look = script("xfa.form.form.seen.rawValue = String(app.runtimeHighlight);"),
    );
    let mut h = open(pdfcraft_xfa::fixtures::shell(&xdp));
    let app = h.state_mut();
    // The document in front has Highlight fields on; the remembered setting is off.
    app.apply_settings(&pdfcraft_ui_egui::settings::import_json(r#"{"highlight_fields": false}"#).0);
    app.views[0].session.highlight_fields = true;
    h.run_steps(2);
    let app = h.state_mut();
    let first = app.views[0].id;
    app.open_bytes(&egui::Context::default(), "next.pdf", None, pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template(1))).unwrap();
    // Before the next frame, the first document's script reads its own setting.
    app.session.apply(first, pdfcraft_engine::Edit::XfaEvent { som: "form[0].look[0]".into(), activity: "click".into() }).unwrap();
    let seen = app.session.get(first).unwrap().form.iter().find(|f| f.name == "seen").map(|f| f.value.clone()).unwrap_or_default();
    assert_eq!(seen, vec!["true".to_string()], "the first document's script reads its own Highlight fields");
}

/// A form that turns field highlighting on (`app.runtimeHighlight = true` in a `layout:ready`
/// script) gets it, and so does the next document, as with the Highlight fields button.
#[test]
fn a_form_that_turns_field_highlighting_on_gets_it() {
    let mut h = open(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::layout_ready_template()));
    h.run_steps(4);
    assert!(h.state().views[0].session.highlight_fields, "the form's fields are highlighted");
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "next.pdf", None, pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template(1))).unwrap();
    h.run_steps(4);
    assert!(h.state().views[1].session.highlight_fields, "the next document opens highlighted");
}
