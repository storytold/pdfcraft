//! `occur` as scripts reach it: through the instance manager (`_row.occur`,
//! `row.instanceManager.occur`) and through any instance (`row.occur`), read and written
//! (XFA 3.3 ch. 9, "Instance Manager", p. 354; the `occur` element, p. 786).

use std::sync::Arc;

use super::super::{XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaOutcome, run_xfa};
use super::super::{XfaProp, XfaProps};
use crate::Limits;

fn occur(attrs: &[(&str, &str)]) -> Arc<XfaProps> {
    let attrs = attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Arc::new(XfaProps { attrs: Vec::new(), elements: vec![XfaProp { tag: "occur".into(), attrs, text: None, children: Vec::new() }] })
}

fn subform(name: &str, som: &str, index: usize, children: Vec<XfaNode>) -> XfaNode {
    XfaNode {
        name: name.into(),
        som: som.into(),
        kind: Some(XfaKind::Subform),
        presence: "visible".into(),
        occur_min: 1,
        occur_max: Some(1),
        occur_initial: 1,
        index,
        children,
        ..Default::default()
    }
}

/// `count` instances of a repeating `row` (min 2, max 5, initial 3) under `parent_som`.
fn rows(parent_som: &str, count: usize) -> Vec<XfaNode> {
    (0..count)
        .map(|k| XfaNode {
            repeatable: true,
            occur_min: 2,
            occur_max: Some(5),
            occur_initial: 3,
            props: occur(&[("min", "2"), ("max", "5"), ("initial", "3")]),
            ..subform("row", &format!("{parent_som}.row[{k}]"), k, Vec::new())
        })
        .collect()
}

/// form1 > { table > row[0..2], sect[0..2] (repeating) > row[0..2] each, once (occurs once),
/// an unnamed subform }
fn form() -> XfaNode {
    let table = subform("table", "form1[0].table[0]", 0, rows("form1[0].table[0]", 2));
    let sects = (0..2).map(|k| {
        let som = format!("form1[0].sect[{k}]");
        XfaNode { repeatable: true, occur_min: 0, occur_max: None, occur_initial: 0, ..subform("sect", &som, k, rows(&som, 2)) }
    });
    let once = subform("once", "form1[0].once[0]", 0, Vec::new());
    let unnamed = subform("#subform", "form1[0]", 0, Vec::new());
    let mut children = vec![table];
    children.extend(sects);
    children.extend([once, unnamed]);
    subform("form1", "form1[0]", 0, children)
}

fn go(script: &str, target: &str) -> XfaOutcome {
    let ev = XfaEvent { activity: "click".into(), target: target.into(), ..Default::default() };
    run_xfa(script, &ev, &XfaDoc::default(), &form(), Limits::default())
}

fn eval(script: &str, target: &str) -> (String, XfaOutcome) {
    let o = go(script, target);
    assert_eq!(o.error, None, "{script}: {o:?}");
    (o.result.clone().unwrap_or_default(), o)
}

/// Each change as (subform, min, max, initial).
fn occur_effects(o: &XfaOutcome) -> Vec<(String, i64, i64, i64)> {
    o.effects
        .iter()
        .filter_map(|e| match e {
            XfaEffect::SetOccur { som, min, max, initial } => Some((som.clone(), *min, *max, *initial)),
            _ => None,
        })
        .collect()
}

const ROW0: &str = "form1[0].table[0].row[0]";

/// The instance manager's `occur` is the template's, read the same through the manager's name,
/// `instanceManager` and the instances themselves.
#[test]
fn the_instance_manager_reads_the_subforms_occur() {
    let script = "[this.instanceManager.occur.min, _row.occur.max, _row.occur.initial, this.instanceManager.occur.className, \
                  this.parent.row.instanceManager.occur.max, _row.min, _row.max].join(',')";
    assert_eq!(eval(script, ROW0).0, "2,5,3,occur,5,2,5");
}

/// A write to one instance's `occur` is the manager's: every instance and the manager read it,
/// the manager removes instances down to the new minimum, and the change is reported for the
/// subform's first instance.
#[test]
fn an_occur_write_on_one_instance_reaches_every_instance_and_the_manager() {
    let script = "this.parent.resolveNode('row[1]').occur.min = '0'; \
                  var r = [this.occur.min, this.parent.resolveNode('row[1]').occur.min, _row.occur.min, _row.min]; \
                  _row.removeInstance(1); r.push(_row.count); r.join(',')";
    let (got, o) = eval(script, ROW0);
    assert_eq!(got, "0,0,0,0,1");
    assert_eq!(occur_effects(&o), vec![(ROW0.to_string(), 0, 5, 3)]);
}

/// A maximum set through the manager bounds `addInstance` and `setInstances`; `-1` lifts it.
#[test]
fn a_maximum_set_through_the_manager_bounds_added_instances() {
    let (got, o) = eval("_row.occur.max = 3; _row.addInstance(); _row.addInstance(); _row.setInstances(5); _row.count + ',' + _row.max", ROW0);
    assert_eq!(got, "3,3");
    assert_eq!(occur_effects(&o), vec![(ROW0.to_string(), 2, 3, 3)]);
    let (got, _) = eval("_row.occur.max = -1; _row.setInstances(7); _row.count + ',' + _row.max + ',' + _row.occur.max", ROW0);
    assert_eq!(got, "7,-1,-1");
}

/// An instance added after the change reads the changed `occur`, as the others do.
#[test]
fn an_added_instance_reads_the_changed_occur() {
    let (got, _) = eval("_row.occur.initial = 4; _row.occur.min = 1; var n = _row.addInstance(); n.occur.initial + ',' + n.occur.min", ROW0);
    assert_eq!(got, "4,1");
}

/// A change made from a later instance, inside a later instance of a repeating subform, names
/// the subform as the template does: its first instance under the first `sect`.
#[test]
fn a_change_names_the_subform_at_its_first_instances() {
    let (_, o) = eval("this.occur.max = 4", "form1[0].sect[1].row[1]");
    assert_eq!(occur_effects(&o), vec![("form1[0].sect[0].row[0]".to_string(), 2, 4, 3)]);
}

/// Values that are not a count, a maximum that would make a subform start or stop repeating,
/// and an unnamed subform's `occur` are left out and said; a count past what a template's is
/// read as is cut to it.
#[test]
fn occur_writes_that_are_not_counts_or_would_change_repeating_are_left_out() {
    for (script, target) in [
        ("this.occur.min = 'abc'", ROW0),
        ("this.occur.min = -2", ROW0),
        ("this.occur.initial = 1.5", ROW0),
        ("this.occur.max = -7", ROW0),
        ("this.occur.max = 0", ROW0),
        ("this.occur.min = 2", "form1[0].once[0]"),
        ("this.occur.max = 4", "form1[0].once[0]"),
        ("this.occur.max = -1", "form1[0].once[0]"),
        ("xfa.form.form1.resolveNode('#subform').occur.min = 0", "form1[0].once[0]"),
    ] {
        let o = go(script, target);
        assert_eq!(o.error, None, "{script}");
        assert!(occur_effects(&o).is_empty(), "{script}: {o:?}");
        assert!(o.notes.iter().any(|n| n.contains("`occur`")), "{script}: {o:?}");
    }
    let (got, o) = eval("this.occur.min = 99999999999; this.occur.min", ROW0);
    assert_eq!(got, "1000");
    assert_eq!(occur_effects(&o), vec![(ROW0.to_string(), 1000, 1000, 1000)]);
    // A subform that occurs once takes a minimum that keeps it so.
    let (got, o) = eval("this.occur.min = 0; this.occur.min", "form1[0].once[0]");
    assert_eq!(got, "0");
    assert_eq!(occur_effects(&o).len(), 1);
}

/// The same attribute set again in a run is one change, the last value.
#[test]
fn an_attribute_set_twice_is_one_change() {
    let (_, o) = eval("for (var i = 0; i < 50000; i++) { _row.occur.min = i % 3; }", ROW0);
    assert_eq!(occur_effects(&o), vec![(ROW0.to_string(), 49_999 % 3, 5, 3)]);
}

/// A form laid out with limits a script changed earlier (kept by the form) reads those, not the
/// template's attributes: `occur` reads the limits the snapshot carries.
#[test]
fn occur_reads_the_limits_the_form_has_now() {
    let mut root = form();
    for row in &mut root.children[0].children {
        (row.occur_min, row.occur_max, row.occur_initial) = (0, None, 4);
    }
    let ev = XfaEvent { activity: "click".into(), target: ROW0.into(), ..Default::default() };
    let o = run_xfa(
        "[this.occur.min, this.occur.max, _row.occur.initial, _row.min, _row.max].join(',')",
        &ev,
        &XfaDoc::default(),
        &root,
        Limits::default(),
    );
    assert_eq!(o.result.as_deref(), Some("0,-1,4,0,-1"), "{o:?}");
}

/// Setting a limit to what it is changes nothing, and a subform that occurs once changes only
/// itself, not another of its name.
#[test]
fn an_unchanged_limit_or_another_once_subform_is_left_alone() {
    let (_, o) = eval("this.occur.min = 2; this.occur.max = '5'", ROW0);
    assert!(occur_effects(&o).is_empty(), "{o:?}");
    let mut root = form();
    let twin = XfaNode { som: "form1[0].once[1]".into(), index: 1, ..root.children[3].clone() };
    root.children.insert(4, twin);
    let ev = XfaEvent { activity: "click".into(), target: "form1[0].once[0]".into(), ..Default::default() };
    let o = run_xfa(
        "this.occur.min = 0; this.occur.min + ',' + this.parent.resolveNode('once[1]').occur.min",
        &ev,
        &XfaDoc::default(),
        &root,
        Limits::default(),
    );
    assert_eq!(o.result.as_deref(), Some("0,1"), "{o:?}");
    assert_eq!(occur_effects(&o), vec![("form1[0].once[0]".to_string(), 0, 1, 1)]);
}

/// A change is resolved as the template's attributes are, and the manager keeps to the
/// resolved limits: a minimum above the maximum raises it (so `setInstances` reaches it), a
/// maximum below the minimum is the minimum.
#[test]
fn a_change_is_resolved_before_the_manager_keeps_to_it() {
    let (got, o) = eval("_row.occur.min = 7; _row.setInstances(9); [_row.count, _row.max, _row.occur.max, _row.occur.initial].join(',')", ROW0);
    assert_eq!(got, "7,7,7,7");
    assert_eq!(occur_effects(&o), vec![(ROW0.to_string(), 7, 7, 7)]);
    let (got, _) = eval("_row.occur.max = 1; _row.occur.max", ROW0);
    assert_eq!(got, "2");
}

/// A change made under one instance of a repeating subform reaches the same subform under
/// every other instance: it is the template's.
#[test]
fn a_change_reaches_the_subform_under_every_instance_around_it() {
    let script = "this.occur.max = 3; var other = xfa.resolveNode('form1.sect[1]'); var m = other.resolveNode('row').instanceManager;                   m.setInstances(5); [m.max, m.occur.max, m.count, other.resolveNode('row[1]').occur.max].join(',')";
    let (got, o) = eval(script, "form1[0].sect[0].row[0]");
    assert_eq!(got, "3,3,3,3");
    assert_eq!(occur_effects(&o).len(), 1);
}

/// A change made under a later instance of a subform around the managed one, when the first
/// instance holds none of it, is still the template's: it is reported for the template's path
/// and every instance under that later one reads it.
#[test]
fn a_change_under_a_later_instance_is_keyed_by_the_template_path() {
    let sects = (0..2).map(|k| {
        let som = format!("form1[0].sect[{k}]");
        let kids = if k == 0 { Vec::new() } else { rows(&som, 2) };
        XfaNode { repeatable: true, occur_min: 0, occur_max: None, occur_initial: 0, ..subform("sect", &som, k, kids) }
    });
    let root = subform("form1", "form1[0]", 0, sects.collect());
    let target = "form1[0].sect[1].row[0]";
    let ev = XfaEvent { activity: "click".into(), target: target.into(), ..Default::default() };
    let o = run_xfa(
        "this.occur.max = 4; [this.occur.max, this.parent.resolveNode('row[1]').occur.max, _row.max].join(',')",
        &ev,
        &XfaDoc::default(),
        &root,
        Limits::default(),
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("4,4,4"));
    assert_eq!(occur_effects(&o), vec![("form1[0].sect[0].row[0]".to_string(), 2, 4, 3)]);
}
