//! Synthetic fixtures for tests in this and other crates (never real forms).

#![doc(hidden)]

/// A small dynamic form: a letter page master with a page-number draw, a title, a text field
/// with a caption on top, a check box, a radio group beside a question, a date field, a table
/// with a repeated header row and `rows` data rows, and a last section that starts a new page.
pub fn template(rows: usize) -> String {
    let mut t = String::from(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<config xmlns="http://www.xfa.org/schema/xci/3.0/"><present><pdf><version>1.7</version></pdf></present><template><base/></template></config>
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb" locale="en_US">
 <pageSet>
  <pageArea name="front" id="front"><occur min="1" max="1"/>
   <contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/>
   <medium stock="letter" short="8.5in" long="11in"/>
   <draw name="pn" x="7in" y="10.6in" w="1in" h="0.2in"><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml"><p>Page <span xfa:embed="#pageNo" xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"/> of <span xfa:embed="#pageCount" xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"/></p></body></exData></value><font typeface="Arial" size="8pt"/></draw>
   <field name="pageNo" id="pageNo" presence="hidden" w="1in" h="0.2in"><ui><textEdit/></ui><event activity="ready" ref="$layout"><script contentType="application/x-javascript">this.rawValue = xfa.layout.page(this);</script></event></field>
   <field name="pageCount" id="pageCount" presence="hidden" w="1in" h="0.2in"><ui><textEdit/></ui><event activity="ready" ref="$layout"><script contentType="application/x-javascript">this.rawValue = xfa.layout.pageCount();</script></event></field>
  </pageArea>
  <pageArea name="rest"><occur max="-1"/>
   <contentArea x="0.5in" y="1in" w="7.5in" h="9.5in"/>
   <medium stock="letter" short="8.5in" long="11in"/>
  </pageArea>
 </pageSet>
 <subform name="head" layout="lr-tb">
  <draw name="title" w="7.5in" h="0.4in"><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml"><p style="font-weight:bold">Sample Form</p><p>Second line</p></body></exData></value><font typeface="Arial" size="12pt"/><para hAlign="center"/></draw>
  <draw name="hidden" presence="hidden" w="7.5in" h="3in"><value><text>never shown</text></value></draw>
  <field name="familyName" w="3in" h="0.5in"><ui><textEdit><border><edge presence="hidden"/><edge presence="hidden"/><edge/><edge presence="hidden"/></border></textEdit></ui><font typeface="Courier New" size="9pt"/><caption placement="top" reserve="0.2in"><value><text>Family name</text></value><font typeface="Arial" size="7pt"/></caption><assist><toolTip>Your family name</toolTip></assist><value><text maxChars="30"/></value></field>
  <field name="agree" w="2in" h="0.25in"><ui><checkButton><border><edge/><fill/></border></checkButton></ui><caption placement="right" reserve="1.5in"><value><text>I agree</text></value></caption><items><integer>1</integer><integer>0</integer></items></field>
  <field name="born" w="2in" h="0.5in"><ui><dateTimeEdit/><picture>date{YYYY-MM-DD}</picture></ui><caption placement="top" reserve="0.2in"><value><text>Date of birth</text></value></caption><value><date/></value></field>
  <draw name="q" w="6.5in" h="0.25in"><value><text>Have you ever?</text></value></draw>
  <exclGroup name="answer" layout="lr-tb">
   <field name="yes" w="0.5in" h="0.25in"><ui><checkButton/></ui><items><text>Y</text></items></field>
   <field name="no" w="0.5in" h="0.25in"><ui><checkButton/></ui><items><text>N</text></items></field>
  </exclGroup>
  <field name="go" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Reset</text></value></caption><border><edge stroke="raised"/><fill><color value="212,208,200"/></fill></border><event activity="click"><script contentType="application/x-javascript">xfa.host.resetData();</script></event></field>
 </subform>
 <subform name="table" layout="table" columnWidths="2in 3in 2.5in">
  <overflow leader="header"/>
  <subform name="header" layout="row"><occur max="-1"/>
   <draw w="2in" h="0.3in"><value><text>From</text></value><border><edge/><fill><color value="200,200,200"/></fill></border></draw>
   <draw h="0.3in"><value><text>Activity</text></value><border><edge/></border></draw>
   <draw h="0.3in"><value><text>Place</text></value><border><edge/></border></draw>
  </subform>
"##,
    );
    for i in 0..rows {
        t.push_str(&format!(
            r##"  <subform name="row" layout="row"><occur max="-1"/><field name="from{i}" h="0.4in"><ui><textEdit/></ui></field><field name="what{i}" h="0.4in"><ui><textEdit/></ui></field><field name="where{i}" h="0.4in"><ui><textEdit/></ui></field></subform>
"##
        ));
    }
    t.push_str(
        r##" </subform>
 <subform name="last" layout="tb"><breakBefore targetType="pageArea"/>
  <draw name="sig" w="7.5in" h="0.3in"><value><text>Signature</text></value></draw>
 </subform>
</subform>
</template>
</xdp:xdp>
"##,
    );
    t
}

/// A check box `more`, `before`, an 8in block, the hidden section `details` (two fields 3in
/// tall) and `after`, on letter pages: shown, the section needs another page. With
/// `calculated`, a hidden field's calculate script shows or hides the section as `more` says
/// (so a reset does too); otherwise the check box's change script does. `exit` is the check
/// box's exit script, if not empty.
pub fn presence_growth_template(calculated: bool, before: &str, after: &str, exit: &str) -> String {
    let js = |activity: &str, body: &str| {
        format!(r#"<event activity="{activity}"><script contentType="application/x-javascript">{body}</script></event>"#)
    };
    let (change, sync) = if calculated {
        let script = r#"details.presence = (more.rawValue == 1) ? "visible" : "hidden"; "";"#;
        let sync = format!(
            r#"<field name="sync" w="1in" h="0.2in" presence="hidden"><ui><textEdit/></ui><calculate><script contentType="application/x-javascript">{script}</script></calculate></field>"#
        );
        (String::new(), sync)
    } else {
        (js("change", r#"details.presence = (this.rawValue == 1) ? "visible" : "hidden";"#), String::new())
    };
    let exit = if exit.is_empty() { String::new() } else { js("exit", exit) };
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet><pageArea name="master"><occur max="-1"/><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <field name="more" w="3in" h="0.3in"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items>{change}{exit}</field>
  {sync}{before}
  <draw name="filler" w="7.5in" h="8in"><value><text>Filler</text></value></draw>
  <subform name="details" layout="tb" presence="hidden">
   <field name="d1" w="6in" h="3in"><ui><textEdit/></ui></field>
   <field name="d2" w="6in" h="3in"><ui><textEdit/></ui></field>
  </subform>
  {after}
 </subform>
</subform></template>
</xdp:xdp>"#
    )
}

/// A growable rich-text field followed by a section that starts on a new page.
pub fn growable_text_template(scripted: bool) -> String {
    let event = if scripted { r#"<event activity="initialize"><script contentType="application/x-javascript">0;</script></event>"# } else { "" };
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">{event}
 <pageSet><pageArea name="master"><occur max="-1"/>
  <contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/>
 </pageArea></pageSet>
 <subform name="Page3" layout="tb">
  <field name="ACTIVIDADES" w="540pt" minH="207.017mm"><ui><textEdit multiLine="1" allowRichText="1"/></ui>
   <font typeface="Courier" size="8pt"/><value><exData contentType="text/html"/></value>
  </field>
 </subform>
 <subform name="following" layout="tb"><breakBefore targetType="pageArea"/>
  <draw name="end" w="500pt" h="20pt"><value><text>Following section</text></value></draw>
 </subform>
</subform></template>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><Page3><ACTIVIDADES>Short</ACTIVIDADES></Page3></form></xfa:data></xfa:datasets>
</xdp:xdp>"#
    )
}

/// Three body pages sharing a page-master print button and its XFA click script.
pub fn repeated_print_button_template() -> String {
    let mut xml = String::from(
        r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="master"><occur max="-1"/>
  <contentArea x="36pt" y="72pt" w="540pt" h="648pt"/><medium short="612pt" long="792pt"/>
  <field name="PrintButton1" x="36pt" y="24pt" w="100pt" h="25pt"><ui><button/></ui>
   <caption><value><text>Print form</text></value></caption>
   <event activity="click"><script contentType="application/x-javascript">xfa.host.print(1, "0", (xfa.host.numPages -1).toString(), 0, 0, 0, 0, 0);</script></event>
  </field>
 </pageArea></pageSet>
"#,
    );
    for page in 1..=3 {
        xml.push_str(&format!(
            r#"<subform name="page{page}" layout="tb"><breakBefore targetType="pageArea"/>
 <field name="note{page}" w="200pt" h="25pt"><ui><textEdit/></ui><value><text>Page {page}</text></value></field>
</subform>"#
        ));
    }
    xml.push_str("</subform></template>");
    xml
}

/// [`template`] with a datasets packet holding `data` (the children of `xfa:data`).
pub fn template_with_data(rows: usize, data: &str) -> String {
    let t = template(rows);
    let packet =
        format!("<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets>\n</xdp:xdp>");
    t.replace("</xdp:xdp>", &packet)
}

/// A static XFA form: an AcroForm with Designer-style field names (`form1[0].page1[0].name[0]`,
/// a text field, and `…agree[0]`, a check box with on state `1`), plus XFA packets whose
/// datasets hold `data` (the children of `xfa:data`). No `/NeedsRendering`.
pub fn static_shell(data: &str) -> Vec<u8> {
    let xdp = format!(
        "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\"/></template><xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets></xdp:xdp>"
    );
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [8 0 R 9 0 R] >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R] >>".to_vec(),
        b"<< /T (page1[0]) /Parent 6 0 R /Kids [8 0 R 9 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (name[0]) /Parent 7 0 R /Rect [72 700 300 720] /P 3 0 R /DA (/Helv 10 Tf 0 g) /MK << /BC [0 0 0] >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree[0]) /Parent 7 0 R /Rect [72 660 84 672] /P 3 0 R /V /Off /AS /Off /MK << /BC [0 0 0] >> /AP << /N << /1 10 0 R /Off 10 0 R >> >> >>".to_vec(),
        b"<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>\nstream\n\nendstream".to_vec(),
    ];
    assemble(objs)
}

/// A static XFA form whose template has scripts ([`static_scripted_template`]), laid out as Designer writes it: an
/// AcroForm named by the template's SOM steps, an unnamed subform as `#subform[0]`, the radio group `size` with `/Opt`
/// and its buttons' positions as on states. Its datasets hold `data` (the children of `xfa:data`). No `/NeedsRendering`.
pub fn static_scripted_shell(data: &str) -> Vec<u8> {
    static_scripted_shell_with(data, None)
}

/// [`static_scripted_shell`] whose field `name` holds `name` in its AcroForm value only (`/V`), as a viewer that writes
/// only the fields leaves it.
pub fn static_scripted_shell_with(data: &str, name: Option<&str>) -> Vec<u8> {
    static_scripted_shell_max_len(data, name, None)
}

/// [`static_scripted_shell_with`] whose field `total` also has `/MaxLen max_len`, as Designer may write a field that a
/// script fills (PDFBOX-2755's `total` has `/MaxLen 1`).
pub fn static_scripted_shell_max_len(data: &str, name: Option<&str>, max_len: Option<usize>) -> Vec<u8> {
    let xdp = format!(
        "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\">{}<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets></xdp:xdp>",
        static_scripted_template()
    );
    let text = |name: &str, parent: u32, y: u32| {
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}[0]) /Parent {parent} 0 R /Rect [72 {y} 300 {}] /P 3 0 R /DA (/Helv 10 Tf 0 g) /MK << /BC [0 0 0] >> >>",
            y + 20
        )
        .into_bytes()
    };
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [8 0 R 9 0 R 10 0 R 12 0 R 13 0 R 15 0 R 16 0 R 20 0 R 22 0 R 23 0 R] >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R 18 0 R] >>".to_vec(),
        b"<< /T (page1[0]) /Parent 6 0 R /Kids [8 0 R 9 0 R 10 0 R 11 0 R 13 0 R 14 0 R 23 0 R] >>".to_vec(),
        match name {
            Some(v) => format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name[0]) /V ({v}) /Parent 7 0 R /Rect [72 700 300 720] /P 3 0 R /DA (/Helv 10 Tf 0 g) /MK << /BC [0 0 0] >> >>"
            )
            .into_bytes(),
            None => text("name", 7, 700),
        },
        match max_len {
            Some(n) => format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T (total[0]) /MaxLen {n} /Parent 7 0 R /Rect [72 660 300 680] /P 3 0 R /DA (/Helv 10 Tf 0 g) /MK << /BC [0 0 0] >> >>"
            )
            .into_bytes(),
            None => text("total", 7, 660),
        },
        b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go[0]) /Parent 7 0 R /Rect [72 620 160 640] /P 3 0 R /MK << /BC [0 0 0] /CA (Go) >> >>".to_vec(),
        b"<< /T (#subform[0]) /Parent 7 0 R /Kids [12 0 R] >>".to_vec(),
        text("inner", 11, 580),
        b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree[0]) /Parent 7 0 R /Rect [72 540 84 552] /P 3 0 R /V /Off /AS /Off /MK << /BC [0 0 0] >> /AP << /N << /1 17 0 R /Off 17 0 R >> >> >>".to_vec(),
        b"<< /FT /Btn /Ff 49152 /T (size[0]) /Parent 7 0 R /Opt [(1) (2)] /V /Off /Kids [15 0 R 16 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /Parent 14 0 R /Rect [72 500 84 512] /P 3 0 R /AS /Off /MK << /BC [0 0 0] >> /AP << /N << /0 17 0 R /Off 17 0 R >> >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /Parent 14 0 R /Rect [144 500 156 512] /P 3 0 R /AS /Off /MK << /BC [0 0 0] >> /AP << /N << /1 17 0 R /Off 17 0 R >> >> >>".to_vec(),
        b"<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>\nstream\n\nendstream".to_vec(),
        // the page master's field, one copy per page made from it
        b"<< /T (#pageSet[0]) /Parent 6 0 R /Kids [19 0 R 21 0 R] >>".to_vec(),
        b"<< /T (front[0]) /Parent 18 0 R /Kids [20 0 R] >>".to_vec(),
        text("stamp", 19, 460),
        b"<< /T (front[1]) /Parent 18 0 R /Kids [22 0 R] >>".to_vec(),
        text("stamp", 21, 420),
        b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (hide[0]) /Parent 7 0 R /Rect [72 380 160 400] /P 3 0 R /MK << /BC [0 0 0] /CA (Hide) >> >>".to_vec(),
    ];
    assemble(objs)
}

/// The template of [`static_scripted_shell`]. Its page master `front` has the text field `stamp`, whose change script
/// writes `total`; the push button `hide` hides the radio button `large`, then, clicked again, the group `size` while
/// setting `small` itself visible, and resets `stamp` each time. `form1.page1` holds the text fields `name` (whose exit script writes
/// `total`), `total` (whose initialize script fills it) and, in an unnamed subform, `inner` (whose initialize script fills
/// it and whose calculate script reads `name`); the push button `go`, whose click script sets `total`, makes `name` inactive (hidden, no events), makes `inner` read-only and shows a message;
/// the check box `agree` and the radio group `size` (buttons `small` and `large`), whose click scripts write `total`.
/// See [`static_scripted_shell`] for `stamp` and `hide`.
pub fn static_scripted_template() -> String {
    let js = |activity: &str, code: &str| {
        format!("<event activity=\"{activity}\"><script contentType=\"application/x-javascript\">{code}</script></event>")
    };
    let radio = |name: &str, item: u32| {
        format!(
            "<field name=\"{name}\" w=\"0.2in\" h=\"0.2in\"><ui><checkButton shape=\"round\"/></ui><items><integer>{item}</integer></items>{}</field>",
            js("click", "total.rawValue = &quot;size:&quot; + this.name;")
        )
    };
    format!(
        "<template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\" layout=\"tb\">\
         <pageSet><pageArea name=\"front\"><contentArea x=\"0.5in\" y=\"0.5in\" w=\"7.5in\" h=\"10in\"/><medium short=\"8.5in\" long=\"11in\"/>\
         <field name=\"stamp\" x=\"0.5in\" y=\"10.4in\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui>{}</field></pageArea></pageSet>\
         <subform name=\"page1\" layout=\"tb\">\
         <field name=\"name\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui>{}</field>\
         <field name=\"total\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui>{}</field>\
         <field name=\"go\" w=\"1in\" h=\"0.3in\"><ui><button/></ui>{}</field>\
         <subform layout=\"tb\"><field name=\"inner\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui>{}</field></subform>\
         <field name=\"agree\" w=\"0.2in\" h=\"0.2in\"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items>{}</field>\
         <exclGroup name=\"size\" layout=\"lr-tb\">{}{}</exclGroup>\
         <field name=\"hide\" w=\"1in\" h=\"0.3in\"><ui><button/></ui>{}</field>\
         </subform></subform></template>",
        js("change", "xfa.resolveNode(&quot;form1.page1.total&quot;).rawValue = &quot;stamp:&quot; + xfa.event.newText;"),
        js("exit", "total.rawValue = &quot;exit:&quot; + this.rawValue;"),
        js("initialize", "this.rawValue = &quot;init&quot; + (name.rawValue ? &quot;:&quot; + name.rawValue : &quot;&quot;);"),
        js(
            "click",
            "total.rawValue = &quot;clicked&quot;; name.presence = &quot;inactive&quot;; this.parent.nodes.item(3).nodes.item(0).access = &quot;readOnly&quot;; xfa.host.messageBox(&quot;done&quot;);"
        ),
        js("initialize", "this.rawValue = &quot;inner&quot;;")
            + &js("calculate", "name.rawValue ? &quot;calc:&quot; + name.rawValue : &quot;inner&quot;"),
        js(
            "click",
            "total.rawValue = (String(total.rawValue).indexOf(&quot;agree:&quot;) == 0 ? total.rawValue : &quot;agree:&quot;) + this.rawValue;"
        ),
        radio("small", 1),
        radio("large", 2),
        js(
            "click",
            "if (size.large.presence != &quot;hidden&quot;) { size.large.presence = &quot;hidden&quot;; } else { size.presence = &quot;hidden&quot;; size.small.presence = &quot;visible&quot;; } xfa.host.resetData(&quot;stamp&quot;);"
        ),
    )
}

/// A static XFA form whose subform `form1.page1.details` is hidden, holding the text fields `helper` (hidden itself),
/// `locked` (read-only) and `shown`, laid out as Designer writes it: every widget in `details` has the Hidden flag and
/// `locked` the ReadOnly flag. The check box `reveal`'s click script sets `details` visible and open; the push button
/// `lock`'s sets it read-only.
pub fn static_reveal_shell() -> Vec<u8> {
    let js = |code: &str| format!("<event activity=\"click\"><script contentType=\"application/x-javascript\">{code}</script></event>");
    let text = |attrs: &str, name: &str| format!("<field name=\"{name}\" w=\"2in\" h=\"0.3in\"{attrs}><ui><textEdit/></ui></field>");
    let xdp = format!(
        "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\" layout=\"tb\"><subform name=\"page1\" layout=\"tb\">\
         <field name=\"reveal\" w=\"0.2in\" h=\"0.2in\"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items>{}</field>\
         <field name=\"lock\" w=\"1in\" h=\"0.3in\"><ui><button/></ui>{}</field>\
         <subform name=\"details\" layout=\"tb\" presence=\"hidden\">{}{}{}</subform>\
         </subform></subform></template></xdp:xdp>",
        js("details.presence = &quot;visible&quot;; details.access = &quot;open&quot;;"),
        js("details.access = &quot;readOnly&quot;;"),
        text(" presence=\"hidden\"", "helper"),
        text(" access=\"readOnly\"", "locked"),
        text("", "shown"),
    );
    let text = |name: &str, y: u32, ff: u32| {
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}[0]) /Ff {ff} /F 6 /Parent 10 0 R /Rect [72 {y} 300 {}] /P 3 0 R /DA (/Helv 10 Tf 0 g) >>",
            y + 20
        )
        .into_bytes()
    };
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [8 0 R 9 0 R 11 0 R 12 0 R 13 0 R] >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R] >>".to_vec(),
        b"<< /T (page1[0]) /Parent 6 0 R /Kids [8 0 R 9 0 R 10 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (reveal[0]) /Parent 7 0 R /Rect [72 700 84 712] /P 3 0 R /V /Off /AS /Off /MK << /BC [0 0 0] >> /AP << /N << /1 14 0 R /Off 14 0 R >> >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (lock[0]) /Parent 7 0 R /Rect [72 660 160 680] /P 3 0 R /MK << /BC [0 0 0] /CA (Lock) >> >>".to_vec(),
        b"<< /T (details[0]) /Parent 7 0 R /Kids [11 0 R 12 0 R 13 0 R] >>".to_vec(),
        text("helper", 620, 0),
        text("locked", 580, 1),
        text("shown", 540, 0),
        b"<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>\nstream\n\nendstream".to_vec(),
    ];
    assemble(objs)
}

/// A static XFA form with one exclusion group `form1[0].page1[0].lang[0]` (items `1` English,
/// `2` French) bound to the data by name, laid out as an AcroForm radio group whose `/Opt` holds
/// the items and whose on states are the buttons' positions `/0` and `/1` (ISO 32000-2 Table 230),
/// as public static forms write it. Its datasets hold `data` (the children of `xfa:data`).
pub fn static_radio_shell(data: &str) -> Vec<u8> {
    radio_shell(data, None)
}

/// [`static_radio_shell`] whose buttons also carry `/PCOn`, the item PdfCraft writes to the data
/// for the selected button ahead of its `/Opt` entry.
pub fn static_radio_shell_with_pcon(data: &str, pcon: [&str; 2]) -> Vec<u8> {
    radio_shell(data, Some(pcon))
}

fn radio_shell(data: &str, pcon: Option<[&str; 2]>) -> Vec<u8> {
    let pc = |i: usize| pcon.and_then(|p| p.get(i).map(|v| format!(" /PCOn ({v})"))).unwrap_or_default();
    let xdp = format!(
        "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\"><subform name=\"page1\"><exclGroup name=\"lang\"><field name=\"en\"><ui><checkButton shape=\"round\"/></ui><items><integer>1</integer></items></field><field name=\"fr\"><ui><checkButton shape=\"round\"/></ui><items><integer>2</integer></items></field></exclGroup></subform></subform></template><xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets></xdp:xdp>"
    );
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [9 0 R 10 0 R] >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R] >>".to_vec(),
        b"<< /T (page1[0]) /Parent 6 0 R /Kids [8 0 R] >>".to_vec(),
        b"<< /FT /Btn /Ff 49152 /T (lang[0]) /Parent 7 0 R /Opt [(1) (2)] /V /Off /Kids [9 0 R 10 0 R] >>".to_vec(),
        format!("<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [72 700 84 712] /P 3 0 R /AS /Off /MK << /BC [0 0 0] >>{} /AP << /N << /0 11 0 R /Off 11 0 R >> >> >>", pc(0))
            .into_bytes(),
        format!("<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [144 700 156 712] /P 3 0 R /AS /Off /MK << /BC [0 0 0] >>{} /AP << /N << /1 11 0 R /Off 11 0 R >> >> >>", pc(1))
            .into_bytes(),
        b"<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>\nstream\n\nendstream".to_vec(),
    ];
    assemble(objs)
}

/// A static XFA form of `n` text fields `form1[0].page1[0].f<i>[0]` on one page, whose values
/// (`v<i>`) are only in its datasets, as when another viewer filled it in. The first field is
/// read-only.
pub fn static_shell_many(n: usize) -> Vec<u8> {
    let data: String = (0..n).map(|i| format!("<f{i}>v{i}</f{i}>")).collect();
    let xdp = format!(
        "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\"/></template><xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><form1><page1>{data}</page1></form1></xfa:data></xfa:datasets></xdp:xdp>"
    );
    // Objects 1–7, then the widgets from 8.
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", i + 8)).collect();
    let kids = kids.join(" ");
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [{kids}] >>").into_bytes(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R] >>".to_vec(),
        format!("<< /T (page1[0]) /Parent 6 0 R /Kids [{kids}] >>").into_bytes(),
    ];
    for i in 0..n {
        let y = 760 - (i % 50) * 14;
        let x = 36 + (i / 50) * 110;
        // The first field is read-only: its data value is not taken.
        let flags = if i == 0 { " /Ff 1" } else { "" };
        objs.push(
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T (f{i}[0]){flags} /Parent 7 0 R /Rect [{x} {y} {} {}] /P 3 0 R /DA (/Helv 9 Tf 0 g) >>",
                x + 100,
                y + 12
            )
            .into_bytes(),
        );
    }
    assemble(objs)
}

/// A static XFA form whose subform `row` occurs twice, each holding the text field `x`, laid out as an AcroForm whose
/// fields `form1[0].page1[0].row[i].x[0]` come in the order `rows` gives (each `i` 0 or 1, once).
pub fn static_rows_shell(rows: &[usize]) -> Vec<u8> {
    let xdp = "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\" layout=\"tb\"><subform name=\"page1\" layout=\"tb\"><subform name=\"row\" layout=\"tb\"><occur min=\"2\" max=\"2\" initial=\"2\"/><field name=\"x\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui></field></subform></subform></subform></template></xdp:xdp>";
    // Objects 1-7, then for each row its field (8 + 2k) and that field's widget (9 + 2k).
    let fields: Vec<String> = (0..rows.len()).map(|k| format!("{} 0 R", 8 + 2 * k)).collect();
    let widgets: Vec<String> = (0..rows.len()).map(|k| format!("{} 0 R", 9 + 2 * k)).collect();
    let (fields, widgets) = (fields.join(" "), widgets.join(" "));
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [{widgets}] >>").into_bytes(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R] >>".to_vec(),
        format!("<< /T (page1[0]) /Parent 6 0 R /Kids [{fields}] >>").into_bytes(),
    ];
    for (k, i) in rows.iter().enumerate() {
        let y = 700 - k * 40;
        objs.push(format!("<< /T (row[{i}]) /Parent 7 0 R /Kids [{} 0 R] >>", 9 + 2 * k).into_bytes());
        objs.push(
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T (x[0]) /Parent {} 0 R /Rect [72 {y} 300 {}] /P 3 0 R /DA (/Helv 10 Tf 0 g) >>",
                8 + 2 * k,
                y + 20
            )
            .into_bytes(),
        );
    }
    assemble(objs)
}

/// A static XFA form whose `page1` holds an unnamed subform with a text field `x`, then a text field `x` of its own:
/// SOM numbers them `x[0]` and `x[1]`, while Designer names them `#subform[0].x[0]` and `x[0]`. The AcroForm lists them
/// in document order, as Designer writes it.
pub fn static_mixed_shell() -> Vec<u8> {
    let xdp = "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\" layout=\"tb\"><subform name=\"page1\" layout=\"tb\"><subform layout=\"tb\"><field name=\"x\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui></field></subform><field name=\"x\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui></field></subform></subform></template></xdp:xdp>";
    // 8: the unnamed subform's field, 9: its widget `x[0]`, 10: the direct widget `x[0]`
    let kids = "8 0 R 10 0 R";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [9 0 R 10 0 R] >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form1[0]) /Kids [7 0 R] >>".to_vec(),
        format!("<< /T (page1[0]) /Parent 6 0 R /Kids [{kids}] >>").into_bytes(),
        b"<< /T (#subform[0]) /Parent 7 0 R /Kids [9 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (x[0]) /Parent 8 0 R /Rect [72 700 300 720] /P 3 0 R /DA (/Helv 10 Tf 0 g) >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (x[0]) /Parent 7 0 R /Rect [72 660 300 680] /P 3 0 R /DA (/Helv 10 Tf 0 g) >>".to_vec(),
    ];
    assemble(objs)
}

/// A PDF file holding `objs` as objects 1, 2, … in order, with a cross-reference table and a
/// trailer whose root is object 1.
fn assemble(objs: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A form with `layout:ready` scripts: the root subform reads the page count and turns field
/// highlighting on (as forms do with `app.runtimeHighlight`), `stamp` takes a value, `seen` records the highlight its script
/// reads after the root's, and `pageNo` numbers its page (left to the layout). `note` has a
/// `form:ready` script, a different event.
pub fn layout_ready_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <event activity="ready" ref="$layout"><script contentType="application/x-javascript">var pages = xfa.layout.pageCount(); if (!app.runtimeHighlight) { app.runtimeHighlight = true; }</script></event>
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="stamp" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="ready" ref="$layout"><script contentType="application/x-javascript">this.rawValue = "laid out";</script></event></field>
  <field name="seen" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="ready" ref="$layout"><script contentType="application/x-javascript">this.rawValue = String(app.runtimeHighlight);</script></event></field>
  <field name="pageNo" w="1in" h="0.3in"><ui><textEdit/></ui><event activity="ready" ref="$layout"><script contentType="application/x-javascript">this.rawValue = xfa.layout.page(this);</script></event></field>
  <field name="note" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="ready" ref="$form"><script contentType="application/x-javascript">this.rawValue = "form ready";</script></event></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// A form whose scripts log the ready events they run, in `log`: the root subform's initialize,
/// form:ready, layout:ready (with the page count) and docReady, and the same but docReady for the
/// field `title` inside it. The button `grow` shows the hidden subform `tall`, which takes the form
/// to a second page.
pub fn ready_events_template() -> String {
    let log = |what: &str| {
        format!(
            r#"<script contentType="application/x-javascript">var l = xfa.form.form.log; l.rawValue = (l.rawValue == null || l.rawValue == "" ? "" : l.rawValue + "|") + {what};</script>"#
        )
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <event activity="initialize">{root_init}</event>
 <event activity="ready" ref="$form">{root_form}</event>
 <event activity="ready" ref="$layout">{root_layout}</event>
 <event activity="docReady" ref="$host">{root_doc}</event>
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="title" w="7.5in" h="0.3in"><ui><textEdit/></ui>
  <event activity="initialize">{title_init}</event>
  <event activity="ready" ref="$form">{title_form}</event>
  <event activity="ready" ref="$layout">{title_layout}</event>
 </field>
 <field name="grow" w="1.5in" h="0.35in"><ui><button/></ui><caption><value><text>Grow</text></value></caption>
  <event activity="click"><script contentType="application/x-javascript">xfa.form.form.tall.presence = "visible";</script></event>
 </field>
 <field name="log" w="7.5in" h="0.3in"><ui><textEdit/></ui></field>
 <subform name="tall" layout="tb" w="7.5in" presence="hidden">
  <draw w="7.5in" h="9.5in"><value><text>A tall section.</text></value></draw>
 </subform>
</subform>
</template>
</xdp:xdp>
"##,
        root_init = log(r#""root initialize""#),
        root_form = log(r#""root form:ready""#),
        root_layout = log(r#""root layout:ready pages=" + xfa.layout.pageCount()"#),
        root_doc = log(r#""root docReady""#),
        title_init = log(r#""title initialize""#),
        title_form = log(r#""title form:ready""#),
        title_layout = log(r#""title layout:ready""#),
    )
}

/// A hidden subform `details` a script may show, holding a named field and three unnamed
/// objects: a caption, an old caption the form keeps hidden, and a hidden subform. Unnamed
/// objects have no SOM name of their own, so showing `details` must leave the hidden ones hidden.
pub fn unnamed_hidden_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <subform name="details" layout="tb" presence="hidden">
   <draw w="4in" h="0.3in"><value><text>Current caption</text></value></draw>
   <draw w="4in" h="0.3in" presence="hidden"><value><text>Old caption</text></value></draw>
   <subform layout="tb" presence="hidden"><draw w="4in" h="0.3in"><value><text>Old section</text></value></draw></subform>
   <field name="note" w="4in" h="0.3in"><ui><textEdit/></ui></field>
  </subform>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// The Tab-order probe: fields placed out of document order (A), `next` links (B), a subform
/// whose `first` link goes to a draw that links on (C), hidden, invisible, read-only and
/// protected fields (D), and a protected `log` at the top. Another viewer tabs it `start A2 A3
/// A4 A1 B1 B3 B2 B4 C3 D1 D4 D6 finish C1 C2`, then back to `start`.
pub fn traversal_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form1" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.25in" y="0.25in" w="8in" h="10.5in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="position" w="8in" h="10in">
  <field name="log" x="0in" y="0in" w="8in" h="1.1in" access="protected"><ui><textEdit multiLine="1"/></ui></field>
  <field name="start" x="0in" y="1.3in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="1.85in" w="7.5in" h="0.3in"><value><text>Section A: no links (written A1 A2 A3 A4, placed A2 A3 / A4 A1)</text></value></draw>
  <field name="A1" x="3in" y="2.65in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="A2" x="0in" y="2.2in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="A3" x="3in" y="2.2in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="A4" x="0in" y="2.65in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="3.2in" w="7.5in" h="0.3in"><value><text>Section B: next links B1 to B3, B3 to B2, B2 to B4</text></value></draw>
  <field name="B1" x="0in" y="3.55in" w="1.5in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="B3[0]"/></traversal></field>
  <field name="B2" x="2in" y="3.55in" w="1.5in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="B4[0]"/></traversal></field>
  <field name="B3" x="4in" y="3.55in" w="1.5in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="B2[0]"/></traversal></field>
  <field name="B4" x="6in" y="3.55in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="4.1in" w="7.5in" h="0.3in"><value><text>Section C: the subform's first link goes to a label, which links to C3</text></value></draw>
  <subform name="C" x="0in" y="4.45in" w="8in" h="0.4in" layout="position"><traversal><traverse operation="first" ref="Clabel[0]"/></traversal>
   <draw name="Clabel" x="0in" y="0in" w="0.6in" h="0.35in"><value><text>C:</text></value><traversal><traverse ref="C3[0]"/></traversal></draw>
   <field name="C1" x="0.7in" y="0in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
   <field name="C2" x="2.9in" y="0in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
   <field name="C3" x="5.1in" y="0in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  </subform>
  <draw x="0in" y="5.0in" w="7.5in" h="0.3in"><value><text>Section D: D2 hidden, D3 invisible, D4 read-only, D5 protected</text></value></draw>
  <field name="D1" x="0in" y="5.35in" w="1.2in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="D2" x="1.35in" y="5.35in" w="1.2in" h="0.35in" presence="hidden"><ui><textEdit/></ui></field>
  <field name="D3" x="2.7in" y="5.35in" w="1.2in" h="0.35in" presence="invisible"><ui><textEdit/></ui></field>
  <field name="D4" x="4.05in" y="5.35in" w="1.2in" h="0.35in" access="readOnly"><ui><textEdit/></ui></field>
  <field name="D5" x="5.4in" y="5.35in" w="1.2in" h="0.35in" access="protected"><ui><textEdit/></ui></field>
  <field name="D6" x="6.75in" y="5.35in" w="1.2in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="finish" x="0in" y="6.0in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// The second Tab-order probe: in each row, the first field links to an object between the
/// second and third that links on to the fourth: a hidden subform (E), a hidden field (F), an
/// invisible field (G) and a protected field (H). Another viewer tabs it `start E1 E2 E3 E4 F1
/// F4 G1 G4 H1 H4 finish F2 F3 G2 G3 H2 H3`, then back to `start`.
pub fn traversal_targets_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form1" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.25in" y="0.25in" w="8in" h="10.5in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="position" w="8in" h="10in">
  <field name="start" x="0in" y="1.3in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="1.85in" w="7.5in" h="0.3in"><value><text>Section E: E1 links to ET, a hidden subform between E2 and E3, which links to E4</text></value></draw>
  <field name="E1" x="0in" y="2.2in" w="1.3in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="ET[0]"/></traversal></field>
  <field name="E2" x="1.6in" y="2.2in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <subform name="ET" x="3.0in" y="2.2in" w="1.3in" h="0.35in" layout="position" presence="hidden"><traversal><traverse ref="E4[0]"/></traversal>
   <field name="ETin" x="0in" y="0in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  </subform>
  <field name="E3" x="4.4in" y="2.2in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="E4" x="6.0in" y="2.2in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="2.75in" w="7.5in" h="0.3in"><value><text>Section F: F1 links to FT, a hidden field between F2 and F3, which links to F4</text></value></draw>
  <field name="F1" x="0in" y="3.1in" w="1.3in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="FT[0]"/></traversal></field>
  <field name="F2" x="1.6in" y="3.1in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="FT" x="3.0in" y="3.1in" w="1.3in" h="0.35in" presence="hidden"><ui><textEdit/></ui><traversal><traverse ref="F4[0]"/></traversal></field>
  <field name="F3" x="4.4in" y="3.1in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="F4" x="6.0in" y="3.1in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="3.65in" w="7.5in" h="0.3in"><value><text>Section G: G1 links to GT, an invisible field between G2 and G3, which links to G4</text></value></draw>
  <field name="G1" x="0in" y="4.0in" w="1.3in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="GT[0]"/></traversal></field>
  <field name="G2" x="1.6in" y="4.0in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="GT" x="3.0in" y="4.0in" w="1.3in" h="0.35in" presence="invisible"><ui><textEdit/></ui><traversal><traverse ref="G4[0]"/></traversal></field>
  <field name="G3" x="4.4in" y="4.0in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="G4" x="6.0in" y="4.0in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <draw x="0in" y="4.55in" w="7.5in" h="0.3in"><value><text>Section H: H1 links to HT, a protected field between H2 and H3, which links to H4</text></value></draw>
  <field name="H1" x="0in" y="4.9in" w="1.3in" h="0.35in"><ui><textEdit/></ui><traversal><traverse ref="HT[0]"/></traversal></field>
  <field name="H2" x="1.6in" y="4.9in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="HT" x="3.0in" y="4.9in" w="1.3in" h="0.35in" access="protected"><ui><textEdit/></ui><traversal><traverse ref="H4[0]"/></traversal></field>
  <field name="H3" x="4.4in" y="4.9in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="H4" x="6.0in" y="4.9in" w="1.3in" h="0.35in"><ui><textEdit/></ui></field>
  <field name="finish" x="0in" y="5.5in" w="1.5in" h="0.35in"><ui><textEdit/></ui></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// A scripted form (JavaScript events): `qty` (initialised to 2, validated ≤ 100) × `price`
/// (5) = `total` (calculated); a check box `more` that shows the hidden `details` subform;
/// a table whose `row` (item, amount) repeats, with `addRow`, `removeRow` and `hello` buttons;
/// `grand`, the calculated sum of the amounts.
pub fn scripted_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <event activity="initialize"><script contentType="application/x-javascript">if (qty.rawValue === null) qty.rawValue = 2;</script></event>
  <field name="qty" w="2in" h="0.3in"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Qty</text></value></caption>
   <validate><script contentType="application/x-javascript">this.rawValue === null || this.rawValue &lt;= 100</script><message><text name="scriptTest">Quantity must be 100 or less</text></message></validate></field>
  <field name="price" w="2in" h="0.3in"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Price</text></value></caption><value><integer>5</integer></value></field>
  <field name="total" w="2in" h="0.3in" access="readOnly"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Total</text></value></caption>
   <calculate><script contentType="application/x-javascript">qty.rawValue * price.rawValue</script></calculate></field>
  <field name="more" w="2in" h="0.3in"><ui><checkButton/></ui><caption placement="right" reserve="1.5in"><value><text>More details</text></value></caption><items><integer>1</integer><integer>0</integer></items>
   <event activity="change"><script contentType="application/x-javascript">details.presence = (this.rawValue == 1) ? "visible" : "hidden";</script></event></field>
  <subform name="details" layout="tb" presence="hidden">
   <field name="note" w="4in" h="0.3in"><ui><textEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Note</text></value></caption></field>
  </subform>
  <subform name="table" layout="table" columnWidths="3in 2in">
   <subform name="row" layout="row"><occur min="1" max="-1"/>
    <field name="item" h="0.3in"><ui><textEdit/></ui></field>
    <field name="amount" h="0.3in"><ui><numericEdit/></ui></field>
   </subform>
  </subform>
  <field name="grand" w="2in" h="0.3in" access="readOnly"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Sum</text></value></caption>
   <calculate><script contentType="application/x-javascript">var t = 0; var rows = xfa.resolveNodes("table.row[*]"); for (var i = 0; i &lt; rows.length; i++) { t += (rows.item(i).amount.rawValue || 0); } t</script></calculate></field>
  <field name="addRow" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Add row</text></value></caption>
   <event activity="click"><script contentType="application/x-javascript">table._row.addInstance(1);</script></event></field>
  <field name="removeRow" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Remove row</text></value></caption>
   <event activity="click"><script contentType="application/x-javascript">if (table._row.count > 1) { table._row.removeInstance(table._row.count - 1); }</script></event></field>
  <field name="hello" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Hello</text></value></caption>
   <event activity="click"><script contentType="application/x-javascript">xfa.host.messageBox("Hello " + qty.rawValue);</script></event></field>
  <field name="legacy" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Legacy</text></value></caption>
   <event activity="click"><script>$host.messageBox("FormCalc")</script></event></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// A form whose check box `agree` logs its change and click scripts (with the value each sees)
/// into `log`, and whose click also shows "Agreed" and asks for the focus in `note` when it turns
/// the box on; whose radio group `answer` has buttons `yes` and `no` that log their own clicks;
/// and whose text field `note` has a click script, which a change of its value doesn't run.
pub fn toggle_template() -> String {
    let js = "application/x-javascript";
    // A script line that adds `what` (JavaScript), then ";", to the log field.
    let add = |what: &str| format!(r#"log.rawValue = (log.rawValue || "") + {what} + ";";"#);
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <field name="agree" w="2in" h="0.3in"><ui><checkButton/></ui><caption placement="right" reserve="1.5in"><value><text>Agree</text></value></caption><items><integer>1</integer><integer>0</integer></items>
   <event activity="change"><script contentType="{js}">{}</script></event>
   <event activity="click"><script contentType="{js}">{} if (this.rawValue == 1) {{ xfa.host.messageBox("Agreed"); xfa.host.setFocus("note"); }}</script></event></field>
  <exclGroup name="answer" layout="lr-tb">
   <field name="yes" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>Y</text></items><event activity="change"><script contentType="{js}">{}</script></event><event activity="click"><script contentType="{js}">{}</script></event><event activity="exit"><script contentType="{js}">{}</script></event></field>
   <field name="no" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>N</text></items><event activity="change"><script contentType="{js}">{}</script></event><event activity="click"><script contentType="{js}">{}</script></event><event activity="exit"><script contentType="{js}">{}</script></event></field>
   <event activity="change"><script contentType="{js}">{}</script></event>
   <event activity="click"><script contentType="{js}">{}</script></event>
   <event activity="exit"><script contentType="{js}">{}</script></event>
  </exclGroup>
  <field name="note" w="3in" h="0.3in"><ui><textEdit/></ui><event activity="click"><script contentType="{js}">{}</script></event></field>
  <field name="log" w="4in" h="0.3in" access="protected"><ui><textEdit/></ui></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##,
        add(r#""change " + this.rawValue"#),
        add(r#""click " + this.rawValue"#),
        add(r#""yes change""#),
        add(r#""yes click""#),
        add(r#""yes exit""#),
        add(r#""no change""#),
        add(r#""no click""#),
        add(r#""no exit""#),
        add(r#""group change " + this.rawValue"#),
        add(r#""group click""#),
        add(r#""group exit""#),
        add(r#""note click""#),
    )
}

/// [`scripted_template`] with every script in FormCalc (no `contentType`, as Designer writes
/// the default language): the same fields, plus `words`, the total in English words.
pub fn formcalc_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <event activity="initialize"><script>if (HasValue(qty) == 0) then qty = 2 endif</script></event>
  <field name="qty" w="2in" h="0.3in"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Qty</text></value></caption>
   <validate><script>HasValue($) == 0 or $ &lt;= 100</script><message><text name="scriptTest">Quantity must be 100 or less</text></message></validate></field>
  <field name="price" w="2in" h="0.3in"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Price</text></value></caption><value><integer>5</integer></value></field>
  <field name="total" w="2in" h="0.3in" access="readOnly"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Total</text></value></caption>
   <calculate><script>qty * price</script></calculate></field>
  <field name="words" w="4in" h="0.3in" access="readOnly"><ui><textEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Words</text></value></caption>
   <calculate><script>WordNum(total)</script></calculate></field>
  <field name="more" w="2in" h="0.3in"><ui><checkButton/></ui><caption placement="right" reserve="1.5in"><value><text>More details</text></value></caption><items><integer>1</integer><integer>0</integer></items>
   <event activity="change"><script>if ($ == 1) then
  details.presence = "visible"
else
  details.presence = "hidden"
endif</script></event></field>
  <subform name="details" layout="tb" presence="hidden">
   <field name="note" w="4in" h="0.3in"><ui><textEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Note</text></value></caption></field>
  </subform>
  <subform name="table" layout="table" columnWidths="3in 2in">
   <subform name="row" layout="row"><occur min="1" max="-1"/>
    <field name="item" h="0.3in"><ui><textEdit/></ui></field>
    <field name="amount" h="0.3in"><ui><numericEdit/></ui></field>
   </subform>
  </subform>
  <field name="grand" w="2in" h="0.3in" access="readOnly"><ui><numericEdit/></ui><caption placement="left" reserve="0.8in"><value><text>Sum</text></value></caption>
   <calculate><script>Sum(table.row[*].amount)</script></calculate></field>
  <field name="addRow" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Add row</text></value></caption>
   <event activity="click"><script>table._row.addInstance(1)</script></event></field>
  <field name="removeRow" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Remove row</text></value></caption>
   <event activity="click"><script>if (table._row.count > 1) then table._row.removeInstance(table._row.count - 1) endif</script></event></field>
  <field name="hello" w="1in" h="0.3in"><ui><button/></ui><caption><value><text>Hello</text></value></caption>
   <event activity="click"><script>$host.messageBox(Concat("Hello ", qty))</script></event></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// Shaped like a real Designer leave-request form: a positioned page whose unnamed subform holds
/// an area (`box`) with a top-to-bottom table of positioned rows (`<occur min="3"/>`) and a
/// read-only total that a FormCalc calculate works out over a fixed range of rows, as such forms
/// do. `data` is `xfa:data` content as Adobe's viewers write it: areas are not data scopes, so
/// there is no `box` element.
pub fn leave_template(data: &str) -> String {
    let datasets = if data.is_empty() {
        String::new()
    } else {
        format!("<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets>")
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" w="7.5in" h="9in">
  <subform w="7.5in" h="8in">
   <area name="box" x="0.25in" y="0.5in">
    <subform name="table" layout="tb" w="5in">
     <subform name="row" w="5in" h="0.3in"><occur min="3" max="-1"/>
      <field name="reason" x="0in" w="3in" h="0.3in"><ui><textEdit/></ui></field>
      <field name="days" x="3in" w="1in" h="0.3in"><ui><numericEdit/></ui></field>
     </subform>
    </subform>
    <field name="carried" y="1.5in" w="2in" h="0.3in"><ui><numericEdit/></ui></field>
    <field name="allowance" y="2in" w="2in" h="0.3in"><ui><numericEdit/></ui><value><float>30</float></value></field>
    <field name="rest" y="2.5in" w="2in" h="0.3in" access="readOnly"><ui><numericEdit/></ui>
     <calculate><script>
      var left = carried + allowance
      for i=0 upto 2 step 1 do
       if (table.row[i].reason == "Regular") then
        left = left - table.row[i].days
       endif
      endfor
      this = left
     </script></calculate></field>
   </area>
  </subform>
 </subform>
</subform>
</template>
{datasets}
</xdp:xdp>
"##
    )
}

/// Two time fields (#8411): `start` is typed and shown as `h:MM A` (`2:30 PM`), `at` has no
/// picture. Both hold a `<time/>`, which the data keeps as `HH:MM:SS`. `note` is a plain text
/// field.
pub fn time_template(data: &str) -> String {
    let datasets = if data.is_empty() {
        String::new()
    } else {
        format!("<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets>")
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="start" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>time{{h:MM A}}</picture></ui><value><time/></value><format><picture>time{{h:MM A}}</picture></format></field>
  <field name="at" w="2in" h="0.3in"><ui><dateTimeEdit/></ui><value><time/></value></field>
  <field name="note" w="2in" h="0.3in"><ui><textEdit/></ui></field>
 </subform>
</subform>
</template>
{datasets}
</xdp:xdp>
"##
    )
}

/// Two date fields shown as `MM/DD/YYYY`: `due` binds its value to the data as `YYYYMMDD`
/// (`<bind><picture>`), `when` has no data picture, so its data holds ISO dates.
pub fn bound_date_template(data: &str) -> String {
    let datasets = if data.is_empty() {
        String::new()
    } else {
        format!("<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets>")
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="due" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{{MM/DD/YYYY}}</picture></ui><value><date/></value><bind match="once"><picture>date{{YYYYMMDD}}</picture></bind></field>
  <field name="when" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{{MM/DD/YYYY}}</picture></ui><value><date/></value></field>
 </subform>
</subform>
</template>
{datasets}
</xdp:xdp>
"##
    )
}

/// Date fields shown as `MM/DD/YYYY` whose data pictures differ: two siblings both named
/// `due`, the first bound `YYYYMMDD` and the second `DDMMYYYY`, and `month`, bound `YYYYMM`
/// (a year and month, no day).
pub fn sibling_date_template(data: &str) -> String {
    let datasets = if data.is_empty() {
        String::new()
    } else {
        format!("<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets>")
    };
    let field = |name: &str, bind: &str| {
        format!(
            r#"<field name="{name}" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{{MM/DD/YYYY}}</picture></ui><value><date/></value><bind match="once"><picture>date{{{bind}}}</picture></bind></field>"#
        )
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  {}
  {}
  {}
 </subform>
</subform>
</template>
{datasets}
</xdp:xdp>
"##,
        field("due", "YYYYMMDD"),
        field("due", "DDMMYYYY"),
        field("month", "YYYYMM")
    )
}

/// A 2 × 2 RGBA PNG: red, green / blue, transparent.
pub fn tiny_png() -> Vec<u8> {
    TINY_PNG.to_vec()
}

const TINY_PNG: &[u8] = b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x02\x00\x00\x00\x02\x08\x06\x00\x00\x00\x72\xb6\x0d\x24\x00\x00\x00\x13\x49\x44\x41\x54\x78\xda\x63\xf8\xcf\xc0\xf0\x1f\x0c\x81\x34\x88\x60\x00\x00\x3f\xd2\x05\xfb\x7f\xe6\x6a\x2b\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82";

/// A 1 × 1 white GIF.
pub const TINY_GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\xff\xff\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

/// A 2 × 1 BMP, red then blue: 24-bit, or 8-bit with a two-colour palette.
pub fn tiny_bmp(palette: bool) -> Vec<u8> {
    let (bpp, colours, pixels): (u16, &[u8], &[u8]) =
        if palette { (8, &[0, 0, 255, 0, 255, 0, 0, 0], &[0, 1, 0, 0]) } else { (24, &[], &[0, 0, 255, 255, 0, 0, 0, 0]) };
    let offset = 54 + colours.len() as u32;
    let mut b = b"BM".to_vec();
    b.extend_from_slice(&(offset + pixels.len() as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&offset.to_le_bytes());
    for v in [40u32, 2, 1] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&bpp.to_le_bytes());
    for v in [0u32, pixels.len() as u32, 0, 0, (colours.len() / 4) as u32, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(colours);
    b.extend_from_slice(pixels);
    b
}

/// A 1 × 1 little-endian RGB TIFF of colour `#123456`, uncompressed or LZW.
pub fn tiny_tiff(lzw: bool) -> Vec<u8> {
    // Clear, 0x12, 0x34, 0x56, end of information, as 9-bit codes, most significant bit first.
    let strip: &[u8] = if lzw { &[0x80, 0x04, 0x86, 0x85, 0x68, 0x08] } else { &[0x12, 0x34, 0x56] };
    // Header (8), the IFD (2 + 9 entries of 12 + 4), then BitsPerSample's three values (6).
    let (bps_at, strip_at) = (122u32, 128u32);
    let (short, long) = (3u16, 4u16);
    let mut b = b"II*\0".to_vec();
    b.extend_from_slice(&8u32.to_le_bytes());
    b.extend_from_slice(&9u16.to_le_bytes());
    for (tag, ty, count, value) in [
        (256u16, short, 1u32, 1u32),
        (257, short, 1, 1),
        (258, short, 3, bps_at),
        (259, short, 1, if lzw { 5 } else { 1 }),
        (262, short, 1, 2),
        (273, long, 1, strip_at),
        (277, short, 1, 3),
        (278, short, 1, 1),
        (279, long, 1, strip.len() as u32),
    ] {
        b.extend_from_slice(&tag.to_le_bytes());
        b.extend_from_slice(&ty.to_le_bytes());
        b.extend_from_slice(&count.to_le_bytes());
        b.extend_from_slice(&value.to_le_bytes());
    }
    b.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..3 {
        b.extend_from_slice(&8u16.to_le_bytes());
    }
    b.extend_from_slice(strip);
    b
}

/// A form with the other field kinds: `country`, a drop-down whose shown names save as codes
/// (`Canada`/`CA`, `France`/`FR`, `Japan`/`JP`; default `FR`); `langs`, a multi-select list
/// box (`English`, `French`, `Spanish`); `other`, an editable drop-down (`A`, `B`); `pin`, a
/// password field; `sign`, a signature field; `photo`, an image field whose template picture
/// is [`tiny_png`]; `code`, a barcode field with value `12345`; `logo`, a draw showing
/// [`TINY_GIF`]; `summary`, calculated (JavaScript) from `country`. `data` is the children of
/// `xfa:data` (empty for none).
pub fn fields_template(data: &str) -> String {
    use base64::Engine;
    let png = base64::engine::general_purpose::STANDARD.encode(tiny_png());
    let gif = base64::engine::general_purpose::STANDARD.encode(TINY_GIF);
    let datasets = if data.is_empty() {
        String::new()
    } else {
        format!("<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets>")
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <field name="country" w="3in" h="0.3in"><ui><choiceList/></ui><caption placement="left" reserve="1in"><value><text>Country</text></value></caption>
   <items><text>Canada</text><text>France</text><text>Japan</text></items>
   <items save="1" presence="hidden"><text>CA</text><text>FR</text><text>JP</text></items>
   <value><text>FR</text></value></field>
  <field name="langs" w="3in" h="0.8in"><ui><choiceList open="multiSelect"/></ui><caption placement="left" reserve="1in"><value><text>Languages</text></value></caption>
   <items><text>English</text><text>French</text><text>Spanish</text></items></field>
  <field name="other" w="3in" h="0.3in"><ui><choiceList open="onEntry" textEntry="1"/></ui><items><text>A</text><text>B</text></items></field>
  <field name="pin" w="2in" h="0.3in"><ui><passwordEdit/></ui><caption placement="left" reserve="0.5in"><value><text>PIN</text></value></caption></field>
  <field name="sign" w="3in" h="0.6in"><ui><signature/></ui><caption placement="top" reserve="0.2in"><value><text>Sign here</text></value></caption><border><edge/></border></field>
  <field name="photo" w="1in" h="1in"><ui><imageEdit/></ui><value><image contentType="image/png">{png}</image></value></field>
  <field name="code" w="2in" h="0.5in"><ui><barcode type="code128A"/></ui><value><text>12345</text></value><border><edge/></border></field>
  <draw name="logo" w="0.5in" h="0.5in"><value><image contentType="image/gif">{gif}</image></value></draw>
  <field name="summary" w="3in" h="0.3in" access="readOnly"><ui><textEdit/></ui>
   <calculate><script contentType="application/x-javascript">"Country: " + (country.rawValue || "none")</script></calculate></field>
 </subform>
</subform>
</template>
{datasets}
</xdp:xdp>
"##
    )
}

/// Date fields whose edit pictures list alternatives, as forms let a date be typed several ways
/// (`date{YYYYMMDD}|date{YYMMDD}|…`); one with a single pattern; a text field; `code`, whose
/// only alternative is a text clause; `short`, whose first pattern has a two-digit year; and
/// `pick`, where two later patterns read some dates and only one gives a year the first keeps.
pub fn date_alternatives_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="leave" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYYYMMDD}|date{DDMMMYY}|date{YYMMDD}|date{YYYYMMD}|date{YY MM DD}</picture></ui><value><date/></value></field>
 <field name="born" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYYY-MM-DD}</picture></ui><value><date/></value></field>
 <field name="name" w="2in" h="0.3in"><ui><textEdit/></ui></field>
 <field name="code" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYYYMMDD}|text{YYMMDD}</picture></ui><value><date/></value></field>
 <field name="short" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYMMDD}|date{YYYYMMDD}</picture></ui><value><date/></value></field>
 <field name="pick" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYMMDD}|date{DDMMYYYY}|date{YYYYMMDD}</picture></ui><value><date/></value></field>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// Date fields with each kind of picture: `display` a display picture only, `edit` an edit and a
/// display picture, `either` an edit picture of two alternatives, `bare` none, `swapped` an edit
/// picture (day first) unlike its display picture (month first).
pub fn date_pictures_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb" locale="en_US">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="display" w="2in" h="0.3in"><ui><dateTimeEdit/></ui><value><date/></value><format><picture>date{MM/DD/YYYY}</picture></format></field>
 <field name="edit" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{MM/DD/YYYY}</picture></ui><value><date/></value><format><picture>date{MM/DD/YYYY}</picture></format></field>
 <field name="either" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYYYMMDD}|date{DDMMMYY}</picture></ui><value><date/></value><format><picture>date{YYYYMMDD}</picture></format></field>
 <field name="bare" w="2in" h="0.3in"><ui><dateTimeEdit/></ui><value><date/></value></field>
 <field name="swapped" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{DD/MM/YYYY}</picture></ui><value><date/></value><format><picture>date{MM/DD/YYYY}</picture></format></field>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// Two signature boxes: `sign`, whose preSign script shows a notice, fills `when` and locks it, and
/// whose postSign script fills `after`; and `plain`, with no signing scripts.
pub fn signing_events_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb" w="7.5in">
  <field name="when" w="2in" h="0.3in"><ui><textEdit/></ui></field>
  <field name="after" w="2in" h="0.3in"><ui><textEdit/></ui></field>
  <field name="sign" w="3in" h="1in"><ui><signature/></ui>
   <event activity="preSign"><script contentType="application/x-javascript">xfa.host.messageBox("Signing notice"); when.rawValue = "signed"; when.access = "readOnly";</script></event>
   <event activity="postSign"><script contentType="application/x-javascript">after.rawValue = "done";</script></event>
  </field>
  <field name="plain" w="3in" h="1in"><ui><signature/></ui></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// A form of `sections` sections of `rows` rows, each row with a calculated total (half in
/// JavaScript, half in FormCalc) and a section sum over its rows: 2 × sections × rows + sections
/// calculate scripts, every one reading values the earlier ones settled.
pub fn many_calculations_template(sections: usize, rows: usize) -> String {
    let mut body = String::new();
    for sct in 0..sections {
        body.push_str(&format!("<subform name=\"s{sct}\" layout=\"tb\"><subform name=\"table\" layout=\"table\" columnWidths=\"1in 1in 1in\">"));
        for r in 0..rows {
            let calc = if (sct + r) % 2 == 0 {
                "<script contentType=\"application/x-javascript\">qty.rawValue * price.rawValue</script>"
            } else {
                "<script>qty * price</script>"
            };
            body.push_str(&format!(
                "<subform name=\"r{r}\" layout=\"row\"><field name=\"qty\" h=\"0.2in\"><ui><numericEdit/></ui><value><integer>{}</integer></value></field><field name=\"price\" h=\"0.2in\"><ui><numericEdit/></ui><value><integer>2</integer></value></field><field name=\"total\" h=\"0.2in\"><ui><numericEdit/></ui><calculate>{calc}</calculate></field></subform>",
                r + 1
            ));
        }
        body.push_str("</subform>");
        let terms: Vec<String> = (0..rows).map(|r| format!("table.r{r}.total")).collect();
        body.push_str(&format!(
            "<field name=\"sum\" w=\"2in\" h=\"0.2in\"><ui><numericEdit/></ui><calculate><script>Sum({})</script></calculate></field></subform>",
            terms.join(", ")
        ));
    }
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><occur max="-1"/><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 {body}
</subform>
</template>
</xdp:xdp>
"##
    )
}

/// Shaped like a leave form's row of dates: `from`, a date field typed and shown as `YYYYMMDD`
/// (its data keeps ISO dates), `days`, an invisible `minus1` one less than `days`, and `to`,
/// which a calculation works out as `from` plus `minus1` days. As such forms do, it checks that
/// `from`'s raw value is a whole ISO date, then does its date arithmetic on `formattedValue`.
pub fn date_row_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form1" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="from" w="1.5in" h="0.3in"><ui><dateTimeEdit/><picture>date{YYYYMMDD}</picture></ui><value><date/></value><format><picture>date{YYYYMMDD}</picture></format></field>
  <field name="days" w="1in" h="0.3in"><ui><numericEdit/></ui></field>
  <field name="minus1" w="1in" h="0.3in" presence="invisible" access="readOnly"><ui><numericEdit/></ui><calculate><script contentType="application/x-javascript">this.rawValue = days.rawValue - 1;</script></calculate></field>
  <field name="to" w="1.5in" h="0.3in" access="readOnly"><ui><textEdit/></ui><calculate><script contentType="application/x-javascript">
if (form1.page.from.access == "open") {
  if (form1.page.from.rawValue != null &amp;&amp; form1.page.from.rawValue != "" &amp;&amp; String(form1.page.from.rawValue).length == 10) {
    form1.page.to.rawValue = AddDays(form1.page.from, form1.page.minus1.rawValue);
  } else {
    form1.page.to.rawValue = "";
  }
}
function AddDays(dateObj, daysOffset) {
  var shown = dateObj.formattedValue;
  var date = new Date(shown.substr(0, 4), shown.substr(4, 2) - 1, shown.substr(6, 2), 0, 0, 0, 0);
  date.setMilliseconds(daysOffset * 86400000);
  var month = date.getMonth() + 1;
  if (month &lt; 10) { month = "0" + month; }
  var day = date.getDate();
  if (day &lt; 10) { day = "0" + day; }
  return String(date.getFullYear()) + String(month) + String(day);
}
</script></calculate></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// A PDF shell around `xdp`: one placeholder page, `/NeedsRendering true`, no fields.
pub fn shell(xdp: &str) -> Vec<u8> {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm << /XFA 5 0 R /Fields [] >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_vec(),
        b"<< /Length 44 >>\nstream\nBT /F1 12 Tf 72 700 Td (Please wait...) Tj ET\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
    ];
    assemble(objs)
}

/// [`shell`] with bookmarks and named destinations that name the placeholder page: a
/// `/Outlines` item with a `/Dest`, one with a `GoTo` action, a `/Dests` entry, and a
/// `/Names` tree entry, all at the page.
pub fn dests_shell(xdp: &str) -> Vec<u8> {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm << /XFA 5 0 R /Fields [] >> /Outlines 6 0 R /Dests 7 0 R /Names 8 0 R >>"
            .to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_vec(),
        b"<< /Length 44 >>\nstream\nBT /F1 12 Tf 72 700 Td (Please wait...) Tj ET\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /Type /Outlines /Count 2 /First 9 0 R /Last 10 0 R >>".to_vec(),
        b"<< /top 11 0 R >>".to_vec(),
        b"<< /Dests 12 0 R >>".to_vec(),
        b"<< /Title (Top) /Parent 6 0 R /Next 10 0 R /Dest [3 0 R /Fit] >>".to_vec(),
        b"<< /Title (Go) /Parent 6 0 R /Prev 9 0 R /A 13 0 R >>".to_vec(),
        b"[3 0 R /Fit]".to_vec(),
        b"<< /Names [(end) 14 0 R] >>".to_vec(),
        b"<< /S /GoTo /D [3 0 R /Fit] >>".to_vec(),
        b"[3 0 R /Fit]".to_vec(),
    ];
    assemble(objs)
}

/// [`shell`] with usage rights: the catalog's `/Perms` holds a `/UR3` signature (a stand-in
/// dictionary, nothing verifies it), beside `others` (`/DocMDP 6 0 R`, say: object 6 is a
/// signature dictionary too). `indirect` puts `/Perms` in an object of its own.
pub fn usage_rights_shell(xdp: &str, others: &str, indirect: bool) -> Vec<u8> {
    let perms = format!("<< /UR3 6 0 R {others} >>");
    let entry = if indirect { "7 0 R".to_string() } else { perms.clone() };
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm << /XFA 5 0 R /Fields [] >> /Perms {entry} >>");
    let mut objs: Vec<Vec<u8>> = vec![
        catalog.into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_vec(),
        b"<< /Length 44 >>\nstream\nBT /F1 12 Tf 72 700 Td (Please wait...) Tj ET\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /Type /Sig /Reference [<< /Type /SigRef /TransformMethod /UR3 >>] >>".to_vec(),
    ];
    if indirect {
        objs.push(perms.into_bytes());
    }
    assemble(objs)
}

/// A dynamic form with two signature boxes of which `sign` has been signed: the file holds the
/// field a signing application leaves (named by its SOM path, its value a signature dictionary)
/// and the picture drawn in the box, a solid blue rectangle.
pub fn signed_shell() -> Vec<u8> {
    let xdp = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="page"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="body" layout="tb" w="7.5in">
  <field name="sign" w="3in" h="1in"><ui><signature/></ui></field>
  <field name="other" w="3in" h="1in"><ui><signature/></ui></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##;
    let picture = "0 0 1 rg 0 0 100 40 re f";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm << /XFA 5 0 R /Fields [6 0 R] /SigFlags 3 >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_vec(),
        b"<< /Length 44 >>\nstream\nBT /F1 12 Tf 72 700 Td (Please wait...) Tj ET\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        b"<< /T (form[0]) /Kids [7 0 R] >>".to_vec(),
        b"<< /T (body[0]) /Parent 6 0 R /Kids [8 0 R] >>".to_vec(),
        b"<< /T (sign[0]) /Parent 7 0 R /FT /Sig /V 9 0 R /Type /Annot /Subtype /Widget /Rect [0 0 0 0] /AP << /N 10 0 R >> >>".to_vec(),
        b"<< /Type /Sig /Name (A Signer) >>".to_vec(),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 40] /Length {} >>\nstream\n{picture}\nendstream", picture.len()).into_bytes(),
    ];
    assemble(objs)
}

/// A dynamic form as a viewer saves it with its pages drawn: no `/NeedsRendering`, a page with
/// the form's picture, and only its signature box `sign` among the AcroForm's fields (the text
/// field `name` lives in the template), signed when `signed`. Its configuration packet says
/// `<dynamicRender>{render}</dynamicRender>` (none when `render` is empty).
pub fn saved_with_pages_shell(render: &str, signed: bool) -> Vec<u8> {
    assemble(saved_with_pages_objects(render, signed))
}

/// [`saved_with_pages_shell`]`("required", false)` whose signature box sits under `depth` nested
/// fields of its own (none of them a signature, none with a value).
pub fn deep_saved_with_pages_shell(depth: usize) -> Vec<u8> {
    let mut objs = saved_with_pages_objects("required", false);
    // Object 6, the box, becomes the outermost of the nested fields, each the parent of the next;
    // the box goes last, under the innermost, and the page lists it under its new number.
    let first = objs.len() + 1;
    let depth = depth.max(1);
    let widget = first + depth - 1;
    let parent_of = |n: usize| if n == first { 6 } else { n - 1 };
    let field = |name: usize, kid: usize, parent: Option<usize>| {
        let parent = parent.map(|p| format!(" /Parent {p} 0 R")).unwrap_or_default();
        format!("<< /T (n{name}) /Kids [{kid} 0 R]{parent} >>").into_bytes()
    };
    let kid_of_six = if depth == 1 { widget } else { first };
    let Some(sig) = objs.get_mut(5).map(|o| std::mem::replace(o, field(0, kid_of_six, None))) else { return assemble(objs) };
    for d in 1..depth {
        let n = first + d - 1;
        objs.push(field(d, n + 1, Some(parent_of(n))));
    }
    let innermost = if depth == 1 { 6 } else { widget - 1 };
    let sig = String::from_utf8_lossy(&sig).replacen("/T (form[0].sign[0])", &format!("/T (sign[0]) /Parent {innermost} 0 R"), 1);
    objs.push(sig.into_bytes());
    if let Some(page) = objs.get_mut(2) {
        *page = String::from_utf8_lossy(page).replacen("/Annots [6 0 R]", &format!("/Annots [{widget} 0 R]"), 1).into_bytes();
    }
    assemble(objs)
}

/// The objects of [`saved_with_pages_shell`], in order (the signature box is object 6).
fn saved_with_pages_objects(render: &str, signed: bool) -> Vec<Vec<u8>> {
    let config = if render.is_empty() {
        String::new()
    } else {
        format!(
            r#"<config xmlns="http://www.xfa.org/schema/xci/3.1/"><present><pdf><version>1.7</version></pdf></present><acrobat><acrobat7><dynamicRender>{render}</dynamicRender></acrobat7></acrobat></config>"#
        )
    };
    let xdp = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
{config}
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="page"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="name" w="3in" h="0.3in"><ui><textEdit/></ui></field>
 <field name="sign" w="3in" h="1in"><ui><signature/></ui></field>
</subform>
</template>
</xdp:xdp>
"##
    );
    let value = if signed { " /V 7 0 R" } else { "" };
    let picture = "BT /F1 12 Tf 72 700 Td (Name: ______) Tj ET";
    vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R /Fields [6 0 R] /SigFlags 3 >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [6 0 R] >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{picture}\nendstream", picture.len()).into_bytes(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        format!("<< /T (form[0].sign[0]) /FT /Sig{value} /Type /Annot /Subtype /Widget /Rect [72 500 288 572] /P 3 0 R >>").into_bytes(),
        b"<< /Type /Sig /Name (A Signer) >>".to_vec(),
    ]
}

/// A check box `kind` whose change script, once it is checked, opens the protected check box
/// `leave` and shows the invisible field `details`, then fails on an object the form doesn't
/// have (as scripts written for an earlier version of a form do).
pub fn partly_failing_script_template() -> String {
    r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page" layout="tb">
  <field name="kind" w="0.3in" h="0.3in"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items><value><integer>0</integer></value>
   <event activity="change"><script contentType="application/x-javascript">
if (this.rawValue == "1") {
  this.resolveNode("leave").access = "open";
  this.resolveNode("details").presence = "visible";
  this.resolveNode("noSuchField").rawValue = "0";
}
   </script></event>
  </field>
  <field name="leave" w="0.3in" h="0.3in" access="protected"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items><value><integer>0</integer></value></field>
  <field name="details" w="2in" h="0.3in" presence="invisible"><ui><textEdit/></ui></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##
    .to_string()
}

/// A form whose text field `probe` counts its enters in `enters` and its exits in `exits`, whose
/// text field `quiet` only shows a message when it is left, and whose radio button `size.large`
/// counts its enters in `picks` and its exits in `drops` (each button of a radio group is a field
/// with scripts of its own), whose text field `hint` clears its "Type here" when it gains focus, and
/// whose text field `relay` puts that "Type here" back in `hint` when it loses focus.
pub fn focus_template() -> String {
    let js = "application/x-javascript";
    let count = |name: &str| format!(r#"<script contentType="{js}">{name}.rawValue = Number({name}.rawValue) + 1;</script>"#);
    let counter = |name: &str| {
        format!(r#"<field name="{name}" w="2in" h="0.3in" access="protected"><ui><textEdit/></ui><value><integer>0</integer></value></field>"#)
    };
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <field name="probe" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="enter">{}</event><event activity="exit">{}</event></field>
 <field name="quiet" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="exit"><script contentType="{js}">xfa.host.messageBox("left quiet");</script></event></field>
 <exclGroup name="size" layout="lr-tb">
  <field name="small" w="0.5in" h="0.25in"><ui><checkButton/></ui><items><text>S</text></items></field>
  <field name="large" w="0.5in" h="0.25in"><ui><checkButton/></ui><items><text>L</text></items><event activity="enter">{}</event><event activity="exit">{}</event></field>
 </exclGroup>
 {}{}{}{}
 <field name="hint" w="2in" h="0.3in"><ui><textEdit/></ui><value><text>Type here</text></value><event activity="enter"><script contentType="{js}">if (this.rawValue == "Type here") this.rawValue = "";</script></event></field>
 <field name="relay" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="exit"><script contentType="{js}">hint.rawValue = "Type here";</script></event></field>
</subform>
</template>
</xdp:xdp>
"##,
        count("enters"),
        count("exits"),
        count("picks"),
        count("drops"),
        counter("exits"),
        counter("enters"),
        counter("picks"),
        counter("drops")
    )
}

/// A form whose two draws link their pictures instead of embedding them: `.\logo.png`, which the
/// PDF keeps in its `XFAImages` name tree (a [`tiny_png`], under a `Kids` node, as producers
/// split the tree), and `.\missing.png`, which it doesn't (XFA 3.3 pp. 257–258).
pub fn linked_image_shell() -> Vec<u8> {
    linked_image_shell_with(b"<< /Kids [7 0 R] >>", br"<< /Limits [(.\\logo.png) (.\\logo.png)] /Names [(.\\logo.png) 8 0 R] >>")
}

/// [`linked_image_shell`] with its own name tree: `root` is object 6 (the tree the catalog names),
/// `kid` object 7, and object 8 the PNG.
pub fn linked_image_shell_with(root: &[u8], kid: &[u8]) -> Vec<u8> {
    linked_image_shell_holding(root, kid, TINY_PNG)
}

/// [`linked_image_shell_with`], object 8 a stream holding `picture` (a [`tiny_png`] there).
pub fn linked_image_shell_holding(root: &[u8], kid: &[u8], picture: &[u8]) -> Vec<u8> {
    let xdp = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="page1" layout="tb">
  <draw name="logo" w="1in" h="1in"><value><image contentType="image/png" href=".\logo.png"/></value></draw>
  <draw name="gone" w="1in" h="1in"><value><image contentType="image/png" href=".\missing.png"/></value></draw>
 </subform>
</subform>
</template>
</xdp:xdp>
"##;
    let mut png = format!("<< /Length {} >>\nstream\n", picture.len()).into_bytes();
    png.extend_from_slice(picture);
    png.extend_from_slice(b"\nendstream");
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm << /XFA 5 0 R /Fields [] >> /Names << /XFAImages 6 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_vec(),
        b"<< /Length 44 >>\nstream\nBT /F1 12 Tf 72 700 Td (Please wait...) Tj ET\nendstream".to_vec(),
        format!("<< /Length {} >>\nstream\n{xdp}\nendstream", xdp.len()).into_bytes(),
        root.to_vec(),
        kid.to_vec(),
        png,
    ];
    assemble(objs)
}
