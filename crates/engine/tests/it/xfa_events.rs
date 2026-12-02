//! A dynamic XFA form's scripts reach its `<event>` objects and run their handlers with
//! `execEvent` (XFA 3.3, "The event element", p. 703; "Rule 3: programmatic invocation", p. 409):
//! what a handler changes is on the form when the click is done, and stays there through a save
//! and a reopen.

use std::sync::Arc;

use pdfcraft_engine::{DocId, Session};

/// A `go` button whose click runs `src`'s click handler and then copies the field that handler
/// set; a `probe` button that reads `src`'s events through the object model.
fn form() -> Vec<u8> {
    let xdp = r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="go" w="100pt" h="20pt"><ui><button/></ui><caption><value><text>Go</text></value></caption>
   <event activity="click" name="event__click"><script contentType="application/x-javascript">src.execEvent("click"); after.rawValue = out.rawValue + "!";</script></event></field>
  <field name="src" w="100pt" h="20pt"><ui><button/></ui><caption><value><text>Source</text></value></caption>
   <event activity="click" name="event__click"><script contentType="application/x-javascript">out.rawValue = "from " + this.name;</script></event>
   <event activity="mouseUp" name="event__mouseUp"><submit format="pdf" target="http://example.invalid/in"/></event></field>
  <field name="probe" w="100pt" h="20pt"><ui><button/></ui><caption><value><text>Probe</text></value></caption>
   <event activity="click"><script contentType="application/x-javascript">var e = xfa.resolveNodes(src.somExpression + ".#event[*]"); out.rawValue = e.length + " " + e.item(0).activity + " " + e.item(1).oneOfChild.className + " " + src.event__mouseUp.submit.target;</script></event></field>
  <field name="out" w="200pt" h="20pt"><ui><textEdit/></ui></field>
  <field name="after" w="200pt" h="20pt"><ui><textEdit/></ui></field>
 </subform>
</subform></template>
</xdp:xdp>"#;
    pdfcraft_xfa::fixtures::shell(xdp)
}

fn value(s: &Session, id: DocId, name: &str) -> String {
    s.get(id)
        .and_then(|d| d.form.iter().find(|f| f.name == name || f.name.ends_with(&format!(".{name}[0]"))).map(|f| f.value.join("\n")))
        .unwrap_or_default()
}

#[test]
fn a_click_running_another_fields_handler_keeps_its_change_through_save_and_reopen() {
    let mut s = Session::new();
    let id = s.open("events.pdf", None, Arc::new(form()), None).expect("opens");
    let o = s.run_javascript(id, "", Some("go")).expect("the click runs");
    assert_eq!(o.error, None);
    assert_eq!(value(&s, id, "out"), "from src");
    // The handler ran before the click script went on.
    assert_eq!(value(&s, id, "after"), "from src!");
    let saved = s.save_bytes(id).expect("saves");
    let re = s.open("saved.pdf", None, saved, None).expect("reopens");
    assert_eq!((value(&s, re, "out"), value(&s, re, "after")), ("from src".to_string(), "from src!".to_string()));
}

#[test]
fn a_click_reads_another_fields_events() {
    let mut s = Session::new();
    let id = s.open("events.pdf", None, Arc::new(form()), None).expect("opens");
    let o = s.run_javascript(id, "", Some("probe")).expect("the click runs");
    assert_eq!(o.error, None);
    assert_eq!(value(&s, id, "out"), "2 click submit http://example.invalid/in");
}
