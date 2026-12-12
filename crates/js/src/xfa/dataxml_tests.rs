//! `saveXML` and `loadXML` on the form's data, as scripts call them.

use std::sync::Arc;

use super::super::{XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaOutcome, run_xfa};
use crate::Limits;

const DATASETS: &str = r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form1><name>Ann &amp; Bo</name><row><qty>2</qty></row></form1></xfa:data></xfa:datasets>"#;
const NS: &str = "xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"";
const DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

/// form1 > who: the form the data binds to.
fn form() -> XfaNode {
    let name = XfaNode {
        name: "who".into(),
        som: "form1[0].who[0]".into(),
        kind: Some(XfaKind::Field),
        value: "Ann & Bo".into(),
        presence: "visible".into(),
        ..Default::default()
    };
    XfaNode {
        name: "form1".into(),
        som: "form1[0]".into(),
        kind: Some(XfaKind::Subform),
        presence: "visible".into(),
        children: vec![name],
        ..Default::default()
    }
}

fn go(script: &str, datasets: Option<&str>) -> XfaOutcome {
    go_with(script, datasets, true)
}

/// `go`, saying whether the caller read the datasets for the script.
fn go_with(script: &str, datasets: Option<&str>, read: bool) -> XfaOutcome {
    let ev = XfaEvent {
        activity: "click".into(),
        target: "form1[0].who[0]".into(),
        datasets: datasets.map(Arc::from),
        datasets_read: read,
        ..Default::default()
    };
    run_xfa(script, &ev, &XfaDoc::default(), &form(), Limits::default())
}

/// The error name a script caught from `call`, or `ok`.
fn caught(call: &str) -> String {
    format!("(function () {{ try {{ {call}; return 'ok'; }} catch (e) {{ return e.name; }} }})()")
}

fn eval(script: &str) -> String {
    let o = go(script, Some(DATASETS));
    assert_eq!(o.error, None, "{script}: {o:?}");
    o.result.unwrap_or_default()
}

fn loaded(o: &XfaOutcome) -> Vec<&str> {
    o.effects
        .iter()
        .filter_map(|e| match e {
            XfaEffect::LoadData { xml } => Some(xml.as_str()),
            _ => None,
        })
        .collect()
}

/// `saveXML()` writes the data as the spec's example does (XFA 3.3 p. 424): the declaration,
/// then each tag's `>` on the next line, the text exactly the data's; `"pretty"` indents.
#[test]
fn save_xml_writes_the_data_compact_or_pretty() {
    assert_eq!(eval("xfa.record.saveXML()"), format!("{DECL}<form1\n><name\n>Ann &amp; Bo</name\n><row\n><qty\n>2</qty\n></row\n></form1\n>"));
    assert_eq!(
        eval("xfa.datasets.data.saveXML('pretty')"),
        format!(
            "{DECL}<xfa:data {NS}>\n  <form1>\n    <name>Ann &amp; Bo</name>\n    <row>\n      <qty>2</qty>\n    </row>\n  </form1>\n</xfa:data>\n"
        )
    );
    // `xfa.data` is the same node; the datasets hold it.
    assert_eq!(eval("xfa.data.saveXML() == xfa.datasets.data.saveXML()"), "true");
    let datasets = eval("xfa.datasets.saveXML()");
    assert!(datasets.starts_with(&format!("{DECL}<xfa:datasets {NS}\n>")), "{datasets}");
    assert!(datasets.contains("<xfa:data\n><form1\n>"), "{datasets}");
    // The data node still reads as the form it binds to.
    assert_eq!(
        eval("[xfa.form.form1.who.rawValue, xfa.datasets.data.form1.who.rawValue, xfa.data.form1.who.rawValue].join('|')"),
        "Ann & Bo|Ann & Bo|Ann & Bo"
    );
    // Other nodes' `saveXML` is not modelled: it returns nothing, as before.
    assert_eq!(eval("String(this.saveXML())"), "undefined");
}

/// A node written alone declares the namespaces it uses that are declared above it, and only
/// those.
#[test]
fn save_xml_declares_the_namespaces_the_node_uses() {
    let datasets = r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/" xmlns:my="urn:my" xmlns:no="urn:no"><xfa:data><my:rec><my:a xfa:dataNode="dataValue">1</my:a></my:rec></xfa:data></xfa:datasets>"#;
    let o = go("xfa.record.saveXML()", Some(datasets));
    assert_eq!(
        o.result.as_deref(),
        Some(
            format!(
                "{DECL}<my:rec xmlns:my=\"urn:my\" {NS}
><my:a xfa:dataNode=\"dataValue\"
>1</my:a
></my:rec
>"
            )
            .as_str()
        ),
        "{o:?}"
    );
}

/// A form without datasets saves empty data and takes loads.
#[test]
fn a_form_without_datasets_saves_empty_data_and_takes_loads() {
    let o = go("xfa.datasets.data.saveXML() + '|' + xfa.record.saveXML()", None);
    assert_eq!(o.error, None);
    assert_eq!(
        o.result.as_deref(),
        Some(
            format!(
                "{DECL}<xfa:data {NS}
/>|"
            )
            .as_str()
        )
    );
    let o = go("xfa.data.loadXML('<x><a>1</a></x>')", None);
    assert_eq!(loaded(&o), [format!("<xfa:data {NS}><a>1</a></xfa:data>").as_str()], "{o:?}");
}

/// A datasets packet that can't be read (past the cap, not XML, no datasets element) is not
/// empty data: saving it and adding to it throw, and nothing is loaded, so the form's data is
/// never replaced by what was loaded alone. Overwriting the whole data still works.
#[test]
fn data_that_cannot_be_read_is_neither_saved_nor_added_to() {
    for datasets in ["", "<xfa:datasets", "<other/>"] {
        let script = [
            caught("xfa.datasets.data.saveXML()"),
            caught("xfa.record.saveXML()"),
            caught("xfa.data.loadXML('<x><a>1</a></x>')"),
            caught("xfa.record.loadXML('<x><a>1</a></x>', true, true)"),
        ]
        .join(" + '|' + ");
        let o = go(&script, Some(datasets));
        assert_eq!(o.error, None, "{datasets:?}");
        assert_eq!(o.result.as_deref(), Some("GeneralError|GeneralError|GeneralError|GeneralError"), "{datasets:?}");
        assert!(loaded(&o).is_empty(), "{datasets:?}");
        let o = go("xfa.data.loadXML('<form1/>', true, true)", Some(datasets));
        assert_eq!(loaded(&o), [format!("<xfa:data {NS}/>").as_str()], "{datasets:?}");
        // Replaced, the data reads and takes appends again in the same script.
        let o =
            go("xfa.data.loadXML('<x><a>1</a></x>', true, true); xfa.data.loadXML('<x><b>2</b></x>'); xfa.data.saveXML().length > 0", Some(datasets));
        assert_eq!((o.error.as_deref(), o.result.as_deref(), loaded(&o).len()), (None, Some("true"), 2), "{datasets:?}");
    }
}

/// A script whose method name is built at run time isn't handed the data: its calls throw and
/// load nothing, rather than add to empty data and replace the form's data with it.
#[test]
fn data_not_handed_to_the_script_is_neither_saved_nor_loaded() {
    let script =
        [caught("xfa.data[['save', 'XML'].join('')]()"), caught("xfa.data[['load', 'XML'].join('')]('<x><extra>1</extra></x>')")].join(" + '|' + ");
    let o = go_with(&script, None, false);
    assert_eq!(o.result.as_deref(), Some("GeneralError|GeneralError"), "{o:?}");
    assert!(loaded(&o).is_empty());
}

/// The data, the record and `$data` reached through `resolveNode` save and load as the
/// `xfa.datasets.data` and `xfa.record` objects do.
#[test]
fn the_data_reached_through_resolve_node_saves_and_loads() {
    assert_eq!(eval("xfa.resolveNode('xfa.datasets.data').saveXML() == xfa.datasets.data.saveXML()"), "true");
    assert_eq!(eval("xfa.resolveNode('$data').saveXML() == xfa.data.saveXML()"), "true");
    assert_eq!(eval("xfa.resolveNode('xfa.record').saveXML() == xfa.record.saveXML()"), "true");
    assert_eq!(eval("xfa.resolveNode('$record').form1.who.rawValue"), "Ann & Bo");
    let o = go("xfa.resolveNode('xfa.datasets.data').loadXML('<form1/>', true, true)", Some(DATASETS));
    assert_eq!(loaded(&o), [format!("<xfa:data {NS}/>").as_str()]);
}

/// A load that would nest the data deeper than the importer takes (64 levels, the data element
/// counted) throws and loads nothing; one at the limit loads.
#[test]
fn load_xml_refuses_data_deeper_than_the_importer_takes() {
    let nested = |levels: usize| format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels));
    // Under the data element: 63 levels make 64.
    let o = go(&format!("xfa.data.loadXML('{}', false, true)", nested(63)), Some(DATASETS));
    assert_eq!(loaded(&o).len(), 1, "{:?}", o.error);
    // Stored under the datasets element, that data reads back in the next script.
    let packet = format!("<xfa:datasets {NS}><xfa:data>{}</xfa:data></xfa:datasets>", nested(63));
    let o = go("xfa.data.saveXML().length > 0", Some(&packet));
    assert_eq!((o.error.as_deref(), o.result.as_deref()), (None, Some("true")));
    for script in [
        format!("xfa.data.loadXML('{}', false, true)", nested(64)),
        // Under the record, one level further down, with the root left out: 64 make 65.
        format!("xfa.record.loadXML('{}', true, true)", nested(64)),
    ] {
        let o = go(&caught(&script), Some(DATASETS));
        assert_eq!(o.result.as_deref(), Some("GeneralError"), "{:?}", o);
        assert!(loaded(&o).is_empty());
    }
}

/// `loadXML(xml, ignoreRoot, overwrite)` on the data: with `overwrite` the XML replaces the
/// data, without it the XML is added after it (an append-load, XFA 3.3 p. 149); `ignoreRoot`
/// takes the elements inside the XML's root. The effect holds the whole new data element, and a
/// later `saveXML` in the run sees it.
#[test]
fn load_xml_replaces_or_appends_the_data() {
    for (script, want) in [
        // A form's "clear" button: the root is ignored, so the data is emptied.
        ("xfa.datasets.data.loadXML('<form1/>', true, true)", format!("<xfa:data {NS}/>")),
        // An import: the root kept, replacing what was there.
        ("xfa.datasets.data.loadXML('<form1><name>Cy</name></form1>', 0, 1)", format!("<xfa:data {NS}><form1><name>Cy</name></form1></xfa:data>")),
        // Defaults: the root ignored, the data kept and added to.
        (
            "xfa.data.loadXML('<x><extra>1</extra></x>')",
            format!("<xfa:data {NS}><form1><name>Ann &amp; Bo</name><row><qty>2</qty></row></form1><extra>1</extra></xfa:data>"),
        ),
        // Into the record: appended inside the first data group, or replacing its content.
        (
            "xfa.record.loadXML('<x><more>m</more></x>', true, false)",
            format!("<xfa:data {NS}><form1><name>Ann &amp; Bo</name><row><qty>2</qty></row><more>m</more></form1></xfa:data>"),
        ),
        ("xfa.record.loadXML('<x><only/></x>', true, true)", format!("<xfa:data {NS}><form1><only/></form1></xfa:data>")),
        // The root left out, the namespaces it declares go with what is taken from inside it.
        (
            "xfa.data.loadXML('<x xmlns:p=\"urn:p\" xmlns:q=\"urn:q\"><p:a>1</p:a></x>', true, true)",
            format!("<xfa:data {NS}><p:a xmlns:p=\"urn:p\">1</p:a></xfa:data>"),
        ),
    ] {
        let o = go(script, Some(DATASETS));
        assert_eq!(o.error, None, "{script}");
        assert_eq!(loaded(&o), [want.as_str()], "{script}");
    }
    assert_eq!(
        eval("xfa.datasets.data.loadXML('<form1><name>Cy</name></form1>', false, true); xfa.record.saveXML('pretty')"),
        format!("{DECL}<form1>\n  <name>Cy</name>\n</form1>\n")
    );
}

/// The XML a script passes as a JavaScript string literal.
fn literal(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// XML that can't be read, or that is past the limits, throws an error the script can catch
/// and loads nothing: hostile shapes included (deep nesting, a string past the size cap).
#[test]
fn load_xml_refuses_what_it_cannot_read_and_changes_nothing() {
    let deep = format!("{}{}", "<a>".repeat(200), "</a>".repeat(200));
    // Past the size cap: made by the script, which may not be that long itself.
    assert_eq!(super::MAX_DATA_XML, 1 << 24);
    let long = "(function () { var s = 'x'; for (var i = 0; i < 24; i++) s += s; return '<a>' + s + '</a>'; })()".to_string();
    for xml in [literal("<a>"), literal("not xml"), literal("<a></b>"), literal(&deep), long] {
        let script = format!(
            "var xml = {xml}; var why = ''; try {{ xfa.datasets.data.loadXML(xml, false, true); }} catch (e) {{ why = e.name; }} why + '|' + xfa.record.saveXML().length"
        );
        let o = go(&script, Some(DATASETS));
        let label: String = xml.chars().take(40).collect();
        assert_eq!(o.error, None, "{label}");
        assert!(o.result.as_deref().is_some_and(|r| r.starts_with("GeneralError|") && !r.ends_with("|0")), "{label}: {:?}", o.result);
        assert!(loaded(&o).is_empty(), "{label}");
    }
}

/// A `loadXML` past the effects a run keeps throws, and the data the script reads is unchanged:
/// the script never sees a load the caller won't make.
#[test]
fn load_xml_past_the_runs_effects_throws_and_changes_nothing() {
    let max = super::super::MAX_EFFECTS;
    let script = format!(
        "for (var i = 0; i < {max}; i++) xfa.host.beep(); var why = ''; try {{ xfa.datasets.data.loadXML('<form1/>', true, true); }} catch (e) {{ why = e.name; }} why + '|' + xfa.record.saveXML().indexOf('Ann')"
    );
    let o = go(&script, Some(DATASETS));
    assert_eq!(o.error, None);
    assert!(o.result.as_deref().is_some_and(|r| r.starts_with("GeneralError|") && !r.ends_with("|-1")), "{:?}", o.result);
    assert!(loaded(&o).is_empty());
}

/// `loadXML` with `ignoreRoot` copies the root's namespace declarations onto each element taken
/// from inside it, and counts those copies before making any: a long URI on a root over many
/// elements is refused, not copied until memory runs out.
#[test]
fn load_xml_counts_the_roots_namespaces_before_copying_them() {
    // A 1 MB URI used by 20 elements: 20 MB of copies, past the 16 MB the data may hold.
    let script = "var u = 'u'; for (var i = 0; i < 20; i++) u += u; \
        var xml = '<x xmlns:p=\"urn:' + u + '\">' + new Array(21).join('<p:a/>') + '</x>'; \
        var why = ''; try { xfa.datasets.data.loadXML(xml, true, true); } catch (e) { why = e.message; } \
        why + '|' + xfa.record.saveXML().indexOf('Ann')";
    let o = go(script, Some(DATASETS));
    assert_eq!(o.error, None);
    let result = o.result.clone().unwrap_or_default();
    assert!(result.contains("the namespaces the root declares would make the data longer than 16 MB"), "{result}");
    assert!(!result.ends_with("|-1"), "{result}");
    assert!(loaded(&o).is_empty());
}

/// Many namespace declarations over a large data tree cost one walk of the tree, not one walk
/// per declaration: reading the packet (with many siblings named `data` in another namespace)
/// and saving the data finish quickly, and the save declares only what the data uses.
#[test]
fn save_xml_with_many_namespaces_over_large_data_walks_it_once() {
    const DECLS: usize = 1000;
    const NODES: usize = 200_000;
    let mut packet = format!("<xfa:datasets {NS} xmlns:q=\"urn:other\"");
    for i in 0..DECLS {
        packet.push_str(&format!(" xmlns:p{i}=\"urn:n\""));
    }
    packet.push('>');
    packet.push_str(&"<q:data/>".repeat(NODES));
    packet.push_str("<xfa:data><rec>");
    packet.push_str(&"<a/>".repeat(NODES));
    packet.push_str("</rec></xfa:data></xfa:datasets>");
    let start = std::time::Instant::now();
    let o = go("var s = xfa.datasets.data.saveXML(); s.length + '|' + s.indexOf('urn:n') + '|' + s.indexOf('urn:other')", Some(&packet));
    let took = start.elapsed();
    assert_eq!(o.error, None);
    let result = o.result.unwrap_or_default();
    assert!(result.ends_with("|-1|-1") && !result.starts_with("0|"), "{result}");
    // Locally well under a second; a walk per declaration took half a minute.
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}
