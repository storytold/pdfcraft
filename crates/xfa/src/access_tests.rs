//! Access on subforms and exclusion groups (#8416): a container's `access` is a default for what
//! is inside it, the strictest of an object's own and its containers' wins (XFA 3.3 p. 842), and
//! a script or the saved form can set it.

use crate::layout::{Item, layout_with_overrides};
use crate::script::{FormNode, Overrides, apply_overrides, form_tree};
use crate::{Form, parse};

/// A form whose body is `body`, with a saved form packet `saved` (the inside of its root
/// subform) when given.
fn template(body: &str, saved: Option<&str>) -> String {
    let saved = saved.map(|s| format!(r#"<form xmlns="http://www.xfa.org/schema/xfa-form/2.8/"><subform name="form">{s}</subform></form>"#));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
{body}
</subform></template>{}</xdp:xdp>"#,
        saved.unwrap_or_default()
    )
}

fn text(name: &str) -> String {
    format!(r#"<field name="{name}" w="2in" h="0.3in"><ui><textEdit/></ui><value><text>{name}</text></value></field>"#)
}

fn radios(group: &str, attrs: &str) -> String {
    format!(
        r#"<exclGroup name="{group}" layout="lr-tb" {attrs}><field name="a" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>A</text></items></field><field name="b" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>B</text></items></field></exclGroup>"#
    )
}

fn lay_out(xml: &str, ov: &Overrides) -> Form {
    let (tpl, _) = parse(xml).expect("parses");
    layout_with_overrides(&apply_overrides(&tpl, ov), None, ov).expect("lays out")
}

/// Whether the widget at SOM path `som` (ending in `name[0]`) is read-only, or `None` when the
/// layout made no widget for it.
fn read_only(form: &Form, som: &str) -> Option<bool> {
    form.pages.iter().flat_map(|p| p.items.iter()).find_map(|it| if let Item::Widget(w) = it { (w.som == som).then_some(w.read_only) } else { None })
}

/// Whether the text `text` is drawn as page text (not a field).
fn drawn_as_text(form: &Form, text: &str) -> bool {
    form.pages.iter().flat_map(|p| p.items.iter()).any(|it| matches!(it, Item::Text(s) if s.text.trim() == text))
}

#[test]
fn a_subforms_access_reaches_everything_inside_it_and_the_strictest_wins() {
    let body = format!(
        r#"<subform name="office" layout="tb" access="readOnly">{}{}<subform name="inner" layout="tb" access="open">{}</subform><field name="note" w="2in" h="0.3in" access="nonInteractive"><ui><textEdit/></ui><value><text>shown only</text></value></field></subform><subform name="applicant" layout="tb">{}{}</subform>"#,
        text("ref"),
        radios("kind", ""),
        text("deep"),
        text("name"),
        radios("agree", r#"access="protected""#),
    );
    let form = lay_out(&template(&body, None), &Overrides::default());
    let ro = |som: &str| read_only(&form, som).unwrap_or_else(|| panic!("no widget {som}"));
    assert!(ro("form[0].office[0].ref[0]"), "a field in a read-only subform");
    assert!(ro("form[0].office[0].kind[0].a[0]") && ro("form[0].office[0].kind[0].b[0]"), "a group's buttons in it");
    assert!(ro("form[0].office[0].inner[0].deep[0]"), "an open subform inside it doesn't loosen it");
    assert!(drawn_as_text(&form, "shown only"), "a field's own stricter access wins");
    assert!(!ro("form[0].applicant[0].name[0]"), "a field in an open subform");
    assert!(ro("form[0].applicant[0].agree[0].a[0]") && ro("form[0].applicant[0].agree[0].b[0]"), "a protected group's buttons");
}

#[test]
fn access_a_script_sets_on_a_subform_a_group_or_a_button_applies() {
    let body = format!(r#"<subform name="s" layout="tb">{}{}{}</subform>"#, text("x"), radios("g", ""), radios("h", ""));
    let xml = template(&body, None);
    let mut ov = Overrides::default();
    let open = lay_out(&xml, &ov);
    assert_eq!(read_only(&open, "form[0].s[0].x[0]"), Some(false));
    ov.access.insert("form[0].s[0]".into(), "readOnly".into());
    let form = lay_out(&xml, &ov);
    assert_eq!(read_only(&form, "form[0].s[0].x[0]"), Some(true), "the subform");
    assert_eq!(read_only(&form, "form[0].s[0].g[0].a[0]"), Some(true));
    let mut ov = Overrides::default();
    ov.access.insert("form[0].s[0].g[0]".into(), "protected".into());
    ov.access.insert("form[0].s[0].h[0].b[0]".into(), "readOnly".into());
    let form = lay_out(&xml, &ov);
    assert_eq!(read_only(&form, "form[0].s[0].x[0]"), Some(false));
    assert_eq!(read_only(&form, "form[0].s[0].g[0].a[0]"), Some(true), "the group");
    assert_eq!((read_only(&form, "form[0].s[0].h[0].a[0]"), read_only(&form, "form[0].s[0].h[0].b[0]")), (Some(false), Some(true)), "one button");
}

#[test]
fn scripts_read_a_containers_own_access_and_the_saved_form_restores_it() {
    let body = format!(
        r#"<subform name="s" layout="tb" access="readOnly">{}{}</subform><subform name="t" layout="tb">{}{}</subform>"#,
        text("x"),
        radios("g", r#"access="protected""#),
        text("y"),
        radios("h", "")
    );
    let (tpl, _) = parse(&template(&body, None)).expect("parses");
    let live = form_tree(&tpl, None, &Overrides::default());
    let find = |som: &str| {
        fn walk<'a>(n: &'a FormNode, som: &str) -> Option<&'a FormNode> {
            if n.som == som { Some(n) } else { n.children.iter().find_map(|c| walk(c, som)) }
        }
        walk(&live.root, som).map(|n| n.access.clone()).unwrap_or_else(|| panic!("no node {som}"))
    };
    assert_eq!(find("form[0].s[0]"), "readOnly");
    assert_eq!(find("form[0].s[0].g[0]"), "protected");
    // A field's own access, not what it takes from its containers.
    assert_eq!(find("form[0].s[0].x[0]"), "open");
    // Saved by another viewer after a script locked `t` and its group: the form opens that way.
    let saved = r#"<subform name="t" access="readOnly"><exclGroup name="h" access="protected"><field name="b" access="readOnly"/></exclGroup></subform><subform name="s" access="open"/>"#;
    let form = lay_out(&template(&body, Some(saved)), &Overrides::default());
    assert_eq!(read_only(&form, "form[0].t[0].y[0]"), Some(true), "a saved subform's access");
    assert_eq!(read_only(&form, "form[0].t[0].h[0].a[0]"), Some(true), "a saved group's access");
    assert_eq!(read_only(&form, "form[0].s[0].x[0]"), Some(false), "a section saved open again");
    let (saved_tpl, _) = parse(&template(&body, Some(saved))).expect("parses");
    let crate::model::Node::Subform(t) = &saved_tpl.root.children[1] else { panic!() };
    let crate::model::Node::ExclGroup(h) = &t.children[1] else { panic!() };
    assert_eq!(h.fields[1].access, crate::model::Access::ReadOnly, "a saved button's own access");
}

#[test]
fn a_non_interactive_section_shows_its_data_and_keeps_its_buttons() {
    let body = format!(r#"<subform name="s" layout="tb" access="nonInteractive">{}{}</subform>"#, text("x"), radios("g", ""));
    let data = r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><s><x>from data</x><g>B</g></s></form></xfa:data></xfa:datasets></xdp:xdp>"#;
    let form = crate::layout_xml(&template(&body, None).replace("</xdp:xdp>", data)).expect("lays out");
    assert!(drawn_as_text(&form, "from data"), "the data's value, not the template's");
    assert!(!drawn_as_text(&form, "x"));
    assert_eq!(read_only(&form, "form[0].s[0].x[0]"), None, "not a field");
    assert_eq!(
        (read_only(&form, "form[0].s[0].g[0].a[0]"), read_only(&form, "form[0].s[0].g[0].b[0]")),
        (Some(true), Some(true)),
        "buttons stay, unchangeable"
    );
}

/// #8665 review: inside a non-interactive section, a password field doesn't draw its data, and an
/// image field draws its picture only, not its base64 data as text over it.
#[test]
fn a_non_interactive_section_hides_a_password_and_draws_an_image_once() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let body = r#"<subform name="s" layout="tb" access="nonInteractive"><field name="pin" w="2in" h="0.3in"><ui><passwordEdit/></ui></field><field name="photo" w="1in" h="1in"><ui><imageEdit/></ui></field></subform>"#;
    let data = format!(
        r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><s><pin>1234</pin><photo>{PNG}</photo></s></form></xfa:data></xfa:datasets></xdp:xdp>"#
    );
    let form = crate::layout_xml(&template(body, None).replace("</xdp:xdp>", &data)).expect("lays out");
    assert!(!drawn_as_text(&form, "1234"), "the password stays hidden");
    let texts: Vec<&str> =
        form.pages.iter().flat_map(|p| p.items.iter()).filter_map(|it| if let Item::Text(s) = it { Some(s.text.as_str()) } else { None }).collect();
    assert!(!texts.iter().any(|t| t.contains("iVBOR")), "no base64 drawn as text: {texts:?}");
    assert!(form.pages.iter().flat_map(|p| p.items.iter()).any(|it| matches!(it, Item::Image { .. })), "the picture is drawn");
    assert_eq!(read_only(&form, "form[0].s[0].photo[0]"), None, "no field to pick a new picture");
}

/// #8665 review: a read-only subform in a page area locks the fields inside it, as in the body.
#[test]
fn a_read_only_subform_in_a_page_area_locks_its_fields() {
    let xml = template(&text("body"), None).replace(
        r#"<contentArea w="8in" h="10in"/>"#,
        &format!(
            r#"<contentArea w="8in" h="9in"/><subform name="office" x="0.5in" y="9.5in" w="4in" h="0.5in" access="readOnly">{}</subform>"#,
            text("stamp")
        ),
    );
    let form = lay_out(&xml, &Overrides::default());
    let widget = |name: &str| {
        form.pages
            .iter()
            .flat_map(|p| p.items.iter())
            .find_map(|it| if let Item::Widget(w) = it { w.som.ends_with(&format!("{name}[0]")).then_some(w.read_only) } else { None })
            .unwrap_or_else(|| panic!("no widget {name}"))
    };
    assert!(widget("stamp"), "the page area's read-only subform locks its field");
    assert!(!widget("body"), "the body is open");
}

/// #8665 review: the saved form restores same-named buttons of a group in order: the second
/// saved `b` is the group's second `b`.
#[test]
fn saved_access_restores_same_named_buttons_by_occurrence() {
    let group = r#"<exclGroup name="g" layout="lr-tb"><field name="b" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>1</text></items></field><field name="b" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>2</text></items></field></exclGroup>"#;
    let saved = r#"<exclGroup name="g"><field name="b" access="open"/><field name="b" access="readOnly"/></exclGroup>"#;
    let (tpl, _) = parse(&template(group, Some(saved))).expect("parses");
    let crate::model::Node::ExclGroup(g) = &tpl.root.children[0] else { panic!("no group") };
    let access: Vec<_> = g.fields.iter().map(|f| f.access).collect();
    assert_eq!(access, [crate::model::Access::Open, crate::model::Access::ReadOnly]);
}
