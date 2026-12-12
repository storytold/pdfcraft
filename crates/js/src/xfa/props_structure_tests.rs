//! Scripts that add, take out and copy property elements, and set an object's attributes.

use std::sync::Arc;

use super::super::super::{XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaOutcome, run_xfa};
use super::super::{XfaProp, XfaProps};
use crate::Limits;

fn p(tag: &str, attrs: &[(&str, &str)], children: Vec<XfaProp>) -> XfaProp {
    XfaProp { tag: tag.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), text: None, children }
}

fn t(tag: &str, attrs: &[(&str, &str)], text: &str) -> XfaProp {
    XfaProp { text: Some(text.into()), ..p(tag, attrs, Vec::new()) }
}

fn field(name: &str, elements: Vec<XfaProp>) -> XfaNode {
    XfaNode {
        name: name.into(),
        som: format!("form1[0].{name}[0]"),
        kind: Some(XfaKind::Field),
        presence: "visible".into(),
        props: Arc::new(XfaProps { attrs: vec![("name".into(), name.into())], elements }),
        ..Default::default()
    }
}

/// form1 > { styled (a gradient fill, a widget border, a tool tip, a description), plain (a
/// field with no properties) }
fn form() -> XfaNode {
    let edge = |rgb: &str| p("edge", &[("thickness", "2pt")], vec![p("color", &[("value", rgb)], vec![])]);
    let styled = field(
        "styled",
        vec![
            p(
                "border",
                &[],
                vec![edge("255,0,0"), p("fill", &[], vec![p("color", &[("value", "1,2,3")], vec![]), p("linear", &[("type", "toTop")], vec![])])],
            ),
            p("ui", &[], vec![p("textEdit", &[], vec![p("border", &[], vec![edge("9,9,9")])])]),
            p("assist", &[], vec![t("toolTip", &[], "Pick one")]),
            p("desc", &[], vec![t("text", &[("name", "first")], "1")]),
        ],
    );
    XfaNode {
        name: "form1".into(),
        som: "form1[0]".into(),
        kind: Some(XfaKind::Subform),
        children: vec![styled, field("plain", vec![])],
        ..Default::default()
    }
}

fn go(script: &str, target: &str) -> XfaOutcome {
    let ev = XfaEvent { activity: "click".into(), target: format!("form1[0].{target}[0]"), ..Default::default() };
    run_xfa(script, &ev, &XfaDoc::default(), &form(), Limits::default())
}

/// The script's result, failing the test on a script error.
fn eval(script: &str, target: &str) -> String {
    let o = go(script, target);
    assert_eq!(o.error, None, "{script}: {o:?}");
    o.result.unwrap_or_default()
}

/// A fill whose type is taken out and replaced by a solid one `createNode` made reads as solid,
/// as a validation script that shows a failed field leaves it.
#[test]
fn a_made_solid_fill_takes_the_place_of_the_fill_type() {
    let script = "var f = this.border.fill; var old = f.oneOfChild; var was = old.className;
        f.nodes.remove(old);
        var s = xfa.form.createNode('solid', '');
        f.nodes.append(s);
        [was, f.oneOfChild.className, f.nodes.length, s.className, f.isPropertySpecified('solid'), f.color.value].join('|')";
    assert_eq!(eval(script, "styled"), "linear|solid|2|solid|true|1,2,3");
    // One fill type at a time (a fill has one, XFA 3.3 p. 734): appending a solid where a
    // gradient is takes its place.
    let script = "var f = this.border.fill; f.nodes.append(xfa.form.createNode('solid'));
        [f.oneOfChild.className, f.isPropertySpecified('linear'), f.nodes.length].join('|')";
    assert_eq!(eval(script, "styled"), "solid|false|2");
    // A solid made earlier and replaced by another is out of the form again, where nothing
    // reaches it.
    let script = "var f = this.border.fill; var s1 = xfa.form.createNode('solid'); f.nodes.append(s1);
        var s2 = xfa.form.createNode('solid'); f.nodes.append(s2); s1.setAttribute('x', 'mark');
        [f.solid.getAttribute('mark'), s2.somExpression == f.solid.somExpression, s1.somExpression.indexOf('fill') < 0, f.nodes.length].join('|')";
    assert_eq!(eval(script, "styled"), "|true|true|2");
}

/// A tool tip made and appended where the template has none is specified from then on, and the
/// script's reference to it writes the one in the form.
#[test]
fn a_made_tool_tip_is_the_objects_own_once_appended() {
    let script = "var a = this.assist; var had = a.isPropertySpecified('toolTip');
        var tip = xfa.form.createNode('toolTip'); a.nodes.append(tip);
        tip.value = 'Required';
        [had, a.isPropertySpecified('toolTip'), a.toolTip.value, tip.value, tip.somExpression].join('|')";
    assert_eq!(eval(script, "plain"), "false|true|Required|Required|form1[0].plain[0].assist[0].toolTip[0]");
}

/// A group of named values made under `extras` reads back by name, its members too, however
/// the members were added (before or after the group was).
#[test]
fn a_made_extras_group_reads_back_by_name() {
    let script = "var g = xfa.form.createNode('extras', 'arrayGroup');
        var early = xfa.form.createNode('text', 'early'); early.value = 'E'; g.nodes.append(early);
        this.extras.nodes.append(g);
        var m = xfa.form.createNode('text', 'member'); m.value = 'x'; g.nodes.append(m);
        [this.extras.nodes.length, this.extras.arrayGroup.member.value, this.extras.arrayGroup.early.value, g.nodes.length,
         this.extras.nodes.item(0).nodes.namedItem('member').value].join('|')";
    assert_eq!(eval(script, "plain"), "1|x|E|2|x");
}

/// A widget's border taken out reads as the default again, what the script wrote to it gone
/// with it; the object's own border goes from its own `nodes` list.
#[test]
fn a_removed_border_reads_as_its_default() {
    let script = "var b = this.ui.oneOfChild.border; b.edge.color.value = '1,1,1';
        b.parent.nodes.remove(b);
        var w = this.ui.oneOfChild;
        [w.isPropertySpecified('border'), w.border.edge.color.value, w.border.edge.thickness].join('|')";
    assert_eq!(eval(script, "styled"), "false|0,0,0|0.5pt");
    let script =
        "this.nodes.remove(this.border); [this.isPropertySpecified('border'), this.border.presence, this.border.fill.oneOfChild.className].join('|')";
    assert_eq!(eval(script, "styled"), "false|hidden|solid");
    // A later element of the class keeps what the script wrote to it, one place up.
    let script = "var d = this.desc; var a = xfa.form.createNode('text', 'second'); d.nodes.append(a); a.value = 'two';
        d.nodes.remove(d.nodes.item(0));
        [d.nodes.length, d.nodes.item(0).name, d.nodes.item(0).value, a.value].join('|')";
    assert_eq!(eval(script, "styled"), "1|second|two|two");
}

/// `insert(node, before)` puts the node before `before`; the elements after it keep what the
/// script wrote to them.
#[test]
fn insert_puts_a_node_before_another() {
    let script = "var d = this.desc; var na = xfa.form.createNode('text', 'a'); d.nodes.append(na); na.value = 'A';
        var nb = xfa.form.createNode('text', 'b'); nb.value = 'B'; d.nodes.insert(nb, na);
        var n = d.nodes; [n.length, n.item(0).name, n.item(1).name, n.item(2).name, na.value, nb.value, d.a.value].join('|')";
    assert_eq!(eval(script, "styled"), "3|first|b|a|A|B|A");
}

/// `clone(true)` copies a property and what is under it, with this run's writes; the copy is
/// its own (writing it leaves the original as it was), and `clone(false)` copies the element
/// alone.
#[test]
fn clone_copies_a_property_outside_the_form() {
    let script = "this.border.edge.thickness = '3pt';
        var c = this.border.clone(true); c.edge.color.value = '7,7,7';
        var shallow = this.border.clone(false);
        [c.edge.thickness, c.edge.color.value, this.border.edge.color.value, c.fill.oneOfChild.className, shallow.nodes.length,
         c.somExpression == this.border.somExpression].join('|')";
    assert_eq!(eval(script, "styled"), "3pt|7,7,7|255,0,0|linear|0|false");
    // Appended to another object, the copy is that object's border.
    let script = "plain.nodes.append(this.border.clone(true)); [plain.isPropertySpecified('border'), plain.border.edge.color.value].join('|')";
    assert_eq!(eval(script, "styled"), "true|255,0,0");
    // A border the template leaves out copies with what the run wrote to it.
    let script = "this.border.edge.thickness = '3pt'; var c = this.border.clone(true); [c.edge.thickness, c.className].join('|')";
    assert_eq!(eval(script, "plain"), "3pt|border");
}

/// `setAttribute(value, name)` on an object: `presence` and `access` change it as the member
/// writes do, and reach the form as theirs do; another attribute reads back with `getAttribute`.
#[test]
fn set_attribute_on_an_object_changes_its_presence_and_keeps_the_rest() {
    let o = go(
        "this.setAttribute('hidden', 'presence'); this.setAttribute('readOnly', 'access'); this.setAttribute('x1', 'custom');
        [this.presence, this.access, this.getAttribute('custom'), this.getAttribute('presence')].join('|')",
        "plain",
    );
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("hidden|readOnly|x1|hidden"));
    assert!(o.effects.contains(&XfaEffect::SetPresence { som: "form1[0].plain[0]".into(), presence: "hidden".into() }), "{:?}", o.effects);
    assert!(o.effects.contains(&XfaEffect::SetAccess { som: "form1[0].plain[0]".into(), access: "readOnly".into() }), "{:?}", o.effects);
    // The object keeps its name: a rename would change its SOM expression.
    assert_eq!(eval("this.setAttribute('other', 'name'); [this.name, this.getAttribute('name')].join('|')", "plain"), "plain|plain");
    // A value the attribute doesn't take changes nothing, as for the member.
    let o = go("this.setAttribute('sideways', 'presence'); this.presence", "plain");
    assert_eq!(o.result.as_deref(), Some("visible"));
    assert!(o.effects.is_empty(), "{:?}", o.effects);
}

/// What can't be done fails with an error the script can catch, never a crash: a container or
/// data node to make, a form object handed to a list, a node not in the list, a property put
/// inside itself.
#[test]
fn what_the_lists_cant_do_is_an_error_the_script_catches() {
    for (script, want) in [
        ("xfa.form.createNode('subform', 's')", "createNode can't make a subform here"),
        ("xfa.form.createNode('dataGroup', 'g')", "createNode can't make a dataGroup here"),
        ("xfa.form.createNode('', 'g')", "createNode can't make a  here"),
        ("xfa.form.createNode('a<b>', 'g')", "createNode can't make a a<b> here"),
        ("this.desc.nodes.append(plain)", "the list takes property objects only"),
        ("this.desc.nodes.append(42)", "the list takes property objects only"),
        ("this.desc.nodes.remove(this.assist.toolTip)", "the object is not in this list"),
        ("this.desc.nodes.insert(xfa.form.createNode('text'), this.assist.toolTip)", "the object to insert before is not in this list"),
        ("var b = this.border; b.fill.nodes.append(b)", "an object can't be put inside itself"),
        // A default the list doesn't have yet is no place to insert before.
        (
            "var m = this.validate.message; m.nodes.insert(xfa.form.createNode('text'), m.getElement('text', 63))",
            "the object to insert before is not in this list",
        ),
    ] {
        let caught = format!("try {{ {script}; 'no error' }} catch (e) {{ e.name + ': ' + e.message }}");
        assert_eq!(eval(&caught, "styled"), format!("GeneralError: {want}"), "{script}");
    }
}

/// A script that makes objects without end stops at the cap with an error it can catch, and a
/// chain of groups nested deeper than a path may go is refused, not followed.
#[test]
fn making_and_nesting_without_end_is_bounded() {
    let script =
        "var n = 0; try { for (var i = 0; i < 50000; i++) { xfa.form.createNode('text', 'v' + i); n++; } } catch (e) { n + ':' + e.message }";
    assert_eq!(eval(script, "plain"), format!("{}:the script made too many objects", super::MAX_CREATED));
    let script = "var at = this.extras; var depth = 0;
        try { for (var i = 0; i < 100; i++) { var g = xfa.form.createNode('extras', 'g'); at.nodes.append(g); at = g; depth++; } }
        catch (e) { depth + ':' + e.message }";
    assert_eq!(eval(script, "plain"), "7:the list can't take more");
    // Taking the same element out and putting it back many times keeps the run bounded.
    let script = "var d = this.desc; var na = xfa.form.createNode('text', 'a');
        for (var i = 0; i < 2000; i++) { d.nodes.append(na); d.nodes.remove(na); } d.nodes.length";
    assert_eq!(eval(script, "styled"), "1");
}

/// A move the list can't take is refused before anything changes: a group whose own groups
/// would end up deeper than a path may go, and a group full of its class reached through a
/// sibling that comes before it. A move within a full list is no new element and goes ahead.
#[test]
fn a_move_the_list_cant_take_changes_nothing() {
    let script = "var root = xfa.form.createNode('extras', 'root'); var at = root;
        for (var i = 0; i < 7; i++) { var g = xfa.form.createNode('extras', 'g' + i); at.nodes.append(g); at = g; }
        at.value = 'deep';
        var e = 'no error'; try { this.extras.nodes.append(root); } catch (x) { e = x.message; }
        [e, this.extras.nodes.length, at.value, at.className].join('|')";
    assert_eq!(eval(script, "plain"), "the list can't take more|0|deep|extras");
    let script = "var x = this.extras; var a = xfa.form.createNode('extras', 'a'); var b = xfa.form.createNode('extras', 'b');
        x.nodes.append(a); x.nodes.append(b);
        for (var i = 0; i < 64; i++) b.nodes.append(xfa.form.createNode('extras', 'k' + i));
        var e = 'no error'; try { b.nodes.append(a); } catch (y) { e = y.message; }
        [e, x.nodes.item(0).name, x.nodes.item(1).name, b.nodes.length].join('|')";
    assert_eq!(eval(script, "plain"), "the list can't take more|a|b|64");
    let script = "var d = this.desc; for (var i = 1; i < 64; i++) d.nodes.append(xfa.form.createNode('text', 't' + i));
        d.nodes.append(d.nodes.item(0));
        [d.nodes.length, d.nodes.item(0).name, d.nodes.item(63).name].join('|')";
    assert_eq!(eval(script, "styled"), "64|t1|first");
}

/// Moving an element out of a copy takes only that element: the copy keeps the rest, also
/// once the moved element is taken out of the form again.
#[test]
fn moving_an_element_out_of_a_copy_leaves_the_copy_whole() {
    let script = "var c = this.border.clone(true);
        plain.extras.nodes.append(c.edge);
        plain.extras.nodes.remove(plain.extras.edge);
        [c.fill.oneOfChild.className, c.fill.color.value, plain.extras.nodes.length].join('|')";
    assert_eq!(eval(script, "styled"), "linear|1,2,3|0");
}

/// A field's `items` list takes new entries and gives them up like any other list.
#[test]
fn an_items_list_takes_and_gives_up_entries() {
    let script = "var t = xfa.form.createNode('text'); t.value = 'One'; this.items.nodes.append(t);
        var n = this.items.nodes.length; var v = this.items.nodes.item(0).value;
        this.items.nodes.remove(this.items.nodes.item(0));
        [n, v, this.items.nodes.length].join('|')";
    assert_eq!(eval(script, "plain"), "1|One|0");
}

/// Elements only this run's writes made are elements of the list like the object's own: taking
/// one out moves the later ones of its class up, and a fill type or widget made so is replaced
/// by the one a script appends.
#[test]
fn elements_made_by_writes_alone_move_up_and_are_replaced() {
    let script = "var b = this.border; b.getElement('edge', 0).thickness = '1pt'; b.getElement('edge', 1).thickness = '2pt';
        b.nodes.remove(b.getElement('edge', 0));
        [b.getElement('edge', 0).thickness, b.getElement('edge', 1).thickness].join('|')";
    assert_eq!(eval(script, "plain"), "2pt|0.5pt");
    // A default nothing made is no element: taking it out leaves the later ones where they are.
    let script = "var m = this.validate.message; m.getElement('text', 1).value = 'B';
        m.nodes.remove(m.getElement('text', 0));
        [m.getElement('text', 0).value, m.getElement('text', 1).value].join('|')";
    assert_eq!(eval(script, "plain"), "|B");
    // Nor does moving such a default: the element it goes into keeps its place.
    let script = "var b = this.border; var e0 = b.getElement('edge', 0); var e1 = b.getElement('edge', 1); e1.thickness = '2pt';
        e1.nodes.append(e0);
        [b.getElement('edge', 1).thickness, b.getElement('edge', 1).nodes.length, b.getElement('edge', 0).nodes.length].join('|')";
    assert_eq!(eval(script, "plain"), "2pt|1|0");
    let script = "var u = this.ui; u.textEdit.multiLine = '1';
        u.nodes.append(xfa.form.createNode('numericEdit'));
        [u.oneOfChild.className, u.isPropertySpecified('textEdit'), u.isPropertySpecified('numericEdit'), u.nodes.length].join('|')";
    assert_eq!(eval(script, "plain"), "numericEdit|false|true|1");
}

/// A fill type appended earlier and then replaced by another goes back to standing on its own as
/// it was in the form, with what the script wrote to it.
#[test]
fn a_replaced_fill_type_keeps_what_it_had() {
    let script = "var f = this.border.fill; var l = xfa.form.createNode('linear'); f.nodes.append(l); l.type = 'toBottom';
        l.color.value = '4,5,6';
        f.nodes.append(xfa.form.createNode('solid'));
        [f.oneOfChild.className, l.type, l.color.value, l.somExpression.indexOf('fill') < 0, f.isPropertySpecified('linear')].join('|')";
    assert_eq!(eval(script, "plain"), "solid|toBottom|4,5,6|true|false");
}

/// `remove` that can't take the element out (the object's elements are past the copy budget)
/// is an error the script can catch, and the element stays.
#[test]
fn a_remove_that_cant_copy_the_elements_is_an_error() {
    let big = "x".repeat(super::MAX_COPIED + 1);
    let root = XfaNode {
        name: "form1".into(),
        som: "form1[0]".into(),
        kind: Some(XfaKind::Subform),
        children: vec![field("huge", vec![p("desc", &[], vec![t("text", &[("name", "big")], &big)])])],
        ..Default::default()
    };
    let ev = XfaEvent { activity: "click".into(), target: "form1[0].huge[0]".into(), ..Default::default() };
    let script = "var d = this.desc; var e = 'no error'; try { d.nodes.remove(d.nodes.item(0)); } catch (x) { e = x.name + ': ' + x.message; }
        [e, d.nodes.length, d.isPropertySpecified('text')].join('|')";
    let o = run_xfa(script, &ev, &XfaDoc::default(), &root, Limits::default());
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("GeneralError: the object's properties are too large to change|1|true"));
}
