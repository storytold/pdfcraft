//! `<event>` objects as scripts reach them (`#event[*]`, by name, their `script`, `submit`,
//! `execute` and `signData`) and `execEvent` running a node's handlers inside the calling
//! script (XFA 3.3 p. 703, p. 407, p. 409).

use std::sync::Arc;

use super::super::{XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaOutcome, XfaProp, XfaProps, run_xfa};
use super::{MAX_EXEC_DEPTH, MAX_EXEC_RUNS};
use crate::Limits;

fn p(tag: &str, attrs: &[(&str, &str)], children: Vec<XfaProp>) -> XfaProp {
    XfaProp { tag: tag.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), text: None, children }
}

/// An `<event>` with a script handler (JavaScript when `js`).
fn script_event(activity: &str, name: &str, js: bool, src: &str) -> XfaProp {
    let ct: &[(&str, &str)] = if js { &[("contentType", "application/x-javascript")] } else { &[] };
    let script = XfaProp { text: Some(src.into()), ..p("script", ct, Vec::new()) };
    p("event", &[("activity", activity), ("name", name)], vec![script])
}

fn node(name: &str, parent: &str, kind: XfaKind, elements: Vec<XfaProp>, children: Vec<XfaNode>) -> XfaNode {
    XfaNode {
        name: name.into(),
        som: format!("{parent}.{name}[0]"),
        kind: Some(kind),
        presence: "visible".into(),
        props: Arc::new(XfaProps { attrs: vec![("name".into(), name.into())], elements }),
        children,
        ..Default::default()
    }
}

fn field(name: &str, parent: &str, elements: Vec<XfaProp>) -> XfaNode {
    node(name, parent, XfaKind::Field, elements, Vec::new())
}

/// form1 > { s1 > { a (handlers), t }, s2 > { c, t, only }, b (a button with one handler of each
/// kind) }
fn form(a_events: Vec<XfaProp>) -> XfaNode {
    let s1 = node("s1", "form1[0]", XfaKind::Subform, vec![], vec![field("a", "form1[0].s1[0]", a_events), field("t", "form1[0].s1[0]", vec![])]);
    let s2 = node(
        "s2",
        "form1[0]",
        XfaKind::Subform,
        vec![],
        vec![field("c", "form1[0].s2[0]", vec![]), field("t", "form1[0].s2[0]", vec![]), field("only", "form1[0].s2[0]", vec![])],
    );
    let submit = p("submit", &[("format", "pdf"), ("target", "http://example.invalid/in")], vec![]);
    let b = field(
        "b",
        "form1[0]",
        vec![
            p("ui", &[], vec![p("button", &[], vec![])]),
            script_event("click", "event__click", true, "xfa.host.messageBox('hi');"),
            p("event", &[("activity", "mouseUp"), ("name", "event__mouseUp")], vec![submit]),
            p("event", &[("activity", "exit"), ("ref", "$")], vec![p("execute", &[("connection", "ws")], vec![])]),
            p("event", &[("activity", "enter"), ("listen", "refAndDescendents")], vec![p("signData", &[("operation", "clear")], vec![])]),
        ],
    );
    XfaNode { name: "form1".into(), som: "form1[0]".into(), kind: Some(XfaKind::Subform), children: vec![s1, s2, b], ..Default::default() }
}

fn run_on(root: &XfaNode, script: &str, target: &str) -> XfaOutcome {
    let ev = XfaEvent { activity: "click".into(), target: target.into(), ..Default::default() };
    run_xfa(script, &ev, &XfaDoc::default(), root, Limits::default())
}

fn values(o: &XfaOutcome) -> Vec<(String, String)> {
    o.effects
        .iter()
        .filter_map(|e| match e {
            XfaEffect::SetValue { som, value } => Some((som.clone(), value.clone())),
            _ => None,
        })
        .collect()
}

const C: &str = "form1[0].s2[0].c[0]";

/// The script's result, failing the test on a script error.
fn eval(root: &XfaNode, script: &str) -> String {
    let o = run_on(root, script, C);
    assert_eq!(o.error, None, "{script}: {o:?}");
    o.result.unwrap_or_default()
}

/// The way 18 public forms look for a button's submit (a `#event[*]` list, each event's
/// `activity`, its handler's class and its script's text), and the event members by name.
#[test]
fn scripts_read_a_nodes_events_through_the_som() {
    let f = form(vec![]);
    let b = "xfa.resolveNode('form1.b')";
    let cases = [
        // Every event, by class (p. 96: `#class`), from a SOM expression and from the node.
        (format!("xfa.resolveNodes({b}.somExpression + '.#event[*]').length"), "4"),
        (format!("{b}.resolveNodes('#event[*]').length"), "4"),
        (format!("{b}.resolveNode('#event').activity"), "click"),
        (format!("{b}.resolveNode('#event[1]').activity"), "mouseUp"),
        // p. 703: the handler is the event's one-of child; a script's text is its value.
        (format!("{b}.resolveNode('#event').oneOfChild.className"), "script"),
        (format!("{b}.resolveNode('#event').script.value"), "xfa.host.messageBox('hi');"),
        (format!("{b}.resolveNode('#event').script.contentType"), "application/x-javascript"),
        (format!("{b}.resolveNode('#event[1]').oneOfChild.className"), "submit"),
        // By name, as Designer names them.
        (format!("{b}.event__mouseUp.submit.target"), "http://example.invalid/in"),
        (format!("{b}.event__mouseUp.resolveNode('#submit').format"), "pdf"),
        (format!("{b}.event__click.className"), "event"),
        // Attributes the template leaves out read as the spec's defaults (pp. 703-707, 722, 858).
        (format!("{b}.event__mouseUp.listen"), "refOnly"),
        (format!("{b}.event__mouseUp.submit.embedPDF"), "0"),
        (format!("{b}.resolveNode('#event[2]').ref"), "$"),
        (format!("{b}.resolveNode('#event[2]').execute.connection"), "ws"),
        (format!("{b}.resolveNode('#event[2]').execute.executeType"), "import"),
        (format!("{b}.resolveNode('#event[3]').listen"), "refAndDescendents"),
        (format!("{b}.resolveNode('#event[3]').signData.operation"), "clear"),
        // By name through the SOM, from the object and from the form (a child of that name
        // would come first).
        (format!("{b}.resolveNode('event__mouseUp').submit.target"), "http://example.invalid/in"),
        ("xfa.resolveNode('form1.b.event__mouseUp.submit').format".into(), "pdf"),
        (format!("{b}.resolveNodes('event__click').length"), "1"),
        (format!("String({b}.resolveNode('event__none'))"), "null"),
        // An object without events has none.
        ("xfa.resolveNodes('form1.s1.t.#event[*]').length".into(), "0"),
        ("String(xfa.resolveNode('form1.s1.t.#event'))".into(), "null"),
    ];
    for (script, want) in cases {
        assert_eq!(eval(&f, &script), want, "{script}");
    }
    // The forms' own loop, run as they write it.
    let vac = format!(
        "function getEvent(events, activity) {{ for (var i=0; i<events.length; i++) {{ if (events.item(i).activity == activity) return events.item(i); }} return null; }}
         var events = xfa.resolveNodes({b}.somExpression + '.#event[*]');
         var e = getEvent(events, 'mouseUp');
         e.oneOfChild.className + '|' + getEvent(events, 'click').script.value.indexOf('messageBox') + '|' + getEvent(events, 'change')"
    );
    assert_eq!(eval(&f, &vac), "submit|9|null");
}

/// A submit's target written by a script reads back in the run (four public forms set it
/// before submitting), by name and through `resolveNode('#submit')`, and changes nothing on the
/// form: nothing is submitted.
#[test]
fn a_written_submit_target_reads_back_in_the_run() {
    let f = form(vec![]);
    let script = "var b = xfa.resolveNode('form1.b');
        b.event__mouseUp.submit.target = 'mailto:someone@example.invalid';
        var one = b.event__mouseUp.resolveNode('#submit').target;
        b.resolveNode('#event[1]').resolveNode('#submit').target = 'http://example.invalid/out';
        one + '|' + b.event__mouseUp.submit.target";
    let o = run_on(&f, script, C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("mailto:someone@example.invalid|http://example.invalid/out"));
    assert!(o.effects.is_empty(), "{:?}", o.effects);
}

/// `execEvent` runs the handler at once, on its own node: `this` is that node, its unqualified
/// names resolve from it (s1's `t`, not the caller's), its changes are there when the caller
/// goes on, and a name only the caller's scope has is not the handler's.
#[test]
fn exec_event_runs_the_handler_on_its_own_node_before_the_caller_goes_on() {
    let f = form(vec![script_event("click", "event__click", true, "t.rawValue = this.name + ':' + typeof only;")]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('click'); t.rawValue = xfa.resolveNode('form1.s1.t').rawValue + '!'; typeof only", C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(
        values(&o),
        [("form1[0].s1[0].t[0]".to_string(), "a:undefined".to_string()), ("form1[0].s2[0].t[0]".to_string(), "a:undefined!".to_string())]
    );
    // The caller's own names are as they were.
    assert_eq!(o.result.as_deref(), Some("object"));
    // The handler's own declarations come before the names its scope gives (`t` is a field
    // there, `only` one of the caller's), as they would in a script run on its own.
    let f = form(vec![script_event(
        "enter",
        "event__enter",
        true,
        "var t = 'mine'; var only = 2; function n() { return t + only; } xfa.resolveNode('form1.s1.t').rawValue = n();",
    )]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('enter')", C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(values(&o), [("form1[0].s1[0].t[0]".to_string(), "mine2".to_string())]);
}

/// `xfa.resolveNode` in a handler resolves from the handler's own node, and a field named `node`
/// is reached by its name like any other.
#[test]
fn a_handlers_xfa_resolve_node_and_a_field_named_node_resolve_from_its_object() {
    let mut f = form(vec![script_event(
        "click",
        "event__click",
        true,
        "xfa.resolveNode('t').rawValue = 'via xfa'; node.rawValue = typeof node.rawValue; xfa.resolveNodes('t').length",
    )]);
    f.children[0].children.push(field("node", "form1[0].s1[0]", vec![]));
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('click'); xfa.resolveNode('t').somExpression", C);
    assert_eq!(o.error, None, "{o:?}");
    // The caller's own `xfa.resolveNode` still resolves from the caller once the handler is done.
    assert_eq!(o.result.as_deref(), Some("form1[0].s2[0].t[0]"));
    assert_eq!(
        values(&o),
        [("form1[0].s1[0].t[0]".to_string(), "via xfa".to_string()), ("form1[0].s1[0].node[0]".to_string(), "object".to_string())]
    );
    assert!(o.console.is_empty(), "{:?}", o.console);
}

/// A FormCalc handler (no `contentType`, p. 827), a calculation's result becoming the value, a
/// validation run for nothing but its effects, and an activity with no handler.
#[test]
fn exec_event_runs_formcalc_calculate_and_validate_handlers() {
    let calc = XfaProp { text: Some("6 * 7".into()), ..p("script", &[], Vec::new()) };
    let check =
        XfaProp { text: Some("t.rawValue = 'checked'; true".into()), ..p("script", &[("contentType", "application/x-javascript")], Vec::new()) };
    let f = form(vec![
        script_event("change", "event__change", false, "t = Concat(\"fc \", $.name)"),
        p("calculate", &[], vec![calc]),
        p("validate", &[], vec![check]),
    ]);
    let o =
        run_on(&f, "var a = xfa.resolveNode('form1.s1.a'); a.execEvent('change'); a.execEvent('mouseDown'); a.execEvent('calculate'); a.rawValue", C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("42"));
    assert_eq!(values(&o), [("form1[0].s1[0].t[0]".to_string(), "fc a".to_string()), ("form1[0].s1[0].a[0]".to_string(), "42".to_string())]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('validate')", C);
    assert_eq!(values(&o), [("form1[0].s1[0].t[0]".to_string(), "checked".to_string())]);
}

/// p. 409: an inactive container's handlers don't run, whether the template or the script made
/// it inactive; nor does an event listening to another object (`ref`) or one whose handler is no
/// script (a submit).
#[test]
fn exec_event_skips_inactive_objects_and_handlers_for_other_sources() {
    let ready = p(
        "event",
        &[("activity", "ready"), ("ref", "$layout")],
        vec![XfaProp { text: Some("t.rawValue = 'ready';".into()), ..p("script", &[("contentType", "application/x-javascript")], Vec::new()) }],
    );
    let f = form(vec![script_event("click", "event__click", true, "t.rawValue = 'ran';"), ready]);
    let o = run_on(
        &f,
        "var a = xfa.resolveNode('form1.s1.a'); a.execEvent('ready'); a.presence = 'inactive'; a.execEvent('click'); xfa.resolveNode('form1.b').execEvent('mouseUp')",
        C,
    );
    assert_eq!(o.error, None, "{o:?}");
    assert!(values(&o).is_empty(), "{:?}", o.effects);
    let mut inactive = f.clone();
    inactive.children[0].children[0].presence = "inactive".into();
    let o = run_on(&inactive, "xfa.resolveNode('form1.s1.a').execEvent('click')", C);
    assert!(values(&o).is_empty(), "{:?}", o.effects);
    // Inside a container the script makes inactive, or one the template makes so, it is inactive
    // too (XFA 3.3 p. 68).
    let o = run_on(&f, "var s = xfa.resolveNode('form1.s1'); s.presence = 'inactive'; s.a.execEvent('click')", C);
    assert!(values(&o).is_empty(), "{:?}", o.effects);
    let mut outer = f.clone();
    outer.children[0].presence = "inactive".into();
    let o = run_on(&outer, "xfa.resolveNode('form1.s1.a').execEvent('click')", C);
    assert!(values(&o).is_empty(), "{:?}", o.effects);
    // Active again, it runs.
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('click')", C);
    assert_eq!(values(&o), [("form1[0].s1[0].t[0]".to_string(), "ran".to_string())]);
}

/// A handler's error ends that handler only: it is written to the console, and the caller and
/// the event's next handler go on.
#[test]
fn a_handlers_error_stays_in_the_handler() {
    let f = form(vec![
        script_event("click", "e1", true, "t.rawValue = 'first'; null.boom;"),
        script_event("click", "e2", true, "t.rawValue = t.rawValue + ' second';"),
    ]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('click'); 'went on'", C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some("went on"));
    assert_eq!(values(&o), [("form1[0].s1[0].t[0]".to_string(), "first second".to_string())]);
    assert!(o.console.iter().any(|l| l.starts_with("form1[0].s1[0].a[0] (click): ")), "{:?}", o.console);
}

/// Hostile shapes: a handler calling itself, two calling each other, a loop calling a handler
/// past the run's limit, and arguments that are no activity. Each stops at its limit with a
/// note, and nothing panics.
#[test]
fn exec_event_is_bounded() {
    // Itself: the first call and its nested ones, MAX_EXEC_DEPTH in all.
    let f = form(vec![script_event("click", "event__click", true, "t.rawValue = (t.rawValue || '') + 'x'; this.execEvent('click');")]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('click'); xfa.resolveNode('form1.s1.t').rawValue.length", C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(o.result.as_deref(), Some(MAX_EXEC_DEPTH.to_string().as_str()));
    assert!(o.notes.iter().any(|n| n.contains("nested more than")), "{:?}", o.notes);
    // Two handlers calling each other (a enter → a exit → a enter …).
    let f = form(vec![script_event("enter", "e1", true, "this.execEvent('exit');"), script_event("exit", "e2", true, "this.execEvent('enter');")]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('enter'); 'done'", C);
    assert_eq!((o.error.as_deref(), o.result.as_deref()), (None, Some("done")), "{o:?}");
    assert!(o.notes.iter().any(|n| n.contains("1 more calls")), "{:?}", o.notes);
    // A loop: MAX_EXEC_RUNS handlers run, the rest are counted.
    let f = form(vec![script_event("click", "event__click", true, "1")]);
    let calls = MAX_EXEC_RUNS + 5;
    let o = run_on(&f, &format!("var a = xfa.resolveNode('form1.s1.a'); for (var i = 0; i < {calls}; i++) a.execEvent('click'); 'done'"), C);
    assert_eq!((o.error.as_deref(), o.result.as_deref()), (None, Some("done")), "{o:?}");
    assert!(o.notes.iter().any(|n| n.contains("5 more calls")), "{:?}", o.notes);
    // A handler nested past what the parser can take safely (from the template, or as a script
    // rewrote it): an error in the console, not a crash.
    let deep = format!("t.rawValue = {}1{};", "(".repeat(100_000), ")".repeat(100_000));
    let f = form(vec![script_event("click", "event__click", true, &deep)]);
    let o = run_on(
        &f,
        &format!(
            "var a = xfa.resolveNode('form1.s1.a'); a.execEvent('click'); a.event__click.script.value = '{}'; a.execEvent('click'); 'ok'",
            "[".repeat(100_000)
        ),
        C,
    );
    assert_eq!((o.error.as_deref(), o.result.as_deref()), (None, Some("ok")), "{o:?}");
    assert_eq!(o.console.len(), 2, "{:?}", o.console);
    assert!(values(&o).is_empty(), "{:?}", o.effects);
    // No activity, an object, a symbol: no handler is named, and nothing runs.
    let f = form(vec![script_event("click", "event__click", true, "t.rawValue = 'ran';")]);
    let o =
        run_on(&f, "var a = xfa.resolveNode('form1.s1.a'); a.execEvent(); a.execEvent({}); try { a.execEvent(Symbol('s')); } catch (e) {} 'ok'", C);
    assert_eq!(o.result.as_deref(), Some("ok"), "{o:?}");
    assert!(values(&o).is_empty(), "{:?}", o.effects);
}

/// Assignments in a handler read back as in a script of the handler's node on its own: a name of
/// the caller's the handler lacks takes the value given, and a name its scope finds keeps naming
/// that object.
#[test]
fn assignments_in_a_handler_read_back_as_in_a_script_of_its_own() {
    let f =
        form(vec![script_event("click", "event__click", true, "only = 'mine'; t = 5; this.rawValue = [only, typeof t, t.somExpression].join('|');")]);
    let o = run_on(&f, "xfa.resolveNode('form1.s1.a').execEvent('click'); typeof only", C);
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(values(&o), [("form1[0].s1[0].a[0]".to_string(), "mine|object|form1[0].s1[0].t[0]".to_string())]);
    assert!(o.console.is_empty(), "{:?}", o.console);
    // The caller's own `only` is still its field.
    assert_eq!(o.result.as_deref(), Some("object"));
}
