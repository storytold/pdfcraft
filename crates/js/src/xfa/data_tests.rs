//! `assignNode` and the data document as scripts reach it.

use std::sync::Arc;

use super::super::{XfaData, XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaOutcome, run_xfa};
use super::MAX_MADE;
use crate::Limits;

fn value(name: &str, v: &str) -> XfaData {
    XfaData { name: name.into(), value: v.into(), ..Default::default() }
}

fn group(name: &str, children: Vec<XfaData>) -> XfaData {
    XfaData { name: name.into(), children, group: true, ..Default::default() }
}

/// form1 > go (button), with the data form1 > { qty, vars > flag } unless `data` is false.
fn form(data: bool) -> XfaNode {
    let go =
        XfaNode { name: "go".into(), som: "form1[0].go[0]".into(), kind: Some(XfaKind::Field), presence: "visible".into(), ..Default::default() };
    XfaNode {
        name: "form1".into(),
        som: "form1[0]".into(),
        kind: Some(XfaKind::Subform),
        children: vec![go],
        data: data.then(|| Arc::new(group("data", vec![group("form1", vec![value("qty", "4"), group("vars", vec![value("flag", "a")])])]))),
        ..Default::default()
    }
}

fn run(root: &XfaNode, script: &str) -> XfaOutcome {
    let ev = XfaEvent { activity: "click".into(), target: "form1[0].go[0]".into(), ..Default::default() };
    run_xfa(script, &ev, &XfaDoc::default(), root, Limits::default())
}

fn path(levels: &[(&str, usize)]) -> Vec<(String, usize)> {
    levels.iter().map(|(n, i)| ((*n).to_string(), *i)).collect()
}

fn assigned(o: &XfaOutcome) -> Vec<(Vec<(String, usize)>, String)> {
    o.effects.iter().filter_map(|e| if let XfaEffect::AssignData { path, value } = e { Some((path.clone(), value.clone())) } else { None }).collect()
}

/// Mode 0 (the default) sets an existing node's value and makes a missing one; the node comes
/// back, and later reads in the run find it through the form's `xfa.datasets.data`, by name
/// and by `resolveNode`.
#[test]
fn assign_node_sets_or_makes_the_node_and_later_reads_find_it() {
    let o = run(
        &form(true),
        r#"var d = xfa.datasets.data.form1;
           var a = d.assignNode("vars.flag", "b", 0);
           var b = d.assignNode("vars.made", "new");
           var c = d.assignNode("vars.none");
           [a.value, a.somExpression, a.className, b.value, c.value, c.isNull,
            xfa.datasets.data.form1.vars.flag.value,
            xfa.resolveNode("xfa.datasets.data.form1.vars.made").value,
            xfa.resolveNodes("$data.form1.vars.*").length, d.vars.nodes.item(1).name].join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("b|xfa[0].datasets[0].data[0].form1[0].vars[0].flag[0]|dataValue|new||true|b|new|3|made"));
    assert_eq!(
        assigned(&o),
        [
            (path(&[("form1", 0), ("vars", 0), ("flag", 0)]), "b".to_string()),
            (path(&[("form1", 0), ("vars", 0), ("made", 0)]), "new".to_string()),
            (path(&[("form1", 0), ("vars", 0), ("none", 0)]), String::new()),
        ]
    );
}

/// Mode 1 is an error when the node is there, mode 2 leaves it, mode 3 makes another one; each
/// makes a missing node.
#[test]
fn assign_node_modes_one_to_three_follow_the_reference() {
    let o = run(
        &form(true),
        r#"var d = xfa.datasets.data.form1, err = "";
           try { d.assignNode("vars.flag", "x", 1); } catch (e) { err = e.name; }
           var kept = d.assignNode("vars.flag", "y", 2).value;
           var added = d.assignNode("vars.flag", "z", 3);
           var one = d.assignNode("vars.other", "o", 1).value;
           var two = d.assignNode("vars.second", "s", 2).value;
           [err, kept, added.somExpression, added.value, d.vars.flag.value, one, two].join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("GeneralError|a|xfa[0].datasets[0].data[0].form1[0].vars[0].flag[1]|z|a|o|s"));
    assert_eq!(
        assigned(&o),
        [
            (path(&[("form1", 0), ("vars", 0), ("flag", 1)]), "z".to_string()),
            (path(&[("form1", 0), ("vars", 0), ("other", 0)]), "o".to_string()),
            (path(&[("form1", 0), ("vars", 0), ("second", 0)]), "s".to_string()),
        ]
    );
}

/// `xfa.datasets.assignNode` takes expressions under the data element, absolute or from
/// `data`, and refuses the other packets; a missing data document starts empty; a value write
/// on the node returned is kept as well.
#[test]
fn datasets_assign_node_reaches_the_data_only() {
    let o = run(
        &form(false),
        r#"var n = xfa.datasets.assignNode("data.form1.vars.flag", "1", 0);
           xfa.datasets.assignNode("xfa.datasets.data.form1.list.item[2].label", "L", 0);
           n.value = "2";
           var err = "";
           try { xfa.datasets.assignNode("formState.flag", "0", 0); } catch (e) { err = e.name; }
           [err, xfa.resolveNode("xfa.datasets.data.form1.vars.flag").value, xfa.resolveNodes("xfa.datasets.data.form1.list.item[*]").length].join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("GeneralError|2|3"));
    assert_eq!(
        assigned(&o),
        [
            (path(&[("form1", 0), ("vars", 0), ("flag", 0)]), "2".to_string()),
            (path(&[("form1", 0), ("list", 0), ("item", 2), ("label", 0)]), "L".to_string()),
        ],
        "the second value for the same node replaces the first"
    );
}

/// Hostile calls fail as script errors and change nothing: a huge index, too many levels,
/// names SOM gives another meaning, a mode out of range, no expression; and a loop making
/// nodes stops at the run's cap.
#[test]
fn hostile_assign_node_calls_are_bounded() {
    for call in [
        r#"xfa.datasets.data.form1.assignNode("a[99999999999]", "x")"#,
        r#"xfa.datasets.data.form1.assignNode(new Array(200).join("a.") + "a", "x")"#,
        r#"xfa.datasets.data.form1.assignNode("a..b", "x")"#,
        r#"xfa.datasets.data.form1.assignNode("a[*]", "x")"#,
        r##"xfa.datasets.data.form1.assignNode("#subform", "x")"##,
        r#"xfa.datasets.data.form1.assignNode("a", "x", 7)"#,
        r#"xfa.datasets.data.form1.assignNode("a", "x", NaN)"#,
        r#"xfa.datasets.data.form1.assignNode()"#,
        r#"xfa.datasets.data.form1.assignNode("", "x", 3)"#,
        r#"xfa.datasets.data.form1.assignNode("vars", "x", 0)"#,
        r#"xfa.datasets.data.form1.vars.value = "x""#,
        r#"xfa.datasets.data.form1.assignNode(new Array(5000).join("n"), "x")"#,
        r#"xfa.datasets.data.form1.assignNode(new Array(4000).join("n") + "[2000]", "x")"#,
    ] {
        let o = run(&form(true), &format!("var r = ''; try {{ {call}; }} catch (e) {{ r = e.name; }} r"));
        assert_eq!(o.error, None, "{call}: {o:?}");
        assert_eq!(o.result.as_deref(), Some("GeneralError"), "{call}");
        assert!(assigned(&o).is_empty(), "{call}: {o:?}");
    }
    let o = run(
        &form(true),
        "var n = 0; try { for (var i = 0; i < 100000; i++) { xfa.datasets.data.form1.assignNode('row', '', 3); n++; } } catch (e) {} n",
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some(MAX_MADE.to_string().as_str()));
    assert_eq!(assigned(&o).len(), MAX_MADE);
    // One index past what a run may make is refused before anything is made.
    let o =
        run(&form(true), &format!("var r = ''; try {{ xfa.datasets.data.form1.assignNode('a[{MAX_MADE}]', 'x'); }} catch (e) {{ r = e.name; }} r"));
    assert_eq!(o.result.as_deref(), Some("GeneralError"));
    assert!(assigned(&o).is_empty());
}

/// A data document deeper than a script follows is cut at the depth limit, without
/// recursion: nodes down to level 64 are there, the ones below are not.
#[test]
fn a_deep_data_document_is_cut_at_the_depth_limit() {
    let mut d = value("leaf", "v");
    for _ in 0..1_000 {
        d = group("g", vec![d]);
    }
    let mut root = form(false);
    root.data = Some(Arc::new(group("data", vec![group("form1", vec![d])])));
    let o = run(
        &root,
        r#"var deep = xfa.resolveNode("$data.form1" + new Array(61).join(".g"));
           [deep.className, deep.resolveNode("g.g.g").className, deep.resolveNode("g.g.g.g") === null, xfa.datasets.data.form1.assignNode("vars.flag", "b").value].join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("dataGroup|dataGroup|true|b"));
}

/// A data expression that goes down and back up again names each node once, so the list does
/// not multiply with every level.
#[test]
fn a_data_expression_names_each_node_once() {
    let mut root = form(false);
    root.data = Some(Arc::new(group("data", vec![group("form1", (0..10).map(|i| value("c", &i.to_string())).collect())])));
    let o = run(&root, r#"xfa.resolveNodes("$data.form1" + new Array(6).join(".*.parent") + ".*").length"#);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("10"));
}

/// `assignNode` on a data node at the depth limit makes nothing below it: the next script's
/// snapshot would not hold the node.
#[test]
fn assign_node_makes_no_node_past_the_depth_limit() {
    let mut d = value("leaf", "v");
    for _ in 0..100 {
        d = group("g", vec![d]);
    }
    let mut root = form(false);
    root.data = Some(Arc::new(group("data", vec![group("form1", vec![d])])));
    let o = run(
        &root,
        r#"var deepest = xfa.resolveNode("$data.form1" + new Array(64).join(".g")), r = "";
           try { deepest.assignNode("child", "x"); } catch (e) { r = e.name; }
           [deepest.somExpression.split(".").length - 3, r, deepest.parent.assignNode("child", "y").value].join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("64|GeneralError|y"));
    assert_eq!(assigned(&o).len(), 1);
}

/// A form object inside an area binds under the area's parent, as the engine's data paths
/// have it: `assignNode` and data reads from it leave the area out.
#[test]
fn assign_node_from_an_object_in_an_area_leaves_the_area_out() {
    let flag = XfaNode {
        name: "flag".into(),
        som: "form1[0].row[1].flag[0]".into(),
        kind: Some(XfaKind::Field),
        presence: "visible".into(),
        ..Default::default()
    };
    let row = XfaNode {
        name: "row".into(),
        som: "form1[0].row[1]".into(),
        kind: Some(XfaKind::Area),
        index: 1,
        children: vec![flag],
        ..Default::default()
    };
    let mut root = form(true);
    root.children.push(row);
    let o = run(&root, r#"xfa.form.form1.row.flag.assignNode("note", "n", 0).somExpression"#);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("xfa[0].datasets[0].data[0].form1[0].flag[0].note[0]"));
    assert_eq!(assigned(&o), [(path(&[("form1", 0), ("flag", 0), ("note", 0)]), "n".to_string())]);
}

/// Writes to a data node and to a field (which may be bound to it) keep their order: a later
/// write of one kind is never merged into a slot before a write of the other, while repeated
/// writes of one kind with nothing between still merge.
#[test]
fn data_and_field_value_writes_keep_their_order() {
    let o = run(
        &form(true),
        r#"var d = xfa.datasets.data.form1;
           d.assignNode("qty", "1"); go.rawValue = "2"; d.assignNode("qty", "3"); d.assignNode("qty", "4");"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    let order: Vec<String> = o
        .effects
        .iter()
        .filter_map(|e| match e {
            XfaEffect::AssignData { value, .. } => Some(format!("data:{value}")),
            XfaEffect::SetValue { value, .. } => Some(format!("field:{value}")),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["data:1", "field:2", "data:4"]);
}

/// `assignNode` makes no data node whose name the datasets packet can't hold as it is spelled
/// (the engine writes it as an element there): a digit first, markup characters, a control
/// character, a colon or a letter past ASCII (the writer would change it, and two names could
/// become one) is a catchable GeneralError and changes nothing; `_`, `-` and digits after the
/// first character are names.
#[test]
fn assign_node_makes_no_node_whose_name_xml_does_not_allow() {
    let o = run(
        &form(true),
        r#"var d = xfa.datasets.data.form1, r = [];
           ["1st", "a<b", "a>b", "Q&A", "a/b", "a=b", "a\u0001b", "a:b", "-a", "Größe", "é"].forEach(function (n) {
               try { d.assignNode("vars." + n, "x"); r.push("made " + n); } catch (e) { r.push(e.name); }
           });
           r.push(d.assignNode("vars._Size_2-b", "y").value);
           r.join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some(&*format!("{}y", "GeneralError|".repeat(11))));
    assert_eq!(assigned(&o), vec![(path(&[("form1", 0), ("vars", 0), ("_Size_2-b", 0)]), "y".to_string())]);
}

/// `name in node` on a data node is true for its properties, methods and children and false
/// for a missing child, so a script can test for an optional child before reading it.
#[test]
fn in_on_a_data_node_is_false_for_a_missing_child() {
    let o = run(
        &form(true),
        r#"var d = xfa.resolveNode("$data.form1");
           [d.className, "vars" in d, "qty" in d, "value" in d, "assignNode" in d, "missing" in d, "flag" in d, "flag" in d.vars].join("|")"#,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("dataGroup|true|true|true|true|false|false|true"));
}
