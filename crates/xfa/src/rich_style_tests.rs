//! Rich text colour and family (#8399): a span's or paragraph's CSS `color`, `font-family` and
//! `font` shorthand reach the text drawn (XFA 3.3 pp. 1200–1202).

use crate::layout::Item;
use crate::layout_xml;
use crate::text::{Face, Family};

fn template(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea w="8in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<subform name="body" w="8in" h="10in"><draw name="d" x="10pt" y="10pt" w="400pt" h="200pt"><font typeface="Arial" size="10pt"/><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml">{body}</body></exData></value></draw></subform>
</subform></template></xdp:xdp>"#
    )
}

/// The face of the drawn text that is `text` once trimmed.
fn face_of(xml: &str, text: &str) -> Face {
    let form = layout_xml(xml).expect("lays out");
    form.pages
        .iter()
        .flat_map(|p| p.items.iter())
        .find_map(|it| if let Item::Text(s) = it { (s.text.trim() == text).then(|| s.face.clone()) } else { None })
        .unwrap_or_else(|| panic!("no text {text}"))
}

#[test]
fn a_spans_css_colour_reaches_the_text() {
    let xml = template(concat!(
        r#"<p>Last name<span style="color:#ff0000">*</span></p>"#,
        r#"<p style="color:rgb(0, 0, 255)">Blue <span style="color:#0f0">green</span> again</p>"#,
        r#"<p><span style="color:not-a-colour">plain</span></p>"#,
    ));
    let red = [1.0, 0.0, 0.0];
    assert_eq!(face_of(&xml, "*").color, red, "the required-field asterisk");
    assert_eq!(face_of(&xml, "Last name").color, [0.0, 0.0, 0.0]);
    assert_eq!(face_of(&xml, "Blue").color, [0.0, 0.0, 1.0], "a paragraph's colour");
    assert_eq!(face_of(&xml, "green").color, [0.0, 1.0, 0.0], "#rgb, inside it");
    assert_eq!(face_of(&xml, "again").color, [0.0, 0.0, 1.0], "back to the paragraph's after the span");
    assert_eq!(face_of(&xml, "plain").color, [0.0, 0.0, 0.0], "a colour it can't read keeps the container's");
}

#[test]
fn a_runs_family_and_the_font_shorthand_reach_the_text() {
    let xml = template(concat!(
        r#"<p>Sans <span style="font-family:'Courier New', monospace">code</span></p>"#,
        r#"<p style="font:italic bold 9pt/12pt 'Times New Roman'">Write in capitals.</p>"#,
        r#"<p style="font:nonsense">unchanged</p>"#,
    ));
    assert_eq!(face_of(&xml, "Sans").family, Family::Helvetica);
    assert_eq!(face_of(&xml, "code").family, Family::Courier);
    let f = face_of(&xml, "Write in capitals.");
    assert_eq!((f.family, f.italic, f.bold, f.size), (Family::Times, true, true, 9.0));
    let u = face_of(&xml, "unchanged");
    assert_eq!((u.family, u.italic, u.bold, u.size), (Family::Helvetica, false, false, 10.0));
}
