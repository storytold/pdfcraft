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

/// A detacher for a source whose fields are "total" (object `field`, the field copied) and
/// "other".
fn detach<'a>(doc: &'a Document, field: ObjRef) -> Detach<'a> {
    Detach {
        src: doc,
        names: HashMap::from([(field, Named { name: "total", one_of_several: false })]),
        known: HashSet::from(["total", "other"]),
        renamed: vec![Renamed { old: "total", new: "total", lone: None }],
        budget: MAX_ACTIONS,
        bytes: MAX_ACTION_BYTES,
        dropped: 0,
        scripts: 0,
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
    let out = cx.detached(&chain, 0).kept().unwrap();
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
        assert_eq!(cx.detached(&d, 0).kept().is_some(), kept, "{d:?}");
    }
    let hide = cx.detached(&action(&[("S", s("Hide")), ("T", Object::Ref(field))]), 0).kept().unwrap();
    assert_eq!(hide.as_dict().and_then(|d| d.get(b"T")), Some(&Object::Array(vec![text("total")])));

    // A reset that names only fields not in the source would reset every field: left out, whether
    // it includes or excludes them.
    let gone = Object::Ref(ObjRef { num: 99, generation: 0 });
    for flags in [0, 1] {
        let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![gone.clone()])), ("Flags", Object::Int(flags))]);
        let before = cx.dropped;
        assert!(cx.detached(&reset, 0).kept().is_none(), "flags {flags}");
        assert_eq!(cx.dropped, before + 1);
    }
    let all = action(&[("S", s("ResetForm")), ("Fields", Object::Array(Vec::new()))]);
    assert!(cx.detached(&all, 0).kept().is_some(), "a reset of every field stays one");
}

#[test]
fn a_chain_naming_one_action_many_times_stops_within_its_budget() {
    let (mut doc, field, _) = setup();
    let looped = doc.add(Dict::new());
    let next = Object::Array(vec![Object::Ref(looped); 8]);
    doc.set(looped, action(&[("S", s("JavaScript")), ("JS", text("1")), ("Next", next)]));
    let mut cx = detach(&doc, field);
    assert!(cx.detached(&Object::Ref(looped), 0).kept().is_some());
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
    let out = cx.detached(&chain, 0).kept().unwrap();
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
    let out = cx.detached(&goto, 0).kept().unwrap();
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
        let out = cx.detached(&action(&[("S", s("Hide")), ("T", target)]), 0).kept().unwrap();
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
    assert_eq!(da_font(&Document::new_empty(), &d), Some(b"F\xE9".to_vec()));
    rename_da_font(&mut d, &HashMap::from([(b"F\xE9".to_vec(), b"F\xE9_1".to_vec())]));
    assert_eq!(d.get(b"DA").and_then(Object::as_string).map(|s| s.bytes.as_slice()), Some(&b"/F#E9_1 10 Tf 0 g"[..]));
}

#[test]
fn an_action_naming_the_copied_field_names_it_as_pasted() {
    let (doc, field, _) = setup();
    let mut cx = Detach { renamed: vec![Renamed { old: "total", new: "total1", lone: None }], ..detach(&doc, field) };
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![Object::Ref(field), text("total"), text("other")]))]);
    let out = cx.detached(&reset, 0).kept().unwrap();
    let fields = out.as_dict().and_then(|d| d.get(b"Fields"));
    assert_eq!(fields, Some(&Object::Array(vec![text("total1"), text("total1"), text("other")])));
}

/// The `/Fields` of a reset of `targets`, where field `renamed.0` is pasted as `renamed.1`, and
/// the source has the fields of `doc` and those named `known`.
fn reset_fields(doc: &Document, renamed: (&str, &str), known: &[&str], targets: Vec<Object>) -> Option<Object> {
    let all = fields(doc);
    let mut cx = Detach::new(doc, &all, &[], &[]);
    cx.renamed = vec![Renamed { old: renamed.0, new: renamed.1, lone: None }];
    cx.known.extend(known.iter().copied());
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(targets)), ("Flags", Object::Int(1))]);
    cx.detached(&reset, 0).kept().and_then(|a| a.as_dict().and_then(|d| d.get(b"Fields").cloned()))
}

#[test]
fn an_action_naming_a_field_that_only_holds_others_names_it() {
    let mut doc = Document::new_empty();
    let parent = doc.add(action(&[("T", text("group"))]));
    let nested = doc.add(action(&[("T", text("inner")), ("Parent", Object::Ref(parent))]));
    let out = reset_fields(&doc, ("total", "total"), &[], vec![Object::Ref(nested), Object::Ref(parent)]);
    assert_eq!(out, Some(Object::Array(vec![text("group.inner"), text("group")])));
    // Parents that name each other end.
    doc.set(parent, action(&[("T", text("group")), ("Parent", Object::Ref(nested))]));
    assert!(reset_fields(&doc, ("total", "total"), &[], vec![Object::Ref(nested)]).is_some());
}

/// A note's /T is who wrote it, not a field name.
#[test]
fn an_action_naming_an_annotation_that_is_no_widget_does_not_name_its_author() {
    let mut doc = Document::new_empty();
    let note = doc.add(action(&[("Subtype", s("Text")), ("T", text("total"))]));
    assert_eq!(reset_fields(&doc, ("total", "total"), &[], vec![Object::Ref(note)]), None);
}

/// The copied field is pasted outside the fields above it, so naming one of those names it too.
#[test]
fn an_action_naming_a_field_above_the_copied_one_names_both() {
    let doc = Document::new_empty();
    let targets = ["group", "group.total.kid", "grou", "other"].map(text).to_vec();
    let known = ["group", "group.total", "group.total.kid", "grou", "other"];
    let out = reset_fields(&doc, ("group.total", "total"), &known, targets);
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
    assert_eq!(da_font(&Document::new_empty(), &d), Some(b"F1".to_vec()));
}

#[test]
fn the_font_a_default_appearance_sets_is_not_one_in_a_comment() {
    let mut d = Dict::new();
    d.set(b"DA".to_vec(), PdfString::literal(b"/F1 10 Tf[]0 d % /F2 9 Tf".to_vec()));
    assert_eq!(da_font(&Document::new_empty(), &d), Some(b"F1".to_vec()));
}

#[test]
fn a_bad_token_before_the_font_does_not_hide_it() {
    let mut d = Dict::new();
    for da in [&b"/F0 [ /F1 12 Tf"[..], b"/F0 <41 /F1 12 Tf", b"/F0 << /F1 12 Tf"] {
        d.set(b"DA".to_vec(), PdfString::literal(da.to_vec()));
        assert_eq!(da_font(&Document::new_empty(), &d), Some(b"F1".to_vec()), "{}", da.escape_ascii());
    }
}

#[test]
fn a_large_action_listed_many_times_is_copied_within_the_byte_budget() {
    let (mut doc, field, _) = setup();
    let big = doc.add(Dict::new());
    let script = Object::String(PdfString { bytes: vec![b'x'; 1 << 20], hex: false });
    doc.set(big, action(&[("S", s("JavaScript")), ("JS", script), ("Next", Object::Array(vec![Object::Ref(big); 200]))]));
    let mut cx = detach(&doc, field);
    let out = cx.detached(&Object::Ref(big), 0).kept().unwrap();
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
    form_defaults(&doc, None, &mut field);
    assert_eq!(field.get(b"Q").and_then(Object::as_int), Some(0));
    let mut centred = Dict::new();
    centred.set(b"FT".to_vec(), s("Tx"));
    centred.set(b"Q".to_vec(), Object::Int(1));
    form_defaults(&doc, None, &mut centred);
    assert_eq!(centred.get(b"Q").and_then(Object::as_int), Some(1), "its own alignment stays");
}

#[test]
fn a_push_button_takes_no_alignment_and_a_text_field_takes_one() {
    let doc = Document::new_empty();
    let mut button = Dict::new();
    button.set(b"FT".to_vec(), s("Btn"));
    button.set(b"Ff".to_vec(), Object::Int(PUSH_BUTTON));
    form_defaults(&doc, None, &mut button);
    assert!(!button.contains(b"Q"), "alignment is for variable text");
    let mut text_field = Dict::new();
    text_field.set(b"FT".to_vec(), s("Tx"));
    form_defaults(&doc, None, &mut text_field);
    assert!(text_field.contains(b"Q"), "a text field has alignment: {text_field:?}");
    let mut check = Dict::new();
    check.set(b"FT".to_vec(), s("Btn"));
    form_defaults(&doc, None, &mut check);
    assert!(!check.contains(b"Q") && !check.contains(b"DA"), "a check box has neither");
}

#[test]
fn an_indirect_action_type_is_read_as_the_direct_one_is() {
    let (mut doc, field, page) = setup();
    let kind = doc.add(Object::name("GoTo"));
    let goto = action(&[("S", Object::Ref(kind)), ("D", Object::Array(vec![Object::Ref(page), s("Fit")]))]);
    let mut cx = detach(&doc, field);
    assert!(cx.detached(&goto, 0).kept().is_none(), "a go-to a page of the source is left out");
    assert_eq!(cx.dropped, 1);
}

/// A PDF of `objs` (numbered from 1, object 1 the catalog).
fn pdf(objs: &[&str]) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(std::sync::Arc::new(out)).unwrap()
}

/// A probe of 20,000 references to one field of a 4 KiB name was charged a few hundred KiB and
/// wrote 80 MB of names.
#[test]
fn the_field_names_written_into_a_list_are_charged_to_the_byte_budget() {
    let long: Vec<String> = (0..5).map(|i| format!("{i}{}", "x".repeat(1 << 20))).collect();
    let (mut doc, field, _) = setup();
    let refs: Vec<ObjRef> = long.iter().map(|_| doc.add(Dict::new())).collect();
    let mut cx = detach(&doc, field);
    cx.names = refs.iter().zip(&long).map(|(r, name)| (*r, Named { name, one_of_several: false })).collect();
    let all = action(&[("S", s("Hide")), ("T", Object::Array(refs.iter().map(|r| Object::Ref(*r)).collect()))]);
    assert!(cx.detached(&all, 0).kept().is_none(), "five names of 1 MiB are past the budget");
    assert_eq!(cx.dropped, 1);
    let before = cx.bytes;
    let one = action(&[("S", s("Hide")), ("T", Object::Ref(refs[0]))]);
    assert!(cx.detached(&one, 0).kept().is_some(), "one is within it");
    assert!(before - cx.bytes > 1 << 20, "and is charged: {}", before - cx.bytes);
}

#[test]
fn a_name_the_source_has_no_field_by_is_left_out_of_a_list() {
    let (doc, field, _) = setup();
    let mut cx = detach(&doc, field);
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![text("ghost"), text("other")]))]);
    let out = cx.detached(&reset, 0).kept().unwrap();
    assert_eq!(out.as_dict().and_then(|d| d.get(b"Fields")), Some(&Object::Array(vec![text("other")])));
    let only = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![text("ghost")]))]);
    assert!(cx.detached(&only, 0).kept().is_none(), "naming none of the source's fields, it would reset every field");
    assert_eq!(cx.dropped, 1);
}

#[test]
fn a_hide_of_one_widget_of_several_is_not_widened_to_its_field() {
    let (mut doc, field, _) = setup();
    let (widget, lone) = (doc.add(Dict::new()), doc.add(Dict::new()));
    let mut cx = detach(&doc, field);
    for (w, name) in [(widget, "other"), (lone, "total")] {
        cx.names.insert(w, Named { name, one_of_several: true });
    }
    cx.renamed = vec![Renamed { old: "total", new: "total1", lone: Some(lone) }];
    let hide = |t: ObjRef| action(&[("S", s("Hide")), ("T", Object::Ref(t))]);
    assert!(cx.detached(&hide(widget), 0).kept().is_none(), "the field's name would hide its other widgets too");
    assert_eq!(cx.dropped, 1);
    let out = cx.detached(&hide(lone), 0).kept().unwrap();
    assert_eq!(out.as_dict().and_then(|d| d.get(b"T")), Some(&Object::Array(vec![text("total1")])), "pasted with that widget alone");
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![Object::Ref(widget)]))]);
    let out = cx.detached(&reset, 0).kept().unwrap();
    assert_eq!(out.as_dict().and_then(|d| d.get(b"Fields")), Some(&Object::Array(vec![text("other")])), "a value is the whole field's");
}

#[test]
fn an_entry_of_a_chain_that_is_no_action_is_passed_over() {
    let (doc, field, _) = setup();
    let mut cx = detach(&doc, field);
    let script = |js: &str| action(&[("S", s("JavaScript")), ("JS", text(js))]);
    let chain = action(&[("S", s("JavaScript")), ("JS", text("1")), ("Next", Object::Array(vec![script("2"), Object::Int(5), script("3")]))]);
    let out = cx.detached(&chain, 0).kept().unwrap();
    let next = out.as_dict().and_then(|d| d.get(b"Next")).and_then(Object::as_array).unwrap();
    assert_eq!(next, &vec![script("2"), script("3")]);
    assert_eq!((cx.dropped, cx.scripts), (0, 3));
}

#[test]
fn an_action_naming_another_copied_field_names_it_as_pasted() {
    let (mut doc, field, _) = setup();
    let other = doc.add(Dict::new());
    let mut cx = detach(&doc, field);
    cx.names.insert(other, Named { name: "other", one_of_several: false });
    cx.renamed = vec![Renamed { old: "total", new: "total1", lone: None }, Renamed { old: "other", new: "other1", lone: None }];
    let reset = action(&[("S", s("ResetForm")), ("Fields", Object::Array(vec![Object::Ref(other), text("other")]))]);
    let out = cx.detached(&reset, 0).kept().unwrap();
    assert_eq!(out.as_dict().and_then(|d| d.get(b"Fields")), Some(&Object::Array(vec![text("other1"), text("other1")])));
}

#[test]
fn an_indirect_field_type_and_flags_are_read() {
    let mut doc = Document::new_empty();
    let (tx, btn, sig) = (doc.add(Object::name("Tx")), doc.add(Object::name("Btn")), doc.add(Object::name("Sig")));
    let push = doc.add(Object::Int(PUSH_BUTTON));
    let mut field = Dict::new();
    field.set(b"FT".to_vec(), Object::Ref(tx));
    form_defaults(&doc, None, &mut field);
    assert_eq!(field.get(b"Q").and_then(Object::as_int), Some(0), "a text field: {field:?}");
    let mut button = Dict::new();
    button.set(b"FT".to_vec(), Object::Ref(btn));
    button.set(b"Ff".to_vec(), Object::Ref(push));
    let mut form = Dict::new();
    form.set(b"DA".to_vec(), text("/Helv 0 Tf 0 g"));
    form_defaults(&doc, Some(&form), &mut button);
    assert!(button.contains(b"DA"), "a push button: {button:?}");
    let mut signature = Dict::new();
    signature.set(b"FT".to_vec(), Object::Ref(sig));
    direct_kind(&doc, &mut signature);
    assert_eq!(signature.name(b"FT"), Some(&b"Sig"[..]), "held directly, as readers of the target read it");
}

#[test]
fn a_null_alignment_or_default_appearance_is_none() {
    let doc = Document::new_empty();
    let mut field = Dict::new();
    field.set(b"FT".to_vec(), s("Tx"));
    field.set(b"DA".to_vec(), Object::Null);
    field.set(b"Q".to_vec(), Object::Null);
    let mut form = Dict::new();
    form.set(b"DA".to_vec(), text("/Helv 9 Tf 0 g"));
    form.set(b"Q".to_vec(), Object::Int(2));
    form_defaults(&doc, Some(&form), &mut field);
    assert_eq!((field.get(b"DA"), field.get(b"Q")), (Some(&text("/Helv 9 Tf 0 g")), Some(&Object::Int(2))), "the form's apply");
    form.set(b"Q".to_vec(), Object::Null);
    let mut field = Dict::new();
    field.set(b"FT".to_vec(), s("Tx"));
    form_defaults(&doc, Some(&form), &mut field);
    assert_eq!(field.get(b"Q"), Some(&Object::Int(0)), "a null alignment of the form is none either");
}

/// A source with fields "a", whose action lists itself eight times, and "b", which opens a web
/// page; "c" is a field of its own (not a widget) on a layer, with one widget.
fn two_fields_with_actions() -> Document {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 6 0 R 7 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 6 0 R 8 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (a) /Rect [0 0 10 10] /P 3 0 R /A 5 0 R >>",
        "<< /S /JavaScript /JS (1) /Next [5 0 R 5 0 R 5 0 R 5 0 R 5 0 R 5 0 R 5 0 R 5 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (b) /Rect [0 20 10 30] /P 3 0 R /A << /S /URI /URI (https://example.com) >> >>",
        "<< /FT /Tx /T (c) /OC 9 0 R /Kids [8 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [0 40 10 50] /P 3 0 R >>",
        "<< /Type /OCG /Name (Layer) >>",
    ])
}

#[test]
fn one_budget_covers_every_field_of_a_paste() {
    let src = two_fields_with_actions();
    let both = left_out(&src, &[("a".into(), Vec::new()), ("b".into(), Vec::new())]).unwrap();
    let a = left_out(&src, &[("a".into(), Vec::new())]).unwrap();
    assert_eq!(left_out(&src, &[("b".into(), Vec::new())]).unwrap().actions, 0);
    assert_eq!(both.actions, a.actions + 1, "a's chain spent the budget b's action shares: {both:?} {a:?}");
}

#[test]
fn a_layer_on_a_field_that_is_no_widget_is_not_reported() {
    let src = two_fields_with_actions();
    assert!(!left_out(&src, &[("c".into(), Vec::new())]).unwrap().layer);
    assert!(left_out(&src, &[("nope".into(), Vec::new())]).is_err());
    assert!(left_out(&src, &[("c".into(), vec![1])]).is_err(), "c has one widget");
}
