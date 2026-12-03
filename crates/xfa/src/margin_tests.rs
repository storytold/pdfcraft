//! Widget and border margins (#8394): a text widget with a border and an empty `<margin/>` keeps
//! its value off the frame (XFA 3.3 p. 54), and a border's own margin pulls the frame in (p. 38).

use crate::layout::Item;
use crate::model::Node;
use crate::{layout_xml, parse};

fn template(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<subform name="body" w="8in" h="10in">{body}</subform>
</subform></template></xdp:xdp>"#
    )
}

/// A non-interactive 10 pt field named `name` at (10, `y`) pt, its value its name, its widget
/// `ui` (the inside of `<ui>`).
fn field(name: &str, y: f64, ui: &str) -> String {
    format!(
        r#"<field name="{name}" x="10pt" y="{y}pt" w="200pt" h="40pt" access="nonInteractive"><ui>{ui}</ui><font size="10pt"/><para vAlign="top"/><value><text>{name}</text></value></field>"#
    )
}

/// Where the text `text` is drawn: its x and its baseline.
fn span(items: &[Item], text: &str) -> (f64, f64) {
    items
        .iter()
        .find_map(|it| if let Item::Text(s) = it { (s.text == text).then_some((s.x, s.baseline)) } else { None })
        .unwrap_or_else(|| panic!("no text {text}"))
}

fn fields(xml: &str) -> Vec<crate::model::Field> {
    let (t, _) = parse(xml).expect("parses");
    let Some(Node::Subform(body)) = t.root.children.first() else { panic!("no body") };
    body.children.iter().filter_map(|n| if let Node::Field(f) = n { Some((**f).clone()) } else { None }).collect()
}

#[test]
fn a_text_widget_with_a_border_and_an_empty_margin_keeps_its_value_off_the_frame() {
    let bordered = r#"<border><edge thickness="2pt"/></border>"#;
    let xml = template(
        &[
            field("auto", 0.0, &format!("<textEdit>{bordered}<margin/></textEdit>")),
            field("given", 100.0, &format!(r#"<textEdit>{bordered}<margin topInset="0pt"/></textEdit>"#)),
            field("plain", 200.0, "<textEdit><margin/></textEdit>"),
        ]
        .concat(),
    );
    let form = layout_xml(&xml).expect("lays out");
    let items: Vec<Item> = form.pages.iter().flat_map(|p| p.items.iter().cloned()).collect();
    let (auto, given, plain) = (span(&items, "auto"), span(&items, "given"), span(&items, "plain"));
    // Twice the border's 2 pt on the left; at the top that and the 10 pt font's 2 pt descent.
    assert!((auto.0 - given.0 - 4.0).abs() < 0.01, "auto {auto:?}, given {given:?}");
    assert!((auto.1 - (given.1 - 100.0) - 6.0).abs() < 0.01, "auto {auto:?}, given {given:?}");
    // An inset given, or no border: the margin is as written (none).
    assert!((plain.0 - given.0).abs() < 0.01 && (plain.1 - 200.0 - (given.1 - 100.0)).abs() < 0.01, "plain {plain:?}, given {given:?}");
}

#[test]
fn only_a_text_type_widget_with_a_border_and_an_empty_margin_defaults_its_margin() {
    let bordered = r#"<border><edge thickness="1pt"/></border>"#;
    let xml = template(
        &[
            field("text", 0.0, &format!("<textEdit>{bordered}<margin/></textEdit>")),
            field("numeric", 50.0, &format!("<numericEdit>{bordered}<margin/></numericEdit>")),
            field("list", 100.0, &format!("<choiceList>{bordered}<margin/></choiceList>")),
            field("check", 150.0, &format!("<checkButton>{bordered}<margin/></checkButton>")),
            field("absent", 200.0, &format!("<textEdit>{bordered}</textEdit>")),
            field("partial", 250.0, &format!(r#"<textEdit>{bordered}<margin leftInset="1mm"/></textEdit>"#)),
            field("bare", 300.0, "<textEdit><margin/></textEdit>"),
        ]
        .concat(),
    );
    let auto: Vec<(String, bool)> = fields(&xml).iter().map(|f| (f.common.name.clone().unwrap_or_default(), f.ui_margin_auto)).collect();
    let want = [("text", true), ("numeric", true), ("list", true), ("check", false), ("absent", false), ("partial", false), ("bare", false)];
    assert_eq!(auto, want.map(|(n, a)| (n.to_string(), a)));
    let text = &fields(&xml)[0];
    let m = text.widget_margin(10.0);
    assert!(m.left > 0.0 && m.left == m.right && m.right == m.bottom, "the border's inset on every side: {m:?}");
    assert!(m.top > m.left, "more at the top, for the font's descent: {m:?}");
}

#[test]
fn a_borders_own_margin_pulls_its_frame_in() {
    let draw = |name: &str, y: f64, margin: &str| {
        format!(r#"<draw name="{name}" x="10pt" y="{y}pt" w="100pt" h="50pt"><border><edge thickness="1pt"/>{margin}</border></draw>"#)
    };
    let extent = |margin: &str| {
        let form = layout_xml(&template(&draw("box", 20.0, margin))).expect("lays out");
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for it in form.pages.iter().flat_map(|p| p.items.iter()) {
            if let Item::Line { from, to, .. } = it {
                xs.extend([from.0, to.0]);
                ys.extend([from.1, to.1]);
            }
        }
        assert!(!xs.is_empty(), "no frame drawn");
        let span = |v: &[f64]| (v.iter().copied().fold(f64::INFINITY, f64::min), v.iter().copied().fold(f64::NEG_INFINITY, f64::max));
        (span(&xs), span(&ys))
    };
    let ((x0, x1), (y0, y1)) = extent("");
    let ((mx0, mx1), (my0, my1)) = extent(r#"<margin topInset="5pt" rightInset="6pt" bottomInset="7pt" leftInset="8pt"/>"#);
    // Pulled in on every side, each by its own inset: further on the left (8 pt) than the right
    // (6 pt), and at the bottom (7 pt) than the top (5 pt).
    let (left, right, top, bottom) = (mx0 - x0, x1 - mx1, my0 - y0, y1 - my1);
    assert!([left, right, top, bottom].iter().all(|d| *d > 0.0), "x {x0}..{x1} then {mx0}..{mx1}, y {y0}..{y1} then {my0}..{my1}");
    assert!(left > right && bottom > top, "left {left}, right {right}, top {top}, bottom {bottom}");
}

#[test]
fn an_interactive_field_keeps_its_acroform_padding_with_a_default_margin() {
    // Growable interactive fields, one with the default margin and one with its insets given as
    // zero: the AcroForm field pads its text itself, so both are the same size, and the text a
    // field draws past a page sits 2 pt in, as it did, whatever the border.
    let field = |name: &str, y: f64, margin: &str| {
        format!(
            r#"<field name="{name}" x="10pt" y="{y}pt" w="200pt" minH="10pt"><ui><textEdit multiLine="1"><border><edge thickness="2pt"/></border>{margin}</textEdit></ui><font size="10pt"/><value><text>one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen</text></value></field>"#
        )
    };
    let xml = template(&[field("auto", 0.0, "<margin/>"), field("given", 200.0, r#"<margin topInset="0pt"/>"#)].concat());
    let form = layout_xml(&xml).expect("lays out");
    let rect = |name: &str| {
        form.pages
            .iter()
            .flat_map(|p| p.items.iter())
            .find_map(|it| if let Item::Widget(w) = it { (w.name == name).then_some(w.rect) } else { None })
            .unwrap_or_else(|| panic!("no widget {name}"))
    };
    let (auto, given) = (rect("auto"), rect("given"));
    assert!((auto.h - given.h).abs() < 0.01 && (auto.w - given.w).abs() < 0.01, "auto {auto:?}, given {given:?}");
    assert!(fields(&xml)[0].ui_margin_auto);
}

#[test]
fn an_interactive_fields_text_past_a_page_keeps_its_padding_with_a_default_margin() {
    // Interactive fields too long for a page draw their text as lines: 2 pt in from the widget,
    // as before, with the default margin or with insets given as zero.
    let field = |name: &str, margin: &str| {
        let lines: Vec<String> = (0..120).map(|i| format!("{name}{i}")).collect();
        format!(
            r#"<field name="{name}" w="200pt" minH="10pt"><ui><textEdit multiLine="1"><border><edge thickness="2pt"/></border>{margin}</textEdit></ui><font size="10pt"/><para vAlign="top"/><value><text>{}</text></value></field>"#,
            lines.join("&#10;")
        )
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<subform name="body" w="7.5in" layout="tb">{}{}</subform>
</subform></template></xdp:xdp>"#,
        field("auto", "<margin/>"),
        field("given", r#"<margin topInset="0pt"/>"#)
    );
    let form = layout_xml(&xml).expect("lays out");
    let items: Vec<Item> = form.pages.iter().flat_map(|p| p.items.iter().cloned()).collect();
    let (auto, given) = (span(&items, "auto0"), span(&items, "given0"));
    assert!((auto.0 - given.0).abs() < 0.01, "auto {auto:?}, given {given:?}");
    assert!((auto.0 - (36.0 + 2.0)).abs() < 0.01, "2 pt in from the widget: {auto:?}");
}

/// #8629 review: a border that draws no edge, hidden or with every edge hidden, gives no default
/// margin: the value sits where it does without a border.
#[test]
fn a_border_that_draws_no_edge_gives_no_default_margin() {
    let xml = template(
        &[
            field("hidden", 0.0, r#"<textEdit><border presence="hidden"><edge thickness="2pt"/></border><margin/></textEdit>"#),
            field("edgeless", 100.0, r#"<textEdit><border><edge thickness="2pt" presence="hidden"/></border><margin/></textEdit>"#),
            field("plain", 200.0, "<textEdit><margin/></textEdit>"),
        ]
        .concat(),
    );
    let form = layout_xml(&xml).expect("lays out");
    let items: Vec<Item> = form.pages.iter().flat_map(|p| p.items.iter().cloned()).collect();
    let (hidden, edgeless, plain) = (span(&items, "hidden"), span(&items, "edgeless"), span(&items, "plain"));
    let same = |a: (f64, f64), dy: f64| (a.0 - plain.0).abs() < 0.01 && (a.1 + dy - plain.1).abs() < 0.01;
    assert!(same(hidden, 200.0), "hidden {hidden:?}, plain {plain:?}");
    assert!(same(edgeless, 100.0), "edgeless {edgeless:?}, plain {plain:?}");
}
