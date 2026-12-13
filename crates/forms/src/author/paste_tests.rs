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
    Detach {
        src: doc,
        names: HashMap::from([(field, "total".to_string())]),
        renamed: ("total", "total"),
        budget: MAX_ACTIONS,
        bytes: MAX_ACTION_BYTES,
        dropped: 0,
    }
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
        (action(&[("S", s("GoToDp")), ("Dp", Object::Ref(page))]), false),
        (action(&[("S", s("Hide")), ("T", Object::Ref(field))]), true),
    ] {
        assert_eq!(cx.detached(&d, 0).is_some(), kept, "{d:?}");
    }
    let hide = cx.detached(&action(&[("S", s("Hide")), ("T", Object::Ref(field))]), 0).unwrap();
    assert_eq!(hide.as_dict().and_then(|d| d.get(b"T")), Some(&Object::Array(vec![text("total")])));

    // A reset that names only fields not in the source would reset every field: left out, whether
    // it includes or excludes them.
    let gone = Object::Ref(ObjRef { num: 99, generation: 0 });
    for flags in [0, 1] {
        let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![gone.clone()])), ("Flags", Object::Int(flags))]);
        let before = cx.dropped;
        assert!(cx.detached(&reset, 0).is_none(), "flags {flags}");
        assert_eq!(cx.dropped, before + 1);
    }
    let all = action(&[("S", s("ResetForm")), ("Fields", Object::Array(Vec::new()))]);
    assert!(cx.detached(&all, 0).is_some(), "a reset of every field stays one");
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

/// The `/Fields` of a reset of `targets`, where field `renamed.0` is pasted as `renamed.1`.
fn reset_fields(doc: &Document, renamed: (&str, &str), targets: Vec<Object>) -> Option<Object> {
    let mut cx = Detach::new(doc, &fields(doc), renamed);
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(targets)), ("Flags", Object::Int(1))]);
    cx.detached(&reset, 0).and_then(|a| a.as_dict().and_then(|d| d.get(b"Fields").cloned()))
}

#[test]
fn an_action_naming_a_field_that_only_holds_others_names_it() {
    let mut doc = Document::new_empty();
    let parent = doc.add(action(&[("T", text("group"))]));
    let nested = doc.add(action(&[("T", text("inner")), ("Parent", Object::Ref(parent))]));
    let out = reset_fields(&doc, ("total", "total"), vec![Object::Ref(nested), Object::Ref(parent)]);
    assert_eq!(out, Some(Object::Array(vec![text("group.inner"), text("group")])));
    // Parents that name each other end.
    doc.set(parent, action(&[("T", text("group")), ("Parent", Object::Ref(nested))]));
    assert!(reset_fields(&doc, ("total", "total"), vec![Object::Ref(nested)]).is_some());
}

/// A note's /T is who wrote it, not a field name.
#[test]
fn an_action_naming_an_annotation_that_is_no_widget_does_not_name_its_author() {
    let mut doc = Document::new_empty();
    let note = doc.add(action(&[("Subtype", s("Text")), ("T", text("total"))]));
    assert_eq!(reset_fields(&doc, ("total", "total"), vec![Object::Ref(note)]), None);
}

/// The copied field is pasted outside the fields above it, so naming one of those names it too.
#[test]
fn an_action_naming_a_field_above_the_copied_one_names_both() {
    let doc = Document::new_empty();
    let targets = ["group", "group.total.kid", "grou", "other"].map(text).to_vec();
    let out = reset_fields(&doc, ("group.total", "total"), targets);
    assert_eq!(out, Some(Object::Array(["group", "total", "group.total.kid", "grou", "other"].map(text).to_vec())));
}

#[test]
fn renaming_a_font_keeps_the_rest_of_the_default_appearance() {
    for (da, want) in [
        (&b"/F1  10 Tf % a (note\n1 0 0 rg"[..], &b"/F1_1  10 Tf % a (note\n1 0 0 rg"[..]),
        (b"/F1 % 9 Tf\r10 Tf 0 g", b"/F1_1 % 9 Tf\r10 Tf 0 g"),
        (b"0 g/F1 10 Tf[/F1 2]0 d", b"0 g/F1_1 10 Tf[/F1 2]0 d"),
        (b"(/F1 10 Tf) Tj /F1 10 Tf", b"(/F1 10 Tf) Tj /F1_1 10 Tf"),
        (b"(/F1 10 Tf)/F1 10 Tf(x)'", b"(/F1 10 Tf)/F1_1 10 Tf(x)'"),
        (b"/F1 10 Tf/F2 9 Tf", b"/F1_1 10 Tf/F2 9 Tf"),
        (b"% /F1 10 Tf\n/F2 9 Tf", b"% /F1 10 Tf\n/F2 9 Tf"),
    ] {
        let mut d = Dict::new();
        d.set(b"DA".to_vec(), PdfString { bytes: da.to_vec(), hex: true });
        rename_da_font(&mut d, &HashMap::from([(b"F1".to_vec(), b"F1_1".to_vec())]));
        let got = d.get(b"DA").and_then(Object::as_string).unwrap();
        assert_eq!(got.bytes.escape_ascii().to_string(), want.escape_ascii().to_string());
        assert!(got.hex, "written as it was");
    }
}

/// Both are far slower if each font, or each byte of a bad number, costs the length of the string.
#[test]
fn a_long_default_appearance_is_read_and_renamed_in_one_pass() {
    let mut d = Dict::new();
    let many = b"/F1 10 Tf ".repeat(150_000);
    d.set(b"DA".to_vec(), PdfString::literal(many));
    rename_da_font(&mut d, &HashMap::from([(b"F1".to_vec(), b"F1_1".to_vec())]));
    let got = d.get(b"DA").and_then(Object::as_string).unwrap();
    assert!(got.bytes == b"/F1_1 10 Tf ".repeat(150_000));

    let bad = [b"/F1 ".as_slice(), &b"9".repeat(300_000), b"\xff 10 Tf"].concat();
    d.set(b"DA".to_vec(), PdfString::literal(bad));
    assert_eq!(da_font(&d), Some(b"F1".to_vec()));
}

#[test]
fn the_font_a_default_appearance_sets_is_not_one_in_a_comment() {
    let mut d = Dict::new();
    d.set(b"DA".to_vec(), PdfString::literal(b"/F1 10 Tf[]0 d % /F2 9 Tf".to_vec()));
    assert_eq!(da_font(&d), Some(b"F1".to_vec()));
}

#[test]
fn a_bad_token_before_the_font_does_not_hide_it() {
    let mut d = Dict::new();
    for da in [&b"/F0 [ /F1 12 Tf"[..], b"/F0 <41 /F1 12 Tf", b"/F0 << /F1 12 Tf"] {
        d.set(b"DA".to_vec(), PdfString::literal(da.to_vec()));
        assert_eq!(da_font(&d), Some(b"F1".to_vec()), "{}", da.escape_ascii());
    }
}

#[test]
fn a_large_action_listed_many_times_is_copied_within_the_byte_budget() {
    let (mut doc, field, _) = setup();
    let big = doc.add(Dict::new());
    let script = Object::String(PdfString { bytes: vec![b'x'; 1 << 20], hex: false });
    doc.set(big, action(&[("S", s("JavaScript")), ("JS", script), ("Next", Object::Array(vec![Object::Ref(big); 200]))]));
    let mut cx = detach(&doc, field);
    let out = cx.detached(&Object::Ref(big), 0).unwrap();
    let total = out.as_dict().map_or(0, |d| weigh_dict(d, 1));
    assert!(total > 3 << 19, "more than one copy is made, so the budget is what stops it: {total}");
    assert!(total <= MAX_ACTION_BYTES + (64 << 10), "copied {total} bytes against a budget of {MAX_ACTION_BYTES}");
    assert!(cx.dropped > 0, "the listings past the budget are cut");
}

#[test]
fn a_field_with_no_alignment_of_its_own_or_its_form_is_pasted_left_aligned() {
    let doc = Document::new_empty();
    let mut field = Dict::new();
    field.set(b"FT".to_vec(), s("Tx"));
    form_defaults(&doc, &mut field);
    assert_eq!(field.get(b"Q").and_then(Object::as_int), Some(0));
    let mut centred = Dict::new();
    centred.set(b"FT".to_vec(), s("Tx"));
    centred.set(b"Q".to_vec(), Object::Int(1));
    form_defaults(&doc, &mut centred);
    assert_eq!(centred.get(b"Q").and_then(Object::as_int), Some(1), "its own alignment stays");
}

#[test]
fn a_push_button_takes_no_alignment_and_a_text_field_takes_one() {
    let doc = Document::new_empty();
    let mut button = Dict::new();
    button.set(b"FT".to_vec(), s("Btn"));
    button.set(b"Ff".to_vec(), Object::Int(PUSH_BUTTON));
    form_defaults(&doc, &mut button);
    assert!(!button.contains(b"Q"), "alignment is for variable text");
    let mut check = Dict::new();
    check.set(b"FT".to_vec(), s("Btn"));
    form_defaults(&doc, &mut check);
    assert!(!check.contains(b"Q") && !check.contains(b"DA"), "a check box has neither");
}

#[test]
fn an_indirect_action_type_is_read_as_the_direct_one_is() {
    let (mut doc, field, page) = setup();
    let kind = doc.add(Object::name("GoTo"));
    let goto = action(&[("S", Object::Ref(kind)), ("D", Object::Array(vec![Object::Ref(page), s("Fit")]))]);
    let mut cx = detach(&doc, field);
    assert!(cx.detached(&goto, 0).is_none(), "a go-to a page of the source is left out");
    assert_eq!(cx.dropped, 1);
}
