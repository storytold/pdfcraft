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
    Detach { src: doc, names: HashMap::from([(field, "total".to_string())]), renamed: ("total", "total"), budget: MAX_ACTIONS, dropped: 0 }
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

#[test]
fn a_chain_longer_than_the_depth_limit_is_cut_there() {
    let (doc, field, _) = setup();
    let mut chain = action(&[("S", s("JavaScript")), ("JS", text("last"))]);
    for _ in 0..MAX_ACTION_DEPTH + 8 {
        chain = action(&[("S", s("JavaScript")), ("JS", text("1")), ("Next", chain)]);
    }
    let mut cx = detach(&doc, field);
    let out = cx.detached(&chain, 0).unwrap();
    let mut kept = 0;
    let mut at = Some(&out);
    while let Some(a) = at {
        kept += 1;
        at = a.as_dict().and_then(|d| d.get(b"Next"));
    }
    assert_eq!(kept, MAX_ACTION_DEPTH + 1, "actions at depths 0 to the limit are kept");
    assert_eq!(cx.dropped, 1);
}

#[test]
fn the_action_budget_is_shared_by_the_field_and_its_widgets() {
    let (mut doc, field, _) = setup();
    let looped = doc.add(Dict::new());
    doc.set(looped, action(&[("S", s("JavaScript")), ("JS", text("1")), ("Next", Object::Array(vec![Object::Ref(looped); 8]))]));
    let mut cx = detach(&doc, field);
    let mut own = Dict::new();
    own.set(b"A".to_vec(), Object::Ref(looped));
    cx.actions(&mut own);
    let uri = action(&[("S", s("URI")), ("URI", text("https://example.com"))]);
    let mut widget = Dict::new();
    widget.set(b"AA".to_vec(), action(&[("E", uri)]));
    cx.actions(&mut widget);
    assert_eq!(cx.budget, 0);
    assert!(widget.get(b"AA").is_none(), "the field's chain spent the budget the widget's actions share: {widget:?}");
}

#[test]
fn a_go_to_keeps_its_named_destination_but_not_its_structure_destination() {
    let (mut doc, field, _) = setup();
    let elem = doc.add(Dict::new());
    let mut cx = detach(&doc, field);
    let goto = action(&[("S", s("GoTo")), ("D", text("chapter")), ("SD", Object::Array(vec![Object::Ref(elem), s("Fit")]))]);
    let out = cx.detached(&goto, 0).unwrap();
    let out = out.as_dict().unwrap();
    assert_eq!(out.get(b"D"), Some(&text("chapter")));
    assert!(out.get(b"SD").is_none(), "{out:?}");
}

#[test]
fn an_action_naming_a_field_by_an_indirect_string_keeps_its_target() {
    let (mut doc, field, _) = setup();
    let name = doc.add(text("other"));
    let mut cx = detach(&doc, field);
    for target in [Object::Ref(name), Object::Array(vec![Object::Ref(name)])] {
        let out = cx.detached(&action(&[("S", s("Hide")), ("T", target)]), 0).unwrap();
        assert_eq!(out.as_dict().and_then(|d| d.get(b"T")), Some(&Object::Array(vec![text("other")])));
    }
}

#[test]
fn a_renamed_font_is_found_and_written_as_an_escaped_name() {
    let mut d = Dict::new();
    d.set(b"DA".to_vec(), PdfString::literal(b"/My#20Font 9 Tf 0 g".to_vec()));
    rename_da_font(&mut d, &HashMap::from([(b"My Font".to_vec(), b"My Font_1".to_vec())]));
    assert_eq!(d.get(b"DA").and_then(Object::as_string).map(PdfString::to_text).as_deref(), Some("/My#20Font_1 9 Tf 0 g"));
}

/// A name of bytes that are not UTF-8 is found and renamed by those bytes.
#[test]
fn a_font_name_in_other_bytes_is_found_and_renamed() {
    let mut d = Dict::new();
    d.set(b"DA".to_vec(), PdfString::literal(b"/F\xE9 10 Tf 0 g".to_vec()));
    assert_eq!(da_font(&d), Some(b"F\xE9".to_vec()));
    rename_da_font(&mut d, &HashMap::from([(b"F\xE9".to_vec(), b"F\xE9_1".to_vec())]));
    assert_eq!(d.get(b"DA").and_then(Object::as_string).map(|s| s.bytes.as_slice()), Some(&b"/F#E9_1 10 Tf 0 g"[..]));
}

#[test]
fn an_action_naming_the_copied_field_names_it_as_pasted() {
    let (doc, field, _) = setup();
    let mut cx = Detach { renamed: ("total", "total1"), ..detach(&doc, field) };
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![Object::Ref(field), text("total"), text("other")]))]);
    let out = cx.detached(&reset, 0).unwrap();
    let fields = out.as_dict().and_then(|d| d.get(b"Fields"));
    assert_eq!(fields, Some(&Object::Array(vec![text("total1"), text("total1"), text("other")])));
}
