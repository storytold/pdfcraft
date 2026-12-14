//! A dynamic XFA form's click script that makes, adds and takes out property elements
//! (`xfa.form.createNode`, `nodes.append`, `nodes.insert`, `nodes.remove`, `clone`) runs to its
//! end and reads back what it changed, and its `setAttribute(…, "presence")` hides an object
//! on screen and in the saved file (XFA 3.3 ch. 3, "The Form DOM", pp. 81-82).

use std::sync::Arc;

use pdfcraft_engine::Session;

/// A button whose click script works the property lists of `target` (a field with a gradient
/// fill) the way validation scripts in public forms do, writes what it read back to `out`, and
/// hides `gone` with `setAttribute`.
fn form() -> Vec<u8> {
    let script = r#"var t = target;
var f = t.border.fill;
if (f.oneOfChild.className != "solid") { var old = f.oneOfChild; f.nodes.remove(old); f.nodes.append(xfa.form.createNode("solid", "")); }
var a = t.assist;
if (!a.isPropertySpecified("toolTip")) { var tip = xfa.form.createNode("toolTip"); a.nodes.append(tip); tip.value = "Required"; }
var g = xfa.form.createNode("extras", "arrayGroup"); t.extras.nodes.append(g);
var m = xfa.form.createNode("text", "member"); m.value = "m1"; g.nodes.append(m);
var first = xfa.form.createNode("text", "first"); first.value = "m0"; g.nodes.insert(first, m);
var copy = t.border.clone(true);
var w = t.ui.oneOfChild; w.nodes.remove(w.border);
out.rawValue = [f.oneOfChild.className, a.toolTip.value, t.extras.arrayGroup.nodes.length, t.extras.arrayGroup.nodes.item(0).value,
  copy.fill.oneOfChild.className, w.isPropertySpecified("border")].join("|");
gone.setAttribute("hidden", "presence");"#;
    let xdp = format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="go" w="100pt" h="20pt"><ui><button/></ui><caption><value><text>Check</text></value></caption>
   <event activity="click"><script contentType="application/x-javascript">{script}</script></event></field>
  <field name="target" w="200pt" h="20pt"><ui><textEdit><border><edge/></border></textEdit></ui>
   <border><edge/><fill><color value="200,200,200"/><linear type="toRight"/></fill></border></field>
  <field name="out" w="400pt" h="20pt"><ui><textEdit/></ui></field>
  <field name="gone" w="200pt" h="20pt"><ui><textEdit/></ui></field>
 </subform>
</subform></template>
</xdp:xdp>"#,
        script = script.replace('&', "&amp;").replace('<', "&lt;")
    );
    pdfcraft_xfa::fixtures::shell(&xdp)
}

fn value(s: &Session, id: pdfcraft_engine::DocId, name: &str) -> Option<String> {
    s.get(id)?.form.iter().find(|f| f.name.starts_with(name)).map(|f| f.value.join("\n"))
}

fn shown(s: &Session, id: pdfcraft_engine::DocId, name: &str) -> bool {
    s.get(id).is_some_and(|d| d.form.iter().any(|f| f.name.starts_with(name)))
}

#[test]
fn a_click_script_that_makes_and_moves_property_elements_runs_to_its_end() {
    let mut s = Session::new();
    let id = s.open("structure.pdf", None, Arc::new(form()), None).expect("opens");
    assert!(shown(&s, id, "gone"));
    let o = s.run_javascript(id, "", Some("go")).expect("the click runs");
    assert_eq!(o.error, None);
    let out = s.take_js_output(id);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(value(&s, id, "out").as_deref(), Some("solid|Required|2|m0|solid|false"));
    // `setAttribute("hidden", "presence")` hides the field as `presence = "hidden"` does …
    assert!(!shown(&s, id, "gone"), "the field is hidden");
    // … and the saved file keeps it hidden, with the value the script wrote.
    let saved = s.save_bytes(id).expect("saves");
    let again = s.open("again.pdf", None, saved, None).expect("reopens");
    assert!(!shown(&s, again, "gone"), "still hidden after reopening");
    assert_eq!(value(&s, again, "out").as_deref(), Some("solid|Required|2|m0|solid|false"));
}
