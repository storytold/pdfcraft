use super::*;

fn action(pairs: &[(&str, Object)]) -> Object {
    let mut d = Dict::new();
    for (k, v) in pairs {
        d.set(k.as_bytes().to_vec(), v.clone());
    }
    Object::Dict(d)
}

fn s(name: &str) -> Object {
    Object::name(name)
}

fn text(t: &str) -> Object {
    Object::String(PdfString::text(t))
}

/// A document with a field "total" and a page, and a detacher that knows the field by name.
fn setup() -> (Document, ObjRef, ObjRef) {
    let mut doc = Document::new_empty();
    let field = doc.add(Dict::new());
    let page = doc.add(Dict::new());
    (doc, field, page)
}

fn detach<'a>(doc: &'a Document, field: ObjRef) -> Detach<'a> {
    Detach { src: doc, names: HashMap::from([(field, "total".to_string())]), budget: MAX_ACTIONS, dropped: 0 }
}

#[test]
fn actions_bound_to_the_source_are_left_out_with_those_after_them() {
    let (doc, field, page) = setup();
    let mut cx = detach(&doc, field);
    let submit = action(&[("S", s("SubmitForm")), ("F", text("https://example.com")), ("Fields", Object::Array(vec![Object::Ref(field)]))]);
    let thread = action(&[("S", s("Thread")), ("D", Object::Int(0))]);
    let uri = action(&[("S", s("URI")), ("URI", text("https://example.com"))]);
    let chain = action(&[("S", s("JavaScript")), ("JS", text("1")), ("Next", Object::Array(vec![submit, thread, uri]))]);
    let out = cx.detached(&chain, 0).unwrap();
    let out = out.as_dict().unwrap();
    assert_eq!(out.name(b"S"), Some(&b"JavaScript"[..]));
    let next = out.get(b"Next").and_then(Object::as_array).unwrap();
    assert_eq!(next.len(), 1, "the thread action and the one after it are left out: {next:?}");
    let fields = next[0].as_dict().and_then(|d| d.get(b"Fields")).and_then(Object::as_array).unwrap();
    assert_eq!(fields, &vec![text("total")], "the field is named by name");
    assert_eq!(cx.dropped, 1);

    for (d, kept) in [
        (action(&[("S", s("GoTo")), ("D", Object::Array(vec![Object::Ref(page), s("Fit")]))]), false),
        (action(&[("S", s("GoTo")), ("D", text("chapter"))]), true),
        (action(&[("S", s("SetOCGState")), ("State", Object::Array(vec![s("ON")]))]), false),
        (action(&[("S", s("Hide")), ("T", Object::Ref(field))]), true),
    ] {
        assert_eq!(cx.detached(&d, 0).is_some(), kept, "{d:?}");
    }
    let hide = cx.detached(&action(&[("S", s("Hide")), ("T", Object::Ref(field))]), 0).unwrap();
    assert_eq!(hide.as_dict().and_then(|d| d.get(b"T")), Some(&Object::Array(vec![text("total")])));

    // A reset of only fields not in the source would reset every field: left out. One that
    // excludes them resets every field anyway, and is kept.
    let gone = Object::Ref(ObjRef { num: 99, generation: 0 });
    let include = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![gone.clone()]))]);
    let exclude = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![gone])), ("Flags", Object::Int(1))]);
    let before = cx.dropped;
    assert!(cx.detached(&include, 0).is_none());
    assert_eq!(cx.dropped, before + 1);
    let kept = cx.detached(&exclude, 0).unwrap();
    assert_eq!(kept.as_dict().and_then(|d| d.get(b"Fields")), Some(&Object::Array(Vec::new())));
}

#[test]
fn a_chain_naming_one_action_many_times_stops_within_its_budget() {
    let (mut doc, field, _) = setup();
    let looped = doc.add(Dict::new());
    let next = Object::Array(vec![Object::Ref(looped); 8]);
    doc.set(looped, action(&[("S", s("JavaScript")), ("JS", text("1")), ("Next", next)]));
    let mut cx = detach(&doc, field);
    assert!(cx.detached(&Object::Ref(looped), 0).is_some());
    assert_eq!(cx.budget, 0, "every action looked at counts against the budget");
    assert!(cx.dropped > 0, "the chain is cut where the budget ran out");
}
