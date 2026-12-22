use super::*;

/// The AcroForm fields these tests' scripts read and write: prices, a quantity, a total, a ZIP
/// code, a check box and a drop-down with shown and saved items.
fn fields() -> Vec<FieldState> {
    let mut agree = FieldState::new("agree", FieldType::CheckBox, vec![]);
    agree.options = vec![("Yes".into(), "Yes".into())];
    let mut size = FieldState::new("size", FieldType::ComboBox, vec!["m".into()]);
    size.options = vec![("s".into(), "Small".into()), ("m".into(), "Medium".into()), ("l".into(), "Large".into())];
    vec![
        FieldState::new("price", FieldType::Text, vec!["12.5".into()]),
        FieldState::new("qty", FieldType::Text, vec!["4".into()]),
        FieldState::new("total", FieldType::Text, vec![]),
        FieldState::new("zip", FieldType::Text, vec!["02134".into()]),
        agree,
        size,
    ]
}

/// Provide synthetic document metadata and page boxes for isolated JavaScript API tests.
fn doc() -> DocInfo {
    DocInfo { file_name: "order.pdf".into(), num_pages: 3, page: 0, info: vec![("title".into(), "Order".into())], ..Default::default() }
}

/// Run AcroForm JavaScript `script` for `event` on these tests' document and fields.
fn go(script: &str, event: &Event) -> Outcome {
    run(script, event, &doc(), &fields(), &[], Limits::default())
}

#[test]
fn calculate_now_reports_errors_and_continues() {
    let calculations = vec![(0, "getField('price').value = 'partial'; throw new Error('broken');".into()), (1, "event.value = 'ok';".into())];
    let state = Arc::new(vec![
        FieldState::new("bad", FieldType::Text, vec![]),
        FieldState::new("good", FieldType::Text, vec![]),
        FieldState::new("price", FieldType::Text, vec![]),
    ]);
    let outcome = run_shared_calculations(
        "calculateNow(); console.println('continued');",
        &Event::doc("Console"),
        &doc(),
        state,
        &[],
        &calculations,
        Limits::default(),
    );
    assert_eq!(outcome.error, None);
    assert!(outcome.console.iter().any(|line| line.contains("Calculate bad: Error: broken")), "{outcome:?}");
    assert!(outcome.console.iter().any(|line| line == "continued"), "{outcome:?}");
    assert_eq!(outcome.changed.iter().find(|field| field.name == "good").unwrap().value, ["ok"]);
    assert!(outcome.changed.iter().all(|field| field.name != "price"), "{outcome:?}");
    assert_eq!(outcome.formatted, BTreeSet::from(["good".into()]));
}

#[test]
fn calculate_now_sets_read_only_fields_and_handles_hundreds() {
    let mut states = Vec::new();
    let mut calculations = Vec::new();
    for index in 0..300 {
        let name = format!("field{index}");
        let mut state = FieldState::new(name.clone(), FieldType::Text, vec![]);
        state.readonly = true;
        states.push(state);
        calculations.push((index, "event.value = 'calculated';".into()));
    }
    let state = Arc::new(states);
    let outcome =
        run_shared_calculations("calculateNow();", &Event::doc("Console"), &doc(), Arc::clone(&state), &[], &calculations, Limits::default());
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert_eq!(outcome.changed.len(), 300);
    assert!(outcome.changed.iter().all(|field| field.value == ["calculated"] && field.readonly));
}

/// A calculate script that only calls `calculateNow()`, ahead of a field that copies another
/// (as forms made in Acrobat have), joins the pass under way: no recursion error, and the copy
/// is still calculated. It used to recurse to a depth limit and refuse the whole edit.
#[test]
fn calculate_now_inside_a_calculation_joins_the_pass() {
    let calculations = vec![(0, "this.calculateNow();".into()), (1, "event.value = this.getField('source').value;".into())];
    let state = Arc::new(vec![
        FieldState::new("helper", FieldType::Text, vec![]),
        FieldState::new("copy", FieldType::Text, vec![]),
        FieldState::new("source", FieldType::Text, vec!["typed".into()]),
    ]);
    let outcome = run_shared_calculations("calculateNow();", &Event::doc("Console"), &doc(), state, &[], &calculations, Limits::default());
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert!(!outcome.calculation_limit_exceeded, "{outcome:?}");
    assert_eq!(outcome.changed.iter().find(|field| field.name == "copy").map(|field| field.value.clone()), Some(vec!["typed".into()]));
}

/// Every calculate script calling `calculateNow()` costs one pass, not a pass per nesting level.
#[test]
fn nested_calculate_now_calls_cost_one_pass() {
    let calculations: Vec<_> = (0..600).map(|index| (index, "try { calculateNow(); } catch (e) {}".into())).collect();
    let state = Arc::new(calculations.iter().map(|(name, _)| FieldState::new(format!("loop{name}"), FieldType::Text, vec![])).collect());
    let outcome = run_shared_calculations("calculateNow();", &Event::doc("Console"), &doc(), state, &[], &calculations, Limits::default());
    assert!(!outcome.calculation_limit_exceeded && outcome.error.is_none(), "{outcome:?}");
}

#[test]
fn calculate_scripts_read_fields_and_set_the_value() {
    let o = go("event.value = this.getField('price').value * getField('qty').value;", &Event::field("Calculate", "total", ""));
    assert_eq!(o.error, None);
    assert_eq!(o.value, "50");
    assert!(o.rc);
}

/// An array of field values copies each entry: one long string listed many times is held to
/// the run's byte budget, not copied once per listing.
#[test]
fn an_array_of_values_stops_at_the_byte_budget() {
    let fill = "var s = 'x'; while (s.length < 65536) s += s; var a = []; for (var i = 0; i < N; i++) a.push(s); getField('qty').value = a;";
    let o = go(&fill.replace('N', "600"), &Event::field("Calculate", "total", ""));
    assert!(o.error.as_deref().is_some_and(|e| e.contains("byte limit exceeded")), "{:?}", o.error);
    let o = go(&fill.replace('N', "400"), &Event::field("Calculate", "total", ""));
    assert_eq!(o.error, None);
}

/// `event.value` reads and writes as a plain value, numbers included, and the outcome says whether
/// the script assigned it, even to the value it already had.
#[test]
fn the_outcome_says_whether_the_script_assigned_event_value() {
    let ev = Event::field("Calculate", "total", "7");
    let o = go("event.value = event.value;", &ev);
    assert_eq!((o.value.as_str(), o.value_set), ("7", true));
    let o = go("event.value = 2; event.value += 3; typeof event.value;", &ev);
    assert_eq!((o.value.as_str(), o.value_set, o.result.as_deref()), ("5", true, Some("number")));
    let o = go("var v = event.value; this.getField('price').value = 3;", &ev);
    assert_eq!((o.value.as_str(), o.value_set), ("7", false));
    let o = go("Object.keys(event).indexOf('value') >= 0;", &ev);
    assert_eq!(o.result.as_deref(), Some("true"), "value stays an enumerable property of event");
}

#[test]
/// Expose all supported page boxes in rotated-user-space order using only supplied document geometry.
fn get_page_box_returns_supported_boxes_in_rotated_user_space() {
    let mut document = doc();
    document.page_boxes = vec![
        [
            [10.0, 20.0, 210.0, 320.0],
            [20.0, 30.0, 200.0, 310.0],
            [25.0, 35.0, 195.0, 305.0],
            [30.0, 40.0, 190.0, 300.0],
            [35.0, 45.0, 185.0, 295.0]
        ];
        3
    ];
    document.page_rotations = vec![0, 90, 270];
    let out = run(
        "JSON.stringify([this.getPageBox(), this.getPageBox('Media', 1), this.getPageBox('Art', 2)])",
        &Event::doc("Console"),
        &document,
        &[],
        &[],
        Limits::default(),
    );
    assert_eq!(out.error, None);
    assert_eq!(out.result.as_deref(), Some("[[0,280,180,0],[-10,190,290,-10],[15,165,265,15]]"));
}

#[test]
/// Unknown box names, malformed page indices and pages outside the snapshot produce script errors.
fn get_page_box_rejects_unknown_boxes_and_invalid_pages() {
    for script in
        ["this.getPageBox('BBox')", "this.getPageBox(1)", "this.getPageBox('Crop', -1)", "this.getPageBox('Crop', 1.5)", "this.getPageBox('Crop', 3)"]
    {
        let out = go(script, &Event::doc("Console"));
        assert!(out.error.is_some(), "{script}");
    }
}

#[test]
fn numbers_with_leading_zeros_stay_text() {
    let o = go("event.value = typeof getField('zip').value + ':' + typeof getField('qty').value;", &Event::field("Calculate", "total", ""));
    assert_eq!(o.value, "string:number");
}

/// A validate script refuses a value with `event.rc = false` and says why in a message.
#[test]
fn validate_scripts_reject_with_rc_and_alert() {
    let o = go("if (event.value > 10) { app.alert('Too many'); event.rc = false; }", &Event::field("Validate", "qty", "11"));
    assert!(!o.rc);
    assert_eq!(o.alerts, [Message::plain("Too many")]);
    let o = go("if (event.value > 10) { event.rc = false; }", &Event::field("Validate", "qty", "3"));
    assert!(o.rc);
}

#[test]
fn keystroke_scripts_see_the_change() {
    let mut e = Event::field("Keystroke", "qty", "1");
    e.change = "x".into();
    e.will_commit = false;
    let o = go("event.rc = /^[0-9]*$/.test(event.change);", &e);
    assert!(!o.rc);
}

#[test]
fn scripts_change_other_fields_and_their_properties() {
    let o = go(
        "var t = getField('total'); t.value = 99; t.readonly = true; t.display = display.hidden; \
         getField('agree').checkThisBox(0, true); getField('size').value = 'l'; t.textColor = color.red;",
        &Event::field("Mouse Up", "agree", ""),
    );
    assert_eq!(o.error, None);
    let total = o.changed.iter().find(|f| f.name == "total").unwrap();
    assert_eq!(total.value, ["99"]);
    assert!(total.readonly);
    assert_eq!(total.display, DISPLAY_HIDDEN);
    assert_eq!(total.text_color.as_deref(), Some(&["RGB".to_string(), "1".into(), "0".into(), "0".into()][..]));
    assert_eq!(o.changed.iter().find(|f| f.name == "agree").unwrap().value, ["Yes"]);
    assert_eq!(o.changed.iter().find(|f| f.name == "size").unwrap().value, ["l"]);
}

#[test]
/// Normal captions read/write correctly; unsupported faces cannot partially mutate a button.
fn push_button_caption_methods_read_write_and_reject_other_faces() {
    let mut button = FieldState::new("go", FieldType::Button, vec![]);
    button.caption = Some("Old".into());
    let fields = vec![button, FieldState::new("text", FieldType::Text, vec![])];
    let run = |script: &str| run(script, &Event::field("Mouse Up", "go", ""), &doc(), &fields, &[], Limits::default());
    let got = run("event.value = getField('go').buttonGetCaption();");
    assert_eq!(got.value, "Old");
    let set = run("getField('go').buttonSetCaption('New'); event.value = getField('go').buttonGetCaption();");
    assert_eq!(set.value, "New");
    assert_eq!(set.changed[0].caption.as_deref(), Some("New"));
    assert!(got.changed.is_empty(), "a getter must not change the form");
    for face in ["1", "2", "-1", "0.5", "NaN", "Infinity"] {
        for method in [format!("getField('go').buttonGetCaption({face});"), format!("getField('go').buttonSetCaption('Bad', {face});")] {
            let rejected = run(&method);
            assert!(rejected.error.is_some(), "{method}");
            assert!(rejected.changed.is_empty(), "an invalid face must not mutate the caption");
        }
    }
    assert!(run("getField('text').buttonSetCaption('Bad');").error.is_some());
    assert!(run("getField('text').buttonGetCaption();").error.is_some());
    let cleared = run("getField('go').buttonSetCaption('', 0); event.value = getField('go').buttonGetCaption(0);");
    assert_eq!(cleared.error, None);
    assert_eq!(cleared.value, "");
    assert_eq!(cleared.changed[0].caption.as_deref(), Some(""));
}

#[test]
fn widget_rect_reads_and_writes_a_four_number_array() {
    let o = go(
        "var t = getField('total'); t.rect = [10, 50, 110, 20]; event.value = getField('total').rect.join(',');",
        &Event::field("Mouse Up", "agree", ""),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.value, "10,50,110,20");
    assert_eq!(o.changed.iter().find(|f| f.name == "total").and_then(|f| f.rect), Some([10.0, 50.0, 110.0, 20.0]));
    let o = go("getField('total').rect = [110, 20, 10, 50];", &Event::field("Mouse Up", "agree", ""));
    assert!(o.error.is_some());
    let o = go("getField('total').rect = [0, 0, Infinity, 10];", &Event::field("Mouse Up", "agree", ""));
    assert!(o.error.is_some());
    assert!(o.changed.iter().all(|f| f.name != "total"));
}

/// Typed combo text outside the offered choices has no option index (#8700).
#[test]
fn unmatched_combo_text_has_index_minus_one() {
    let o = go(
        "var f=getField('size'); var before=f.currentValueIndices;
        f.value='custom'; var typed=f.currentValueIndices;
        f.value='s'; [before, typed, f.currentValueIndices].join('|')",
        &Event::doc("Open"),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.result.as_deref(), Some("1|-1|0"));
    for (offered, expected) in [(false, "-1|-1"), (true, "1|1")] {
        let mut combo = FieldState::new("blank", FieldType::ComboBox, Vec::new());
        combo.options.push(("a".into(), "A".into()));
        if offered {
            combo.options.push((String::new(), "Blank".into()));
        }
        let o = run(
            "var f=getField('blank'); var before=f.currentValueIndices; f.value=''; before+'|'+f.currentValueIndices",
            &Event::doc("Open"),
            &doc(),
            &[combo],
            &[],
            Limits::default(),
        );
        assert_eq!(o.result.as_deref(), Some(expected));
    }
    let list = FieldState::new("empty", FieldType::ListBox, Vec::new());
    let o = run("JSON.stringify(getField('empty').currentValueIndices)", &Event::doc("Open"), &doc(), &[list], &[], Limits::default());
    assert_eq!(o.result.as_deref(), Some("[]"));
}

#[test]
fn choice_and_check_box_object_model() {
    let o = go(
        "var s = getField('size'); event.value = [s.numItems, s.getItemAt(2, false), s.currentValueIndices, s.valueAsString, \
         getField('agree').value, getField('agree').isBoxChecked(0), s.type].join('|');",
        &Event::field("Calculate", "total", ""),
    );
    assert_eq!(o.value, "3|Large|1|m|Off|false|combobox");
}

#[test]
fn util_printf_alternate_float_keeps_the_decimal_separator() {
    let o = go("util.printf('%#.0f|%,2#.0f|%,3#+06.0f|%#.1f|%#d|%.0f', 42, 1234, 7, 2, 3, 4)", &Event::doc("Console"));
    assert_eq!(o.error, None);
    assert_eq!(o.result.as_deref(), Some("42.|1.234,|+0007,|2.0|3|4"));
}

#[test]
fn util_printf_printd_and_printx() {
    let o = go(
        "event.value = [util.printf('%,0.2f', 1234567.891), util.printf('%05d|%s|%x', 42, 'hi', 255), util.printf('%,2.2f', 1234.5), \
         util.printd('mmm d, yyyy HH:MM', new Date(2024, 0, 5, 9, 7)), util.printd('dddd', new Date(2024, 0, 5)), \
         util.printx('(999) 999-9999', '5551234567'), util.printx('>AAA', 'abc')].join('|');",
        &Event::field("Calculate", "total", ""),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.value, "1,234,567.89|00042|hi|FF|1.234,50|Jan 5, 2024 09:07|Friday|(555) 123-4567|ABC");
}

#[test]
fn printd_escapes_multibyte_chars() {
    let o = go(
        "event.value = [util.printd('yyyy \\\\é', new Date(2024, 0, 5)), util.printd('\\\\€ yyyy', new Date(2024, 0, 5)), \
         util.printd('\\\\y yyyy', new Date(2024, 0, 5))].join('|');",
        &Event::field("Calculate", "total", ""),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.value, "2024 é|€ 2024|y 2024");
}

fn assert_printf_error(script: &str, message: &str) {
    let o = go(script, &Event::doc("Open"));
    assert!(o.error.as_deref().is_some_and(|e| e.starts_with(message)), "{script}: {:?}", o.error);
    let o = xfa::run_xfa(
        script,
        &xfa::XfaEvent { activity: "initialize".into(), target: "form1[0]".into(), ..Default::default() },
        &xfa::XfaDoc::default(),
        &xfa_model::form(),
        Limits::default(),
    );
    assert!(o.error.as_deref().is_some_and(|e| e.starts_with(message)), "XFA: {script}: {:?}", o.error);
}

#[test]
fn util_printf_rejects_large_width() {
    assert_printf_error("util.printf('%99999999999d', 1)", "TypeError: util.printf width or precision exceeds 4096");
}

#[test]
fn util_printf_rejects_large_precision() {
    assert_printf_error("util.printf('%.99999999999f', 1)", "TypeError: util.printf width or precision exceeds 4096");
}

#[test]
fn util_printf_rejects_overflowing_width() {
    assert_printf_error("util.printf('%9999999999999999999999999999999999999999d', 1)", "TypeError: util.printf width or precision exceeds 4096");
}

#[test]
fn util_printf_rejects_overflowing_precision() {
    assert_printf_error("util.printf('%.9999999999999999999999999999999999999999f', 1)", "TypeError: util.printf width or precision exceeds 4096");
}

#[test]
fn util_printf_rejects_limits_for_all_conversions() {
    for conv in ['d', 'f', 's', 'x'] {
        for spec in ["4097", ".4097", "99999999999", ".99999999999"] {
            assert_printf_error(&format!("util.printf('%{spec}{conv}', 1)"), "TypeError: util.printf width or precision exceeds 4096");
        }
    }
}

#[test]
fn util_printf_bounds_total_output() {
    for script in [
        "util.printf('%4096d'.repeat(300), 1)",
        "util.printf('%04096d'.repeat(300), -1)",
        "util.printf('aa'.repeat(524288) + 'a')",
        "util.printf('é'.repeat(524289))",
        "util.printf('%%%%'.repeat(524288) + '%%')",
        "util.printf('%s', 'aa'.repeat(524288) + 'a')",
        "util.printf('%s%s', 'aa'.repeat(524288), 'b')",
    ] {
        assert_printf_error(script, "TypeError: util.printf output exceeds 1048576 bytes");
    }
}

#[test]
fn util_printf_accepts_limits_and_preserves_formats() {
    let o = go(
        "event.value = [util.printf('%4096d', 1).length, util.printf('%04096d', -1).length, \
         util.printf('%.4096f', 1).length, util.printf('%.4096s', 'a'.repeat(4097)).length, \
         util.printf('%4096x', 255).length, util.printf('%.4096x', 255), \
         util.printf('%4096d'.repeat(255) + '%4095d', 1).length, util.printf('%4096d'.repeat(256), 1).length, \
         util.printf('é'.repeat(524288)).length, util.printf('a%%b:%+06d|%4s|%.2s|%x', 42, 'é', 'é界a', 255)].join('|');",
        &Event::field("Calculate", "total", ""),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.value, "4096|4096|4098|4096|4096|FF|1048575|1048576|524288|a%b:+00042|   é|é界|FF");
}

fn assert_array_error(script: &str) {
    let o = go(script, &Event::field("Calculate", "total", ""));
    assert!(o.error.as_deref().is_some_and(|e| e.starts_with("TypeError: array length exceeds 1048576")), "{script}: {:?}", o.error);
    assert!(o.requests.is_empty() && o.changed.is_empty(), "{script}");
}

#[test]
fn reset_form_and_field_setters_refuse_huge_arrays() {
    for script in [
        "this.resetForm(new Array(4294967295))",
        "getField('total').value = new Array(4294967295)",
        "event.target.value = new Array(4294967295)",
        "getField('total').textColor = new Array(4294967295)",
        "getField('total').fillColor = new Array(4294967295)",
    ] {
        assert_array_error(script);
    }
}

#[test]
fn reset_form_and_field_setters_take_arrays_up_to_the_limit() {
    let o = go("this.resetForm(new Array(1 << 20)); getField('total').value = new Array(1 << 20);", &Event::field("Calculate", "total", ""));
    assert_eq!(o.error, None);
    assert!(matches!(&o.requests[..], [Request::Reset(names)] if names.len() == 1 << 20 && names.iter().all(String::is_empty)));
    assert_eq!(o.changed.iter().find(|f| f.name == "total").unwrap().value, [""]);
    assert_array_error("this.resetForm(new Array((1 << 20) + 1))");
    assert_array_error("getField('total').value = new Array((1 << 20) + 1)");
}

#[test]
fn reset_form_and_field_setters_still_read_short_arrays() {
    let mut f = fields();
    f.push(FieldState::new("pick", FieldType::ListBox, vec![]));
    let o = run(
        "this.resetForm(['a', 'b']); getField('pick').value = ['x', 'y', 'z']; getField('total').value = ['x', 'y', 'z'];",
        &Event::field("Calculate", "total", ""),
        &doc(),
        &f,
        &[],
        Limits::default(),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.requests, [Request::Reset(vec!["a".into(), "b".into()])]);
    assert_eq!(o.changed.iter().find(|f| f.name == "pick").unwrap().value, ["x", "y", "z"]);
    assert_eq!(o.changed.iter().find(|f| f.name == "total").unwrap().value, ["x"]);
}

#[test]
fn document_requests_and_console() {
    let o = go(
        "console.println('hello ' + this.documentFileName + ' ' + numPages + ' ' + info.title); this.pageNum = 2; \
         this.resetForm(['qty']); this.print(); app.launchURL('https://example.org'); this.submitForm({cURL: 'https://example.org/f'});",
        &Event::field("Mouse Up", "agree", ""),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.console, ["hello order.pdf 3 Order"]);
    assert_eq!(
        o.requests,
        [
            Request::GoToPage(2),
            Request::Reset(vec!["qty".into()]),
            Request::Print,
            Request::LaunchUrl("https://example.org".into()),
            Request::Submit("https://example.org/f".into())
        ]
    );
}

/// Bytes of text a run handed back in its messages, console lines and requests.
fn kept_bytes(o: &Outcome) -> usize {
    let req = |r: &Request| match r {
        Request::Reset(names) => names.iter().map(String::len).sum(),
        Request::Submit(u) | Request::LaunchUrl(u) | Request::Focus(u) => u.len(),
        _ => 0,
    };
    o.console.iter().map(String::len).sum::<usize>() + o.alerts.iter().map(Message::bytes).sum::<usize>() + o.requests.iter().map(req).sum::<usize>()
}

/// Console lines, messages and requests are capped in number and in bytes, and what is left out is
/// noted.
#[test]
fn exec_menu_item_requests_are_capped_like_other_requests() {
    let o = go("for (var i = 0; i < 12000; i++) app.execMenuItem('Print');", &Event::field("Mouse Up", "agree", ""));
    assert_eq!(o.error, None);
    assert_eq!(o.requests.len(), crate::xfa::MAX_EFFECTS);
}

#[test]
fn console_alerts_and_requests_are_capped_in_count_and_bytes() {
    let o = go(
        "var s = 'x'; while (s.length < 8192) s += s; \
         for (var i = 0; i < 1500; i++) { console.println(s); app.alert(s); } \
         var a = []; for (var i = 0; i < 2000; i++) a.push(s); \
         for (var i = 0; i < 5; i++) this.resetForm(a); \
         for (var i = 0; i < 12000; i++) app.launchURL('u');",
        &Event::field("Mouse Up", "agree", ""),
    );
    assert_eq!(o.error, None);
    assert!(o.console.len() <= crate::xfa::MAX_CONSOLE + 1, "{} console lines", o.console.len());
    assert!(o.alerts.len() <= crate::xfa::MAX_ALERTS, "{} alerts", o.alerts.len());
    assert!(o.requests.len() <= crate::xfa::MAX_EFFECTS, "{} requests", o.requests.len());
    assert!(o.console.iter().chain(o.alerts.iter().map(|m| &m.text)).all(|m| m.chars().count() <= 4_097));
    assert!(kept_bytes(&o) <= crate::xfa::MAX_PAYLOAD, "{} bytes kept", kept_bytes(&o));
    assert!(o.console.last().is_some_and(|l| l.contains("left out")), "{:?}", o.console.last());
}

/// The message `app.alert(args)` shows, from a button's Mouse Up script.
fn alerted(args: &str) -> Message {
    let o = go(&format!("app.alert({args});"), &Event::field("Mouse Up", "agree", ""));
    assert_eq!(o.error, None, "{args}");
    assert_eq!(o.alerts.len(), 1, "{args}");
    o.alerts.into_iter().next().unwrap_or_default()
}

/// `app.alert(cMsg, nIcon, nType, cTitle)` keeps every icon and button set the JavaScript for
/// Acrobat API Reference numbers, and the title.
#[test]
fn app_alert_keeps_its_title_icon_and_buttons() {
    let icons = [MessageIcon::Error, MessageIcon::Warning, MessageIcon::Question, MessageIcon::Status];
    let buttons = [MessageButtons::Ok, MessageButtons::OkCancel, MessageButtons::YesNo, MessageButtons::YesNoCancel];
    for (i, icon) in icons.iter().enumerate() {
        for (b, kind) in buttons.iter().enumerate() {
            let m = alerted(&format!("'Sure?', {i}, {b}, 'Order form'"));
            assert_eq!(m, Message { text: "Sure?".into(), title: Some("Order form".into()), icon: *icon, buttons: *kind }, "{i} {b}");
        }
    }
    // Only the message: no title, the Error icon and the OK button, the defaults.
    assert_eq!(alerted("'Saved'"), Message::plain("Saved"));
    assert_eq!(alerted("'Saved', 3"), Message { icon: MessageIcon::Status, ..Message::plain("Saved") });
}

/// The single-object form names the same parameters, in any order, and reads nothing else.
#[test]
fn app_alert_reads_the_object_form() {
    let m = alerted("{ cTitle: 'Order form', nType: 2, cMsg: 'Clear the rows?', nIcon: 2, bBeep: true }");
    assert_eq!(
        m,
        Message { text: "Clear the rows?".into(), title: Some("Order form".into()), icon: MessageIcon::Question, buttons: MessageButtons::YesNo }
    );
    assert_eq!(alerted("{ cMsg: 'Done' }"), Message::plain("Done"));
}

/// An object without `cMsg` isn't the object form: it is the message itself, as text, so a
/// String object or a caught error shows what it says; the same for `app.launchURL` and `cURL`.
#[test]
fn objects_that_name_no_parameter_are_the_message_itself() {
    assert_eq!(alerted("new String('Saved')"), Message::plain("Saved"));
    let o = go("try { throw new Error('No such field'); } catch (e) { app.alert(e); }", &Event::field("Mouse Up", "agree", ""));
    assert_eq!(o.alerts.first().map(|m| m.text.as_str()), Some("Error: No such field"), "{o:?}");
    let o = go("app.launchURL(new String('https://example.com/form'));", &Event::field("Mouse Up", "agree", ""));
    assert_eq!(o.requests, vec![Request::LaunchUrl("https://example.com/form".into())], "{o:?}");
}

/// An icon or button number that isn't one of the four (fractional, negative, too large, not a
/// number, or a value that can't be converted) is the default, and the message still shows;
/// a number given as text counts.
#[test]
fn app_alert_falls_back_on_bad_icon_and_button_numbers() {
    for bad in ["4", "-1", "1.5", "NaN", "Infinity", "'x'", "{}", "Symbol('s')", "null", "undefined"] {
        let m = alerted(&format!("'Hi', {bad}, {bad}, ''"));
        assert_eq!(m, Message::plain("Hi"), "{bad}");
    }
    assert_eq!(alerted("'Hi', '2', '3'"), Message { icon: MessageIcon::Question, buttons: MessageButtons::YesNoCancel, ..Message::plain("Hi") });
    // Outside a document's session (and on the web build) nobody can be asked: each call gets
    // its buttons' safe default, as a closed dialog does (#4291).
    for (buttons, want) in [(0, "1"), (1, "2"), (2, "3"), (3, "2")] {
        let o = go(&format!("event.value = String(app.alert('Delete?', 2, {buttons}));"), &Event::field("Mouse Up", "agree", ""));
        assert_eq!(o.value, want, "{buttons}");
    }
}

/// The number a script receives for each answer: the references' button numbers, checked
/// against the buttons shown, with no answer the safe default (#4291).
#[test]
fn message_replies_follow_the_buttons() {
    use MessageButtons as B;
    let cases = [
        (B::Ok, [Some(1), Some(1), None, None, None]),
        (B::OkCancel, [Some(2), Some(1), Some(2), None, None]),
        (B::YesNo, [Some(3), Some(2), None, Some(3), Some(4)]),
        (B::YesNoCancel, [Some(2), Some(2), Some(2), Some(3), Some(4)]),
    ];
    for (buttons, want) in cases {
        let got = [None, Some("1"), Some("2"), Some("3"), Some("4")].map(|a| buttons.reply(a));
        assert_eq!(got, want, "{buttons:?}");
        for bad in ["0", "5", " 4", "04", "yes", ""] {
            assert_eq!(buttons.reply(Some(bad)), None, "{buttons:?} {bad}");
        }
    }
}

/// A title is cut to a message's length like the text, and both are charged to the run's byte
/// budget: titles can't carry more text out than messages can.
#[test]
fn app_alert_titles_are_clipped_and_charged() {
    use crate::host::Host;
    let m = alerted("'Hi', 0, 0, new Array(100000).join('t')");
    assert!(m.title.as_deref().is_some_and(|t| t.chars().count() <= 4_097), "{:?}", m.title.as_ref().map(String::len));
    // The title's bytes count against the budget with the text's, and a message the budget
    // has no room for is left out and counted.
    let mut h = Host {
        event_name: "Open".into(),
        icons: Vec::new(),
        objects: Default::default(),
        field_keys: Default::default(),
        fields: Arc::new(Vec::new()),
        changed: BTreeSet::new(),
        formatted: BTreeSet::new(),
        alerts: Vec::new(),
        console: Vec::new(),
        requests: Vec::new(),
        doc: doc(),
        calculations: Vec::new(),
        calculate_depth: 0,
        calculation_evaluations: 0,
        calculation_limit_exceeded: false,
        calculation_work: 0,
        rollback_work: 0,
        current_event: JsValue::undefined(),
        event_stores: Vec::new(),
        reset_calls: 0,
        reset_limit_exceeded: false,
        rollback_failed: None,
        kept: 0,
        retained: 0,
        dropped: 0,
        layers_changed: Default::default(),
    };
    h.alert(Message { title: Some("Order form".into()), ..Message::plain("Saved") });
    assert_eq!(h.kept, "Saved".len() + "Order form".len());
    h.kept = crate::xfa::MAX_PAYLOAD - "Saved".len();
    h.alert(Message { title: Some("T".into()), ..Message::plain("Saved") });
    assert_eq!((h.alerts.len(), h.dropped), (1, 1), "a title past the budget leaves its message out");

    // Rolled-back calculation requests refund their `kept` bytes even when a highlight swap shifts indices.
    h.alerts.clear();
    h.console.clear();
    h.requests.clear();
    h.kept = crate::xfa::MAX_PAYLOAD - 600;
    assert!(h.request(Request::Highlight(true)));
    let req_before = h.requests.clone();
    assert!(h.request(Request::LaunchUrl("https://example.com/".to_owned() + &"b".repeat(480))));
    h.requests.retain(|r| !matches!(r, Request::Highlight(_)));
    assert!(h.request(Request::Highlight(false)));
    h.refund_requests(&req_before);
    h.requests = req_before;
    assert!(h.request(Request::LaunchUrl("https://example.com/".to_owned() + &"c".repeat(480))));
}

#[test]
fn printd_rejects_invalid_months_without_panicking() {
    let o = go(
        "var d = new Date(2024,11,1); var errors = 0;
         for (var m of [Number.MAX_VALUE, Infinity, -1, 1.5, 12]) {
             d.getMonth = function(){return m};
             try { util.printd('mm', d); } catch(e) { if (String(e).includes('invalid date')) errors++; }
         }
         delete d.getMonth;
         errors + '|' + util.printd('mm', d)",
        &Event::doc("Console"),
    );
    assert_eq!(o.error, None);
    assert_eq!(o.result.as_deref(), Some("5|12"));
}

/// The numeric PDF format includes the time zone of the supplied date (#8708).
#[test]
fn printd_pdf_format_preserves_timezone_offsets() {
    let o = go(
        "var d=new Date(2024,0,2,3,4,5); var out=[];
        for (var offset of [-330,210,-9.35,296.033333,0]) {
            d.getTimezoneOffset=function(){return offset};
            out.push(util.printd(0,d));
        }
        d.getTimezoneOffset=function(){throw 1};
        out.push(util.printd('D:yyyymmddHHMMss',d)); out.join('|')",
        &Event::doc("Open"),
    );
    assert_eq!(o.error, None);
    assert_eq!(
        o.result.as_deref(),
        Some("D:20240102030405+05'30'|D:20240102030405-03'30'|D:20240102030405+00'09'|D:20240102030405-04'56'|D:20240102030405Z|D:20240102030405")
    );
    // Selectors that truncate to 0 pick the PDF template, so they get the zone too.
    let frac = go(
        "var d=new Date(2024,0,2,3,4,5); d.getTimezoneOffset=function(){return -330};
        [0.5,-0.9,NaN].map(function(s){return util.printd(s,d)}).join('|')",
        &Event::doc("Open"),
    );
    assert_eq!(frac.error, None);
    assert_eq!(frac.result.as_deref(), Some("D:20240102030405+05'30'|D:20240102030405+05'30'|D:20240102030405+05'30'"));
    let bad = go("var d=new Date(); d.getTimezoneOffset=function(){return 1440}; util.printd(0,d)", &Event::doc("Open"));
    assert!(bad.error.as_deref().is_some_and(|e| e.contains("invalid date")));
}

#[test]
fn printd_reads_a_long_literal_run_in_linear_work() {
    crate::PRINTD_SCANNED.store(0, std::sync::atomic::Ordering::Relaxed);
    let o = go("event.value = util.printd(new Array(20001).join('x'), new Date(2024, 0, 5)).length;", &Event::field("Calculate", "total", ""));
    assert_eq!(o.error, None);
    assert_eq!(o.value, "20000");
    // Other tests format short dates at the same time; they add a few dozen bytes at most.
    let scanned = crate::PRINTD_SCANNED.load(std::sync::atomic::Ordering::Relaxed);
    assert!(scanned < 40_000, "printd scanned {scanned} bytes for a 20000-byte format");
}

#[test]
fn document_level_functions_are_available() {
    let o = run(
        "event.value = double(getField('qty').value);",
        &Event::field("Calculate", "total", ""),
        &doc(),
        &fields(),
        &["function double(x) { return x * 2; }".into()],
        Limits::default(),
    );
    assert_eq!(o.value, "8");
}

/// #3940: a document script that throws after defining a helper (here calling an Acrobat method
/// PdfCraft lacks) still leaves the helper, and the later scripts, to the field script.
#[test]
fn a_failing_document_script_does_not_stop_the_field_script() {
    let docs = [
        "function double(x) { return x * 2; }\nthis.getField('qty').buttonSetIcon(null);\nvar after = 1;".to_string(),
        "function plus(x) { return x + 1; }".to_string(),
        "this is not javascript".to_string(),
    ];
    let o = run(
        "event.value = plus(double(getField('qty').value));",
        &Event::field("Calculate", "total", ""),
        &doc(),
        &fields(),
        &docs,
        Limits::default(),
    );
    assert_eq!((o.error.as_deref(), o.value.as_str()), (None, "9"));
    assert_eq!(o.doc_errors.len(), 2, "{:?}", o.doc_errors);
    assert!(o.doc_errors[0].starts_with("document script 1: TypeError"), "{:?}", o.doc_errors);
    assert!(o.doc_errors[1].starts_with("document script 3: SyntaxError"), "{:?}", o.doc_errors);
    // The failing script stopped where it failed.
    let o = run("event.value = typeof after;", &Event::field("Calculate", "total", ""), &doc(), &fields(), &docs, Limits::default());
    assert_eq!(o.value, "undefined");
    // Working document scripts report nothing.
    assert!(go("event.value = 1;", &Event::field("Calculate", "total", "")).doc_errors.is_empty());
}

/// A document script refused before running (too long, or nested too deeply to run safely) is
/// skipped like one that throws: never run, reported in its place, the rest still run.
#[test]
fn a_document_script_too_big_to_run_is_skipped_and_reported() {
    let docs = [
        "this.getField('qty').buttonSetIcon(null);".to_string(),
        format!("var big = 1{};", "+1".repeat(MAX_SCRIPT_BYTES / 2)),
        "function double(x) { return x * 2; }".to_string(),
        format!("var deep = {}1{};", "(".repeat(10_000), ")".repeat(10_000)),
    ];
    let o = run(
        "event.value = double(getField('qty').value) + typeof big;",
        &Event::field("Calculate", "total", ""),
        &doc(),
        &fields(),
        &docs,
        Limits::default(),
    );
    assert_eq!((o.error.as_deref(), o.value.as_str()), (None, "8undefined"));
    let places: Vec<&str> = o.doc_errors.iter().map(|e| e.split(':').next().unwrap_or_default()).collect();
    assert_eq!(places, ["document script 1", "document script 2", "document script 4"], "{:?}", o.doc_errors);
    assert!(o.doc_errors[1].contains("too long") && o.doc_errors[2].contains("nested too deeply"), "{:?}", o.doc_errors);
    // The field script's own limits still refuse it outright.
    let o = run(&format!("1{}", "+1".repeat(MAX_SCRIPT_BYTES)), &Event::field("Calculate", "total", ""), &doc(), &fields(), &docs, Limits::default());
    assert!(o.error.is_some_and(|e| e.contains("too long")) && o.doc_errors.is_empty());
}

#[test]
fn errors_and_runaway_scripts_are_contained() {
    let o = go("event.value = nosuch.thing;", &Event::field("Calculate", "total", "keep"));
    assert!(o.error.is_some());
    let o = run("while (true) {}", &Event::doc("Open"), &doc(), &fields(), &[], Limits { loop_iterations: 10_000, recursion: 64 });
    assert!(o.error.is_some(), "the loop limit stops it");
    let o = go("function f() { return f(); } f();", &Event::doc("Open"));
    assert!(o.error.is_some(), "the recursion limit stops it");
    let o = go("getField('nope').value", &Event::doc("Open"));
    assert!(o.error.as_deref().unwrap_or("").contains("null") || o.error.is_some());
}

#[test]
fn the_sandbox_has_no_host_access() {
    let o = go(
        "event.value = [typeof require, typeof process, typeof fetch, typeof XMLHttpRequest, typeof importScripts].join(',');",
        &Event::doc("Open"),
    );
    assert_eq!(o.value, "undefined,undefined,undefined,undefined,undefined");
}

/// Hostile nesting used to overflow the stack in boa's parser and compiler, aborting the app
/// (about 100 nested parentheses were enough on a 2 MiB stack).
#[test]
fn deeply_nested_scripts_fail_instead_of_crashing() {
    let n = 100_000;
    let hostile = [
        format!("event.value = {}1{};", "(".repeat(n), ")".repeat(n)),
        format!("var a = {}1{};", "[".repeat(n), "]".repeat(n)),
        format!("{}{}", "{".repeat(n), "}".repeat(n)),
        format!("var a = {}1;", "!".repeat(n)),
        format!("var a = {}1;", "- ".repeat(n)),
        format!("var a = {}1;", "1?1:".repeat(n)),
        format!("var f = {}1;", "a=>".repeat(n)),
    ];
    for s in &hostile {
        let o = go(s, &Event::doc("Open"));
        assert!(o.error.is_some(), "{}…", &s[..20]);
    }
    // A hostile document-level script is refused too: it never runs, and is reported, while
    // the field script still does (#3940).
    let o = run("event.value = 'ran';", &Event::field("Calculate", "a", ""), &doc(), &fields(), &[hostile[0].clone()], Limits::default());
    assert_eq!((o.error, o.value.as_str()), (None, "ran"));
    assert!(o.doc_errors.len() == 1 && o.doc_errors[0].contains("nested too deeply"), "{:?}", o.doc_errors);
}

/// Ordinary nesting below the guard's limits runs, and brackets in strings and comments don't
/// count, however many there are.
#[test]
fn ordinary_nesting_still_runs() {
    let n = 40;
    let s = format!("event.value = {}1{} + [[[2]]][0][0][0] + (1 ? 2 : 3);", "(".repeat(n), ")".repeat(n));
    let o = go(&s, &Event::field("Calculate", "a", ""));
    assert_eq!(o.error, None);
    assert_eq!(o.value, "5");
    let s = format!("// {}\n/* {} */ event.value = '{}'.length;", "(".repeat(1000), "{".repeat(1000), "[".repeat(1000));
    assert_eq!(go(&s, &Event::field("Calculate", "a", "")).value, "1000");
}

/// The reported #5079 reproduction: a regex literal whose body holds a quote (`/'/`) must not
/// hide the brackets that follow it from the nesting guard. The old scan read `'` as the start
/// of a string, so every `(` after `/'/` on the line was skipped; boa's unbounded recursive
/// parser then overflowed the script thread's stack (the console's `js_run` path, on the
/// `pdfcraft-js` thread) and aborted the app. With that scan, 200 brackets fail this assertion
/// cleanly (boa reports a SyntaxError) and 64,000, the issue's file, overflow the stack.
#[test]
fn a_quote_in_a_regex_cannot_hide_nesting_from_the_guard() {
    for n in [200, 64_000] {
        let s = format!("event.value = /'/ {}1;", "(".repeat(n));
        let o = go(&s, &Event::field("Calculate", "a", ""));
        assert!(o.error.as_deref().is_some_and(|e| e.contains("nested too deeply")), "{n}: {:?}", o.error);
    }
}

/// A quote in a regex character class, with the real nesting after it, is refused, while
/// ordinary string and regex literals still run, strings of brackets of any length among them.
#[test]
fn nesting_guard_counts_brackets_hidden_by_a_regex_quote() {
    let hidden = format!("var r = /['\"]/; event.value = {}1{}; event.value = 'ok';", "(".repeat(65), ")".repeat(65));
    assert!(super::run::refuse(&hidden).is_some_and(|e| e.contains("nested too deeply")), "the regex quote must not hide parser nesting");

    let o = go("event.value = '()[]{}'.length;", &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "6"));
    let o = go("var r = /['\"]/; event.value = r.test(\"'\") ? 1 : 0;", &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "1"));
    for n in [64, 65, 10_000] {
        let o = go(&format!("event.value = '{}'.length;", "(".repeat(n)), &Event::field("Calculate", "a", ""));
        assert_eq!((o.error, o.value), (None, n.to_string()));
    }
}

/// A script that nests one level deeper on each line, behind a quote inside a regular
/// expression: `x=` followed by lines of `(/"/,"))))",` (#5079, after the first fix). A scan
/// that reads the regex's quote as the start of a string is out of phase with the real strings
/// from there on: it reads `"/,"` as a string and the closing brackets in the real string
/// `"))))"` as code, so on every line its depth falls back to 0 while boa's grows by one. 5,000
/// lines are 65 KB, under the size limit, and nest 5,000 deep. The same with `'`, and with
/// template text, which that scan didn't skip at all, is refused too. As deep as the limit,
/// closed properly, is ordinary code and runs.
#[test]
fn a_quote_in_a_regex_cannot_put_the_guard_out_of_phase() {
    use super::nesting::MAX_BRACKET_DEPTH;
    for q in ["\"", "'", "`"] {
        let line = format!("(/{q}/,{q}))))){q},\n");
        for n in [MAX_BRACKET_DEPTH + 1, 5_000] {
            let s = format!("x={}", line.repeat(n));
            assert!(s.len() <= super::MAX_SCRIPT_BYTES);
            assert!(super::run::refuse(&s).is_some_and(|e| e.contains("nested too deeply")), "{q} x {n}");
        }
        // The real strings alone, with no regex in front.
        let s = format!("x={}", format!("({q}))))){q},").repeat(MAX_BRACKET_DEPTH + 1));
        assert!(super::run::refuse(&s).is_some_and(|e| e.contains("nested too deeply")), "{q} without the regex");

        let n = MAX_BRACKET_DEPTH;
        let s = format!("var x={}0{};\nevent.value = x;", line.repeat(n), ")".repeat(n));
        let o = go(&s, &Event::field("Calculate", "a", ""));
        assert_eq!((o.error, o.value.as_str()), (None, "0"), "{q}");
    }
}

/// Template substitutions nest like brackets, and template text, comments and regular
/// expressions full of brackets, quotes and slashes still run.
#[test]
fn nesting_guard_reads_templates_regexes_and_comments() {
    use super::nesting::MAX_BRACKET_DEPTH;
    let nested = |n: usize| (0..n).fold("1".to_string(), |s, _| format!("`${{{s}}}`"));
    let o = go(&format!("event.value = {};", nested(10)), &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "1"));
    assert!(super::run::refuse(&nested(MAX_BRACKET_DEPTH + 1)).is_some_and(|e| e.contains("nested too deeply")));

    let s = [
        "var r = /[(\\[{'\"`/]+/g, s = \"a(b[c{d'e`f/g\";",
        "var t = `((( [[[ {{{ ' \" / ${s.replace(r, '')} ${'}'} )`;",
        "var u = /\\(/.source + /[)]/.source + /(a)(?:b)/.source + /a{2}/.source;",
        "// a comment with ((( and ' and \"",
        "/* another with [[[ and ` and / */",
        "var v = 10 / 2 / 5, w = (10 / 2) / 5, z = 1; z--> 0; <!-- an old-style comment (((",
        "event.value = [t.length, u, v, w].join(' ');",
    ]
    .join("\n");
    let o = go(&s, &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "29 \\([)](a)(?:b)a{2} 1 1"));
}

/// A leading `#!` line is a comment: brackets in it don't count, while nesting on the lines
/// after it still does.
#[test]
fn a_hashbang_line_is_read_as_a_comment() {
    use super::nesting::MAX_BRACKET_DEPTH;
    let s = format!("#!{}\nevent.value = 1;", "(".repeat(MAX_BRACKET_DEPTH + 1));
    let o = go(&s, &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "1"));
    let n = MAX_BRACKET_DEPTH + 1;
    let s = format!("#!\nevent.value = {}1{};", "(".repeat(n), ")".repeat(n));
    assert!(super::run::refuse(&s).is_some_and(|e| e.contains("nested too deeply")));
}

/// Divisions don't add up to a refusal: a form's calculation rounds with `/` many times over,
/// and on one long line, and each `/` could start a regular expression as far as the scan
/// knows. The reading as a regular expression is dropped where boa would reject it.
#[test]
fn divisions_do_not_add_up_to_a_refusal() {
    let s = format!("var a = 7, b = 2, x = 0;\n{}event.value = x;", "x = Math.round(a / b * 100) / 100; x = (a / b) / (b / b);\n".repeat(500));
    assert!(s.len() <= super::MAX_SCRIPT_BYTES);
    let o = go(&s, &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "3.5"));
    let s = format!("event.value = 1{};", "/1".repeat(2_000));
    let o = go(&s, &Event::field("Calculate", "a", ""));
    assert_eq!((o.error, o.value.as_str()), (None, "1"));
}

/// What the guard's reading assumes boa does: a string or regular expression can't run into a
/// line break, and a regular expression's groups must match, all as syntax errors when boa
/// reads the script. The guard drops a reading at those points; if boa ever accepted one of
/// these, that reading could be boa's, and the guard would have to keep it.
#[test]
fn boa_rejects_what_the_nesting_guard_drops() {
    for s in ["var r = /)/;", "var r = /(/;", "var r = /a)(b/;", "var r = /a\n/;", "var r = /a\\\n/;", "var s = 'a\nb';", "var s = \"a\rb\";"] {
        // Rejected while boa reads the script, before the line in front of it runs.
        let o = go(&format!("console.println('ran');\n{s}"), &Event::field("Calculate", "a", ""));
        assert!(o.error.as_deref().is_some_and(|e| !e.contains("nested too deeply")), "{s:?}: {:?}", o.error);
        assert!(o.console.is_empty(), "{s:?} was rejected only when it ran: {:?}", o.console);
    }
    for s in ["var r = /[(]/;", "var r = /\\)/;", "var r = /[)]/;", "var s = 'a\\\nb';", "var s = 'a\u{2028}b';"] {
        let o = go(s, &Event::field("Calculate", "a", ""));
        assert_eq!(o.error, None, "{s:?}");
    }
}

/// The guard's three limits sit exactly where documented: 64 nested brackets, a run of 64
/// prefix operators and 4,096 conditionals pass, and one more of each is refused.
#[test]
fn nesting_guard_limits_brackets_prefixes_and_conditionals_separately() {
    assert_eq!(super::run::refuse(&format!("{}1{}", "(".repeat(64), ")".repeat(64))), None);
    assert!(super::run::refuse(&format!("{}1{}", "(".repeat(65), ")".repeat(65))).is_some());

    assert_eq!(super::run::refuse(&format!("{}1", "!".repeat(64))), None);
    assert!(super::run::refuse(&format!("{}1", "!".repeat(65))).is_some());

    assert_eq!(super::run::refuse(&"?".repeat(4096)), None);
    assert!(super::run::refuse(&"?".repeat(4097)).is_some());
}

/// Closing brackets inside a comment don't cancel real nesting (#5079): 1,000 groups of 50
/// opening brackets, each followed by a block comment holding 50 closing ones, nest 50,000 deep
/// for the parser, and the guard refuses the script before boa parses it.
#[test]
fn closing_brackets_in_comments_do_not_cancel_nesting() {
    let group = format!("{}/*{}*/", "(".repeat(50), ")".repeat(50));
    let s = group.repeat(1000);
    assert_eq!(super::run::refuse(&s).as_deref(), Some("the script is nested too deeply to run safely"));
}

/// Code built from strings at run time would reach the parser without the size and nesting
/// checks the script itself passed, so `eval` and the `Function` constructors refuse it.
#[test]
fn scripts_cannot_compile_code_from_strings() {
    for s in [
        "event.value = eval('1 + 1');",
        "event.value = (0, eval)('1 + 1');",
        "event.value = new Function('return 2')();",
        "event.value = Function('a', 'return a')(2);",
        "event.value = (function* () {}).constructor('yield 2')().next().value;",
        "event.value = new Array(1001).join('(') + '1' + new Array(1001).join(')'); event.value = eval(event.value);",
    ] {
        let o = go(s, &Event::field("Calculate", "a", ""));
        assert!(o.error.as_deref().is_some_and(|e| e.contains("compile code from strings")), "{s}: {o:?}");
    }
}

mod xfa_model {
    use crate::xfa::*;
    use crate::{Limits, Message, MessageButtons, MessageIcon};

    pub(super) fn field(name: &str, som: &str, value: &str, numeric: bool) -> XfaNode {
        XfaNode {
            name: name.into(),
            som: som.into(),
            kind: Some(XfaKind::Field),
            value: value.into(),
            numeric,
            presence: "visible".into(),
            ..Default::default()
        }
    }

    /// form1 > page1 > { qty, price, total, details (subform, hidden) > note, table > row[0..2] > { what, amount }, go (button) }
    pub(super) fn form() -> XfaNode {
        let row = |i: usize| XfaNode {
            name: "row".into(),
            som: format!("form1[0].page1[0].table[0].row[{i}]"),
            kind: Some(XfaKind::Subform),
            repeatable: true,
            occur_min: 1,
            occur_max: None,
            index: i,
            children: vec![
                field("what", &format!("form1[0].page1[0].table[0].row[{i}].what[0]"), if i == 0 { "Rent" } else { "" }, false),
                field("amount", &format!("form1[0].page1[0].table[0].row[{i}].amount[0]"), if i == 0 { "10" } else { "5" }, true),
            ],
            ..Default::default()
        };
        XfaNode {
            name: "form1".into(),
            som: "form1[0]".into(),
            kind: Some(XfaKind::Subform),
            children: vec![XfaNode {
                name: "page1".into(),
                som: "form1[0].page1[0]".into(),
                kind: Some(XfaKind::Subform),
                children: vec![
                    field("qty", "form1[0].page1[0].qty[0]", "4", true),
                    field("price", "form1[0].page1[0].price[0]", "2.5", true),
                    field("total", "form1[0].page1[0].total[0]", "", true),
                    XfaNode {
                        name: "details".into(),
                        som: "form1[0].page1[0].details[0]".into(),
                        kind: Some(XfaKind::Subform),
                        presence: "hidden".into(),
                        children: vec![field("note", "form1[0].page1[0].details[0].note[0]", "", false)],
                        ..Default::default()
                    },
                    XfaNode {
                        name: "table".into(),
                        som: "form1[0].page1[0].table[0]".into(),
                        kind: Some(XfaKind::Subform),
                        children: vec![row(0), row(1)],
                        ..Default::default()
                    },
                    field("go", "form1[0].page1[0].go[0]", "", false),
                ],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// Run the JavaScript `script` for `activity` on the test form, from the node at `target`.
    fn go(script: &str, target: &str, activity: &str) -> XfaOutcome {
        let ev = XfaEvent { activity: activity.into(), target: target.into(), ..Default::default() };
        let doc = XfaDoc { file_name: "f.pdf".into(), page: 1, page_count: 3, ..Default::default() };
        run_xfa(script, &ev, &doc, &form(), Limits::default())
    }

    #[test]
    fn direct_formcalc_descendants_stop_at_the_first_sibling_set() {
        let mut root = form();
        let table = root.children[0].children.iter_mut().find(|f| f.name == "table").unwrap();
        table.children[0].children.push(XfaNode { index: 1, ..field("amount", "form1[0].page1[0].table[0].row[0].amount[1]", "11", true) });
        let event = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
        let script = r#"Concat($form..amount[1], "|", Exists($form..amount[2]), "|", Sum($form..amount[*]), "|", Sum(table.row[*].amount))"#;
        let out = crate::formcalc::run_formcalc(script, &event, &XfaDoc::default(), &root, Limits::default());
        assert_eq!(out.error, None);
        assert_eq!(out.result.as_deref(), Some("11|0|21|26"));
    }

    #[test]
    fn som_descendant_indices_stay_with_the_first_matching_branch() {
        let mut root = form();
        let event = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
        let run = |root: &XfaNode, js: &str, calc: &str, expected: &str| {
            let doc = XfaDoc::default();
            let a = run_xfa(js, &event, &doc, root, Limits::default());
            assert_eq!(a.error, None, "{a:?}");
            assert_eq!(a.result.as_deref(), Some(expected), "{js}");
            let b = crate::formcalc::run_formcalc(calc, &event, &doc, root, Limits::default());
            assert_eq!(b.error, None, "{b:?}");
            assert_eq!(b.result.as_deref(), Some(expected), "{calc}");
        };
        run(
            &root,
            r#"[xfa.resolveNode('$form..amount').rawValue, Number(xfa.resolveNode('$form..amount[1]') === null), xfa.resolveNodes('$form..amount[*]').length].join('|')"#,
            r#"Concat(xfa.resolveNode("$form..amount").rawValue, "|", not Exists(xfa.resolveNode("$form..amount[1]")), "|", Count(xfa.resolveNodes("$form..amount[*]")))"#,
            "10|1|1",
        );

        // The first row now holds two same-named fields, and the second row holds another.
        let table = root.children[0].children.iter_mut().find(|f| f.name == "table").unwrap();
        table.children[0].children.push(XfaNode { index: 1, ..field("amount", "form1[0].page1[0].table[0].row[0].amount[1]", "11", true) });
        run(
            &root,
            r#"var l = xfa.resolveNodes('$form..amount[*]'); [xfa.resolveNode('$form..amount[1]').rawValue, Number(xfa.resolveNode('$form..amount[2]') === null), l.length, l.item(0).rawValue + l.item(1).rawValue].join('|')"#,
            r#"Concat(xfa.resolveNode("$form..amount[1]").rawValue, "|", not Exists(xfa.resolveNode("$form..amount[2]")), "|", Count(xfa.resolveNodes("$form..amount[*]")), "|", Sum(xfa.resolveNodes("$form..amount[*]")))"#,
            "11|1|2|21",
        );
        let result = run_xfa(
            "xfa.resolveNode('$form..amount[1].border').className + '|' + (xfa.resolveNode('$form..amount[2].border') === null)",
            &event,
            &XfaDoc::default(),
            &root,
            Limits::default(),
        );
        assert_eq!(result.error, None, "{result:?}");
        assert_eq!(result.result.as_deref(), Some("border|true"));
    }

    /// A calculate script finds its siblings by name and yields its last expression, and a
    /// value it sets comes back as an effect.
    #[test]
    fn calculate_scripts_see_siblings_by_name_and_yield_their_last_expression() {
        let o = go("qty.rawValue * price.rawValue", "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("10"));
        let o = go("this.rawValue = xfa.form.form1.page1.qty.rawValue + 1;", "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.effects, vec![XfaEffect::SetValue { som: "form1[0].page1[0].total[0]".into(), value: "5".into() }]);
    }

    /// A long value written again and again stops at the run's byte budget, and the write that
    /// does not fit is left out of the field the script reads as well as of the effect.
    #[test]
    fn a_value_past_the_byte_budget_is_left_out_of_reads_and_effects_alike() {
        let o = go(
            "var s = 'x'; while (s.length < 65536) s += s; \
             for (var i = 0; i < 300; i++) details.note.rawValue = ('00000' + i).slice(-6) + s.slice(6); \
             details.note.rawValue.slice(0, 6)",
            "form1[0].page1[0].total[0]",
            "calculate",
        );
        assert_eq!(o.error, None, "{o:?}");
        let set: Vec<&str> = o
            .effects
            .iter()
            .filter_map(|e| if let XfaEffect::SetValue { value, .. } = e { Some(value.get(..6).unwrap_or(value)) } else { None })
            .collect();
        assert_eq!(set.len(), 1);
        assert_eq!(o.result.as_deref(), set.first().copied());
    }

    /// The script runs through `eval`, so code built from strings at run time is held to the
    /// script's own size and nesting checks instead of being refused outright.
    #[test]
    fn code_built_from_strings_is_checked_like_the_script() {
        let total = "form1[0].page1[0].total[0]";
        assert_eq!(go("eval('qty.rawValue * 2')", total, "calculate").result.as_deref(), Some("8"));
        assert_eq!(go("new Function('return 3')()", total, "calculate").result.as_deref(), Some("3"));
        for s in [
            "eval(new Array(1001).join('(') + '1' + new Array(1001).join(')'))",
            "new Function(new Array(1001).join('[') + new Array(1001).join(']'))",
        ] {
            let o = go(s, total, "calculate");
            assert!(o.error.as_deref().is_some_and(|e| e.contains("nested too deeply")), "{s}: {o:?}");
        }
    }

    /// A form whose one field `d` holds the ISO date 2026-10-20, shown as 20261020.
    pub(super) fn dated_form() -> XfaNode {
        let d = XfaNode { formatted: Some("20261020".into()), ..field("d", "form1[0].page1[0].d[0]", "2026-10-20", false) };
        XfaNode {
            name: "form1".into(),
            som: "form1[0]".into(),
            kind: Some(XfaKind::Subform),
            children: vec![XfaNode {
                name: "page1".into(),
                som: "form1[0].page1[0]".into(),
                kind: Some(XfaKind::Subform),
                children: vec![d],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// `formattedValue` reads the value as the field's picture shows it, and `rawValue` the
    /// value itself; once the script sets the value, `formattedValue` gives that value.
    #[test]
    fn formatted_value_reads_the_shown_value_until_the_script_sets_one() {
        let ev = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].d[0]".into(), ..Default::default() };
        let doc = XfaDoc::default();
        let run = |script: &str| run_xfa(script, &ev, &doc, &dated_form(), Limits::default());
        let o = run("this.formattedValue + ' ' + this.rawValue");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("20261020 2026-10-20"));
        let o = run("this.rawValue = '2026-10-21'; this.formattedValue");
        assert_eq!(o.result.as_deref(), Some("2026-10-21"));
    }

    /// Long values a script sets, and long results, are cut where they are stored, with a note.
    #[test]
    fn long_values_and_results_are_cut_where_they_are_stored() {
        // The value kept for later reads is the one the effect saves.
        let o = go("details.note.rawValue = new Array(100001).join('x'); details.note.rawValue.length", "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("65536"));
        assert!(o.notes.iter().any(|n| n.contains("cut")), "{:?}", o.notes);
        // A calculate's result is cut like a value set, and noted.
        let o = go("new Array(100001).join('x')", "form1[0].page1[0].details[0].note[0]", "calculate");
        assert_eq!(o.result.map(|r| r.chars().count()), Some(65_536));
        assert!(o.notes.iter().any(|n| n.contains("result")), "{:?}", o.notes);
    }

    #[test]
    fn values_read_as_numbers_or_strings_and_null_when_empty() {
        let o = go(
            "typeof qty.rawValue + ':' + typeof this.rawValue + ':' + (total.rawValue === null) + ':' + typeof table.row.what.rawValue",
            "form1[0].page1[0].price[0]",
            "click",
        );
        assert_eq!(o.result.as_deref(), Some("number:number:true:string"));
    }

    #[test]
    fn navigation_parent_resolve_node_and_nodes() {
        let o = go(
            "this.parent.name + '/' + this.parent.parent.className + '/' + this.resolveNode('qty').rawValue + '/' + xfa.resolveNode('$form.form1.page1.table.row[1].amount').rawValue + '/' + this.parent.nodes.length + '/' + xfa.resolveNodes('form1.page1.table.row[*]').length + '/' + xfa.resolveNode('$form..amount').somExpression",
            "form1[0].page1[0].price[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("page1/subform/4/5/6/2/form1[0].page1[0].table[0].row[0].amount[0]"));
    }

    #[test]
    fn presence_and_access_changes_are_effects() {
        let o = go("details.presence = 'visible'; details.note.access = 'readOnly'; this.presence = 'nonsense';", "form1[0].page1[0].go[0]", "click");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(
            o.effects,
            vec![
                XfaEffect::SetPresence { som: "form1[0].page1[0].details[0]".into(), presence: "visible".into() },
                XfaEffect::SetAccess { som: "form1[0].page1[0].details[0].note[0]".into(), access: "readOnly".into() },
            ]
        );
    }

    #[test]
    fn instance_managers_add_remove_and_count() {
        let o = go(
            "var n = table._row.count; var r = table._row.addInstance(1); r.what.rawValue = 'New'; n + '/' + table._row.count + '/' + r.somExpression + '/' + r.index",
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("2/3/form1[0].page1[0].table[0].row[2]/2"));
        assert_eq!(
            o.effects,
            vec![
                XfaEffect::AddInstance { som: "form1[0].page1[0].table[0].row[2]".into() },
                XfaEffect::SetValue { som: "form1[0].page1[0].table[0].row[2].what[0]".into(), value: "New".into() },
            ]
        );
        // Through the instance manager property, from inside a row; removing renumbers.
        let o = go(
            "this.parent.instanceManager.removeInstance(0); xfa.resolveNode('table.row[0]').amount.rawValue",
            "form1[0].page1[0].table[0].row[1].amount[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("5"), "the second row is now the first");
        assert_eq!(o.effects, vec![XfaEffect::RemoveInstance { som: "form1[0].page1[0].table[0].row[0]".into() }]);
        // setInstances, and the floor of one instance.
        let o = go(
            "table._row.setInstances(4); var a = table._row.count; table._row.setInstances(0); a + '/' + table._row.count",
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(o.result.as_deref(), Some("4/1"));
    }

    /// `xfa.host`, `xfa.layout`, `xfa.event` and `app` calls become effects, and messages keep
    /// their details.
    #[test]
    fn host_layout_event_and_app_calls_become_effects() {
        let o = go(
            "xfa.host.messageBox('Hi', 'T', 3, 1); xfa.host.resetData('qty, price'); xfa.host.print(1, '0', '2', 0, 0, 0, 0, 0); app.execMenuItem('SaveAs'); app.launchURL('https://x.test'); xfa.host.setFocus('qty'); xfa.form.recalculate(1); console.println('p' + xfa.layout.page(this) + '/' + xfa.layout.pageCount() + '/' + xfa.host.currentPage + '/' + xfa.event.name); this.border.fill.color.value = '255,0,0'; this.fillColor = 'x'; util.printf('%d', 7)",
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(
            o.effects,
            vec![
                XfaEffect::MessageBox(Message {
                    text: "Hi".into(),
                    title: Some("T".into()),
                    icon: MessageIcon::Status,
                    buttons: MessageButtons::OkCancel
                }),
                XfaEffect::ResetData(vec!["qty".into(), "price".into()]),
                XfaEffect::Print,
                XfaEffect::SaveAs,
                XfaEffect::LaunchUrl("https://x.test".into()),
                XfaEffect::SetFocus("form1[0].page1[0].qty[0]".into()),
                XfaEffect::Recalculate,
            ]
        );
        assert_eq!(o.console, vec!["p2/3/1/click".to_string()]);
        assert_eq!(o.result.as_deref(), Some("7"));
    }

    /// A copy of a subform costs its nodes, names and SOMs: instances of one with a long name
    /// stop at the run's byte budget, well before the instance cap.
    #[test]
    fn instances_of_a_subform_with_long_names_stop_at_the_byte_budget() {
        let mut f = form();
        let table = &mut f.children[0].children[4];
        assert_eq!(table.name, "table");
        for row in &mut table.children {
            row.children.push(field(&"n".repeat(1 << 20), "", "", false));
        }
        let ev = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let o = run_xfa("for (var i = 0; i < 100; i++) table._row.addInstance(1); table._row.count", &ev, &XfaDoc::default(), &f, Limits::default());
        assert_eq!(o.error, None, "{:?}", o.error);
        let count: usize = o.result.as_deref().unwrap_or_default().parse().expect("a count");
        assert!((3..50).contains(&count), "{count} instances");
        assert_eq!(o.effects.iter().filter(|e| matches!(e, XfaEffect::AddInstance { .. })).count(), count - 2);
    }

    /// A field or repeating subform whose name has letters outside ASCII (`Prénom`, as French
    /// forms name them) is reached by its bare name, and its instance manager as `_name`, as a
    /// FormCalc script reaches it.
    #[test]
    fn bare_names_with_accented_letters_reach_their_nodes() {
        let mut f = form();
        let page = &mut f.children[0];
        page.children.push(field("Prénom", "form1[0].page1[0].Prénom[0]", "Élodie", false));
        page.children.push(XfaNode {
            name: "Bénéficiaire".into(),
            som: "form1[0].page1[0].Bénéficiaire[0]".into(),
            kind: Some(XfaKind::Subform),
            repeatable: true,
            occur_min: 1,
            children: vec![field("nom", "form1[0].page1[0].Bénéficiaire[0].nom[0]", "", false)],
            ..Default::default()
        });
        let ev = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let o = run_xfa("Prénom.rawValue + '|' + _Bénéficiaire.count", &ev, &XfaDoc::default(), &f, Limits::default());
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("Élodie|1"));
    }

    /// `_name` is resolved nearest first like any bare name: a nearer field called `_item` is
    /// not replaced by a farther repeating subform's instance manager, nor a nearer instance
    /// manager by a farther field called `_entry`.
    #[test]
    fn an_instance_manager_name_resolves_to_the_nearest_match() {
        let repeating = |name: &str, som: &str| XfaNode {
            name: name.into(),
            som: som.into(),
            kind: Some(XfaKind::Subform),
            repeatable: true,
            occur_min: 1,
            ..Default::default()
        };
        let mut f = form();
        f.children.push(repeating("item", "form1[0].item[0]"));
        f.children.push(field("_entry", "form1[0]._entry[0]", "far", false));
        let page = &mut f.children[0];
        page.children.push(field("_item", "form1[0].page1[0]._item[0]", "near", false));
        page.children.push(repeating("entry", "form1[0].page1[0].entry[0]"));
        let ev = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let o = run_xfa("_item.className + '|' + _entry.className", &ev, &XfaDoc::default(), &f, Limits::default());
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("field|instanceManager"));
    }

    /// On screen every page is a sheet of its own: `xfa.layout.sheet` counts it from 0, as
    /// `absPage` does (forms show `sheet(this) + 1`), and `sheetCount` is the page count.
    #[test]
    fn the_sheet_is_the_page_on_screen() {
        let o = go(
            "[xfa.layout.sheet(this) + 1, xfa.layout.sheetCount(), xfa.layout.absPage(this)].join(',')",
            "form1[0].page1[0].total[0]",
            "calculate",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("2,3,1"));
    }

    #[test]
    fn field_names_never_shadow_javascript_builtins() {
        let mut f = form();
        f.children[0].children.push(field("Date", "form1[0].page1[0].Date[0]", "x", false));
        f.children[0].children.push(field("eval", "form1[0].page1[0].eval[0]", "y", false));
        let ev = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let o = run_xfa(
            "typeof new Date().getTime() + ':' + this.parent.Date.rawValue + ':' + this.parent.eval.rawValue",
            &ev,
            &XfaDoc::default(),
            &f,
            Limits::default(),
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("number:x:y"));
    }

    #[test]
    fn validate_scripts_give_a_verdict_and_errors_are_reported() {
        let o = go("this.rawValue === null || this.rawValue <= 3", "form1[0].page1[0].qty[0]", "validate");
        assert_eq!(o.result_bool, Some(false));
        let o = go("nosuch.rawValue = 1", "form1[0].page1[0].qty[0]", "click");
        assert!(o.error.is_some() && o.effects.is_empty());
        let o = go("while (true) {}", "form1[0].page1[0].qty[0]", "click");
        assert!(o.error.is_some(), "the loop limit stops it");
        let o = go(&"(".repeat(200), "form1[0].page1[0].qty[0]", "click");
        assert!(o.error.is_some());
        // Adding instances is capped; a runaway loop can't blow the tree up.
        let o = go("for (var i = 0; i < 5000; i++) table._row.addInstance(1); table._row.count", "form1[0].page1[0].go[0]", "click");
        assert_eq!(o.result.as_deref(), Some("1002"));
    }

    /// A value set again replaces the earlier one, and hostile loops end at the caps.
    #[test]
    fn values_set_again_merge_and_hostile_loops_are_capped() {
        // A calculate that sets its own value in a loop leaves one effect: the last value.
        let o = go("for (var i = 0; i < 50000; i++) this.rawValue = i;", "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.effects, vec![XfaEffect::SetValue { som: "form1[0].page1[0].total[0]".into(), value: "49999".into() }], "{:?}", o.error);
        // Order-dependent effects in between keep the values on either side.
        let o = go("qty.rawValue = 1; xfa.host.resetData(); qty.rawValue = 2; qty.rawValue = 3;", "form1[0].page1[0]", "click");
        assert_eq!(o.effects.len(), 3, "{:?}", o.effects);
        assert_eq!(o.effects.last(), Some(&XfaEffect::SetValue { som: "form1[0].page1[0].qty[0]".into(), value: "3".into() }));
        // Message boxes and console lines in a loop stop at their caps, and say so.
        let o = go("for (var i = 0; i < 100000; i++) { xfa.host.messageBox('m' + i); console.println('c' + i); }", "form1[0].page1[0]", "initialize");
        let alerts = o.effects.iter().filter(|e| matches!(e, XfaEffect::MessageBox(_))).count();
        assert_eq!(alerts, MAX_ALERTS);
        assert_eq!(o.console.len(), MAX_CONSOLE);
        assert!(o.notes.iter().any(|n| n.contains("messages")) && o.notes.iter().any(|n| n.contains("console")), "{:?}", o.notes);
        // Distinct effects stop at the effect cap.
        let o = go("for (var i = 0; i < 30000; i++) xfa.host.beep();", "form1[0].page1[0]", "click");
        assert_eq!(o.effects.len(), MAX_EFFECTS);
        assert!(o.notes.iter().any(|n| n.contains("changes")), "{:?}", o.notes);
        // Long messages are cut.
        let o = go("xfa.host.messageBox(new Array(100000).join('x'));", "form1[0].page1[0]", "click");
        assert!(matches!(&o.effects[0], XfaEffect::MessageBox(m) if m.text.chars().count() <= 4_097));
    }

    /// The message box `script` showed from a button's click script.
    fn boxed(script: &str) -> Message {
        let o = go(script, "form1[0].page1[0].go[0]", "click");
        assert_eq!(o.error, None, "{script}");
        match o.effects.as_slice() {
            [XfaEffect::MessageBox(m)] => m.clone(),
            other => panic!("{script}: {other:?}"),
        }
    }

    /// `xfa.host.messageBox(message, title, icon, buttons)` keeps every icon and button set the
    /// XFA specification numbers, and the title.
    #[test]
    fn message_box_keeps_its_title_icon_and_buttons() {
        let icons = [MessageIcon::Error, MessageIcon::Warning, MessageIcon::Question, MessageIcon::Status];
        let buttons = [MessageButtons::Ok, MessageButtons::OkCancel, MessageButtons::YesNo, MessageButtons::YesNoCancel];
        for (i, icon) in icons.iter().enumerate() {
            for (b, kind) in buttons.iter().enumerate() {
                let m = boxed(&format!("xfa.host.messageBox('Sure?', 'Order form', {i}, {b})"));
                assert_eq!(m, Message { text: "Sure?".into(), title: Some("Order form".into()), icon: *icon, buttons: *kind }, "{i} {b}");
            }
        }
        assert_eq!(boxed("xfa.host.messageBox('Saved')"), Message::plain("Saved"));
        // A bad number is the default; the message still shows.
        assert_eq!(boxed("xfa.host.messageBox('Hi', '', 7, -2)"), Message::plain("Hi"));
        assert_eq!(boxed("xfa.host.messageBox('Hi', null, 2.5, 'x')"), Message::plain("Hi"));
        let m = boxed("xfa.host.messageBox('Hi', new Array(100000).join('t'))");
        assert!(m.title.as_deref().is_some_and(|t| t.chars().count() <= 4_097));
    }

    /// Run the JavaScript `script` as the go button's click, with `answers` to its message boxes.
    fn answered(script: &str, answers: &[Option<&str>]) -> XfaOutcome {
        let ev = XfaEvent {
            activity: "click".into(),
            target: "form1[0].page1[0].go[0]".into(),
            answers: answers.iter().map(|a| a.map(String::from)).collect(),
            ..Default::default()
        };
        run_xfa(script, &ev, &XfaDoc::default(), &form(), Limits::default())
    }

    /// `xfa.host.messageBox` and `app.alert` in an XFA script return the button picked, from the
    /// event's answers in order (#4291), so a script can branch on No and Cancel; past the
    /// answers, where nobody can be asked, each gets its buttons' safe default.
    #[test]
    fn message_box_returns_the_answer_given() {
        let script = "var r = [xfa.host.messageBox('Clear?', 'T', 2, 2), app.alert('Sure?', 2, 3), xfa.host.messageBox('Saved')]; r.join(',')";
        let o = answered(script, &[Some("4"), Some("2"), None]);
        assert_eq!((o.result.as_deref(), o.error.as_deref(), o.messages), (Some("4,2,1"), None, 3), "{o:?}");
        let o = answered(script, &[Some("3"), Some("4")]);
        assert_eq!(o.result.as_deref(), Some("3,4,1"), "{o:?}");
        // No answers: the safe defaults (No; Cancel; OK).
        let o = answered(script, &[]);
        assert_eq!(o.result.as_deref(), Some("3,2,1"), "{o:?}");
        // An answer the buttons can't give fails the script, naming it.
        let o = answered("xfa.host.messageBox('Clear?', 'T', 2, 2)", &[Some("2")]);
        assert!(o.error.as_deref().is_some_and(|e| e.contains("message box 1 (2)") && e.contains("yes_no")), "{o:?}");
    }

    /// `app.alert` in an XFA form's script reads its own order (`cMsg, nIcon, nType, cTitle`)
    /// and its object form, not `messageBox`'s.
    #[test]
    fn app_alert_in_an_xfa_script_reads_app_alerts_arguments() {
        let m = boxed("app.alert('Sure?', 1, 3, 'Order form')");
        assert_eq!(
            m,
            Message { text: "Sure?".into(), title: Some("Order form".into()), icon: MessageIcon::Warning, buttons: MessageButtons::YesNoCancel }
        );
        let m = boxed("app.alert({ cMsg: 'Sure?', cTitle: 'Order form', nIcon: 2, nType: 1 })");
        assert_eq!(
            m,
            Message { text: "Sure?".into(), title: Some("Order form".into()), icon: MessageIcon::Question, buttons: MessageButtons::OkCancel }
        );
    }

    /// Past the byte budget, adding or removing a row is left out of the snapshot as well as the
    /// effects, so the script never counts rows the form will not get.
    #[test]
    fn rows_changed_past_the_byte_budget_are_left_out_of_the_snapshot_too() {
        let o = go(
            "var s = 'x'; while (s.length < 4096) s += s; for (var i = 0; i < 9000; i++) xfa.host.gotoURL(s); \
             table._row.removeInstance(0); var added = table._row.addInstance(1); (added === null) + ':' + table._row.count",
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert!(o.notes.iter().any(|n| n.contains("MiB")), "{:?}", o.notes);
        assert!(!o.effects.iter().any(|e| matches!(e, XfaEffect::AddInstance { .. } | XfaEffect::RemoveInstance { .. })));
        assert_eq!(o.result.as_deref(), Some("true:2"));
    }

    /// Past the effect cap, presence and access set on a new object are left out of the snapshot
    /// as well as the effects; one set again on an object that already has its effect still lands.
    #[test]
    fn presence_and_access_past_the_effect_cap_are_left_out_of_the_snapshot_too() {
        let read = "qty.presence + ':' + qty.access + ':' + price.presence";
        let before = go(read, "form1[0].page1[0]", "click").result;
        let o = go(
            &format!(
                "price.presence = 'invisible'; for (var i = 0; i < 20000; i++) xfa.host.beep(); qty.presence = 'hidden'; qty.access = 'readOnly'; price.presence = 'hidden'; {read}"
            ),
            "form1[0].page1[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.effects.len(), MAX_EFFECTS);
        let unchanged = before.as_deref().and_then(|b| b.rsplit_once(':')).map(|(qty, _)| format!("{qty}:hidden"));
        assert_eq!(o.result, unchanged);
        assert!(o.effects.contains(&XfaEffect::SetPresence { som: "form1[0].page1[0].price[0]".into(), presence: "hidden".into() }));
        assert!(!o.effects.iter().any(|e| matches!(e, XfaEffect::SetPresence { som, .. } | XfaEffect::SetAccess { som, .. } if som.contains("qty"))));
    }

    /// Past the effect cap, a value written to a field with no effect yet is left out of reads as
    /// well as the effects; a field written again before the cap still takes its new value.
    #[test]
    fn a_value_past_the_effect_cap_is_left_out_of_reads_and_effects_alike() {
        let o = go(
            "price.rawValue = 1; for (var i = 0; i < 20000; i++) xfa.host.beep(); qty.rawValue = 9; price.rawValue = 3; qty.rawValue + ':' + price.rawValue",
            "form1[0].page1[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.effects.len(), MAX_EFFECTS);
        assert_eq!(o.result.as_deref(), Some("4:3"));
        assert!(!o.effects.iter().any(|e| matches!(e, XfaEffect::SetValue { som, .. } if som.contains("qty"))));
    }

    #[test]
    fn urls_and_reset_lists_are_clipped_and_deduplicated() {
        let o = go(
            "var s = 'x'; while (s.length < 65536) s += s; for (var i = 0; i < 600; i++) xfa.host.gotoURL(s + i); \
             var r = 'a,'; while (r.length < 262144) r += r; xfa.host.resetData(r);",
            "form1[0].page1[0]",
            "initialize",
        );
        assert_eq!(o.error, None);
        let urls: Vec<&String> = o.effects.iter().filter_map(|e| if let XfaEffect::LaunchUrl(u) = e { Some(u) } else { None }).collect();
        assert_eq!(urls.len(), 600);
        assert!(urls.iter().all(|u| u.chars().count() <= 4_097));
        let names: usize = o.effects.iter().map(|e| if let XfaEffect::ResetData(n) = e { n.len() } else { 0 }).sum();
        assert_eq!(names, 1);
    }

    /// Time the engine takes to start is not taken from the script's own time.
    #[test]
    fn a_slow_engine_start_does_not_count_against_the_script() {
        let ms = std::time::Duration::from_millis;
        // On a busy machine the engine can take longer to start than a script may run: the
        // script still runs (abandoning it would turn the form's scripts off).
        let o = run_within_limits("test", ms(10_000), ms(500), move |started| {
            std::thread::sleep(ms(1_500));
            started();
            XfaOutcome { result: Some("ran".into()), ..Default::default() }
        });
        assert!(!o.abandoned, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("ran"));
        // The script's own time counts from then.
        let o = run_within_limits("test", ms(10_000), ms(200), move |started| {
            started();
            std::thread::sleep(ms(2_000));
            XfaOutcome::default()
        });
        assert!(o.abandoned && o.error.as_deref().is_some_and(|e| e.contains("ran longer")), "{o:?}");
        // Start-up has a limit of its own, so nobody waits forever for an engine.
        let o = run_within_limits("test", ms(200), ms(10_000), move |started| {
            std::thread::sleep(ms(2_000));
            started();
            XfaOutcome::default()
        });
        assert!(o.abandoned && o.error.as_deref().is_some_and(|e| e.contains("to start")), "{o:?}");
        // A script that finishes without saying it started (refused at once) isn't abandoned.
        let o = run_within_limits("test", ms(10_000), ms(200), |_| XfaOutcome { error: Some("refused".into()), ..Default::default() });
        assert!(!o.abandoned && o.error.as_deref() == Some("refused"), "{o:?}");
    }
}

mod formcalc {
    use super::xfa_model::form;
    use crate::formcalc::run_formcalc;
    use crate::xfa::*;
    use crate::{Limits, Message, MessageButtons, MessageIcon};

    /// Run FormCalc `script` as `target`'s `activity` script on [`form`].
    fn go(script: &str, target: &str, activity: &str) -> XfaOutcome {
        let ev = XfaEvent { activity: activity.into(), target: target.into(), ..Default::default() };
        let doc = XfaDoc { file_name: "f.pdf".into(), page: 1, page_count: 3, ..Default::default() };
        run_formcalc(script, &ev, &doc, &form(), Limits::default())
    }

    #[test]
    fn formcalc_date_uses_the_current_local_calendar_day() {
        // Read the local calendar day through the JavaScript host on either side of the
        // FormCalc call, so the test is also valid when it happens to cross midnight.
        let local = || {
            let out = super::go(
                r#"var d = new Date(); [d.getFullYear(), String(d.getMonth() + 1).padStart(2, '0'), String(d.getDate()).padStart(2, '0')].join('-')"#,
                &crate::Event::doc("Console"),
            );
            assert_eq!(out.error, None);
            out.result.unwrap()
        };
        let before = local();
        let date = calc(r#"Num2Date(Date(), "YYYY-MM-DD")"#);
        let after = local();
        assert!(date == before || date == after, "local dates {before}, {after}, FormCalc gave {date}");
    }

    /// `xfa.layout.sheet` and `sheetCount` give what the JavaScript ones give.
    #[test]
    fn the_sheet_is_the_page_on_screen() {
        assert_eq!(calc("xfa.layout.sheet($) + 1"), "2");
        assert_eq!(calc("xfa.layout.sheetCount()"), "3");
    }

    /// A layout method's arguments are evaluated, once each, for what they do: a message box
    /// in one still shows.
    #[test]
    fn layout_method_arguments_are_evaluated_once() {
        let o = go("xfa.layout.sheet($host.messageBox(\"Hi\"), $host.messageBox(\"Yo\")) + 1", "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("2"));
        assert_eq!(o.effects.iter().filter(|e| matches!(e, XfaEffect::MessageBox(_))).count(), 2, "each argument once: {:?}", o.effects);
    }

    /// The value of a script run as a calculate on `total`.
    fn calc(script: &str) -> String {
        let o = go(script, "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.error, None, "{script}");
        o.result.unwrap_or_default()
    }

    /// A negative value that rounds to zero under the picture prints without a minus sign.
    #[test]
    fn format_does_not_print_negative_zero() {
        assert_eq!(calc(r#"Format("9.9", -0.04)"#), "0.0");
        assert_eq!(calc(r#"Format("99", -0.2)"#), "00");
        assert_eq!(calc(r#"Format("9.9", -1.5)"#), "-1.5");
    }

    /// A calculated amount shows the number it is, not the binary noise past a double's 15
    /// significant digits: 279893.88 is stored as 279893.880000000004656…, which twelve fixed
    /// decimals printed as `279893.880000000005`. Small values keep their twelve decimals.
    #[test]
    fn calculated_numbers_print_at_most_fifteen_significant_digits() {
        assert_eq!(calc("1 * 279893.88"), "279893.88");
        assert_eq!(calc("1 * 291774.12"), "291774.12");
        assert_eq!(calc("279893.88 + 291774.12 + 304171.06 + 317107.44 + 273970.85"), "1466917.35");
        assert_eq!(calc("1000000 / 3"), "333333.333333333");
        assert_eq!(calc("1000 / 3"), "333.333333333333");
        assert_eq!(calc("1 / 3"), "0.333333333333");
        assert_eq!(calc("0.1 + 0.2"), "0.3");
    }

    /// Assigning one long value to many fields at once stops at the run's byte budget and is
    /// charged per copy, and a reset list names each field once.
    #[test]
    fn bulk_assignments_and_reset_lists_are_bounded() {
        let f = |i: usize| super::xfa_model::field("f", &format!("form1[0].page1[0].f[{i}]"), "", false);
        let root = XfaNode {
            name: "form1".into(),
            som: "form1[0]".into(),
            kind: Some(XfaKind::Subform),
            children: vec![XfaNode {
                name: "page1".into(),
                som: "form1[0].page1[0]".into(),
                kind: Some(XfaKind::Subform),
                children: (0..1300).map(f).collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let ev = XfaEvent { activity: "initialize".into(), target: "form1[0]".into(), ..Default::default() };
        let run = |script: &str| run_formcalc(script, &ev, &XfaDoc::default(), &root, Limits::default());
        let o = run("var s = \"x\"\nwhile (Len(s) < 65536) do s = Concat(s, s) endwhile\npage1.f = s");
        assert_eq!(o.error, None, "{o:?}");
        let kept: usize = o.effects.iter().map(|e| if let XfaEffect::SetValue { value, .. } = e { value.len() } else { 0 }).sum();
        assert!(kept <= MAX_PAYLOAD, "{kept} bytes of values kept");
        assert!(o.notes.iter().any(|n| n.contains("left out")), "{:?}", o.notes);
        // 1300 copies of a 1 MiB value are more work than a script may do.
        let o = run("var s = \"x\"\nwhile (Len(s) < 1048576) do s = Concat(s, s) endwhile\npage1.f = s");
        assert_eq!(o.error.as_deref(), Some("the script ran too long"), "{:?}", o.notes);
        let o = run("var r = \"a,\"\nwhile (Len(r) < 262144) do r = Concat(r, r) endwhile\n$host.resetData(r)\n$host.resetData(r)");
        assert_eq!(o.error, None, "{o:?}");
        let names: usize = o.effects.iter().map(|e| if let XfaEffect::ResetData(n) = e { n.len() } else { 0 }).sum();
        assert_eq!(names, 2);
    }

    /// FormCalc presence and access past the effect cap are left out of the snapshot too.
    #[test]
    fn formcalc_presence_and_access_past_the_effect_cap_are_left_out_of_the_snapshot_too() {
        let o = go(
            "for i = 1 upto 20000 do $host.beep() endfor\nqty.presence = \"hidden\"\nqty.access = \"readOnly\"\nConcat(qty.presence, \":\", qty.access)",
            "form1[0].page1[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.effects.len(), MAX_EFFECTS);
        let before = go("Concat(qty.presence, \":\", qty.access)", "form1[0].page1[0]", "click");
        assert_eq!(o.result, before.result);
    }

    /// FormCalc reads `formattedValue` as the field's picture shows it too, until the script
    /// sets the value.
    #[test]
    fn formcalc_formatted_value_reads_the_shown_value_until_the_script_sets_one() {
        let ev = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].d[0]".into(), ..Default::default() };
        let doc = XfaDoc::default();
        let run = |script: &str| run_formcalc(script, &ev, &doc, &super::xfa_model::dated_form(), Limits::default());
        let o = run("Concat($.formattedValue, \" \", $.rawValue)");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("20261020 2026-10-20"));
        let o = run("$.rawValue = \"2026-10-21\"\n$.formattedValue");
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("2026-10-21"));
    }

    /// FormCalc arithmetic, string conversion and comparisons follow FormCalc's own rules.
    #[test]
    fn arithmetic_strings_and_comparisons_follow_formcalc_rules() {
        assert_eq!(calc("1 + 2 * 3"), "7");
        assert_eq!(calc("(1 + 2) * 3"), "9");
        assert_eq!(calc("10 / 4"), "2.5");
        assert_eq!(calc("-3 + +4"), "1");
        assert_eq!(calc(r#""12" + 3"#), "15");
        assert_eq!(calc(r#""abc" + 3"#), "3");
        assert_eq!(calc(r#"Concat("a", "b", 1.50)"#), "ab1.5");
        assert_eq!(calc(r##""say ""hi""""##), "say \"hi\"");
        assert_eq!(calc("1 < 2 and 2 <= 2"), "1");
        assert_eq!(calc("1 == 1.0 & 3 <> 4"), "1");
        assert_eq!(calc(r#""a" lt "b" | 0"#), "1");
        assert_eq!(calc("not 0"), "1");
        assert_eq!(calc("!0 + !1"), "1");
        assert_eq!(calc("table.row[0]..amount"), "10");
        assert_eq!(calc(r#""abc" == "ABC""#), "0");
        // Logical operands are numbers: text that is not a number is false.
        assert_eq!(calc(r#"if ("abc") then 1 else 0 endif"#), "0");
        assert_eq!(calc(r#"if ("2") then 1 else 0 endif"#), "1");
        assert_eq!(calc("null + 1"), "1");
        assert_eq!(calc("null == null"), "1");
        assert_eq!(calc("1 == null"), "0");
        assert_eq!(calc("1 <> null"), "1");
        // Equality binds looser than the relational operators (XFA 3.3 p. 1061).
        assert_eq!(calc("1 < 2 == 3 < 4"), "1");
        assert_eq!(calc("3 > 2 == 2 > 1"), "1");
        assert_eq!(calc("3 gt 2 eq 2 gt 1"), "1");
        assert_eq!(calc("2 > 1 <> 1 > 2"), "1");
        assert_eq!(calc("2 gt 1 ne 1 ge 2"), "1");
        assert_eq!(calc("0 == 1 < 2"), "0");
        assert!(go("1 / 0", "form1[0].page1[0].total[0]", "calculate").error.is_some());
        // Comments and newlines inside brackets.
        assert_eq!(calc("; a comment\n// another\nSum(1,\n 2,\n 3)"), "6");
    }

    #[test]
    fn date_pictures_render_the_weekday_letters() {
        assert_eq!(calc(r#"Num2Date(45350, DateFmt(4))"#), "Thursday, February 29, 2024");
        assert_eq!(calc(r#"Num2Date(45350, "EEE, YYYY-MM-DD")"#), "Thu, 2024-02-29");
        assert_eq!(calc(r#"Num2Date(45350, "EEEE")"#), "Thursday");
        assert_eq!(calc(r#"Num2Date(45350, "E")"#), "5");
        assert_eq!(calc(r#"Num2Date(45351, "EEEE")"#), "Friday");
        assert_eq!(calc(r#"Num2Date(45352, "EEEE")"#), "Saturday");
        assert_eq!(calc(r#"Num2Date(45353, "EEEE")"#), "Sunday");
        assert_eq!(calc(r#"Num2Date(1, "EEEE")"#), "Monday");
        assert_eq!(calc(r#"Format("EEEE, YYYY-MM-DD", 45350)"#), "Thursday, 2024-02-29");
        // Other letters are still literal text.
        assert_eq!(calc(r#"Num2Date(45350, "YYYY-MM-DD x")"#), "2024-02-29 x");
    }

    /// Accepted day numbers past chrono's own date range (about year 262143) keep the dates the
    /// pre-chrono algorithm gave, on both sides of the epoch, through Num2Date and Format.
    #[test]
    fn date_numbers_beyond_chronos_range_keep_their_dates() {
        assert_eq!(calc(r#"Num2Date(99000000, "YYYY-MM-DD")"#), "272952-10-16");
        assert_eq!(calc(r#"Format("YYYY-MM-DD", 99000000)"#), "272952-10-16");
        assert_eq!(calc(r#"Num2Date(99999999, "YYYY-MM-DD")"#), "275690-09-11");
        assert_eq!(calc(r#"Num2Date(-99000000, "YYYY-MM-DD")"#), "-269153-03-16");
        assert_eq!(calc(r#"Num2Date(-99999999, "YYYY-MM-DD")"#), "-271891-04-20");
    }

    #[test]
    fn str_and_format_round_exact_ties_away_from_zero() {
        assert_eq!(calc("Str(2.5, 3, 0)"), "  3");
        assert_eq!(calc("Str(0.5, 3, 0)"), "  1");
        assert_eq!(calc("Str(-2.5, 4, 0)"), "  -3");
        assert_eq!(calc("Str(1.125, 6, 2)"), "  1.13");
        assert_eq!(calc(r#"Format("9", 2.5)"#), "3");
        assert_eq!(calc(r#"Format("9.99", 0.125)"#), "0.13");
        assert_eq!(calc(r#"Format("9.9", 0.25)"#), "0.3");
        assert_eq!(calc(r#"Format("9.9", -0.25)"#), "-0.3");
        assert_eq!(calc(r#"Format("9.99", 2.344)"#), "2.34");
    }

    /// A numeric built-in given null (`null`, an empty field) gives null, so a total on a blank
    /// form stays empty; Sum, Avg, Max and Min leave nulls out and give null when nothing is
    /// left, Count gives 0, and the operators still read null as 0 (XFA 3.3, the Returns of
    /// Abs, Ceil, Floor, Mod, Round and Sum).
    #[test]
    fn numeric_builtins_give_null_for_null_arguments() {
        // `total` is an empty numeric field, `table.row[*].amount` holds 10 and 5.
        for script in [
            "Abs(null)",
            "Abs(total)",
            "Ceil(total)",
            "Floor(null)",
            "Mod(null, 3)",
            "Mod(7, total)",
            "Mod(total, 0)",
            "Round(total)",
            "Round(total, 2)",
            "Round(total * total, 2)",
            "Sum(null)",
            "Sum(total, null)",
            "Avg(total)",
            "Max(null, total)",
            "Min(total)",
        ] {
            assert_eq!(calc(script), "", "{script}");
            assert_eq!(calc(&format!("{script} == null")), "1", "{script}");
        }
        assert_eq!(calc("Sum(total, 2, null, 3)"), "5");
        assert_eq!(calc("Sum(table.row[*].amount, total)"), "15");
        assert_eq!(calc("Max(total, -1)"), "-1");
        assert_eq!(calc("Count(total, null)"), "0");
        assert_eq!(calc("Round(2.345, null)"), "2");
        assert_eq!(calc("5 + null + 3"), "8");
        assert_eq!(calc("Abs(total) + 1"), "1");
    }

    #[test]
    fn string_builtins_distinguish_null_from_empty_text() {
        for script in [
            "At(total, \"x\")",
            "At(\"abc\", null)",
            "Concat(total, null)",
            "Left(null, 2)",
            "Left(\"abc\", total)",
            "Right(total, 2)",
            "Right(\"abc\", null)",
            "Len(total)",
            "Lower(null)",
            "Upper(total)",
            "Ltrim(total)",
            "Rtrim(null)",
            "Space(total)",
            "Str(total, 6, 2)",
            "Substr(null, 2, 1)",
            "Substr(\"abc\", total, 1)",
            "Substr(\"abc\", 2, null)",
            "Stuff(total, 2, 1, \"x\")",
            "Stuff(\"abc\", null, 1, \"x\")",
            "Stuff(\"abc\", 2, null, \"x\")",
            "Replace(total, \"b\", \"x\")",
            "Replace(\"abc\", null, \"x\")",
        ] {
            assert_eq!(calc(&format!("{script} == null")), "1", "{script}");
        }
        assert_eq!(calc(r#"Concat(null, "", total) == null"#), "0");
        assert_eq!(calc(r#"Concat("a", null, total, "b")"#), "ab");
        assert_eq!(calc(r#"Len("")"#), "0");
        assert_eq!(calc(r#"Left("", 1) == null"#), "0");
        assert_eq!(calc(r#"At("abc", "")"#), "1");
        assert_eq!(calc(r#"Stuff("abc", 2, 1, null)"#), "ac");
        assert_eq!(calc(r#"Replace("abc", "b", null)"#), "ac");
        assert_eq!(calc(r#"var n = 0 func Inc() do n = n + 1 1 endfunc Left(null, Inc()) n"#), "1");
    }

    #[test]
    fn round_keeps_huge_values_finite() {
        assert_eq!(calc("Round(1e300, 12) == 1e300"), "1");
        assert_eq!(calc("Round(1.2345, 2)"), "1.23");
    }

    #[test]
    fn built_in_functions_cover_the_common_set() {
        assert_numeric_and_logical_builtins();
        assert_string_builtins();
        assert_format_and_date_builtins();
        assert_financial_and_unit_builtins();
        assert_builtin_errors();
    }

    fn assert_numeric_and_logical_builtins() {
        assert_eq!(calc("Abs(-2.5)"), "2.5");
        assert_eq!(calc(r#"Decode("a%2Fb", "url")"#), "a/b");
        assert_eq!(calc(r#"Decode("a%+fb", "url")"#), "a%+fb");
        assert_eq!(calc("Ceil(2.1)"), "3");
        assert_eq!(calc("Floor(-2.1)"), "-3");
        assert_eq!(calc("Mod(7, 3)"), "1");
        assert_eq!(calc("Round(2.345, 2)"), "2.35");
        assert_eq!(calc("Sum(1, 2, 3)"), "6");
        assert_eq!(calc("Avg(1, 2, 3, null)"), "2");
        assert_eq!(calc("Count(1, null, 3)"), "2");
        assert_eq!(calc("Max(1, 9, 3)"), "9");
        assert_eq!(calc("Min(4, 2, 3)"), "2");
        assert_eq!(calc(r#"Choose(2, "a", "b", "c")"#), "b");
        assert_eq!(calc(r#"Oneof(3, 1, 2, 3)"#), "1");
        assert_eq!(calc(r#"Within(5, 1, 10)"#), "1");
        assert_eq!(calc(r#"HasValue("")"#), "0");
        assert_eq!(calc(r#"HasValue("x")"#), "1");
    }

    fn assert_string_builtins() {
        assert_eq!(calc(r#"At("abcd", "c")"#), "3");
        assert_eq!(calc(r#"Left("hello", 2)"#), "he");
        assert_eq!(calc(r#"Right("hello", 2)"#), "lo");
        assert_eq!(calc(r#"Len("héllo")"#), "5");
        assert_eq!(calc(r#"Lower("ABC")"#), "abc");
        assert_eq!(calc(r#"Upper("abc")"#), "ABC");
        assert_eq!(calc(r#"Ltrim("  a ")"#), "a ");
        assert_eq!(calc(r#"Rtrim("  a ")"#), "  a");
        assert_eq!(calc(r#"Space(3)"#), "   ");
        assert_eq!(calc(r#"Str(3.14159, 6, 2)"#), "  3.14");
        assert_eq!(calc(r#"Substr("abcdef", 2, 3)"#), "bcd");
        assert_eq!(calc(r#"Stuff("abcdef", 2, 3, "XY")"#), "aXYef");
        assert_eq!(calc(r#"Replace("a-b-c", "-", "+")"#), "a+b+c");
        assert_eq!(calc(r#"WordNum(42)"#), "Forty-two");
        assert_eq!(calc(r#"WordNum(1.999, 2)"#), "Two Dollars And Zero Cents");
        assert_eq!(calc(r#"WordNum(1.01, 2)"#), "One Dollar And One Cent");
        assert_eq!(calc(r#"Encode("a b&c", "url")"#), "a%20b%26c");
        assert_eq!(calc(r#"Decode("a%20b", "url")"#), "a b");
    }

    fn assert_format_and_date_builtins() {
        assert_eq!(calc(r#"Format("zzz,zz9.99", 1234.5)"#), "1,234.50");
        assert_eq!(calc(r#"Format("$z,zz9.99", -5)"#), "-$5.00");
        assert_eq!(calc(r#"Format("MM/DD/YYYY", "2024-02-29")"#), "02/29/2024");
        assert_eq!(calc(r#"Parse("zzz,zz9.99", "1,234.50")"#), "1234.5");
        assert_eq!(calc(r#"Parse("MMM D, YYYY", "Mar 15, 1996")"#), "1996-03-15");
        assert_eq!(calc(r#"Date2Num("1900-01-01")"#), "1");
        assert_eq!(calc(r#"Date2Num("2024-02-29")"#), "45350");
        assert_eq!(calc(r#"Date2Num("29/02/2024", "DD/MM/YYYY")"#), "45350");
        assert_eq!(calc(r#"Num2Date(45350, "YYYY-MM-DD")"#), "2024-02-29");
        assert_eq!(calc(r#"Num2Date(Date2Num("2024-02-29") + 1, "MMMM D, YYYY")"#), "March 1, 2024");
        assert_eq!(calc(r#"Time2Num("01:00:00")"#), "3600000");
        assert_eq!(calc(r#"IsoTime2Num("12:30:45Z")"#), "45045000");
        assert_eq!(calc(r#"IsoTime2Num("12:30:45.250")"#), "45045250");
        assert_eq!(calc(r#"IsoTime2Num("T12:30:45")"#), "45045000");
        assert_eq!(calc(r#"Num2Time(3661000)"#), "01:01:01");
    }

    #[test]
    fn date_and_time_builtins_keep_null_distinct_from_omitted_arguments() {
        for script in [
            "Date2Num(total)",
            "IsoDate2Num(null)",
            "Num2Date(total)",
            "Time2Num(null)",
            "IsoTime2Num(total)",
            "Num2Time(null)",
            "Num2GMTime(total)",
            "Date2Num(\"2024-02-29\", null)",
            "Date2Num(\"2024-02-29\", \"YYYY-MM-DD\", total)",
            "Num2Date(1, null)",
            "Num2Date(1, \"YYYY-MM-DD\", null)",
            "Time2Num(\"01:00:00\", null)",
            "Time2Num(\"01:00:00\", \"HH:MM:SS\", total)",
            "Num2Time(1000, null)",
            "Num2Time(1000, \"HH:MM:SS\", null)",
            "Num2GMTime(1000, null)",
            "Num2GMTime(1000, \"HH:MM:SS\", total)",
            "LocalDateFmt(null)",
            "LocalDateFmt(1, total)",
            "TimeFmt(total)",
            "TimeFmt(1, null)",
            "LocalTimeFmt(null)",
            "LocalTimeFmt(1, total)",
        ] {
            assert_eq!(calc(&format!("{script} == null")), "1", "{script}");
        }
        assert_eq!(calc(r#"Date2Num("") == null"#), "0");
        assert_eq!(calc(r#"IsoDate2Num("bad date")"#), "0");
        assert_eq!(calc("DateFmt(null) == DateFmt()"), "1");
        assert_eq!(calc("LocalDateFmt() == null"), "0");
        assert_eq!(calc("TimeFmt() == null"), "0");
        assert_eq!(calc("LocalTimeFmt() == null"), "0");
        assert_eq!(calc("Num2Time(0)"), "00:00:00");
        assert_eq!(calc("var n = 0 func Inc() do n = n + 1 \"YYYY-MM-DD\" endfunc Date2Num(null, Inc(), Inc()) n"), "2");
    }

    fn assert_financial_and_unit_builtins() {
        assert_eq!(calc("Round(Pmt(10000, 0.01, 12), 2)"), "888.49");
        assert_eq!(calc("Round(FV(100, 0.01, 12), 2)"), "1268.25");
        assert_eq!(calc("Round(PV(100, 0.01, 12), 2)"), "1125.51");
        assert_eq!(calc(r#"UnitValue("2in", "mm")"#), "50.8");
        assert_eq!(calc(r#"UnitType("2.5cm")"#), "cm");
        assert_eq!(calc(r#"UnitValue("72points", "in")"#), "1");
        assert_eq!(calc(r#"UnitValue("25.4millimeters", "inches")"#), "1");
        assert_eq!(calc(r#"UnitValue("1in", "points")"#), "72");
    }

    #[test]
    fn financial_builtins_preserve_null_inputs_and_cash_flow_positions() {
        // Every financial function has mandatory numeric arguments.
        for (name, args) in [
            ("FV", &["100", "0.01", "12"][..]),
            ("PV", &["100", "0.01", "12"][..]),
            ("Pmt", &["10000", "0.01", "12"][..]),
            ("Rate", &["200", "100", "12"][..]),
            ("Term", &["100", "0.01", "2000"][..]),
            ("CTerm", &["0.01", "200", "100"][..]),
            ("Apr", &["10000", "900", "12"][..]),
            ("IPmt", &["10000", "0.12", "900", "1", "2"][..]),
            ("PPmt", &["10000", "0.12", "900", "1", "2"][..]),
            ("NPV", &["0.1", "100", "50"][..]),
        ] {
            for index in 0..args.len() {
                let mut missing = args.to_vec();
                missing[index] = if index % 2 == 0 { "null" } else { "total" };
                let script = format!("{name}({}) == null", missing.join(", "));
                assert_eq!(calc(&script), "1", "{script}");
            }
        }
        assert_eq!(calc("NPV(0.1, table.row[0].amount, null, table.row[1].amount) == null"), "1");
        assert_eq!(calc("table.row[1].amount = null\nNPV(0.1, table.row[*].amount) == null"), "1");
        assert_eq!(calc(r#"NPV(0.1, xfa.resolveNodes("$form..missing[*]")) == null"#), "1");
        // Zero is a real cash flow and takes up its own period.
        assert_eq!(calc("Round(NPV(0.1, 100, 0, 100), 2)"), "166.04");
        assert_eq!(calc("FV(100, 0, 12)"), "1200");
        assert_eq!(calc("var n = 0 func Inc() do n = n + 1 1 endfunc Pmt(null, Inc(), Inc()) n"), "2");
        assert_eq!(calc("var n = 0 func Inc() do n = n + 1 1 endfunc NPV(null, Inc(), Inc()) n"), "2");
    }

    /// `Encode` for html and xml escapes the markup characters and writes every character past
    /// ASCII as a numeric character reference (XFA 3.3 p. 1124).
    #[test]
    fn encode_writes_non_ascii_as_numeric_references() {
        for kind in ["html", "xml"] {
            assert_eq!(calc(&format!(r#"Encode("ÁÂÃÄÅÆ", "{kind}")"#)), "&#xc1;&#xc2;&#xc3;&#xc4;&#xc5;&#xc6;", "{kind}");
            assert_eq!(
                calc(&format!(r#"Encode("Åse <Ødegård> & ""€😀""", "{kind}")"#)),
                "&#xc5;se &lt;&#xd8;deg&#xe5;rd&gt; &amp; &quot;&#x20ac;&#x1f600;&quot;",
                "{kind}"
            );
            assert_eq!(calc(&format!(r#"Decode(Encode("Åse & €😀", "{kind}"), "{kind}")"#)), "Åse & €😀", "{kind}");
        }
        assert_eq!(calc(r#"Encode("plain text", "xml")"#), "plain text");
    }

    /// The unit functions know millipoints (1/72000 inch), and an invalid unit is inches, as
    /// the spec says (XFA 3.3 pp. 1148-1149).
    #[test]
    fn unit_functions_know_millipoints_and_read_invalid_units_as_inches() {
        assert_eq!(calc(r#"UnitType("72000mp")"#), "mp");
        assert_eq!(calc(r#"UnitType("5 millipoints")"#), "mp");
        assert_eq!(calc(r#"UnitValue("72000mp", "in")"#), "1");
        assert_eq!(calc(r#"UnitValue("1in", "mp")"#), "72000");
        assert_eq!(calc(r#"UnitValue("1pt", "millipoints")"#), "1000");
        assert_eq!(calc(r#"UnitValue("7200millipoint", "cm")"#), "0.254");
        // The spec's own examples of invalid units.
        assert_eq!(calc(r#"UnitType("kilometers")"#), "in");
        assert_eq!(calc(r#"UnitType("2.zero cm")"#), "in");
        assert_eq!(calc(r#"UnitValue("5.08cm", "kilograms")"#), "2");
        assert_eq!(calc(r#"UnitValue("6", "pt")"#), "432");
    }

    #[test]
    fn uuid_has_fresh_values_and_supports_both_formats() {
        let mut seen = std::collections::BTreeSet::new();
        for script in ["Uuid()", "Uuid(0)", "Uuid(1)"] {
            for _ in 0..4 {
                let id = calc(script);
                if script == "Uuid(1)" {
                    assert_eq!(id.split('-').map(str::len).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
                } else {
                    assert_eq!(id.len(), 32);
                }
                let compact = id.replace('-', "");
                assert_eq!(compact.len(), 32);
                assert!(compact.bytes().all(|b| b.is_ascii_hexdigit()));
                assert_eq!(&compact[12..13], "4");
                assert!(matches!(compact.as_bytes()[16], b'8' | b'9' | b'a' | b'b'));
                assert!(seen.insert(compact), "Uuid repeated across separate scripts");
            }
        }
    }

    fn assert_builtin_errors() {
        assert!(go(r#"Get("http://example.com")"#, "form1[0].page1[0].total[0]", "calculate").error.unwrap().contains("network"));
        assert!(go("Nope(1)", "form1[0].page1[0].total[0]", "calculate").error.unwrap().contains("unknown function"));
    }

    /// `WordNum` writes the examples of the FormCalc specification and reference: the word after a
    /// hyphen in lower case, `Dollars` for format 1 and the cents in words for format 2.
    #[test]
    fn word_num_writes_dollars_and_cents_in_words() {
        assert_eq!(calc(r#"WordNum(123.54)"#), "One Hundred Twenty-three");
        assert_eq!(calc(r#"WordNum(1011.54, 1)"#), "One Thousand Eleven Dollars");
        assert_eq!(calc(r#"WordNum(73.54, 2)"#), "Seventy-three Dollars And Fifty-four Cents");
        assert_eq!(calc(r#"WordNum(1154.67, 2)"#), "One Thousand One Hundred Fifty-four Dollars And Sixty-seven Cents");
        assert_eq!(calc(r#"WordNum(43, 2)"#), "Forty-three Dollars And Zero Cents");
    }

    /// `IPmt` and `PPmt` take the annual rate and accrue interest monthly; a payment below the
    /// monthly interest answers 0 (the examples in the FormCalc specification and reference).
    #[test]
    fn ipmt_and_ppmt_read_an_annual_rate() {
        let near = |script: &str, want: f64| {
            let got = calc(script).parse::<f64>().unwrap_or(f64::NAN);
            assert!((got - want).abs() < 1e-6, "{script} gave {got}, want {want}");
        };
        near("IPmt(30000, 0.085, 295.50, 7, 3)", 624.8839283142);
        near("PPmt(30000, 0.085, 295.50, 7, 3)", 261.6160716858);
        near("IPmt(160000, 0.0475, 980, 24, 12)", 7103.80833569485);
        near("PPmt(160000, 0.0475, 980, 24, 12)", 4656.19166430515);
        assert_eq!(calc("IPmt(15000, 0.065, 65.50, 15, 1)"), "0");
        assert_eq!(calc("PPmt(15000, 0.065, 65.50, 15, 1)"), "0");
        // A payment equal to the monthly interest pays interest only, though `pv * r` rounds up.
        near("IPmt(35, 0.12, 0.35, 1, 12)", 4.2);
        assert_eq!(calc("PPmt(35, 0.12, 0.35, 1, 12)"), "0");
        // A cent short of the interest still answers 0.
        assert_eq!(calc("IPmt(35, 0.12, 0.34, 1, 12)"), "0");
        // The margin forgives rounding, not a real shortfall: 0.03125 short of 62,500,000,000.
        assert_eq!(calc("IPmt(1000000000000, 0.75, 62499999999.96875, 1, 1)"), "0");
        assert_eq!(calc("PPmt(1000000000000, 0.75, 62499999999.96875, 1, 1)"), "0");
        // An interest of 1e308 is finite, and so is its margin: a payment of 1 still answers 0.
        assert_eq!(calc("IPmt(1e308, 12, 1, 1, 1)"), "0");
        assert_eq!(calc("PPmt(1e308, 12, 1, 1, 1)"), "0");
    }

    #[test]
    fn format_nine_pads_the_integer_part() {
        assert_eq!(calc(r#"Format("99999", 42)"#), "00042");
        assert_eq!(calc(r#"Format("9999", 5)"#), "0005");
        assert_eq!(calc(r#"Format("999.99", 4.5)"#), "004.50");
        assert_eq!(calc(r#"Format("zzz9", 42)"#), "42");
        assert_eq!(calc(r#"Format("99", 12345)"#), "12345");
    }

    /// IsoDate2Num reads the shorter ISO 8601 forms the XFA spec lists (`YYYY[MM[DD]]` and
    /// `YYYY[-MM[-DD]]`): a month or day left out is the first. The spec's example gives 1 for
    /// `1900` and `1900-01`, the same as for `1900-01-01`.
    #[test]
    fn isodate2num_reads_a_year_alone_or_a_year_and_month() {
        for text in ["1900", "1900-01", "190001", "1900-01-01", "19000101"] {
            assert_eq!(calc(&format!(r#"IsoDate2Num("{text}")"#)), "1", "{text}");
        }
        assert_eq!(calc(r#"IsoDate2Num("1996")"#), calc(r#"IsoDate2Num("1996-01-01")"#));
        assert_eq!(calc(r#"IsoDate2Num("1996-03")"#), calc(r#"IsoDate2Num("1996-03-01")"#));
        assert_eq!(calc(r#"IsoDate2Num("199603")"#), calc(r#"IsoDate2Num("1996-03-01")"#));
        assert_eq!(calc(r#"IsoDate2Num("1996-03T10:00:00")"#), calc(r#"IsoDate2Num("1996-03-01")"#));
        // Still not dates: a month past 12, too few digits, a mixed form.
        for text in ["1900-13", "190", "1996-0301", "1996-3"] {
            assert_eq!(calc(&format!(r#"IsoDate2Num("{text}")"#)), "0", "{text}");
        }
        // A short date with a time reads as its date, whichever ISO time form follows the T.
        for text in ["1996-03T20", "1996-03T2020", "1996-03T20:20:20", "1996-03T20:20:20.5Z", "199603T202020+0100", "1996-03T20:20-05:00"] {
            assert_eq!(calc(&format!(r#"IsoDate2Num("{text}")"#)), calc(r#"IsoDate2Num("1996-03-01")"#), "{text}");
        }
        assert_eq!(calc(r#"IsoDate2Num("19960315T20:20:20")"#), calc(r#"IsoDate2Num("1996-03-15")"#));
        // A short date followed by a T and no valid time is not a date.
        for text in ["1996-03T", "1996-03Tnoon", "1996-03Txyz", "1900T", "1996-03T25:00", "1996-03T20:20:20Zjunk"] {
            assert_eq!(calc(&format!(r#"IsoDate2Num("{text}")"#)), "0", "{text}");
        }
    }

    #[test]
    fn date2num_rejects_days_past_the_end_of_the_month() {
        // A month name is read from the text's next few characters only, whatever follows.
        let serial = calc(r#"Date2Num("2024-09-01")"#);
        assert_eq!(calc(r#"Date2Num("September 1, 2024, and a note that runs on", "MMMM D, YYYY")"#), serial);
        assert_eq!(calc(r#"Date2Num("Sep 1, 2024", "MMM D, YYYY")"#), serial);
        assert_eq!(calc(r#"Date2Num("2023-02-30")"#), "0");
        assert_eq!(calc(r#"Date2Num("31/04/2024", "DD/MM/YYYY")"#), "0");
        assert_eq!(calc(r#"Date2Num("2023-02-29")"#), "0");
        assert_eq!(calc(r#"Date2Num("1900-02-29")"#), "0");
        assert_eq!(calc(r#"Parse("YYYY-MM-DD", "2023-02-30") == null"#), "1");
        // Valid month ends still work.
        assert_eq!(calc(r#"Date2Num("2024-02-29")"#), "45350");
        assert_eq!(calc(r#"Date2Num("2000-02-29") <> 0"#), "1");
        assert_eq!(calc(r#"Date2Num("2024-04-30") <> 0"#), "1");
        assert_eq!(calc(r#"Date2Num("2024-12-31") <> 0"#), "1");
    }

    /// A `YY` year in a date picture splits its century at 30, the XFA picture clause default:
    /// `00` to `29` are 2000 to 2029 and `30` to `99` are 1930 to 1999.
    #[test]
    fn a_two_digit_year_splits_its_century_at_30() {
        for (text, iso) in [("12/31/29", "2029-12-31"), ("01/01/30", "1930-01-01"), ("12/31/49", "1949-12-31"), ("01/01/50", "1950-01-01")] {
            assert_eq!(calc(&format!(r#"Num2Date(Date2Num("{text}", "MM/DD/YY"), "YYYY-MM-DD")"#)), iso, "{text}");
            assert_eq!(calc(&format!(r#"Parse("MM/DD/YY", "{text}")"#)), iso, "{text}");
        }
    }

    #[test]
    fn control_flow_variables_and_functions_work() {
        assert_eq!(calc("var x = 3\nif (x > 2) then 10 elseif (x > 1) then 20 else 30 endif"), "10");
        // An assignment is an expression: its value is the script's result.
        assert_eq!(calc("qty = 7"), "7");
        assert_eq!(calc("var y = 8"), "8");
        assert_eq!(calc("var x = 1\nif (x > 2) then 10 elseif (x > 0) then 20 else 30 endif"), "20");
        assert_eq!(calc("var i = 0\nvar s = 0\nwhile (i < 5) do\n i = i + 1\n if (i == 3) then continue endif\n s = s + i\nendwhile\ns"), "12");
        assert_eq!(calc("var s = 0\nfor i = 1 upto 10 step 3 do s = s + i endfor\ns"), "22");
        assert_eq!(calc("var s = 0\nfor i = 5 downto 1 do\n if (i == 2) then break endif\n s = s + i\nendfor\ns"), "12");
        assert_eq!(
            calc(
                r#"var s = ""
foreach w in ("a", "b", "c") do s = Concat(s, w) endfor
s"#
            ),
            "abc"
        );
        assert_eq!(calc("func sq(n) do n * n endfunc\nsq(4) + sq(3)"), "25");
        assert_eq!(calc("func Sq(n) do n * n endfunc\nSQ(4)"), "16");
        // `exit` inside a function ends the whole script.
        let o = go("func f() do exit endfunc\nf()\n$host.messageBox(\"still ran\")\n5", "form1[0].page1[0].go[0]", "click");
        assert_eq!(o.error, None);
        assert!(o.effects.is_empty(), "{:?}", o.effects);
        // Rows can be walked as objects.
        assert_eq!(calc("var s = 0\nforeach r in (table.row[*]) do s = s + r.amount endfor\ns"), "15");
        // A long sum is not deep nesting.
        let long = format!("1{}", " + 1".repeat(500));
        let ev = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
        let o = run_formcalc(&long, &ev, &XfaDoc::default(), &form(), Limits { loop_iterations: 1000, recursion: 64 });
        assert_eq!(o.result.as_deref(), Some("501"), "{o:?}");
        // Null is an empty result with no truth value, as in JavaScript.
        let o = go("if (0) then 5 endif", "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.result.as_deref(), Some(""));
        assert_eq!(o.result_bool, None);
        assert_eq!(calc("func f(n) do if (n < 2) then return 1 endif\n return n * f(n - 1) endfunc\nf(5)"), "120");
        assert_eq!(calc("IF (1) THEN 5 ENDIF"), "5");
        let o = go(r#"throw "stop here""#, "form1[0].page1[0].total[0]", "calculate");
        assert_eq!(o.error.as_deref(), Some("stop here"));
        let o = go("if (1) then 1", "form1[0].page1[0].total[0]", "calculate");
        assert!(o.error.unwrap().contains("endif"));
    }

    /// FormCalc resolves form objects, assigns to them and records the effects.
    #[test]
    fn form_objects_resolve_assign_and_record_effects() {
        assert_formcalc_reads_fields_and_rows();
        assert_formcalc_reads_runtime_properties();
        assert_formcalc_records_primary_effects();
        assert_formcalc_updates_instances_and_records_requests();
    }

    fn assert_formcalc_reads_fields_and_rows() {
        // Fields deref to their values; `$` is the current field.
        assert_eq!(calc("qty * price"), "10");
        assert_eq!(calc("$.name"), "total");
        assert_eq!(calc("$form.form1.page1.qty + 1"), "5");
        assert_eq!(calc("xfa.form.form1.page1.qty"), "4");
        assert_eq!(calc("$record.page1.qty"), "4");
        assert_eq!(calc("Sum(table.row[*].amount)"), "15");
        assert_eq!(calc("Count(table.row[*])"), "2");
        assert_eq!(calc("Count(table.row[*].what)"), "1");
        // Lists hold each object once, however they were reached.
        assert_eq!(calc("Count((table.row[*].parent..row).parent..row)"), "2");
        assert_eq!(calc("Count(xfa.resolveNodes(\"table.row[*].parent.row[*].parent.row[*]\"))"), "2");
        // Bare names in a row see every sibling row, and `[-1]`/`[+1]` are relative to the row
        // the script runs in.
        let in_row = |s: &str| {
            let o = go(s, "form1[0].page1[0].table[0].row[1].amount[0]", "calculate");
            assert_eq!(o.error, None, "{s}");
            o.result.unwrap_or_default()
        };
        assert_eq!(in_row("Count(row[*])"), "2");
        assert_eq!(in_row("Sum(row[*].amount)"), "15");
        assert_eq!(in_row("row[1].amount"), "5");
        assert_eq!(in_row("row[-1].amount"), "10");
        let past = go("row[+1].amount", "form1[0].page1[0].table[0].row[1].amount[0]", "calculate");
        assert!(past.error.unwrap().contains("no object"));
        assert_eq!(in_row("Exists(row[-5])"), "0");
        let o = go("row[+1].amount", "form1[0].page1[0].table[0].row[0].amount[0]", "calculate");
        assert_eq!(o.result.as_deref(), Some("5"));
        assert_eq!(calc("table.row[1].amount"), "5");
        assert_eq!(calc("table.row.amount"), "10");
        assert_eq!(calc("Exists($form..amount[1])"), "0");
        assert_eq!(calc("table._row.count"), "2");
        assert_eq!(calc("Exists(qty) & not Exists(nothing)"), "1");
        assert_eq!(calc("HasValue(total)"), "0");
    }

    fn assert_formcalc_reads_runtime_properties() {
        assert_eq!(calc("$host.numPages"), "3");
        assert_eq!(calc("$layout.pageCount()"), "3");
        assert_eq!(calc("$event.name"), "calculate");
        assert_eq!(calc("xfa.resolveNode(\"page1.price\").rawValue"), "2.5");
        assert_eq!(calc("$.border.fill.color.value"), "");
        assert!(go("nothing + 1", "form1[0].page1[0].total[0]", "calculate").error.unwrap().contains("unknown name"));
    }

    fn assert_formcalc_records_primary_effects() {
        // Assignment to a field (by name and by path), a property and a variable.
        let o = go(
            r#"page1.qty = 6
xfa.form.form1.page1.qty = 7
details.presence = "visible"
price.access = "readOnly"
$.border.fill.color.value = "255,0,0"
$host.messageBox(Concat("Total ", qty * price))
$host.setFocus("qty")
table._row.addInstance(1)
table._row.count"#,
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("3"));
        assert_eq!(
            o.effects,
            vec![
                XfaEffect::SetValue { som: "form1[0].page1[0].qty[0]".into(), value: "7".into() },
                XfaEffect::SetPresence { som: "form1[0].page1[0].details[0]".into(), presence: "visible".into() },
                XfaEffect::SetAccess { som: "form1[0].page1[0].price[0]".into(), access: "readOnly".into() },
                XfaEffect::MessageBox(Message::plain("Total 17.5")),
                XfaEffect::SetFocus("form1[0].page1[0].qty[0]".into()),
                XfaEffect::AddInstance { som: "form1[0].page1[0].table[0].row[2]".into() },
            ]
        );
    }

    fn assert_formcalc_updates_instances_and_records_requests() {
        let o = go(
            "table._row.removeInstance(0)\ntable._row.setInstances(1)\ntable._row.count = 0\ntable._row.count",
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("1"));
        // Validate scripts give a truth value; a value the script sets wins over the result.
        let o = go("$ == null or $ <= 100", "form1[0].page1[0].qty[0]", "validate");
        assert_eq!(o.result_bool, Some(true));
        let o = go("$ > 100", "form1[0].page1[0].qty[0]", "validate");
        assert_eq!(o.result_bool, Some(false));
        // Reset, print and URLs are recorded as requests, not performed.
        let o = go(
            r#"$host.resetData("qty, price")
$host.print()
$host.gotoURL("https://example.org")"#,
            "form1[0].page1[0].go[0]",
            "click",
        );
        assert_eq!(
            o.effects,
            vec![XfaEffect::ResetData(vec!["qty".into(), "price".into()]), XfaEffect::Print, XfaEffect::LaunchUrl("https://example.org".into()),]
        );
    }

    #[test]
    fn formcalc_values_results_and_errors_stay_bounded() {
        let total = "form1[0].page1[0].total[0]";
        let fast = Limits { loop_iterations: 10_000, recursion: 32 };
        let ev = XfaEvent { activity: "calculate".into(), target: total.into(), ..Default::default() };
        let doc = XfaDoc::default();
        let run = |s: &str| run_formcalc(s, &ev, &doc, &form(), fast);
        // A long value is cut where it is stored, so it reads back as saved.
        let o = run("details.note = Space(100000)\nLen(details.note)");
        assert_eq!(o.error, None);
        assert_eq!(o.result.as_deref(), Some("65536"));
        // A calculate's result is cut as values are, with a note.
        let o = run("Space(100000)");
        assert_eq!(o.result.map(|r| r.chars().count()), Some(65_536));
        assert!(o.notes.iter().any(|n| n.contains("result")), "{:?}", o.notes);
        // A thrown value is the error message: cut like one.
        let e = run("throw Space(100000)").error.unwrap();
        assert!(e.chars().count() <= 4_097, "{}", e.len());
        // Copying and comparing long strings costs steps, so it ends without a clock (wasm).
        let e = run("var s = Space(1000000)\nfor i = 1 upto 3000 do s endfor").error;
        assert!(e.is_some_and(|e| e.contains("too long")));
        let e = run("var s = Space(1000000)\nfor i = 1 upto 3000 do s == \"x\" endfor").error;
        assert!(e.is_some_and(|e| e.contains("too long")));
        // Each period IPmt and PPmt walk costs a step (at a tiny rate, a payment one above the
        // monthly interest of 1000 repays about 1 a month, so the walk takes all 10,000 periods).
        let e = run("for i = 1 upto 600 do IPmt(1e9, 0.000012, 1001, 1, 10000) endfor").error;
        assert!(e.is_some_and(|e| e.contains("too long")));
        // Exists answers no for a name that isn't there, but a limit inside it still stops the script.
        assert_eq!(run("Exists(nothing.here)").result.as_deref(), Some("0"));
        assert_eq!(run("Exists(qty)").result.as_deref(), Some("1"));
        assert!(run("func f(n) do Exists(f(n + 1)) endfunc\nf(1)").error.unwrap().contains("nested"));
        // An elseif condition's chain counts from zero, not from the last statement of the arm before.
        let script = format!("if 0 then\nvar x = 1{}\nelseif 1{} then\n2\nendif", "+1".repeat(900), "+1".repeat(200));
        assert_eq!(run(&script).result.as_deref(), Some("2"));
    }

    /// Hostile FormCalc scripts end with an error and bounded output.
    #[test]
    fn hostile_formcalc_scripts_end_with_an_error_and_bounded_output() {
        assert_hostile_control_flow_is_bounded();
        assert_hostile_numeric_inputs_are_safe();
        assert_hostile_outputs_are_bounded();
        assert_hostile_nesting_is_bounded();
        assert_hostile_deadlines_and_parse_errors();
        assert_hostile_instance_growth_is_bounded();
        assert_hostile_message_count_is_bounded();
        assert_hostile_small_stack_is_safe();
    }

    fn assert_hostile_control_flow_is_bounded() {
        assert!(run_hostile_formcalc("while (1) do endwhile").error.unwrap().contains("looped"));
        assert!(run_hostile_formcalc("for i = 1 upto 1000000 do endfor").error.unwrap().contains("looped"));
        assert!(run_hostile_formcalc("func f(n) do f(n + 1) endfunc\nf(1)").error.unwrap().contains("nested"));
        assert!(run_hostile_formcalc(&format!("{}1{}", "(".repeat(500), ")".repeat(500))).error.is_some());
        // A 120k-term chain is refused at parse time (its tree would be as deep as it is long).
        assert!(run_hostile_formcalc(&format!("1{}", "+1".repeat(120_000))).error.unwrap().contains("too long"));
        assert!(run_hostile_formcalc(&format!("$form{}", ".a".repeat(120_000))).error.unwrap().contains("too long"));
        assert!(run_hostile_formcalc("nothing.x = 1").error.unwrap().contains("unknown name"));
        assert!(run_hostile_formcalc("$form.nothing = 1").error.unwrap().contains("no nothing"));
        // Values go into fields only: a subform or the form itself is refused, nothing is recorded.
        let o = run_hostile_formcalc("details = \"junk\"");
        assert!(o.error.unwrap().contains("not a field"));
        assert!(o.effects.is_empty());
        assert!(run_hostile_formcalc("$form = \"junk\"").error.unwrap().contains("not a field"));
    }

    fn assert_hostile_numeric_inputs_are_safe() {
        // Hostile numbers into the string functions.
        assert_eq!(run_hostile_formcalc(r#"Stuff("abc", 2, 1e300, "X")"#).result.as_deref(), Some("aX"));
        assert_eq!(run_hostile_formcalc(r#"Stuff("abc", -1e300, 1, "X")"#).result.as_deref(), Some("Xbc"));
        assert_eq!(run_hostile_formcalc(r#"Substr("abc", 1e300, 1e300)"#).result.as_deref(), Some(""));
        assert_eq!(run_hostile_formcalc(r#"Left("abc", -1e300)"#).result.as_deref(), Some(""));
        assert!(run_hostile_formcalc(r#"Str(1e300, 1e300, 1e300)"#).error.is_none());
        assert!(run_hostile_formcalc(r#"Round(1e300, 1e300)"#).error.is_none());
        assert!(run_hostile_formcalc(r#"Choose(1e300, 1)"#).error.is_none());
    }

    fn assert_hostile_outputs_are_bounded() {
        // Strings can't grow past the cap through any function, and messages and values are clipped.
        assert!(
            run_hostile_formcalc("var s = Space(1000000)\nfor i = 1 upto 10 do s = Encode(Replace(s, \" \", \"&\"), \"html\") endfor\nLen(s)")
                .error
                .unwrap()
                .contains("too long")
        );
        assert!(run_hostile_formcalc("Upper(Concat(Space(600000), Space(600000)))").error.unwrap().contains("too long"));
        let o = run_hostile_formcalc("$host.messageBox(Space(100000))");
        assert!(matches!(o.effects.as_slice(), [XfaEffect::MessageBox(m)] if m.text.chars().count() <= 4100), "{:?}", o.effects.len());
        let o = run_hostile_formcalc("qty = Space(100000)");
        assert!(matches!(o.effects.as_slice(), [XfaEffect::SetValue { value, .. }] if value.chars().count() == 65_536), "{:?}", o.effects.len());
        assert!(o.notes.iter().any(|n| n.contains("cut")), "{:?}", o.notes);
    }

    fn assert_hostile_nesting_is_bounded() {
        // A comment of dashes is not deep nesting.
        assert_eq!(run_hostile_formcalc(&format!("; {}\n1 + 1", "-".repeat(70))).result.as_deref(), Some("2"));
        // Parentheses don't reset the chain count: a tree is never deeper than the cap.
        let mut nested = "1+1+1+1+1+1+1+1+1+1".to_string();
        for _ in 0..30 {
            nested = format!("({nested}{})", "+1".repeat(40));
        }
        assert!(run_hostile_formcalc(&nested).error.unwrap().contains("too long"));
        assert_eq!(run_hostile_formcalc("(1+2)*(3+4) + (5+6)").result.as_deref(), Some("32"));
        // Nested statements inside recursion count against the depth limit.
        let deep = format!("func f(n) do\n{}return f(n - 1)\n{}endfunc\nf(1000)", "if (n > 0) then\n".repeat(20), "endif\n".repeat(20));
        assert!(run_hostile_formcalc(&deep).error.unwrap().contains("nested"));
    }

    fn assert_hostile_deadlines_and_parse_errors() {
        let total = "form1[0].page1[0].total[0]";
        let ev = XfaEvent { activity: "calculate".into(), target: total.into(), ..Default::default() };
        let doc = XfaDoc::default();
        // A deadline already passed stops the script at its first look at the clock.
        let o = crate::formcalc::run_formcalc_at(
            "for i = 1 upto 100000 do Eval(\"1\") endfor",
            &ev,
            &doc,
            std::sync::Arc::new(form()),
            false,
            Limits { loop_iterations: u64::MAX, recursion: 32 },
            Some(std::time::Duration::ZERO),
        );
        assert!(o.abandoned && o.error.as_deref().is_some_and(|e| e.contains("ran longer")), "{o:?}");
        // Stopped by its clock, a script keeps none of its changes, as when the caller stops
        // waiting first: the outcome is the same whichever side notices. A loop adding rows
        // until the clock stops it kept up to 1000 new rows when the script noticed first.
        let o = crate::formcalc::run_formcalc_at(
            "while (1) do table._row.addInstance(1) endwhile",
            &ev,
            &doc,
            std::sync::Arc::new(form()),
            false,
            Limits { loop_iterations: u64::MAX, recursion: 32 },
            Some(std::time::Duration::from_millis(50)),
        );
        assert!(o.abandoned && o.effects.is_empty() && o.notes.is_empty(), "{:?}, {} effects", o.error, o.effects.len());
        assert!(o.error.as_deref().is_some_and(|e| e.contains("ran longer")), "{:?}", o.error);
        assert!(run_hostile_formcalc(&format!("{}1{}", "-".repeat(5000), "")).error.is_some());
        assert!(run_hostile_formcalc("var s = \"x\"\nfor i = 1 upto 100 do s = Concat(s, s) endfor\nLen(s)").error.unwrap().contains("too long"));
        assert!(run_hostile_formcalc("Space(1e12)").error.is_none());
        assert!(run_hostile_formcalc("Replace(Space(100000), \" \", Space(100000))").error.unwrap().contains("too long"));
        assert_eq!(run_hostile_formcalc(r#"Format("YYYY-MM-DD", 1e300)"#).error, None);
        assert_eq!(run_hostile_formcalc(r#"Date2Num("99999999999999999999-01-01", "YYYYYYYYYYYYYYYYYYYY-MM-DD")"#).error, None);
        assert_eq!(run_hostile_formcalc(r#"Time2Num("99999999999999999999:0:0")"#).error, None);
        assert_eq!(run_hostile_formcalc(r#"Num2Date(1e300, "YYYY")"#).result.as_deref(), Some(""));
        assert!(run_hostile_formcalc("for i = 1 upto 1000 do nothing endfor").error.unwrap().contains("unknown name"));
        assert!(run_hostile_formcalc("\"unterminated").error.unwrap().contains("unterminated"));
        assert!(run_hostile_formcalc("1 ) 2").error.is_some());
        assert!(run_hostile_formcalc("Eval(\"Eval(\"\"Eval(\"\"\"\"1\"\"\"\")\"\")\")").error.is_none());
    }

    fn assert_hostile_instance_growth_is_bounded() {
        // Adding rows forever stops at the instance cap with the effects it managed.
        let o = run_hostile_formcalc("for i = 1 upto 100000 do table._row.addInstance(1) endfor\ntable._row.count");
        assert!(o.error.unwrap().contains("looped"));
        assert!(o.effects.iter().filter(|e| matches!(e, XfaEffect::AddInstance { .. })).count() <= 1000, "{}", o.effects.len());
        let o = run_hostile_formcalc("for i = 1 upto 5000 do table._row.addInstance(1) endfor\ntable._row.count");
        assert_eq!(o.error, None);
        assert_eq!(o.result.as_deref(), Some("1002"));
    }

    fn assert_hostile_message_count_is_bounded() {
        // Message boxes past the cap are dropped and noted.
        let o = run_hostile_formcalc("for i = 1 upto 500 do $host.messageBox(i) endfor");
        assert_eq!(o.effects.iter().filter(|e| matches!(e, XfaEffect::MessageBox(_))).count(), 100);
        assert!(!o.notes.is_empty());
    }

    fn assert_hostile_small_stack_is_safe() {
        let ev = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
        let doc = XfaDoc::default();
        // On a small stack (the wasm build's), the limits stop the script before the stack does.
        let small = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let fast = Limits { loop_iterations: 10_000, recursion: 256 };
                let ev = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
                let doc = XfaDoc::default();
                let run = |s: &str| run_formcalc(s, &ev, &doc, &form(), fast);
                assert!(run("func f(n) do f(n + 1) endfunc\nf(1)").error.unwrap().contains("nested"));
                let deep = format!("func f(n) do\n{}return f(n - 1)\n{}endfunc\nf(1000)", "if (n > 0) then\n".repeat(20), "endif\n".repeat(20));
                assert!(run(&deep).error.unwrap().contains("nested"));
                let mut nested = "1".to_string();
                for _ in 0..30 {
                    nested = format!("({nested}{})", "+1".repeat(40));
                }
                assert!(run(&nested).error.is_some());
                let chain = format!("1{}", "+1".repeat(999));
                assert_eq!(run(&chain).result.as_deref(), Some("1000"));
                let dots = format!("$form{}", ".parent".repeat(60));
                assert!(run(&dots).error.unwrap().contains("no object"));
                let dots = format!("${}", ".parent".repeat(3));
                assert_eq!(run(&dots).result.as_deref(), Some(""));
            })
            .unwrap();
        small.join().expect("no stack overflow on a 1 MiB stack");
        // Abandoned when it runs past the deadline.
        let o = crate::formcalc::run_formcalc_within(
            "while (1) do endwhile",
            &ev,
            &doc,
            form(),
            Limits { loop_iterations: u64::MAX, recursion: 32 },
            std::time::Duration::from_millis(200),
        );
        assert!(o.abandoned || o.error.is_some(), "{o:?}");
    }

    /// FormCalc's `$host.messageBox(message, title, icon, buttons)` keeps every icon and button
    /// set and the title, as the JavaScript one does.
    #[test]
    fn formcalc_message_box_keeps_its_title_icon_and_buttons() {
        let fc = |s: &str| go(s, "form1[0].page1[0].go[0]", "click");
        let icons = [MessageIcon::Error, MessageIcon::Warning, MessageIcon::Question, MessageIcon::Status];
        let buttons = [MessageButtons::Ok, MessageButtons::OkCancel, MessageButtons::YesNo, MessageButtons::YesNoCancel];
        for (i, icon) in icons.iter().enumerate() {
            for (b, kind) in buttons.iter().enumerate() {
                let o = fc(&format!("$host.messageBox(\"Sure?\", \"Order form\", {i}, {b})"));
                let want = Message { text: "Sure?".into(), title: Some("Order form".into()), icon: *icon, buttons: *kind };
                assert_eq!(o.effects, vec![XfaEffect::MessageBox(want)], "{i} {b}");
            }
        }
        // Missing or bad numbers are the defaults; a long title is cut like the message.
        assert_eq!(fc("$host.messageBox(\"Hi\")").effects, vec![XfaEffect::MessageBox(Message::plain("Hi"))]);
        assert_eq!(fc("$host.messageBox(\"Hi\", \"\", 9, 1.5)").effects, vec![XfaEffect::MessageBox(Message::plain("Hi"))]);
        let o = fc("$host.messageBox(\"Hi\", Space(100000))");
        assert!(matches!(o.effects.as_slice(), [XfaEffect::MessageBox(m)] if m.title.as_deref().is_some_and(|t| t.chars().count() <= 4_097)));
    }

    /// `Eval` of a field's value: no string limit held it, since no script built it. Parsed,
    /// 16 MiB of `1 ` took more than 1.5 GB before the script ran a step of it.
    #[test]
    fn eval_of_a_long_field_value_is_refused_before_it_is_parsed() {
        let mut f = form();
        let details = f.children[0].children.iter_mut().find(|c| c.name == "details").unwrap();
        details.children[0].value = "1 ".repeat(8 << 20);
        let ev = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
        let o = run_formcalc("Eval(details.note)", &ev, &XfaDoc::default(), &f, Limits { loop_iterations: 10_000, recursion: 32 });
        assert!(o.error.as_deref().is_some_and(|e| e.contains("Eval")), "{:?}", o.error);
    }

    /// `Eval` reads no more source in a run than one script may hold (`MAX_SCRIPT_BYTES`): the
    /// syntax tree of each is held while it runs, and kept for good when it declares a function.
    #[test]
    fn eval_reads_at_most_a_scripts_worth_of_source_in_a_run() {
        assert_eq!(run_hostile_formcalc("Eval(Space(262144))").error, None);
        assert!(run_hostile_formcalc("Eval(Space(262145))").error.is_some_and(|e| e.contains("Eval")));
        // Each source half the limit, so the second takes the run past it.
        let declare = "var g = \"1 1 1 1 \"\nfor i = 1 upto 14 do g = Concat(g, g) endfor\n\
                       for i = 1 upto 3 do Eval(Concat(\"func f\", i, \"() do \", g, \" endfunc\")) endfor";
        let o = run_hostile_formcalc(declare);
        assert!(o.error.as_deref().is_some_and(|e| e.contains("Eval")), "{:?}", o.error);
        // Short sources, many times over, are read.
        let o = run_hostile_formcalc("var n = 0\nfor i = 1 upto 5000 do n = n + Eval(\"1\") endfor\nn");
        assert_eq!(o.result.as_deref(), Some("5000"), "{:?}", o.error);
    }

    /// FormCalc's `$host.messageBox` returns the button picked, from the event's answers in
    /// order, as the JavaScript one does (#4291).
    #[test]
    fn formcalc_message_box_returns_the_answer_given() {
        let run = |answers: &[Option<&str>]| {
            let ev = XfaEvent {
                activity: "click".into(),
                target: "form1[0].page1[0].go[0]".into(),
                answers: answers.iter().map(|a| a.map(String::from)).collect(),
                ..Default::default()
            };
            run_formcalc(
                "Concat($host.messageBox(\"Clear?\", \"T\", 2, 3), \",\", $host.messageBox(\"Sure?\", \"\", 2, 1))",
                &ev,
                &XfaDoc::default(),
                &form(),
                Limits::default(),
            )
        };
        let o = run(&[Some("3"), Some("1")]);
        assert_eq!(o.result.as_deref(), Some("3,1"), "{o:?}");
        let o = run(&[Some("4")]);
        assert_eq!(o.result.as_deref(), Some("4,2"), "{o:?}");
        let o = run(&[None, None]);
        assert_eq!(o.result.as_deref(), Some("2,2"), "{o:?}");
        let o = run(&[Some("9")]);
        assert!(o.error.as_deref().is_some_and(|e| e.contains("message box 1 (9)")), "{o:?}");
    }

    fn run_hostile_formcalc(script: &str) -> XfaOutcome {
        let ev = XfaEvent { activity: "calculate".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
        let doc = XfaDoc::default();
        let fast = Limits { loop_iterations: 10_000, recursion: 32 };
        run_formcalc(script, &ev, &doc, &form(), fast)
    }
}

mod session {
    use super::xfa_model::form;
    use crate::Limits;
    use crate::xfa::*;
    use crate::xfa_session::{Script, XfaSession};

    /// A JavaScript or FormCalc script for `activity` on `target`, against the test form with
    /// default limits and a 3 s timeout.
    fn script(source: &str, formcalc: bool, target: &str, activity: &str) -> Script {
        Script {
            source: source.into(),
            formcalc,
            event: XfaEvent { activity: activity.into(), target: target.into(), ..Default::default() },
            root: std::sync::Arc::new(form()),
            limits: Limits::default(),
            timeout: std::time::Duration::from_secs(3),
        }
    }

    /// The scripts of an event given the same form start from one flattened copy of it: the
    /// second host shares the first one's text, and each host changes only its own copy.
    #[test]
    fn hosts_given_the_same_form_reuse_its_flattened_copy_and_change_only_their_own() {
        let root = std::sync::Arc::new(form());
        let doc = XfaDoc::default();
        let mut first = crate::xfa::XHost::new(std::sync::Arc::clone(&root), true, "form1[0].page1[0].qty[0]", &doc);
        let second = crate::xfa::XHost::new(std::sync::Arc::clone(&root), true, "form1[0].page1[0].qty[0]", &doc);
        let shared = std::sync::Arc::clone(&first.nodes.get(1).expect("form1").som);
        assert!(std::sync::Arc::ptr_eq(&shared, &second.nodes.get(1).expect("form1").som), "the second host starts from the first one's copy");
        let qty = first.current;
        let before = second.nodes.get(qty).map(|n| n.value.clone());
        first.set_state(qty, XfaEffect::SetPresence { som: "form1[0].page1[0].qty[0]".into(), presence: "hidden".into() });
        if let Some(n) = first.nodes.get_mut(qty) {
            n.value = "99".into();
        }
        let third = crate::xfa::XHost::new(std::sync::Arc::clone(&root), true, "form1[0].page1[0].qty[0]", &doc);
        for h in [&second, &third] {
            assert_eq!(h.nodes.get(qty).map(|n| n.value.clone()), before);
            assert_eq!(h.nodes.get(qty).map(|n| n.presence.to_string()).as_deref(), Some("visible"));
        }
        // Another form (a new `Arc`, even with the same content) is flattened again.
        let other = crate::xfa::XHost::new(std::sync::Arc::new(form()), true, "form1[0].page1[0].qty[0]", &doc);
        assert!(!std::sync::Arc::ptr_eq(&other.nodes.get(1).expect("form1").som, &shared));
    }

    /// One session given the same form for two scripts: what the first changed on its copy is
    /// not in the second's.
    #[test]
    fn a_form_sent_again_does_not_carry_the_last_scripts_changes() {
        let mut s = XfaSession::new(XfaDoc::default());
        let root = std::sync::Arc::new(form());
        let mut a = script("qty.rawValue = 10; details.presence = 'visible'; qty.rawValue", false, "form1[0].page1[0].total[0]", "calculate");
        a.root = std::sync::Arc::clone(&root);
        assert_eq!(s.run(a).result.as_deref(), Some("10"));
        let mut b = script("qty.rawValue + ':' + details.presence", false, "form1[0].page1[0].total[0]", "calculate");
        b.root = std::sync::Arc::clone(&root);
        let o = s.run(b);
        assert_eq!(o.result.as_deref(), Some("4:hidden"), "{o:?}");
    }

    /// A session that can ask passes each message box's question on and gives the script the
    /// answer, in JavaScript and FormCalc alike (#4291). The user's time isn't the script's: one
    /// answered after its time limit has passed still finishes, and says how long it waited.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_session_that_can_ask_waits_for_the_answer_with_its_clock_stopped() {
        use crate::interaction::{InteractiveEvent, Prompt};
        let (tx, rx) = std::sync::mpsc::channel();
        let answerer = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for answer in ["4", "3", "2"] {
                let Ok(InteractiveEvent::Prompt(Prompt::Alert(m), reply)) = rx.recv() else { break };
                asked.push(m.text);
                // Longer than the scripts' time limit below.
                std::thread::sleep(std::time::Duration::from_millis(400));
                let _ = reply.send(Some(answer.to_string()));
            }
            asked
        });
        let mut s = XfaSession::new(XfaDoc::default()).with_prompts(tx, Default::default());
        let mut js = script("xfa.host.messageBox('Clear?', 'T', 2, 2) + ',' + app.alert('Sure?', 2, 2)", false, "form1[0].page1[0].go[0]", "click");
        js.timeout = std::time::Duration::from_millis(300);
        let o = s.run(js);
        assert_eq!((o.result.as_deref(), o.error.as_deref(), o.abandoned), (Some("4,3"), None, false), "{o:?}");
        assert!(o.waited >= std::time::Duration::from_millis(800), "{:?}", o.waited);
        // FormCalc keeps its own deadline, read as it works: it works on after the answer.
        let mut fc = script(
            "var r = $host.messageBox(\"Save?\", \"\", 2, 3)\nvar i = 0\nwhile (i < 20000) do i = i + 1 endwhile\nr",
            true,
            "form1[0].page1[0].go[0]",
            "click",
        );
        fc.timeout = std::time::Duration::from_millis(300);
        assert_eq!(s.run(fc).result.as_deref(), Some("2"));
        drop(s);
        assert_eq!(answerer.join().unwrap_or_default(), ["Clear?", "Sure?", "Save?"]);
    }

    /// JavaScript and FormCalc scripts run in turn in one session, each on the form the caller
    /// sends: nothing an earlier script changed or defined leaks into the next, a failing script
    /// doesn't end the session, and hundreds of scripts run on its one thread.
    #[test]
    fn scripts_of_one_event_run_on_one_thread_each_on_the_form_the_caller_sends() {
        let mut s = XfaSession::new(XfaDoc { page_count: 3, ..Default::default() });
        assert_eq!(s.dead(), None);
        // JavaScript, then FormCalc, on the same thread.
        let o = s.run(script("qty.rawValue = 10; qty.rawValue", false, "form1[0].page1[0].total[0]", "calculate"));
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.effects.len(), 1);
        assert_eq!(o.result.as_deref(), Some("10"));
        // The next script sees the form the caller sends, not what the last script did on
        // its copy: nothing a script changed leaks past the caller.
        let o = s.run(script("qty * price", true, "form1[0].page1[0].total[0]", "calculate"));
        assert_eq!(o.result.as_deref(), Some("10"), "{o:?}");
        let mut with = script("qty * price", true, "form1[0].page1[0].total[0]", "calculate");
        std::sync::Arc::make_mut(&mut with.root).children[0].children[0].value = "10".into();
        assert_eq!(s.run(with).result.as_deref(), Some("25"));
        // Nor do variables, globals, prototype changes or kept objects.
        s.run(script("leak = 5; String.prototype.trim = function () { return 'P' }; kept = qty; 1", false, "form1[0].page1[0].qty[0]", "calculate"));
        let o = s.run(script("typeof leak + ':' + ' x '.trim() + ':' + typeof kept", false, "form1[0].page1[0].qty[0]", "calculate"));
        assert_eq!(o.result.as_deref(), Some("undefined:x:undefined"));
        s.run(script("Object.freeze(globalThis); 1", false, "form1[0].page1[0].qty[0]", "calculate"));
        let o = s.run(script("xfa.host.numPages", false, "form1[0].page1[0].qty[0]", "calculate"));
        assert_eq!(o.result.as_deref(), Some("3"), "{o:?}");
        // `this` and `event` follow each script's target.
        let o = s.run(script("this.name + ':' + xfa.event.name", false, "form1[0].page1[0].price[0]", "change"));
        assert_eq!(o.result.as_deref(), Some("price:change"));
        // A failing script doesn't end the session.
        let o = s.run(script("throw new Error('no')", false, "form1[0].page1[0].go[0]", "click"));
        assert!(o.error.is_some() && !o.abandoned);
        assert_eq!(s.run(script("1 + 1", true, "form1[0].page1[0].go[0]", "click")).result.as_deref(), Some("2"));
        // Hundreds of scripts on the one thread.
        let started = std::time::Instant::now();
        for i in 0..300 {
            let o = s.run(script(&format!("{i} + qty.rawValue"), i % 2 == 0, "form1[0].page1[0].total[0]", "calculate"));
            assert_eq!(o.error, None, "{o:?}");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    /// The #5079 reproduction on the XFA-open path: an initialize script of `/'/` followed by
    /// 64,000 `(` overflowed the `pdfcraft-xfa-session` thread's stack and aborted the app. The
    /// nesting guard reads past the regex's quote, so the script is refused and the session stays
    /// alive for the next one. So is one where the quote puts later strings out of phase, nesting
    /// a level deeper on each of 5,000 lines.
    #[test]
    fn a_quote_in_a_regex_cannot_hide_nesting_from_an_initialize_script() {
        let mut s = XfaSession::new(XfaDoc::default());
        for hostile in [format!("/'/ {}1", "(".repeat(64_000)), format!("x={}", "(/\"/,\"))))\",\n".repeat(5_000))] {
            let o = s.run(script(&hostile, false, "form1[0].page1[0].total[0]", "initialize"));
            assert!(o.error.as_deref().is_some_and(|e| e.contains("nested too deeply")), "{:?}", o.error);
        }
        assert_eq!(s.dead(), None);
        assert_eq!(s.run(script("1 + 1", false, "form1[0].page1[0].total[0]", "calculate")).result.as_deref(), Some("2"));
    }

    /// A JavaScript or FormCalc script whose engine takes longer to be ready than the script's
    /// time limit still runs and returns its result, and the session stays alive.
    #[test]
    fn a_scripts_time_starts_when_its_context_is_ready() {
        // The engine made slow to be ready (300 ms) under a 50 ms script limit: the script is
        // not abandoned, its time starting only when the engine says it is ready.
        use crate::xfa_session::START_DELAY_MS;
        use std::sync::atomic::Ordering::Relaxed;
        let mut s = XfaSession::new(XfaDoc::default());
        START_DELAY_MS.store(300, Relaxed);
        let mut quick = script("1", false, "form1[0].page1[0].go[0]", "click");
        quick.timeout = std::time::Duration::from_millis(50);
        let js = s.run(quick);
        let mut quick = script("1", true, "form1[0].page1[0].go[0]", "click");
        quick.timeout = std::time::Duration::from_millis(50);
        let fc = s.run(quick);
        START_DELAY_MS.store(0, Relaxed);
        assert!(!js.abandoned && js.result.as_deref() == Some("1"), "{js:?}");
        assert!(!fc.abandoned && fc.result.as_deref() == Some("1"), "{fc:?}");
        assert_eq!(s.dead(), None);
    }

    /// An endless JavaScript loop past its 200 ms limit is abandoned within 2 s and leaves the
    /// session dead, so nothing more runs in it; an endless FormCalc loop is abandoned or
    /// reported as running too long.
    #[test]
    fn a_script_past_its_time_is_abandoned_and_the_session_is_dead_after_it() {
        let mut s = XfaSession::new(XfaDoc::default());
        let mut slow = script("while (true) {}", false, "form1[0].page1[0].go[0]", "click");
        slow.limits = Limits { loop_iterations: u64::MAX, recursion: 32 };
        slow.timeout = std::time::Duration::from_millis(200);
        let started = std::time::Instant::now();
        let o = s.run(slow);
        assert!(o.abandoned, "{o:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(s.dead().is_some_and(|w| w.contains("abandoned")));
        let o = s.run(script("1", false, "form1[0].page1[0].go[0]", "click"));
        assert!(o.abandoned && o.result.is_none(), "nothing more runs: {o:?}");
        // FormCalc past its time too (it stops itself at the deadline and is reported).
        let mut s = XfaSession::new(XfaDoc::default());
        let mut slow = script("while (1) do endwhile", true, "form1[0].page1[0].go[0]", "click");
        slow.limits = Limits { loop_iterations: u64::MAX, recursion: 32 };
        slow.timeout = std::time::Duration::from_millis(200);
        let o = s.run(slow);
        assert!(o.abandoned || o.error.as_deref().is_some_and(|e| e.contains("too long")), "{o:?}");
        // Whether the script's clock or the session's wait notices first, a FormCalc loop
        // adding rows until the time is up is abandoned with none of its rows, and the session
        // is dead after it.
        let mut s = XfaSession::new(XfaDoc::default());
        let mut slow = script("while (1) do table._row.addInstance(1) endwhile", true, "form1[0].page1[0].go[0]", "click");
        slow.limits = Limits { loop_iterations: u64::MAX, recursion: 32 };
        slow.timeout = std::time::Duration::from_millis(200);
        let o = s.run(slow);
        assert!(o.abandoned && o.effects.is_empty(), "{:?}, {} effects", o.error, o.effects.len());
        assert!(s.dead().is_some_and(|w| w.contains("abandoned")));
    }
}

/// Scripts run on a shared field snapshot without changing it: a script's writes and a failed
/// script's partial writes stay in its own result, and its globals don't reach the next script.
#[test]
fn shared_field_snapshots_isolate_writes_errors_and_script_globals() {
    let initial = Arc::new(fields());
    let before = initial.as_ref().clone();
    let event = Event::field("Calculate", "total", "");
    let write = run_shared(
        "var scriptLocal = 1; getField('qty').value = 9; getField('agree').checkThisBox(0, true); event.value = getField('qty').value;",
        &event,
        &doc(),
        Arc::clone(&initial),
        &[],
        Limits::default(),
    );
    assert_eq!(write.error, None);
    assert_eq!(write.value, "9");
    assert_eq!(write.changed.iter().find(|f| f.name == "qty").unwrap().value, ["9"]);
    assert_eq!(write.changed.iter().find(|f| f.name == "agree").unwrap().value, ["Yes"]);
    assert_eq!(*initial, before, "script writes cannot mutate the caller's snapshot");
    let failed = run_shared("getField('qty').value = 99; throw new Error('rejected');", &event, &doc(), Arc::clone(&initial), &[], Limits::default());
    assert!(failed.error.is_some());
    assert_eq!(*initial, before, "an exception cannot leak partial writes into the initial snapshot");
    let read = run_shared(
        "event.value = typeof scriptLocal + ':' + getField('qty').value + ':' + getField('agree').isBoxChecked(0);",
        &event,
        &doc(),
        initial,
        &[],
        Limits::default(),
    );
    assert_eq!(read.error, None);
    assert_eq!(read.value, "undefined:4:false");
    assert!(read.changed.is_empty());
}

mod field_document {
    use crate::session::{Job, ScriptSession};
    use crate::{DocInfo, Event, FieldState, FieldType};
    use std::sync::Arc;

    // Original synthetic form. Field.doc is the read-only owning document, not a
    // snapshot. Source: JavaScript for Acrobat API Reference, Field.doc.
    #[test]
    fn a_retained_field_reaches_its_live_document_and_other_fields() {
        let job = |script: &str, pages: usize| Job {
            script: script.into(),
            event: Event::field("Mouse Up", "qty", ""),
            doc: DocInfo { num_pages: pages, ..Default::default() },
            fields: Arc::new(vec![FieldState::new("qty", FieldType::Text, vec!["4".into()]), FieldState::new("total", FieldType::Text, vec![])]),
            doc_scripts: vec!["var held = getField('qty');".into()],
            calculations: vec![],
            timer: None,
        };
        let mut session = ScriptSession::default();
        let first = session.run(job("held.doc.numPages;", 1), &[]);
        assert_eq!(first.error, None);
        assert_eq!(first.result.as_deref(), Some("1"));
        let second = session.run(
            job(
                "held.doc = {}; var owner = event.target.doc; \
                 owner.getField('total').value = held.value * owner.numPages; \
                 JSON.stringify(held); held.doc === this && owner === held.doc;",
                3,
            ),
            &[],
        );
        assert_eq!(second.error, None);
        assert_eq!(second.result.as_deref(), Some("true"));
        assert_eq!(second.changed.iter().find(|field| field.name == "total").map(|field| &field.value), Some(&vec!["12".into()]));
    }
}

mod data_objects {
    use super::*;
    use crate::xfa::{XfaDoc, XfaEffect, XfaEvent, run_xfa};

    #[test]
    fn export_data_object_reports_ignored_options() {
        let script = "event.target.exportDataObject({cName:'a', get cDIPath(){throw 1}, nLaunch:2}); event.target.exportDataObject('b', null, false); event.target.exportDataObject('c')";
        let o = go(&script.replace("event.target", "this"), &Event::doc("Open"));
        assert_eq!(o.error, None);
        assert_eq!(o.requests.len(), 3);
        assert_eq!(o.console.len(), 2);
        assert!(o.console.iter().all(|line| line.contains("exportDataObject")));
        let event = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let x = run_xfa(script, &event, &XfaDoc::default(), &super::xfa_model::form(), Limits::default());
        assert_eq!(x.error, None);
        assert_eq!(x.console, o.console);
        assert!(x.effects.contains(&XfaEffect::OpenAttachment { name: "a".into(), open: true }));
    }

    /// Looking for the ignored options runs no Proxy trap, so a throwing `has` trap neither fails
    /// the export nor is reported, and the notice leaves the attachment its share of the byte budget.
    #[test]
    fn ignored_option_notice_neither_runs_traps_nor_displaces_requests() {
        let trap = "{has(){throw 1}, getOwnPropertyDescriptor(){throw 1}}";
        let script = format!("this.exportDataObject(new Proxy({{cName:'a', nLaunch:2}}, {trap}))");
        let o = go(&script, &Event::doc("Open"));
        assert_eq!(o.error, None);
        assert_eq!(o.requests.len(), 1);
        assert!(o.console.is_empty());
        let fill = "var n = 'x'.repeat(4096); for (var i = 0; i < 8191; i++) this.exportDataObject(n); this.exportDataObject(n, null, false);";
        let o = go(fill, &Event::doc("Open"));
        assert_eq!(o.error, None);
        assert_eq!(o.requests.len(), 8192);
        assert_eq!(o.console.len(), 1);
        let event = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let x = run_xfa(&fill.replace("this.", "event.target."), &event, &XfaDoc::default(), &super::xfa_model::form(), Limits::default());
        assert_eq!(x.error, None);
        assert_eq!(x.effects.iter().filter(|e| matches!(e, XfaEffect::OpenAttachment { .. })).count(), 8192);
        assert_eq!(x.console.len(), 1);
    }

    /// `exportDataObject`, as a document method or a bare global, asks to open the named attached
    /// file when `nLaunch` is 1 or 2 and to save it otherwise; without `cName` it is an error.
    #[test]
    fn export_data_object_asks_to_open_or_save_an_attached_file() {
        let o = go(
            "this.exportDataObject({cName: 'Guide.pdf', nLaunch: 2}); exportDataObject('notes.txt'); \
             this.exportDataObject({cName: 'form.pdf', nLaunch: 1});",
            &Event::field("Mouse Up", "total", ""),
        );
        assert_eq!(o.error, None);
        assert_eq!(
            o.requests,
            [
                Request::OpenAttachment { name: "Guide.pdf".into(), open: true },
                Request::OpenAttachment { name: "notes.txt".into(), open: false },
                Request::OpenAttachment { name: "form.pdf".into(), open: true },
            ]
        );
        let o = go("this.exportDataObject({nLaunch: 2})", &Event::field("Mouse Up", "total", ""));
        assert!(o.error.as_deref().is_some_and(|e| e.contains("cName")), "{:?}", o.error);
        assert!(o.requests.is_empty());
    }

    /// Only `nLaunch` 1 and 2 open the file: other values (1.5, 3, a huge number) save it, as the
    /// default 0 does.
    #[test]
    fn export_data_object_opens_only_for_n_launch_1_and_2() {
        for launch in ["1.5", "3", "1e9", "-1"] {
            let o = go(&format!("this.exportDataObject({{cName: 'Guide.pdf', nLaunch: {launch}}});"), &Event::field("Mouse Up", "total", ""));
            assert_eq!(o.requests, [Request::OpenAttachment { name: "Guide.pdf".into(), open: false }], "nLaunch {launch}");
        }
    }

    /// In an XFA script `event.target` is the document, so `exportDataObject` works on it, while
    /// `xfa.event.target` is still the node the event happened on.
    #[test]
    fn in_xfa_scripts_event_target_is_the_document_and_xfa_event_target_the_node() {
        let event = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let o = run_xfa(
            "event.target.exportDataObject({cName: 'Guide.pdf', nLaunch: 2}); xfa.event.target.name",
            &event,
            &XfaDoc::default(),
            &super::xfa_model::form(),
            Limits::default(),
        );
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("go"), "xfa.event.target is still the button");
        assert!(o.effects.contains(&XfaEffect::OpenAttachment { name: "Guide.pdf".into(), open: true }), "{:?}", o.effects);
    }

    /// In an XFA script the bare `event` is named as the matching field event, with type
    /// `Field`, for each activity that has one (click, change and exit as measured in another
    /// viewer, the rest from the public API reference); other activities keep their XFA name and
    /// have no type. `xfa.event` keeps the activity's name, and `event.target.numPages` is the
    /// count `xfa.layout.pageCount()` gives.
    #[test]
    fn in_xfa_scripts_event_names_the_field_event_and_its_target_counts_the_pages() {
        let doc = XfaDoc { page_count: 3, ..Default::default() };
        let cases = [
            ("click", "Mouse Up|Field"),
            ("change", "Keystroke|Field"),
            ("exit", "Blur|Field"),
            ("enter", "Focus|Field"),
            ("mouseDown", "Mouse Down|Field"),
            ("mouseUp", "Mouse Up|Field"),
            ("mouseEnter", "Mouse Enter|Field"),
            ("mouseExit", "Mouse Exit|Field"),
            ("calculate", "Calculate|Field"),
            ("validate", "Validate|Field"),
            ("initialize", "initialize|undefined"),
            ("docReady", "docReady|undefined"),
            ("preSign", "preSign|undefined"),
        ];
        for (activity, named) in cases {
            let event = XfaEvent { activity: activity.into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
            let o = run_xfa(
                "event.name + '|' + String(event.type) + '|' + event.target.numPages + '|' + xfa.layout.pageCount() + '|' + xfa.event.name",
                &event,
                &doc,
                &super::xfa_model::form(),
                Limits::default(),
            );
            assert_eq!(o.error, None, "{activity}: {o:?}");
            assert_eq!(o.result.as_deref(), Some(format!("{named}|3|3|{activity}").as_str()), "{activity}");
        }
    }

    #[test]
    fn both_ready_events_expose_the_same_script_visible_name() {
        let doc = XfaDoc { page_count: 3, ..Default::default() };
        let root = super::xfa_model::form();
        for (activity, name) in [("ready", "ready"), ("layoutReady", "ready"), ("docReady", "docReady")] {
            let event = XfaEvent { activity: activity.into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
            let js = run_xfa(
                "xfa.event.name + '|' + event.name + '|' + xfa.event.target.name + '|' + event.target.numPages",
                &event,
                &doc,
                &root,
                Limits::default(),
            );
            assert_eq!(js.error, None, "{activity}: {js:?}");
            assert_eq!(js.result.as_deref(), Some(format!("{name}|{name}|go|3").as_str()));
            let formcalc = crate::formcalc::run_formcalc(r#"Concat($event.name, "|", xfa.event.name)"#, &event, &doc, &root, Limits::default());
            assert_eq!(formcalc.error, None, "{activity}: {formcalc:?}");
            assert_eq!(formcalc.result.as_deref(), Some(format!("{name}|{name}").as_str()));
        }
    }
}

mod runtime_highlight {
    use super::*;
    use crate::xfa::{XfaDoc, XfaEffect, XfaEvent, XfaNode, run_xfa};

    /// `app.runtimeHighlight` in AcroForm scripts reads the viewer's setting, and setting it asks
    /// for the change once and reads back the new value.
    #[test]
    fn app_runtime_highlight_reads_the_viewers_setting_and_asks_to_change_it() {
        let ev = Event::field("Calculate", "total", "");
        let on = DocInfo { runtime_highlight: true, ..doc() };
        let o = run("event.value = String(app.runtimeHighlight);", &ev, &on, &fields(), &[], Limits::default());
        assert_eq!((o.value.as_str(), o.requests.len()), ("true", 0));
        let o = go("var was = app.runtimeHighlight; app.runtimeHighlight = true; event.value = was + ',' + app.runtimeHighlight;", &ev);
        assert_eq!(o.error, None);
        assert_eq!(o.value, "false,true", "the script reads back what it set");
        assert_eq!(o.requests, vec![Request::Highlight(true)]);
        // A script that toggles it over and over asks once, for where it ended.
        let o = go("for (var i = 0; i < 5001; i++) { app.runtimeHighlight = !app.runtimeHighlight; }", &ev);
        assert_eq!(o.error, None);
        assert_eq!(o.requests, vec![Request::Highlight(true)], "one request, the last setting");
        // Past the request cap the request is dropped, and the script goes on reading the
        // setting the viewer has.
        let full = format!(
            "for (var i = 0; i < {}; i++) app.execMenuItem('Print'); app.runtimeHighlight = true; event.value = String(app.runtimeHighlight);",
            crate::xfa::MAX_EFFECTS
        );
        let o = go(&full, &ev);
        assert_eq!(o.error, None);
        assert_eq!(o.value, "false", "the dropped request changed nothing");
        assert!(!o.requests.iter().any(|r| matches!(r, Request::Highlight(_))));
    }

    #[test]
    fn dropped_zoom_request_does_not_change_the_script_value() {
        let document = DocInfo { zoom: 100.0, ..doc() };
        let script = format!("for (var i = 0; i < {}; i++) app.execMenuItem('Print'); this.zoom = 200; this.zoom;", crate::xfa::MAX_EFFECTS);
        let out = run(&script, &Event::doc("Console"), &document, &[], &[], Limits::default());
        assert_eq!(out.error, None);
        assert_eq!(out.result.as_deref(), Some("100"));
    }

    /// The same in XFA scripts, where the change is an effect; nothing is asked for when the
    /// setting is already what the script wants.
    #[test]
    fn xfa_app_runtime_highlight_reads_the_setting_and_records_a_change() {
        let ev = XfaEvent { activity: "layoutReady".into(), target: "form1[0]".into(), ..Default::default() };
        let root = XfaNode { name: "form1".into(), som: "form1[0]".into(), ..Default::default() };
        let script = "var was = app.runtimeHighlight; if (!app.runtimeHighlight) { app.runtimeHighlight = true; } was + ',' + app.runtimeHighlight";
        let o = run_xfa(script, &ev, &XfaDoc::default(), &root, Limits::default());
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("false,true"));
        assert_eq!(o.effects, vec![XfaEffect::Highlight(true)]);
        let o = run_xfa(script, &ev, &XfaDoc { highlight: true, ..Default::default() }, &root, Limits::default());
        assert_eq!((o.result.as_deref(), o.effects.len()), (Some("true,true"), 0), "already on: nothing to ask for");
        // Past the effect cap the request is dropped, and the script still reads the setting the
        // viewer has.
        let full = format!(
            "for (var i = 0; i < {}; i++) {{ xfa.host.beep(); }} app.runtimeHighlight = true; String(app.runtimeHighlight)",
            crate::xfa::MAX_EFFECTS
        );
        let o = run_xfa(&full, &ev, &XfaDoc::default(), &root, Limits::default());
        assert_eq!(o.error, None, "{o:?}");
        assert_eq!(o.result.as_deref(), Some("false"));
        assert!(!o.effects.contains(&XfaEffect::Highlight(true)));
    }
}

mod scand {
    use super::*;
    use crate::xfa::{XfaDoc, XfaEvent, run_xfa};

    /// Runs `util.scand(format, text)` for each case and checks the date it gives, written as
    /// `yyyy-mm-dd HH:MM:ss`, or `null`.
    fn assert_scand(cases: &[(&str, &str, &str)]) {
        let list: Vec<String> = cases.iter().map(|(f, t, _)| format!("['{f}', '{t}']")).collect();
        let script = format!(
            "event.value = [{}].map(function (c) {{ var d = util.scand(c[0], c[1]); \
             return d === null ? 'null' : util.printd('yyyy-mm-dd HH:MM:ss', d); }}).join('|');",
            list.join(", ")
        );
        let o = go(&script, &Event::field("Calculate", "total", ""));
        assert_eq!(o.error, None);
        let got: Vec<&str> = o.value.split('|').collect();
        assert_eq!(got.len(), cases.len());
        for ((f, t, want), got) in cases.iter().zip(got) {
            assert_eq!(got, *want, "util.scand('{f}', '{t}')");
        }
    }

    // The cases below are another viewer's answers, observed black-box with a synthetic file.

    /// Any separator may come between fields, whether the format has that one, another or none,
    /// but a text with a space or a letter before or after the date reads nothing.
    #[test]
    fn scand_allows_separators_between_fields_but_nothing_before_or_after_them() {
        assert_scand(&[
            ("yyyymmdd", "20261018", "2026-10-18 00:00:00"),
            ("yyyymmdd", "2026-10-18", "2026-10-18 00:00:00"),
            ("yyyymmdd", "2026 10 18", "2026-10-18 00:00:00"),
            ("mm/dd/yyyy", "10/18/2026", "2026-10-18 00:00:00"),
            ("mm/dd/yyyy", "10-18-2026", "2026-10-18 00:00:00"),
            ("yyyymmdd", " 20261018 ", "null"),
            ("yyyymmdd", "20261018x", "null"),
            ("yyyymmdd", "x20261018", "null"),
        ]);
    }

    /// Digits typed together fill the joined fields with exactly as many digits as each field has
    /// letters, so a run of any other length reads nothing.
    #[test]
    fn scand_splits_digits_typed_together_by_the_formats_letter_counts() {
        assert_scand(&[
            ("yyyymmdd", "261018", "null"),
            ("yyyymmdd", "2026118", "null"),
            ("yyyymmdd", "202610181", "null"),
            ("yymmdd", "20261018", "null"),
            ("yyyymdd", "2026118", "2026-01-18 00:00:00"),
            ("yyyymmd", "2026118", "2026-11-08 00:00:00"),
            ("yyyymd", "2026118", "null"),
            ("yyyymd", "202618", "2026-01-08 00:00:00"),
            ("yyyymd", "20261018", "null"),
            ("yymd", "2618", "2026-01-08 00:00:00"),
            ("yymd", "261018", "null"),
        ]);
    }

    /// A month past 12, a day past the month's end and February 29 outside a leap year are
    /// refused, while a month or day of 0 is read as 1.
    #[test]
    fn scand_refuses_impossible_dates_and_reads_a_zero_month_or_day_as_1() {
        assert_scand(&[
            ("yyyymmdd", "20261318", "null"),
            ("yyyymmdd", "20260230", "null"),
            ("yyyymmdd", "20260229", "null"),
            ("yyyymmdd", "20240229", "2024-02-29 00:00:00"),
            ("mm/dd/yyyy", "13/45/2026", "null"),
            ("yyyymmdd", "20260018", "2026-01-18 00:00:00"),
            ("yyyymmdd", "20261000", "2026-10-01 00:00:00"),
        ]);
    }

    /// A field typed by itself may have one or two digits, but a `yyyy` year needs four; `yy` reads
    /// as 1950–2049; month names may be full or three letters in any case; weekday names are read.
    #[test]
    fn scand_reads_lone_fields_two_digit_years_and_month_and_weekday_names() {
        assert_scand(&[
            ("mm/dd/yyyy", "1/5/2026", "2026-01-05 00:00:00"),
            ("m/d/yyyy", "1/5/2026", "2026-01-05 00:00:00"),
            ("m/d/yyyy", "01/05/2026", "2026-01-05 00:00:00"),
            ("m/d/yy", "1/5/26", "2026-01-05 00:00:00"),
            ("mm/dd/yyyy", "10/18/26", "null"),
            ("yyyy/mm/dd", "26/10/18", "null"),
            ("yymmdd", "261018", "2026-10-18 00:00:00"),
            ("yymmdd", "491018", "2049-10-18 00:00:00"),
            ("yymmdd", "501018", "1950-10-18 00:00:00"),
            ("mmm d, yyyy", "Oct 18, 2026", "2026-10-18 00:00:00"),
            ("mmm d, yyyy", "October 18, 2026", "2026-10-18 00:00:00"),
            ("mmm d, yyyy", "oct 18, 2026", "2026-10-18 00:00:00"),
            ("mmmm d, yyyy", "Oct 18, 2026", "2026-10-18 00:00:00"),
            ("mmmm d, yyyy", "October 18, 2026", "2026-10-18 00:00:00"),
            ("dd-mmm-yyyy", "18-Oct-2026", "2026-10-18 00:00:00"),
            ("dddd, mmmm d, yyyy", "Sunday, October 18, 2026", "2026-10-18 00:00:00"),
        ]);
    }

    /// A time is read along with a date, but a format with only time fields reads nothing.
    #[test]
    fn scand_reads_a_time_only_with_a_date() {
        assert_scand(&[
            ("mm/dd/yyyy HH:MM:ss", "10/18/2026 21:07:05", "2026-10-18 21:07:05"),
            ("HH:MM", "09:07", "null"),
            ("HH:MM", "9:07", "null"),
            ("h:MM tt", "9:07 pm", "null"),
            ("h:MM tt", "9:07 am", "null"),
            ("h:MM tt", "12:07 am", "null"),
            ("h:MM tt", "9:07pm", "null"),
        ]);
    }

    /// An empty text reads as today at noon, and a text that is not a string (a number, or none
    /// at all) reads nothing.
    #[test]
    fn scand_reads_only_text_and_an_empty_text_is_today_at_noon() {
        let o = go(
            "var d = util.scand('yyyymmdd', ''), n = new Date(); \
             event.value = [d.toDateString() == n.toDateString(), d.getHours(), d.getMinutes(), d.getSeconds(), \
             util.scand('yyyymmdd', 20261018), util.scand(), util.scand('yyyymmdd')].join('|');",
            &Event::field("Calculate", "total", ""),
        );
        assert_eq!(o.error, None);
        assert_eq!(o.value, "true|12|0|0|||");
    }

    // Not observed: the choices made where the other viewer wasn't asked.

    /// A year left out is this year, `h:MM tt` reads a 12-hour time and refuses hours it cannot
    /// have, and a letter the format writes must be typed there.
    #[test]
    fn scand_takes_this_year_when_none_is_given_and_reads_12_hour_times_and_written_letters() {
        assert_scand(&[
            ("mm/dd/yyyy h:MM tt", "10/18/2026 9:07 pm", "2026-10-18 21:07:00"),
            ("mm/dd/yyyy h:MM tt", "10/18/2026 12:07 AM", "2026-10-18 00:07:00"),
            ("mm/dd/yyyy h:MM tt", "10/18/2026 13:07 pm", "null"),
            ("mm/dd/yyyy HH:MM", "10/18/2026 24:00", "null"),
            ("yyyy-mm-ddTHH:MM", "2026-10-18T21:07", "2026-10-18 21:07:00"),
            ("yyyy-mm-ddTHH:MM", "2026-10-18X21:07", "null"),
        ]);
        let o = go(
            "var d = util.scand('mm/dd', '10/18'); event.value = [d.getFullYear() == new Date().getFullYear(), d.getMonth(), d.getDate()].join('|');",
            &Event::field("Calculate", "total", ""),
        );
        assert_eq!(o.error, None);
        assert_eq!(o.value, "true|9|18");
    }

    /// A format of 50,000 literal letters and one of 100,000 fields, with texts to match, are read
    /// in linear time. The limit is generous so a loaded runner passes (it also covers starting
    /// the engine and building the strings); a quadratic scan of inputs this size takes minutes.
    #[test]
    fn scand_reads_long_formats_and_texts_in_linear_time() {
        // Scripts can pass anything; native code isn't bounded by the loop limit.
        let started = std::time::Instant::now();
        let o = go(
            "var x = new Array(50001).join('x'), md = new Array(50001).join('md'), ones = new Array(100000).join('1 ') + '1'; \
             event.value = [util.scand(x + 'yyyy', x + '2026') !== null, util.scand('yyyy' + md, '2026 ' + ones) !== null].join('|');",
            &Event::field("Calculate", "total", ""),
        );
        assert_eq!(o.error, None);
        assert_eq!(o.value, "true|true");
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    /// The check an XFA form runs on leaving a date field tries six formats with `util.scand` and
    /// writes the first that reads the text back as `yyyymmdd`, or reports an invalid date.
    #[test]
    fn xfa_scripts_check_typed_dates_with_util_scand() {
        // The check a form runs when a date field is left: the first of six formats that reads
        // the typed text, written back as yyyymmdd; or an invalid date. Results as another viewer gives them.
        let check = |typed: &str| {
            let script = format!(
                "var six = ['yyyymmdd', 'yymmdd', 'yyyymdd', 'yyyymmd', 'yyyymd', 'yymd'], out = 'invalid'; \
                 for (var i = 0; i < six.length; i++) {{ var d = util.scand(six[i], '{typed}'); \
                 if (d !== null) {{ out = util.printd('yyyymmdd', d); break; }} }} out"
            );
            let event = XfaEvent { activity: "exit".into(), target: "form1[0].page1[0].total[0]".into(), ..Default::default() };
            run_xfa(&script, &event, &XfaDoc::default(), &super::xfa_model::form(), Limits::default())
        };
        for (typed, want) in [
            ("20261018", "20261018"),
            ("261018", "20261018"),
            ("2026118", "20260118"),
            ("202618", "20260108"),
            ("2618", "20260108"),
            ("2026-10-18", "20261018"),
            ("20261318", "invalid"),
            ("20260230", "invalid"),
        ] {
            let o = check(typed);
            assert_eq!(o.error, None, "{typed}: {o:?}");
            assert_eq!(o.result.as_deref(), Some(want), "{typed}");
        }
    }
}

mod menu_items {
    use super::*;
    use crate::xfa::{XfaDoc, XfaEffect, XfaEvent, run_xfa};

    /// Every side panel has a fixed id in automation output.
    #[test]
    fn each_panel_has_a_fixed_id_for_automation() {
        let ids = [Panel::Bookmarks, Panel::Pages, Panel::Attachments, Panel::Signatures, Panel::Layers].map(Panel::id);
        assert_eq!(ids, ["bookmarks", "pages", "attachments", "signatures", "layers"]);
    }

    /// Each side panel item, Print and SaveAs make their request, in order; an unknown item
    /// makes none and is not an error.
    #[test]
    fn exec_menu_item_shows_side_panels_prints_and_saves() {
        let o = go(
            "app.execMenuItem('ShowHideFileAttachment'); app.execMenuItem('ShowHideBookmarks'); app.execMenuItem('ShowHideThumbnails'); \
             app.execMenuItem('ShowHideSignatures'); app.execMenuItem('ShowHideOptCont'); app.execMenuItem('Print'); \
             app.execMenuItem('SaveAs'); app.execMenuItem('NoSuchItem');",
            &Event::field("Mouse Up", "total", ""),
        );
        assert_eq!(o.error, None);
        assert_eq!(
            o.requests,
            [
                Request::ShowPanel(Panel::Attachments),
                Request::ShowPanel(Panel::Bookmarks),
                Request::ShowPanel(Panel::Pages),
                Request::ShowPanel(Panel::Signatures),
                Request::ShowPanel(Panel::Layers),
                Request::Print,
                Request::SaveAs,
            ]
        );
    }

    /// `app.execMenuItem` works in XFA scripts too: a click shows the attachments panel.
    #[test]
    fn xfa_scripts_show_the_attachments_panel() {
        let event = XfaEvent { activity: "click".into(), target: "form1[0].page1[0].go[0]".into(), ..Default::default() };
        let o = run_xfa("app.execMenuItem('ShowHideFileAttachment')", &event, &XfaDoc::default(), &super::xfa_model::form(), Limits::default());
        assert_eq!(o.error, None, "{o:?}");
        assert!(o.effects.contains(&XfaEffect::ShowPanel(Panel::Attachments)), "{:?}", o.effects);
    }
}

/// The check XFA forms run on opening: without both globals, or with a version below 2.8, it
/// alerts that the viewer can't show the form.
const XFA_CHECK: &str = "if (typeof(xfa_installed) == 'undefined' || typeof(xfa_version) == 'undefined' || xfa_version < 2.8) app.alert('old viewer'); \
                         event.value = typeof xfa_installed + ' ' + typeof xfa_version + ' ' + xfa_version;";

/// An XFA form sees `xfa_installed` (true) and `xfa_version` (3.5), so the check passes.
#[test]
fn an_xfa_form_sees_the_xfa_plugin_installed() {
    let xfa = DocInfo { xfa: true, ..doc() };
    let o = run(XFA_CHECK, &Event::doc("Open"), &xfa, &fields(), &[], Limits::default());
    assert_eq!(o.error, None);
    assert_eq!(o.value, "boolean number 3.5");
    assert!(o.alerts.is_empty(), "{:?}", o.alerts);
    let o = run("event.value = String(xfa_installed);", &Event::doc("Open"), &xfa, &fields(), &[], Limits::default());
    assert_eq!(o.value, "true");
}

/// A form without XFA sees `xfa_version` but no `xfa_installed`, so the check alerts.
#[test]
fn a_plain_form_sees_the_xfa_version_but_not_installed() {
    let o = go(XFA_CHECK, &Event::doc("Open"));
    assert_eq!(o.error, None);
    assert_eq!(o.value, "undefined number 3.5");
    assert_eq!(o.alerts, [Message::plain("old viewer")]);
}

/// A document with a hidden template `More` and a visible named page `Cover` (#1429).
fn templated() -> DocInfo {
    DocInfo { templates: vec![("More".into(), true), ("Cover".into(), false)], ..doc() }
}

fn run_templated(script: &str) -> Outcome {
    run(script, &Event::field("Mouse Up", "agree", ""), &templated(), &fields(), &[], Limits::default())
}

#[test]
fn templates_are_listed_and_found_by_name() {
    let o = run_templated(
        "var t = this.getTemplate('More'); \
         console.println(this.templates.length + ' ' + this.templates[1].name + ' ' + t.name + ' ' + t.hidden + ' ' + this.getTemplate('Cover').hidden + ' ' + this.getTemplate('Nope'));",
    );
    assert_eq!(o.error, None);
    assert_eq!(o.console, ["2 Cover More true false null"]);
}

/// Reusing template contents is unsupported, so report it without losing the page (#8694).
#[test]
fn template_spawn_reports_ignored_contents_reuse() {
    let o = run_templated(
        "var t = getTemplate('More');
        t.spawn(1, false, false); t.spawn(1, false, false, null); t.spawn(1, false, false, {});
        t.spawn({nPage:1, bRename:false, bOverlay:false, get oXObject(){throw 1}});
        spawnPageFromTemplate('More',1,false,false,{});
        spawnPageFromTemplate({cTemplate:'More',nPage:1,bRename:false,bOverlay:false,get oXObject(){throw 1}})",
    );
    assert_eq!(o.error, None);
    assert_eq!(o.console.len(), 4);
    assert!(o.console.iter().all(|m| m.contains("oXObject")));
    assert_eq!(o.requests, vec![Request::SpawnTemplate { name: "More".into(), page: 1, rename: false, overlay: false }; 6]);
}

/// A named null or undefined `oXObject` (what an earlier spawn returned) is no contents to ignore,
/// as when passed by position; a throwing Proxy trap never runs and never fails the spawn.
#[test]
fn template_spawn_named_empty_contents_is_not_reported() {
    let o = run_templated(
        "var t = getTemplate('More'); var xo = t.spawn(1, false, false);
        t.spawn({nPage:1, bRename:false, bOverlay:false, oXObject:xo});
        t.spawn({nPage:1, bRename:false, bOverlay:false, oXObject:undefined});
        spawnPageFromTemplate({cTemplate:'More',nPage:1,bRename:false,bOverlay:false,oXObject:null});
        var base = {oXObject:{}};
        t.spawn(Object.assign(Object.create(base), {nPage:1, bRename:false, bOverlay:false}));
        t.spawn(new Proxy({nPage:1, bRename:false, bOverlay:false}, {has(){throw 1}}));",
    );
    assert_eq!(o.error, None);
    assert_eq!(o.console.len(), 2);
    assert!(o.console.iter().all(|m| m.contains("oXObject")));
    assert_eq!(o.requests.len(), 6);
}

#[test]
fn spawn_asks_for_a_page_from_the_template() {
    let o = run_templated("getTemplate('More').spawn(2, false, false);");
    assert_eq!(o.requests, [Request::SpawnTemplate { name: "More".into(), page: 2, rename: false, overlay: false }]);
    // As in Acrobat: page 0, renamed and laid over unless asked otherwise.
    let o = run_templated("getTemplate('More').spawn();");
    assert_eq!(o.requests, [Request::SpawnTemplate { name: "More".into(), page: 0, rename: true, overlay: true }]);
    // The arguments by name.
    let o = run_templated("getTemplate('More').spawn({ nPage: 1, bOverlay: false });");
    assert_eq!(o.requests, [Request::SpawnTemplate { name: "More".into(), page: 1, rename: true, overlay: false }]);
}

#[test]
fn spawn_page_from_template_takes_its_arguments_both_ways() {
    let o = run_templated("this.spawnPageFromTemplate('More', 3, false, false);");
    assert_eq!(o.requests, [Request::SpawnTemplate { name: "More".into(), page: 3, rename: false, overlay: false }]);
    let o = run_templated("this.spawnPageFromTemplate({ cTemplate: 'More', nPage: 1, bRename: false, bOverlay: false });");
    assert_eq!(o.requests, [Request::SpawnTemplate { name: "More".into(), page: 1, rename: false, overlay: false }]);
    let o = run_templated("this.spawnPageFromTemplate('Nope', 1);");
    assert!(o.error.as_deref().is_some_and(|e| e.contains("Nope")), "{o:?}");
    assert!(o.requests.is_empty());
}

#[test]
fn hiding_and_showing_a_template_is_asked_for_and_read_back() {
    let o = run_templated("var t = getTemplate('More'); t.hidden = false; console.println(t.hidden);");
    assert_eq!(o.requests, [Request::SetTemplateHidden { name: "More".into(), hidden: false }]);
    assert_eq!(o.console, ["false"]);
}

/// Page numbers that aren't one land on the first page or past the last, where the document
/// clamps them.
#[test]
fn spawn_pages_that_are_not_numbers_are_clamped() {
    for (arg, page) in [("NaN", 0), ("-5", 0), ("Infinity", usize::MAX), ("-Infinity", 0), ("1e300", usize::MAX), ("'2'", 2)] {
        let o = run_templated(&format!("getTemplate('More').spawn({arg}, true, false);"));
        assert_eq!(o.requests, [Request::SpawnTemplate { name: "More".into(), page, rename: true, overlay: false }], "{arg}");
    }
}

/// A template name longer than a console line is asked for whole, never clipped: a cut name
/// could name another template.
#[test]
fn long_template_names_are_asked_for_whole() {
    let long = "T".repeat(5000);
    let doc = DocInfo { templates: vec![(long.clone(), true)], ..doc() };
    let script = "var t = this.templates[0]; t.spawn(0, false, false); t.hidden = false;";
    let o = run(script, &Event::field("Mouse Up", "agree", ""), &doc, &fields(), &[], Limits::default());
    assert_eq!(o.error, None);
    assert_eq!(
        o.requests,
        [
            Request::SpawnTemplate { name: long.clone(), page: 0, rename: false, overlay: false },
            Request::SetTemplateHidden { name: long, hidden: false },
        ]
    );
}

/// Arrays assigned to several fields are held to one run-wide budget, and replacing a field's
/// array frees its charge.
#[test]
fn retained_array_text_is_charged_across_fields() {
    let fill = "var s = 'x'; while (s.length < 65536) s += s; var a = []; for (var i = 0; i < 320; i++) a.push(s);";
    let one = |tail: &str| go(&format!("{fill} {tail}"), &Event::field("Calculate", "total", ""));
    let o = one("getField('qty').textColor = a; getField('qty').textColor = a; getField('zip').textColor = ['RGB'];");
    assert_eq!(o.error, None, "replacing an array frees its charge: {:?}", o.error);
    let o = one("getField('qty').textColor = a; getField('zip').fillColor = a;");
    assert!(o.error.as_deref().is_some_and(|e| e.contains("hold more than")), "{:?}", o.error);
}

#[test]
fn string_arrays_refuse_aggregate_text_before_request_clipping() {
    let o = go("resetForm(new Array(65).fill('x'.repeat(1 << 19)));", &Event::doc("Console"));
    assert!(o.error.as_deref().is_some_and(|e| e.contains("string array byte limit")), "{:?}", o.error);
    assert!(o.requests.is_empty() && o.changed.is_empty());
}

#[test]
fn reset_call_limit_precedes_argument_conversion_and_survives_catches() {
    let o = go("for(var i=0;i<64;i++)resetForm();resetForm([{toString(){throw Error('argument read');}}]);", &Event::doc("Console"));
    assert!(o.error.as_deref().is_some_and(|e| e.contains("reset call limit")), "{:?}", o.error);
    assert_eq!(o.requests.iter().filter(|r| matches!(r, Request::Reset(_))).count(), 64);
}

#[test]
fn caught_reset_limit_cannot_admit_additional_resets() {
    let out = go("for(var i=0;i<10000;i++){try{resetForm();}catch(e){}} getField('price').value=99;", &Event::doc("Console"));
    assert_eq!(out.error, None);
    assert!(out.reset_limit_exceeded);
    assert_eq!(out.requests.iter().filter(|r| matches!(r, Request::Reset(_))).count(), 64);
}

#[test]
fn af_simple_calculate_expands_groups_and_duplicate_names() {
    let fields = vec![
        FieldState::new("row.0", FieldType::Text, vec!["2".into()]),
        FieldState::new("row.1", FieldType::Text, vec!["3".into()]),
        FieldState::new("row.1", FieldType::Text, vec!["5".into()]),
        FieldState::new("rowExtra", FieldType::Text, vec!["100".into()]),
        // A multiple-selection list counts its first value, as the native Simple calculation does.
        FieldState::new("picks", FieldType::ListBox, vec!["4".into(), "6".into()]),
    ];
    for (op, names, expected) in [
        ("SUM", "['row']", 10.0),
        ("SUM", "['row.1']", 8.0),
        ("SUM", "['row','row.1']", 18.0),
        ("PRD", "['row']", 30.0),
        ("AVG", "['row']", 10.0 / 3.0),
        ("MIN", "['row']", 2.0),
        ("MAX", "['row']", 5.0),
        ("SUM", "['picks']", 4.0),
        ("MAX", "['picks']", 4.0),
        ("SUM", "['missing']", 0.0),
        ("PRD", "['missing']", 0.0),
        ("AVG", "['missing']", 0.0),
        ("MIN", "[]", 0.0),
        ("MAX", "[]", 0.0),
    ] {
        let script = format!("event.value=AFSimple_Calculate('{op}',{names});event.value;");
        let out = run(&script, &Event::field("Calculate", "out", ""), &Default::default(), &fields, &[], Default::default());
        assert_eq!(out.error, None, "{script}");
        assert!((out.result.unwrap().parse::<f64>().unwrap() - expected).abs() < 1e-10, "{script}");
    }
}
#[test]
fn af_simple_calculate_bounds_selector_work_before_expansion() {
    let fields = vec![FieldState::new("n", FieldType::Text, vec!["1".into()]); 4096];
    let out =
        run("AFSimple_Calculate('SUM',new Array(4096).fill('n'));", &Event::doc("Console"), &Default::default(), &fields, &[], Default::default());
    assert!(out.error.as_deref().is_some_and(|e| e.contains("calculation field lookup exceeds")));
}

/// A link action's `event.target` is the document (#2081, ported), and the event can still be
/// serialized: the target isn't enumerable, so `JSON.stringify` doesn't walk back into it.
#[test]
fn a_link_events_target_is_the_document() {
    let link = Event { kind: "Link".into(), ..Event::doc("Mouse Up") };
    let o = go("JSON.stringify(event); JSON.stringify(this); (event.target === this) + ':' + event.type + ':' + event.name", &link);
    assert_eq!(o.error, None);
    assert_eq!(o.result.as_deref(), Some("true:Link:Mouse Up"));
    assert_eq!(go("event.target === null", &Event::doc("Console")).result.as_deref(), Some("true"), "console input keeps none");
}

/// `app.openDoc` only queues a request (the viewer asks before opening a file) and answers null;
/// another document as the base, another file system or extra options are refused (#2081).
#[test]
fn open_doc_queues_a_request_for_the_current_documents_folder_only() {
    let link = Event { kind: "Link".into(), ..Event::doc("Mouse Up") };
    for call in [
        "app.openDoc({cPath:'other.pdf',oDoc:this})",
        "app.openDoc('other.pdf',this)",
        "app.openDoc('other.pdf',event.target)",
        "app.openDoc({cPath:'other.pdf',oDoc:this,cFS:''})",
        "app.openDoc('other.pdf',null)",
        "app.openDoc({cPath:'other.pdf'},null,undefined)",
    ] {
        let o = go(&format!("getField('price').value='17'; {call} === null"), &link);
        assert_eq!(o.error, None, "{call}");
        assert_eq!(o.result.as_deref(), Some("true"), "{call}");
        assert_eq!(o.requests, [Request::OpenDoc("other.pdf".into())], "{call}");
    }
    for call in [
        "app.openDoc({cPath:'other.pdf',oDoc:{}})",
        "app.openDoc('other.pdf',{})",
        "app.openDoc('other.pdf',Object.create(this))",
        "app.openDoc('other.pdf',new Proxy(this,{}))",
        "app.openDoc('other.pdf',getField('price'))",
        "app.openDoc('other.pdf',this,true)",
        "app.openDoc({cPath:'other.pdf',oDoc:this,cFS:'CHTTP'})",
        "app.openDoc({cPath:'other.pdf'},this)",
        "app.openDoc('')",
    ] {
        let o = go(call, &link);
        assert!(o.error.as_deref().is_some_and(|e| e.contains("openDoc")), "{call}: {:?}", o.error);
        assert!(o.requests.is_empty(), "{call}");
    }
}

/// A popup menu with no items answers null without asking, so the next menu still gets its own
/// answer, and empty menus count toward the prompt limit (#2081).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_empty_popup_menu_answers_null_without_asking() {
    let job = |script: &str| crate::session::Job {
        script: script.into(),
        event: Event { kind: "Link".into(), ..Event::doc("Mouse Up") },
        doc: doc(),
        fields: Arc::new(Vec::new()),
        doc_scripts: Vec::new(),
        calculations: Vec::new(),
        timer: None,
    };
    let mut s = crate::session::ScriptSession::default();
    let o = s.run(
        job("var a = app.popUpMenuEx(); var b = app.popUpMenuEx({cName:'B', cReturn:'b'}); app.popUpMenuEx.apply(app, []); String(a) + ':' + b"),
        &[Some("b".into())],
    );
    assert_eq!(o.error, None);
    assert_eq!(o.result.as_deref(), Some("null:b"));
    let o = s.run(job("for (var i = 0; i < 33; i++) app.popUpMenuEx();"), &[]);
    assert!(o.error.as_deref().is_some_and(|e| e.contains("too many interactive prompts")), "{:?}", o.error);
}

/// A page request still returns every layer and reports the limitation (#8713).
#[test]
fn layer_page_filter_reports_document_wide_results() {
    let d = DocInfo { layers: vec![crate::Layer { name: "Plan".into(), ..Default::default() }], ..doc() };
    // Each call runs on its own, so a notice is traced to the argument that made it.
    for (argument, notices) in [("", 0), ("null", 0), ("undefined", 0), ("-1", 0), ("0", 1)] {
        let script = format!("getOCGs({argument})[0].name");
        let o = run(&script, &Event::doc("Console"), &d, &[], &[], Default::default());
        assert_eq!(o.error, None, "{script}");
        assert_eq!(o.result.as_deref(), Some("Plan"), "{script}");
        assert_eq!(o.console.len(), notices, "{script}: {:?}", o.console);
        assert!(o.console.iter().all(|line| line.contains("getOCGs")), "{script}: {:?}", o.console);
        assert!(o.layers.is_empty(), "{script}");
    }
}

/// `getOCGs` lists the document's layers; setting `state` turns one, which the run reports, and
/// a document without layers gives `null` (#169, from #4751).
#[test]
fn get_ocgs_lists_layers_and_reports_the_ones_a_script_turns() {
    let layers =
        vec![crate::Layer { name: "Frame 1".into(), on: true, initial: true }, crate::Layer { name: "Frame 2".into(), on: false, initial: false }];
    let layered = DocInfo { layers, ..doc() };
    let out = run(
        "var o = this.getOCGs(); var before = o.map(function (l) { return l.name + '=' + l.state + '/' + l.initState; }).join(','); \
         o[0].state = false; o[1].state = true; before + ' ' + o[1].state;",
        &Event::doc("Console"),
        &layered,
        &[],
        &[],
        Default::default(),
    );
    assert_eq!(out.error, None);
    assert_eq!(out.result.as_deref(), Some("Frame 1=true/true,Frame 2=false/false true"));
    assert_eq!(out.layers, [(0, false), (1, true)]);
    let none = run("this.getOCGs() === null;", &Event::doc("Console"), &doc(), &[], &[], Default::default());
    assert_eq!(none.result.as_deref(), Some("true"));
}

/// `toSource` writes plain state as a JavaScript literal of the same value (#269, from #344).
/// Scripts here can't `eval` it back (strings never compile), so the exact text is checked.
#[test]
fn to_source_writes_plain_state_as_a_literal() {
    let event = Event::doc("Console");
    let out = go(
        "var v = {tab: 2, name: 'a \"q\"\\n', on: true, none: null, list: ['qty', null, undefined, 1.5, [3]]}; \
         [v.toSource(), [1, 'x'].toSource(), ({}).toSource()].join('|');",
        &event,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.result.as_deref(),
        Some(r#"({"tab":2, "name":"a \"q\"\n", "on":true, "none":null, "list":["qty", null, undefined, 1.5, [3]]})|[1, "x"]|({})"#)
    );
    assert!(go("Object.keys({}).indexOf('toSource') < 0 && !({}).propertyIsEnumerable('toSource');", &event).result.as_deref() == Some("true"));
}

/// `toSource` refuses what it can't write faithfully or within its bounds, with an error the
/// script can catch.
#[test]
fn to_source_refuses_cycles_functions_and_oversized_state() {
    let event = Event::doc("Console");
    for (script, expected) in [
        ("var v = {}; v.v = v; v.toSource();", "refers to itself"),
        ("({f: function () {}}).toSource();", "functions"),
        ("var v = []; v.length = 1000000; v.toSource();", "too long"),
        ("var v = []; for (var i = 0; i < 100; i++) v = [v]; v.toSource();", "nested too deeply"),
        ("var s = new Array(4097).join('x'); var v = []; for (var i = 0; i < 300; i++) v.push(s); v.toSource();", "too long"),
        ("({when: new Date(0)}).toSource();", "only plain objects"),
        ("[/x/].toSource();", "only plain objects"),
        ("function C() { this.a = 1; } new C().toSource();", "only plain objects"),
        ("var v = JSON.parse('{\"__proto__\": 1}'); v.toSource();", "__proto__"),
    ] {
        let out = go(script, &event);
        assert!(out.error.as_deref().is_some_and(|e| e.contains(expected)), "{script}: {out:?}");
    }
    let out = go("try { var v = {}; v.v = v; v.toSource(); 'no'; } catch (e) { 'caught'; }", &event);
    assert_eq!(out.result.as_deref(), Some("caught"));
}

/// `setItems` replaces a choice field's items (text, or [text, export] pairs), keeping the value
/// when an item still has it; `setAction` records the script for its trigger, the last one
/// winning. Both refuse what they can't do.
#[test]
fn set_items_and_set_action_change_the_field() {
    let event = Event::doc("Console");
    let out = go(
        "var f = getField('size'); f.setItems([['Medium', 'm'], 'Huge', ['Tiny']]); \
         f.setAction('OnFocus', 'console.println(1)'); f.setAction('OnFocus', 'console.println(2)'); f.setAction('Keystroke', 'event.rc = true;'); \
         [f.numItems, f.getItemAt(1, true), f.getItemAt(2, false), f.value].join('|');",
        &event,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.result.as_deref(), Some("3|Huge|Tiny|m"));
    let size = out.changed.iter().find(|f| f.name == "size").unwrap();
    assert_eq!(size.options, [("m".into(), "Medium".into()), ("Huge".into(), "Huge".into()), ("Tiny".into(), "Tiny".into())]);
    assert_eq!(size.actions, [("OnFocus".into(), "console.println(2)".into()), ("Keystroke".into(), "event.rc = true;".into())]);

    let out = go("var f = getField('size'); f.setItems(['a', 'b']); f.value;", &event);
    assert_eq!(out.result.as_deref(), Some("a"), "the old value is gone: the first item's");

    for (script, expected) in [
        ("getField('price').setItems(['a']);", "not a combo box or list box"),
        ("getField('size').setItems('a');", "needs an array"),
        ("var a = []; a.length = 20000; getField('size').setItems(a);", "at most"),
        ("getField('size').setAction('Explode', 'x');", "unknown trigger"),
    ] {
        let out = go(script, &event);
        assert!(out.error.as_deref().is_some_and(|e| e.contains(expected)), "{script}: {out:?}");
    }
}

/// Queued `async`/`await` continuations and `.then` microtasks drain before the run's outcome is
/// collected, in both one-off runs and retained document sessions (#8722).
#[test]
fn async_await_and_promise_then_run_before_outcome_is_collected() {
    let event = Event::doc("Console");
    let out = go(
        "async function fill() { getField('qty').value = '1'; await null; getField('total').value = '2'; } \
         fill(); \
         Promise.resolve().then(function () { console.println('done'); });",
        &event,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.changed.iter().find(|f| f.name == "qty").map(|f| f.value.as_slice()), Some(&["1".to_string()][..]));
    assert_eq!(out.changed.iter().find(|f| f.name == "total").map(|f| f.value.as_slice()), Some(&["2".to_string()][..]));
    assert_eq!(out.console, ["done"]);

    let mut session = crate::session::ScriptSession::default();
    let job = crate::session::Job {
        script: "async function step() { await null; getField('qty').value = ready ? 'ok' : 'missing'; } step();".into(),
        event,
        doc: doc(),
        fields: Arc::new(fields()),
        doc_scripts: vec!["var ready = false; Promise.resolve().then(function () { ready = true; });".into()],
        calculations: Vec::new(),
        timer: None,
    };
    let out = session.run(job, &[]);
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.changed.iter().find(|f| f.name == "qty").map(|f| f.value.as_slice()), Some(&["ok".to_string()][..]));
}

/// An unhandled promise rejection fails the run with its reason, while a handled one succeeds and
/// neither leaks into later jobs of a retained session.
#[test]
fn unhandled_promise_rejection_reports_an_error_while_handled_rejection_does_not() {
    let event = Event::doc("Console");
    let handled = go("Promise.reject('boom').catch(function (e) { console.println(e); });", &event);
    assert_eq!(handled.error, None, "{handled:?}");
    assert_eq!(handled.console, ["boom"]);

    let mut session = crate::session::ScriptSession::default();
    let make_job = |script: &str| crate::session::Job {
        script: script.into(),
        event: event.clone(),
        doc: doc(),
        fields: Arc::new(fields()),
        doc_scripts: Vec::new(),
        calculations: Vec::new(),
        timer: None,
    };
    let rejected = session.run(make_job("async function fail() { throw new Error('boom'); } fail();"), &[]);
    assert!(rejected.error.as_deref().is_some_and(|e| e.contains("unhandled promise rejection") && e.contains("boom")), "{rejected:?}");

    let next = session.run(make_job("1 + 1"), &[]);
    assert_eq!(next.error, None, "{next:?}");
    assert_eq!(next.result.as_deref(), Some("2"));
}

/// An unbounded microtask chain hits the promise job cap and a synchronous throw clears pending
/// microtasks, leaving the retained session clean for subsequent jobs.
#[test]
fn infinite_promise_microtask_chain_and_sync_throw_do_not_hang_or_leak() {
    let event = Event::doc("Console");
    let mut session = crate::session::ScriptSession::default();
    let make_job = |script: &str| crate::session::Job {
        script: script.into(),
        event: event.clone(),
        doc: doc(),
        fields: Arc::new(fields()),
        doc_scripts: Vec::new(),
        calculations: Vec::new(),
        timer: None,
    };

    let spun = session.run(make_job("function spin() { Promise.resolve().then(spin); } spin();"), &[]);
    assert!(spun.error.as_deref().is_some_and(|e| e.contains("promise job limit")), "{spun:?}");

    let threw = session.run(make_job("Promise.resolve().then(function () { leaked = true; }); throw new Error('sync');"), &[]);
    assert!(threw.error.as_deref().is_some_and(|e| e.contains("sync")), "{threw:?}");

    let clean = session.run(make_job("typeof leaked"), &[]);
    assert_eq!(clean.error, None, "{clean:?}");
    assert_eq!(clean.result.as_deref(), Some("undefined"));
}

/// Handling rejected promises past the 64-entry tracked list succeeds once every rejection is
/// handled (including via `Promise.all`), while leaving an overflowed rejection unhandled still
/// fails even if the first 64 tracked promises attach handlers.
#[test]
fn unhandled_promise_rejection_tracking_overflow_reports_an_error() {
    let event = Event::doc("Console");
    let ok =
        go("var ps = []; for (var i = 0; i < 64; i++) ps.push(Promise.reject(i)); for (var i = 0; i < 64; i++) ps[i].catch(function () {});", &event);
    assert_eq!(ok.error, None, "{ok:?}");

    let all_handled_over_limit =
        go("var ps = []; for (var i = 0; i < 80; i++) ps.push(Promise.reject(i)); Promise.all(ps).catch(function () {});", &event);
    assert_eq!(all_handled_over_limit.error, None, "{all_handled_over_limit:?}");

    let overflow =
        go("var ps = []; for (var i = 0; i < 65; i++) ps.push(Promise.reject(i)); for (var i = 0; i < 64; i++) ps[i].catch(function () {});", &event);
    assert!(overflow.error.as_deref().is_some_and(|e| e.contains("rejection tracking limit")), "{overflow:?}");

    // Handling a stale rejected promise from an earlier run must not consume a later run's
    // overflow count.
    let mut session = crate::session::ScriptSession::default();
    let make_job = |script: &str| crate::session::Job {
        script: script.into(),
        event: event.clone(),
        doc: doc(),
        fields: Arc::new(fields()),
        doc_scripts: Vec::new(),
        calculations: Vec::new(),
        timer: None,
    };
    let first = session.run(make_job("globalThis.old = Promise.reject('old');"), &[]);
    assert!(first.error.as_deref().is_some_and(|e| e.contains("unhandled promise rejection")), "{first:?}");
    let second = session.run(
        make_job(
            "var ps = []; for (var i = 0; i < 65; i++) ps.push(Promise.reject(i)); old.catch(function () {}); for (var i = 0; i < 64; i++) ps[i].catch(function () {});",
        ),
        &[],
    );
    assert!(second.error.as_deref().is_some_and(|e| e.contains("rejection tracking limit")), "{second:?}");
}

/// When the global object graph exceeds the fingerprint cap, a stable `event.value` whose
/// `toString()` queues a no-op microtask still settles instead of hitting the refresh limit, while
/// a conversion that keeps returning different values still reports an error.
#[test]
fn unavailable_world_fingerprint_settles_stable_values_and_rejects_changing_ones() {
    let event = Event::field("Format", "total", "0");
    let stable = go(
        "for (var i = 0; i < 130; i++) globalThis['extra' + i] = {}; \
         event.value = { toString: function () { Promise.resolve().then(function () {}); return 'ok'; } };",
        &event,
    );
    assert_eq!(stable.error, None, "{stable:?}");
    assert_eq!(stable.value, "ok");

    let unstable = go(
        "var n = 0; for (var i = 0; i < 130; i++) globalThis['extra' + i] = {}; \
         event.value = { toString: function () { Promise.resolve().then(function () {}); return String(++n); } };",
        &event,
    );
    assert!(unstable.error.as_deref().is_some_and(|e| e.contains("did not settle")), "{unstable:?}");

    let oversized_raw = go(
        "var v = { n: 0, toString: function () { Promise.resolve().then(function () { v.n++; }); return String(Math.floor(this.n / 2)); } }; \
         for (var i = 0; i < 130; i++) v['c' + i] = {}; \
         event.value = v;",
        &event,
    );
    assert!(oversized_raw.error.as_deref().is_some_and(|e| e.contains("did not settle")), "{oversized_raw:?}");

    let mutated_global_under_truncation = go(
        "globalThis.n = 0; globalThis.arr = []; for (var i = 0; i < 129; i++) globalThis.arr.push({}); \
         event.value = { toString: function () { Promise.resolve().then(function () { globalThis.n++; }); return String(Math.floor(globalThis.n / 2)); } };",
        &event,
    );
    assert!(mutated_global_under_truncation.error.as_deref().is_some_and(|e| e.contains("did not settle")), "{mutated_global_under_truncation:?}");
}

/// Nested `calculateNow()` drains its own microtasks with its own calculation event, discards
/// jobs from a failed calculation rollback without dropping outer jobs, and refuses `openDoc`.
#[test]
fn calculate_now_isolates_microtask_events_rollbacks_and_open_doc_requests() {
    let calculations = vec![
        (0, "Promise.resolve().then(function () { event.value = 'calc-async'; });".into()),
        (
            1,
            "getField('qty').value = '99'; Promise.resolve().then(function () { getField('zip').value = '99999'; }); throw new Error('bad-calc');"
                .into(),
        ),
        (2, "Promise.resolve().then(function () { app.openDoc('other.pdf'); });".into()),
    ];
    let state = Arc::new(vec![
        FieldState::new("good", FieldType::Text, vec![]),
        FieldState::new("bad", FieldType::Text, vec![]),
        FieldState::new("opener", FieldType::Text, vec![]),
        FieldState::new("qty", FieldType::Text, vec!["4".into()]),
        FieldState::new("zip", FieldType::Text, vec!["02134".into()]),
    ]);
    let mut event = Event::doc("Mouse Up");
    event.kind = "Button".into();
    let outcome = run_shared_calculations(
        "Promise.resolve().then(function () { event.value = 'outer-async'; console.println('after:' + getField('good').value); }); calculateNow();",
        &event,
        &doc(),
        state,
        &[],
        &calculations,
        Limits::default(),
    );
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert_eq!(outcome.value, "outer-async");
    assert_eq!(outcome.changed.iter().find(|f| f.name == "good").unwrap().value, ["calc-async"]);
    assert!(outcome.changed.iter().all(|f| f.name != "qty" && f.name != "zip"), "{outcome:?}");
    assert!(outcome.requests.is_empty(), "{outcome:?}");
    assert!(outcome.console.iter().any(|line| line == "after:calc-async"), "{outcome:?}");
    assert!(outcome.console.iter().any(|line| line.contains("other.pdf")), "{outcome:?}");
}

/// Microtasks queued while coercing the script result and `event.value` / `event.change` drain
/// once before host effects are collected, without re-running `toString()` hooks.
#[test]
fn outcome_coercion_microtasks_run_once_and_flush_effects() {
    let mut event = Event::field("Validate", "qty", "4");
    event.kind = "Field".into();
    let out = go(
        "var rCalls = 0, vCalls = 0; \
         event.value = { toString: function () { vCalls += 1; Promise.resolve().then(function () { console.println('from-value'); }); return 'v:' + vCalls; } }; \
         ({ toString: function () { rCalls += 1; Promise.resolve().then(function () { console.println('from-result'); }); return 'r:' + rCalls; } });",
        &event,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.result.as_deref(), Some("r:1"));
    assert_eq!(out.value, "v:1");
    assert_eq!(out.console, ["from-result", "from-value"]);
}

/// Unhandled promise rejections surface as the run's error without throwing away `event.rc`,
/// `event.value`, or `event.change` set by the script, and result conversion microtasks update
/// `event` fields while calling each `toString()` once.
#[test]
fn unhandled_rejection_keeps_event_decisions_and_result_microtasks_apply_to_event() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let rejected = go("event.rc = false; event.value = 'kept'; event.change = 'x'; Promise.reject('boom');", &keystroke);
    assert!(rejected.error.as_deref().is_some_and(|e| e.contains("unhandled promise rejection")), "{rejected:?}");
    assert!(!rejected.rc, "{rejected:?}");
    assert_eq!(rejected.value, "kept");
    assert!(rejected.value_set, "{rejected:?}");
    assert_eq!(rejected.change, "x");

    let converted = go(
        "var calls = 0; \
         ({ toString: function () { calls += 1; Promise.resolve().then(function () { event.rc = false; event.value = '9'; }); return 'res:' + calls; } });",
        &keystroke,
    );
    assert_eq!(converted.error, None, "{converted:?}");
    assert_eq!(converted.result.as_deref(), Some("res:1"));
    assert!(!converted.rc, "{converted:?}");
    assert_eq!(converted.value, "9");
}

/// Catching an outer rejected promise inside `calculateNow()` removes it from the outer scope, and
/// `calculateNow()` honors `event.rc = false` set either in an `rc` getter callback or from a
/// `value.toString()` callback without running `toString()` twice.
#[test]
fn calculate_now_clears_handled_outer_rejections_and_honors_late_rc_gates() {
    let calculations = vec![
        (0, "p.catch(function () {}); event.value = 'ok';".into()),
        (
            1,
            "var seen = 0; event.value = { toString: function () { seen += 1; Promise.resolve().then(function () { event.rc = false; console.println('seen:' + seen); }); return 'bad'; } };"
                .into(),
        ),
        (2, "var logged = false; Object.defineProperty(event, 'rc', { get: function () { if (!logged) { logged = true; Promise.resolve().then(function () { console.println('rc-getter-job'); }); } return false; } }); event.value = 'skipped';".into()),
    ];
    let state = Arc::new(vec![
        FieldState::new("a", FieldType::Text, vec![]),
        FieldState::new("b", FieldType::Text, vec!["orig-b".into()]),
        FieldState::new("c", FieldType::Text, vec!["orig-c".into()]),
    ]);
    let outcome = run_shared_calculations(
        "var p = Promise.reject('later'); calculateNow();",
        &Event::doc("Console"),
        &doc(),
        state,
        &[],
        &calculations,
        Limits::default(),
    );
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert_eq!(outcome.changed.iter().find(|f| f.name == "a").unwrap().value, ["ok"]);
    assert!(outcome.changed.iter().all(|f| f.name != "b" && f.name != "c"), "{outcome:?}");
    assert_eq!(outcome.console.iter().filter(|m| m.as_str() == "seen:1").count(), 1, "{outcome:?}");
    assert!(outcome.console.iter().any(|m| m.as_str() == "rc-getter-job"), "{outcome:?}");
}

/// Job-limit failures keep `event.rc = false`, an `rc` getter mutating `event.value` takes effect
/// cleanly, and an `rc` getter returning `true` inside `calculateNow()` drains its queued jobs
/// without running the getter twice.
#[test]
fn rc_getters_and_job_limit_errors_preserve_outcome_state() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let limited = go("event.rc = false; function spin() { Promise.resolve().then(spin); } spin();", &keystroke);
    assert!(limited.error.as_deref().is_some_and(|e| e.contains("promise job limit")), "{limited:?}");
    assert!(!limited.rc, "{limited:?}");

    let mutated = go(
        "var calls = 0; Object.defineProperty(event, 'rc', { get: function () { calls += 1; event.value = '9:' + calls; return true; } }); void 0;",
        &keystroke,
    );
    assert_eq!(mutated.error, None, "{mutated:?}");
    assert!(mutated.rc, "{mutated:?}");
    assert_eq!(mutated.value, "9:1");
    assert!(mutated.value_set, "{mutated:?}");

    // A queued job changing the value returned by an `event.rc` getter must veto the run.
    let getter_veto = go(
        "var allow = true; Object.defineProperty(event, 'rc', { configurable: true, get: function () { return allow; } }); \
         event.value = { toString: function () { Promise.resolve().then(function () { allow = false; }); return 'vetoed'; } }; void 0;",
        &keystroke,
    );
    assert_eq!(getter_veto.error, None, "{getter_veto:?}");
    assert!(!getter_veto.rc, "{getter_veto:?}");

    // An `event.rc` getter queueing a finite job (such as a first-read logging job) settles once
    // a read queues no further jobs, while a getter whose queued job flips `allow` to `false`
    // prevents `calculateNow()` from committing.
    let calculations = vec![
        (
            0,
            "var reads = 0; Object.defineProperty(event, 'rc', { get: function () { reads += 1; var n = reads; if (n === 1) Promise.resolve().then(function () { getField('log').value = 'reads:' + n; }); return true; } }); event.value = 'calc';"
                .into(),
        ),
        (
            1,
            "var ok = true; Object.defineProperty(event, 'rc', { configurable: true, get: function () { return ok; } }); \
             event.value = { toString: function () { Promise.resolve().then(function () { ok = false; }); return 'dropped'; } };"
                .into(),
        ),
    ];
    let state = Arc::new(vec![
        FieldState::new("a", FieldType::Text, vec![]),
        FieldState::new("b", FieldType::Text, vec!["keep".into()]),
        FieldState::new("log", FieldType::Text, vec![]),
    ]);
    let calc_out = run_shared_calculations("calculateNow();", &Event::doc("Console"), &doc(), state, &[], &calculations, Limits::default());
    assert_eq!(calc_out.error, None, "{calc_out:?}");
    assert_eq!(calc_out.changed.iter().find(|f| f.name == "a").unwrap().value, ["calc"]);
    assert!(calc_out.changed.iter().all(|f| f.name != "b"), "getter veto must not commit field b: {calc_out:?}");
    assert!(calc_out.changed.iter().find(|f| f.name == "log").unwrap().value[0].starts_with("reads:"), "{calc_out:?}");

    // First rc read queues a no-op, second queues a veto: must still observe rc = false.
    let delayed_veto = go(
        "var reads = 0, allow = true; \
         Object.defineProperty(event, 'rc', { configurable: true, get: function () { \
             reads += 1; \
             if (reads === 1) Promise.resolve().then(function () {}); \
             else if (reads === 2) Promise.resolve().then(function () { allow = false; }); \
             return allow; \
         } }); void 0;",
        &keystroke,
    );
    assert_eq!(delayed_veto.error, None, "{delayed_veto:?}");
    assert!(!delayed_veto.rc, "{delayed_veto:?}");
}

/// Custom getters on `event.value` / `event.change` revalidate when intervening callbacks mutate
/// state, converge when constant (even under truncated world fingerprints), and fail rollback when
/// an inherited property is hidden behind a `Proxy`.
#[test]
fn custom_getters_proxy_rollback_and_truncated_world_settle_safely() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    keystroke.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    // Custom event.value getter updated by event.change job must revalidate to 'final'.
    let custom_val_revalidated = go(
        "var v = 'old'; \
         Object.defineProperty(event, 'value', { configurable: true, get: function () { return v; } }); \
         event.change = { toString: function () { Promise.resolve().then(function () { v = 'final'; }); return 'c'; } }; void 0;",
        &keystroke,
    );
    assert_eq!(custom_val_revalidated.error, None, "{custom_val_revalidated:?}");
    assert_eq!(custom_val_revalidated.value, "final");

    // event.change updated by a late rc getter installed during change conversion must be re-read.
    let late_rc_updates_change = go(
        "event.change = { toString: function () { \
             Object.defineProperty(event, 'rc', { configurable: true, get: function () { event.change = 'after'; return true; } }); \
             return 'before'; \
         } }; void 0;",
        &keystroke,
    );
    assert_eq!(late_rc_updates_change.error, None, "{late_rc_updates_change:?}");
    assert_eq!(late_rc_updates_change.change, "after");

    // Plain 130-child event.value with constant toString() and no queued jobs must settle cleanly.
    let big_stable_raw = go(
        "var big = { toString: function () { return 'stable'; } }; \
         for (var i = 0; i < 130; i++) big['k' + i] = {}; \
         event.value = big; void 0;",
        &keystroke,
    );
    assert_eq!(big_stable_raw.error, None, "{big_stable_raw:?}");
    assert_eq!(big_stable_raw.value, "stable");

    // Mutating a property on event.value.toString from an event.change job must invalidate the cache.
    let callable_prop_mutated = go(
        "function fmt() { return fmt.label; } fmt.label = 'old'; \
         event.value = { toString: fmt }; \
         event.change = { toString: function () { Promise.resolve().then(function () { fmt.label = 'new'; }); return 'c'; } }; void 0;",
        &keystroke,
    );
    assert_eq!(callable_prop_mutated.error, None, "{callable_prop_mutated:?}");
    assert_eq!(callable_prop_mutated.value, "new");

    // Failed calculation whose outer event inherits rc through a Proxy cannot verify rollback.
    let proxy_rollback = run_shared_calculations(
        "var target = { rc: true }; var proxy = new Proxy(target, {}); \
         delete event.rc; Object.setPrototypeOf(event, proxy); \
         globalThis.proxyTarget = target; calculateNow(); void 0;",
        &keystroke,
        &doc(),
        Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]),
        &[],
        &[(0, "proxyTarget.rc = false; throw new Error('fail-calc');".into())],
        Limits::default(),
    );
    assert!(proxy_rollback.execution_refused, "{proxy_rollback:?}");
    assert!(proxy_rollback.error.is_some(), "{proxy_rollback:?}");

    // Two constant custom getters on event.value and event.change with no queued jobs must converge,
    // even when unrelated global objects push the world fingerprint past the 128-object cap.
    let two_getters = go(
        "var padding = []; for (var i = 0; i < 130; i++) padding.push({}); \
         Object.defineProperty(event, 'value', { configurable: true, get: function () { return 'val'; } }); \
         Object.defineProperty(event, 'change', { configurable: true, get: function () { return 'chg'; } }); void 0;",
        &keystroke,
    );
    assert_eq!(two_getters.error, None, "{two_getters:?}");
    assert_eq!(two_getters.value, "val");
    assert_eq!(two_getters.change, "chg");

    // Mutating backing state inside a custom event.change getter on read 2 must not return stale 'old'.
    let mutating_change_getter = go(
        "var v = 'old', reads = 0; \
         Object.defineProperty(event, 'value', { configurable: true, get: function () { return v; } }); \
         Object.defineProperty(event, 'change', { configurable: true, get: function () { if (++reads === 2) v = 'new'; return 'c'; } }); void 0;",
        &keystroke,
    );
    assert!(mutating_change_getter.error.is_some() || mutating_change_getter.value == "new", "{mutating_change_getter:?}");

    // An rc getter whose 10th read queues a veto on a callable property must not succeed with stale rc = true.
    let tenth_read_veto = go(
        "function gate() {} gate.reads = 0; gate.allow = true; \
         Object.defineProperty(event, 'rc', { configurable: true, get: function () { \
             gate.reads += 1; \
             Promise.resolve().then(function () { if (gate.reads === 10) gate.allow = false; }); \
             return gate.allow; \
         } }); void 0;",
        &keystroke,
    );
    assert!(!tenth_read_veto.rc || tenth_read_veto.error.is_some(), "{tenth_read_veto:?}");

    // A custom event.change getter mutating the object stored in event.value must revalidate value.
    let change_getter_mutates_value_obj = go(
        "event.value = { label: 'old', toString: function () { return this.label; } }; \
         Object.defineProperty(event, 'change', { configurable: true, get: function () { event.value.label = 'new'; return 'c'; } }); void 0;",
        &keystroke,
    );
    assert_eq!(change_getter_mutates_value_obj.error, None, "{change_getter_mutates_value_obj:?}");
    assert_eq!(change_getter_mutates_value_obj.value, "new");
}

/// Failed calculations refuse recovery when an outer `event.value` object was mutated in place or
/// an unremovable prototype-chain shadow remains, and restore configurable prototype-chain shadows.
#[test]
fn rollback_verifies_mutated_objects_and_prototype_shadows() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let fields = Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]);

    // 1. Mutated outer `event.value` object on calculation rollback refuses recovery, while an
    //    unchanged `event.value` object recovers cleanly.
    let mutated_outer_obj = run_shared_calculations(
        "globalThis.outer = event; event.value = { label: 'old', toString: function () { return this.label; } }; calculateNow(); void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "Promise.resolve().then(function () { outer.value.label = 'new'; }); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert!(mutated_outer_obj.execution_refused, "{mutated_outer_obj:?}");
    assert!(mutated_outer_obj.error.is_some(), "{mutated_outer_obj:?}");

    let unchanged_outer_obj = run_shared_calculations(
        "event.value = { label: 'old', toString: function () { return this.label; } }; calculateNow(); void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert!(!unchanged_outer_obj.execution_refused, "{unchanged_outer_obj:?}");
    assert_eq!(unchanged_outer_obj.error, None, "{unchanged_outer_obj:?}");
    assert_eq!(unchanged_outer_obj.value, "old");

    // 2. Configurable read-only prototype shadow is removed on rollback; non-configurable one
    //    refuses recovery.
    let setup_chain = "var base = { rc: true }; var head = Object.create(base); globalThis.head = head; \
                       delete event.rc; Object.setPrototypeOf(event, head); calculateNow(); event.rc = false; void 0;";
    let restored_shadow = run_shared_calculations(
        setup_chain,
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "Object.defineProperty(head, 'rc', { value: true, writable: false, configurable: true }); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert_eq!(restored_shadow.error, None, "{restored_shadow:?}");
    assert!(!restored_shadow.execution_refused, "{restored_shadow:?}");
    assert!(!restored_shadow.rc, "{restored_shadow:?}");

    let stuck_shadow = run_shared_calculations(
        setup_chain,
        &keystroke,
        &doc(),
        fields,
        &[],
        &[(0, "Object.defineProperty(head, 'rc', { value: true, writable: false, configurable: false }); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert!(stuck_shadow.execution_refused, "{stuck_shadow:?}");
    assert!(stuck_shadow.error.is_some(), "{stuck_shadow:?}");
}

/// Rollback recovers unchanged >128-object `event.value` graphs and aliased prototype-chain
/// objects (refusing if mutated past the 128th element), closure-captured `rc` getters observe
/// delayed vetoes, and unbounded job-queueing `rc` getters fail as unsettled.
#[test]
fn rollback_handles_large_graphs_aliased_chains_and_closure_rc_getters() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let fields = Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]);

    // Unchanged >128-object `event.value` recovers cleanly; mutating element 128 refuses recovery.
    let large_unchanged = run_shared_calculations(
        "event.value = { items: Array.from({ length: 129 }, () => ({})), toString: function () { return 'old'; } }; calculateNow(); void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert_eq!(large_unchanged.error, None, "{large_unchanged:?}");
    assert!(!large_unchanged.execution_refused, "{large_unchanged:?}");
    assert_eq!(large_unchanged.value, "old");

    let large_mutated = run_shared_calculations(
        "globalThis.outer = event; event.value = { items: Array.from({ length: 129 }, () => ({})), toString: function () { return 'old'; } }; calculateNow(); void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "outer.value.items[128].x = 1; Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert!(large_mutated.execution_refused, "{large_mutated:?}");
    assert!(large_mutated.error.is_some(), "{large_mutated:?}");

    // `event.value` referencing a restored prototype-chain object recovers once the shadow is removed.
    let aliased_chain = run_shared_calculations(
        "var base = { rc: true }; var head = Object.create(base); globalThis.head = head; \
         delete event.rc; Object.setPrototypeOf(event, head); \
         event.value = { head: head, toString: function () { return 'old'; } }; \
         calculateNow(); event.rc = false; void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "Object.defineProperty(head, 'rc', { value: true, writable: false, configurable: true }); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert_eq!(aliased_chain.error, None, "{aliased_chain:?}");
    assert!(!aliased_chain.execution_refused, "{aliased_chain:?}");
    assert_eq!(aliased_chain.value, "old");
    assert!(!aliased_chain.rc, "{aliased_chain:?}");

    // Closure-captured `remaining = 2` getter observes the delayed veto and does not commit.
    let closure_veto = run_shared_calculations(
        "calculateNow();",
        &Event::doc("Console"),
        &doc(),
        fields.clone(),
        &[],
        &[(
            0,
            "Object.defineProperty(event, 'rc', { get: (() => { let remaining = 2; return () => { const r = remaining > 0; if (r) Promise.resolve().then(() => { remaining--; }); return r; }; })() }); event.value = 'must-not-commit';"
                .into(),
        )],
        Limits::default(),
    );
    assert_eq!(closure_veto.error, None, "{closure_veto:?}");
    assert!(closure_veto.changed.is_empty(), "closure veto must not commit: {closure_veto:?}");

    // Unbounded job-queueing `event.rc` getter reports unsettled and does not commit.
    let unbounded_rc_getter = run_shared_calculations(
        "calculateNow();",
        &Event::doc("Console"),
        &doc(),
        fields,
        &[],
        &[(0, "Object.defineProperty(event, 'rc', { get: function () { Promise.resolve().then(function () {}); return true; } }); event.value = 'unsettled';".into())],
        Limits::default(),
    );
    assert_eq!(unbounded_rc_getter.error, None, "{unbounded_rc_getter:?}");
    assert!(unbounded_rc_getter.console.iter().any(|m| m.contains("did not settle")), "{unbounded_rc_getter:?}");
    assert!(unbounded_rc_getter.changed.is_empty(), "unsettled rc getter must not commit: {unbounded_rc_getter:?}");
}

/// Repeated rollback snapshots over large object graphs hit the cumulative work budget, and
/// cooperative cancellation aborts rollback traversal cleanly.
#[test]
fn rollback_traversal_respects_cumulative_work_budget_and_cancellation() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let fields: Arc<Vec<FieldState>> = (0..100).map(|i| FieldState::new(format!("f{i}"), FieldType::Text, vec![])).collect::<Vec<_>>().into();
    let calculations: Vec<(usize, String)> = (0..100).map(|i| (i, "event.value = '1';".into())).collect();

    let budget_out = run_shared_calculations(
        "event.value = { items: Array.from({ length: 500 }, () => ({ a: 1, b: 2 })) }; \
         try { calculateNow(); } catch (e) {} void 0;",
        &keystroke,
        &doc(),
        fields,
        &[],
        &calculations,
        Limits::default(),
    );
    assert!(budget_out.calculation_limit_exceeded, "{budget_out:?}");
    assert!(budget_out.error.as_deref().is_some_and(|e| e.contains("work limit")), "{budget_out:?}");

    #[cfg(not(target_arch = "wasm32"))]
    {
        struct CancelGuard;
        impl Drop for CancelGuard {
            fn drop(&mut self) {
                crate::host::set_cancel_flag(None);
            }
        }
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
        crate::host::set_cancel_flag(Some(flag));
        let _guard = CancelGuard;
        let single_field = Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]);
        let cancel_out = crate::run::run_shared_here(
            "event.value = { a: 1 }; calculateNow(); void 0;",
            &keystroke,
            &doc(),
            single_field,
            &[],
            &[(0, "event.value = '1';".into())],
            Limits::default(),
        );
        assert!(cancel_out.error.as_deref().is_some_and(|e| e.contains("within its limit")), "{cancel_out:?}");
        assert!(!cancel_out.calculation_limit_exceeded, "{cancel_out:?}");
    }
}

/// Failed prototype-chain restoration must never leave a cyclic prototype chain, while
/// reversible reordered prototype chains recover cleanly.
#[test]
fn rollback_prototype_restoration_prevents_cycles_and_recovers_reordered_chains() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let fields = Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]);

    let cycle_prevented = run_shared_calculations(
        "var b = { rc: true }; var a = Object.create(b); globalThis.a = a; globalThis.b = b; \
         delete event.rc; Object.setPrototypeOf(event, a); \
         try { calculateNow(); } catch (e) {} \
         ('missing' in a) + ':' + ('missing' in b);",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "Object.setPrototypeOf(a, null); Object.setPrototypeOf(b, a); Object.preventExtensions(b); throw new Error('boom');".into())],
        Limits::default(),
    );
    assert!(cycle_prevented.execution_refused, "{cycle_prevented:?}");
    assert!(cycle_prevented.error.is_some(), "{cycle_prevented:?}");
    assert_eq!(cycle_prevented.result.as_deref(), Some("false:false"));

    let reordered_recovered = run_shared_calculations(
        "var b = { rc: true }; var a = Object.create(b); globalThis.a = a; globalThis.b = b; \
         delete event.rc; Object.setPrototypeOf(event, a); \
         calculateNow(); \
         (Object.getPrototypeOf(a) === b) + ':' + ('missing' in a) + ':' + event.rc;",
        &keystroke,
        &doc(),
        fields,
        &[],
        &[(0, "Object.setPrototypeOf(a, null); Object.setPrototypeOf(b, a); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert_eq!(reordered_recovered.error, None, "{reordered_recovered:?}");
    assert!(!reordered_recovered.execution_refused, "{reordered_recovered:?}");
    assert_eq!(reordered_recovered.result.as_deref(), Some("true:false:true"));
    assert!(reordered_recovered.rc, "{reordered_recovered:?}");
}

/// Global padding functions must not displace backing state from the world fingerprint when a
/// custom `event.change` getter mutates state read by a custom `event.value` getter.
#[test]
fn world_fingerprint_skips_padding_functions_so_backing_state_revalidates() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    keystroke.change = "init".into();
    let out = run_shared(
        "for (var i = 0; i < 150; i++) globalThis['pad' + i] = function () {}; \
         globalThis.backing = { label: 'old' }; \
         Object.defineProperty(event, 'value', { configurable: true, get: function () { return backing.label; } }); \
         Object.defineProperty(event, 'change', { configurable: true, get: function () { backing.label = 'new'; return 'c'; } }); void 0;",
        &keystroke,
        &doc(),
        Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]),
        &[],
        Limits::default(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "new");
    assert_eq!(out.change, "c");
}

/// Oversized exotic `TypedArray` buffers and dense arrays are bounded before enumerating keys.
#[test]
fn rollback_bounds_oversized_typed_arrays_and_dense_arrays_before_enumeration() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    let fields = Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]);

    let typed_array_ok = run_shared_calculations(
        "event.value = new Uint8Array(64 * 1024 * 1024); calculateNow(); event.value = 'ok'; void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "event.value = '1';".into())],
        Limits::default(),
    );
    assert_eq!(typed_array_ok.error, None, "{typed_array_ok:?}");
    assert_eq!(typed_array_ok.value, "ok");

    let typed_array_mutated = run_shared_calculations(
        "globalThis.outer = event; \
         event.value = { buf: new Uint8Array(64 * 1024 * 1024), toString: function () { return 'ok'; } }; \
         calculateNow(); void 0;",
        &keystroke,
        &doc(),
        fields.clone(),
        &[],
        &[(0, "outer.value.buf[0] = 99; Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert!(typed_array_mutated.execution_refused, "{typed_array_mutated:?}");
    assert!(typed_array_mutated.error.is_some(), "{typed_array_mutated:?}");

    let dense_array_bounded = run_shared_calculations(
        "event.value = { arr: new Array(100000).fill(0), toString: function () { return 'ok'; } }; \
         try { calculateNow(); } catch (e) {} void 0;",
        &keystroke,
        &doc(),
        fields,
        &[],
        &[(0, "event.value = '1';".into())],
        Limits::default(),
    );
    assert!(dense_array_bounded.calculation_limit_exceeded, "{dense_array_bounded:?}");
    assert!(dense_array_bounded.error.as_deref().is_some_and(|e| e.contains("work limit")), "{dense_array_bounded:?}");
}

/// Skipping an oversized backing array during `world_fingerprint` must not authorize reusing a
/// stale cached custom getter value.
#[test]
fn skipped_oversized_backing_array_never_returns_stale_getter_value() {
    let mut keystroke = Event::field("Keystroke", "qty", "4");
    keystroke.kind = "Field".into();
    keystroke.change = "init".into();
    let out = run_shared(
        "globalThis.backing = new Array(65537).fill('old'); \
         Object.defineProperty(event, 'value', { configurable: true, get: function () { return backing[0]; } }); \
         Object.defineProperty(event, 'change', { configurable: true, get: function () { backing[0] = 'new'; return 'c'; } }); void 0;",
        &keystroke,
        &doc(),
        Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]),
        &[],
        Limits::default(),
    );
    assert!(out.error.as_deref().is_some_and(|e| e.contains("did not settle")) || out.value == "new", "{out:?}");

    let typed_out = run_shared(
        "globalThis.backing = new Uint8Array([1]); \
         Object.defineProperty(event, 'value', { configurable: true, get: function () { return String(backing[0]); } }); \
         Object.defineProperty(event, 'change', { configurable: true, get: function () { backing[0] = 2; return 'c'; } }); void 0;",
        &keystroke,
        &doc(),
        Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]),
        &[],
        Limits::default(),
    );
    assert!(typed_out.error.as_deref().is_some_and(|e| e.contains("did not settle")) || typed_out.value == "2", "{typed_out:?}");
}

/// Event value/change conversion jobs settle cleanly up to the refresh cap, reject non-settling
/// chains, roll back calculation requests/highlight changes on error, and set `execution_refused`
/// when promise jobs hit the cap.
#[test]
fn value_settlement_and_calculation_rollbacks_preserve_script_guarantees() {
    let replaced = "var n = 0; event.value = { toString: function () { n += 1; Promise.resolve().then(function () { event.value = 'final'; }); return 'initial'; } };";
    let calc_out = run_shared_calculations(
        "calculateNow();",
        &Event::doc("Console"),
        &doc(),
        Arc::new(vec![FieldState::new("a", FieldType::Text, vec![])]),
        &[],
        &[(0, replaced.into())],
        Limits::default(),
    );
    assert_eq!(calc_out.error, None, "{calc_out:?}");
    assert_eq!(calc_out.changed.iter().find(|f| f.name == "a").unwrap().value, ["final"]);
    let mut event = Event::field("Validate", "qty", "4");
    event.kind = "Field".into();
    let out = go(&format!("{replaced} void 0;"), &event);
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "final");

    // A synchronous getter is only read once when no jobs run; a refresh read whose getter queues
    // jobs is discarded before coercion; `NaN` settles cleanly without hitting the refresh cap; a
    // chain past the cap fails rather than keeping stale text.
    let single_read_getter = "var reads = 0; event.value = 'seed'; Object.defineProperty(event, 'value', { get: function () { if (++reads > 1) throw new Error('re-read'); return 'ready'; } }); void 0;";
    let out = go(single_read_getter, &event);
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "ready");

    let out = go(
        "var state = { step: 0, reads: 0 }; \
         var bad = { toString: function () { throw new Error('stale-intermediate'); } }; \
         var first = { toString: function () { Promise.resolve().then(function () { state.step = 1; }); return 'init'; } }; \
         var cur = first; \
         event.value = 'seed'; \
         Object.defineProperty(event, 'value', { get: function () { \
             if (state.step === 0) return first; \
             if (state.step === 1 && ++state.reads === 1) { Promise.resolve().then(function () { state.step = 2; cur = 'final'; }); return bad; } \
             return cur; \
         } }); void 0;",
        &event,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "final");

    let nan_settled = go("event.value = NaN; void 0;", &event);
    assert_eq!(nan_settled.error, None, "{nan_settled:?}");
    assert_eq!(nan_settled.value, "NaN");
    let nan_after_job = go(
        "var v = { toString: function () { Promise.resolve().then(function () { event.value = NaN; }); return 'init'; } }; var reads = 0; Object.defineProperty(event, 'value', { get: function () { return ++reads === 1 ? v : NaN; } }); void 0;",
        &event,
    );
    assert_eq!(nan_after_job.error, None, "{nan_after_job:?}");
    assert_eq!(nan_after_job.value, "NaN");

    let non_settling = "var i = 0; function next() { var id = ++i; return { toString: function () { Promise.resolve().then(function () { event.value = next(); }); return 'step:' + id; } }; } event.value = next(); void 0;";
    let failed = go(non_settling, &event);
    assert!(failed.error.as_deref().is_some_and(|e| e.contains("did not settle")), "{failed:?}");

    let calc_failed = run_shared_calculations(
        "calculateNow();",
        &Event::doc("Console"),
        &doc(),
        Arc::new(vec![FieldState::new("a", FieldType::Text, vec!["kept".into()])]),
        &[],
        &[(0, non_settling.into())],
        Limits::default(),
    );
    assert!(calc_failed.console.iter().any(|l| l.contains("did not settle")), "{calc_failed:?}");
    assert!(calc_failed.changed.is_empty(), "{calc_failed:?}");

    // Failed calculations roll back `resetForm()` requests and honor `rc` vetoes before `value`
    // coercion, while job-limit failures set `execution_refused` so partial writes are discarded.
    let reset_and_veto = run_shared_calculations(
        "calculateNow();",
        &Event::doc("Console"),
        &doc(),
        Arc::new(vec![
            FieldState::new("c0", FieldType::Text, vec![]),
            FieldState::new("c1", FieldType::Text, vec![]),
            FieldState::new("qty", FieldType::Text, vec!["4".into()]),
        ]),
        &[],
        &[
            (0, "resetForm(); Promise.reject('calc-fail');".into()),
            (
                1,
                "getField('qty').value = '9'; \
                 Object.defineProperty(event, 'rc', { configurable: true, get: function () { Promise.resolve().then(function () { Object.defineProperty(event, 'rc', { value: false }); }); return true; } }); \
                 event.value = { toString: function () { throw new Error('must-not-coerce'); } };"
                    .into(),
            ),
        ],
        Limits::default(),
    );
    assert!(reset_and_veto.requests.is_empty(), "{reset_and_veto:?}");
    assert_eq!(reset_and_veto.changed.iter().find(|f| f.name == "qty").unwrap().value, ["9"]);
    assert!(reset_and_veto.console.iter().all(|l| !l.contains("must-not-coerce")), "{reset_and_veto:?}");

    let capped = go("getField('qty').value = '99'; function spin() { Promise.resolve().then(spin); } spin();", &Event::doc("Console"));
    assert!(capped.execution_refused, "{capped:?}");
    assert!(capped.error.as_deref().is_some_and(|e| e.contains("promise job limit")), "{capped:?}");
}

/// Failed calculations restore replaced `app.runtimeHighlight` and layer state and allow
/// `value.toString()` to attach a catch handler; deleting `event.rc` counts as false, and
/// synchronous `event.change` writes from a refreshed `event.value` update `out.change`.
#[test]
fn calculation_highlight_layer_rollback_and_deleted_rc_work() {
    let hl_doc = DocInfo { runtime_highlight: true, ..doc() };
    let hl_and_late_catch = run_shared_calculations(
        "app.runtimeHighlight = false; app.runtimeHighlight = true; calculateNow(); app.runtimeHighlight;",
        &Event::doc("Console"),
        &hl_doc,
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![]), FieldState::new("c1", FieldType::Text, vec![])]),
        &[],
        &[
            (0, "app.runtimeHighlight = false; throw new Error('boom');".into()),
            (1, "var p = Promise.reject('later'); event.value = { toString: function () { p.catch(function () {}); return 'caught'; } };".into()),
        ],
        Limits::default(),
    );
    assert_eq!(hl_and_late_catch.error, None, "{hl_and_late_catch:?}");
    assert_eq!(hl_and_late_catch.result.as_deref(), Some("true"));
    assert_eq!(hl_and_late_catch.requests, vec![Request::Highlight(true)]);
    assert_eq!(hl_and_late_catch.changed.iter().find(|f| f.name == "c1").unwrap().value, ["caught"]);

    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    let ch_out = go(
        "event.change = { toString: function () { Promise.resolve().then(function () { event.value = '9'; }); return 'x'; } }; void 0;",
        &ch_event,
    );
    assert_eq!(ch_out.error, None, "{ch_out:?}");
    assert_eq!(ch_out.change, "x");
    assert_eq!(ch_out.value, "9");
    assert!(ch_out.value_set, "{ch_out:?}");

    // Failed calculations restore `layers_changed`, deleting `event.rc` counts as false, and
    // synchronous `event.change` writes from a refreshed `event.value` update `out.change`.
    let mut layer_doc = doc();
    layer_doc.layers = vec![crate::Layer { name: "L1".into(), on: true, initial: true }];
    let layer_rollback = run_shared_calculations(
        "calculateNow();",
        &Event::doc("Console"),
        &layer_doc,
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "getOCGs()[0].state = false; throw new Error('layer-fail');".into())],
        Limits::default(),
    );
    assert!(layer_rollback.layers.is_empty(), "{layer_rollback:?}");

    let deleted_rc =
        go("event.value = { toString: function () { Promise.resolve().then(function () { delete event.rc; }); return 'ok'; } }; void 0;", &ch_event);
    assert_eq!(deleted_rc.error, None, "{deleted_rc:?}");
    assert!(!deleted_rc.rc, "{deleted_rc:?}");

    let sync_change = go(
        "event.change = { toString: function () { Promise.resolve().then(function () { event.value = { toString: function () { event.change = 'after'; return '9'; } }; }); return 'before'; } }; void 0;",
        &ch_event,
    );
    assert_eq!(sync_change.error, None, "{sync_change:?}");
    assert_eq!(sync_change.value, "9");
    assert_eq!(sync_change.change, "after");
}

/// Failed calculations in a retained session roll back timers they registered, unchanged `event.value`
/// objects reuse their cached conversion across `event.change` jobs, `calculateNow()` inside
/// `toString()` triggers refresh, and `event.change` getter jobs drain during refresh.
#[test]
fn settled_cache_and_calculation_timer_rollback_hold() {
    let mut session = crate::session::ScriptSession::default();
    let job = crate::session::Job {
        script: "app.setTimeOut('kept = true;', 50); calculateNow();".into(),
        event: Event::doc("Console"),
        doc: doc(),
        fields: Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        doc_scripts: Vec::new(),
        calculations: vec![(0, "Promise.resolve().then(function () { app.setTimeOut('leaked = true;', 50); }); Promise.reject('boom');".into())],
        timer: None,
    };
    let out = session.run(job, &[]);
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.timers.len(), 1, "{out:?}");

    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    let reused = go(
        "var vCalls = 0; \
         event.value = { toString: function () { vCalls += 1; return 'v:' + vCalls; } }; \
         event.change = { toString: function () { Promise.resolve().then(function () { console.println('c'); }); return 'chg'; } }; \
         void 0;",
        &ch_event,
    );
    assert_eq!(reused.error, None, "{reused:?}");
    assert_eq!(reused.value, "v:1");
    assert_eq!(reused.console, ["c"]);

    let getter_veto = go(
        "var chgReads = 0; \
         var chgObj = { toString: function () { Promise.resolve().then(function () { event.value = '9'; }); return 'same'; } }; \
         Object.defineProperty(event, 'change', { get: function () { \
             chgReads += 1; \
             if (chgReads === 1) return chgObj; \
             if (chgReads === 3) { Promise.resolve().then(function () { event.rc = false; }); } \
             return 'same'; \
         } }); \
         void 0;",
        &ch_event,
    );
    assert_eq!(getter_veto.error, None, "{getter_veto:?}");
    assert_eq!(getter_veto.value, "9");
    assert!(!getter_veto.rc, "{getter_veto:?}");

    let calc_in_tostring = run_shared_calculations(
        "var outer = event; \
         event.value = { toString: function () { calculateNow(); return 'old'; } }; void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "Promise.resolve().then(function () { outer.value = 'from-calc'; });".into())],
        Limits::default(),
    );
    assert_eq!(calc_in_tostring.error, None, "{calc_in_tostring:?}");
    assert_eq!(calc_in_tostring.value, "from-calc");
}

#[test]
fn settled_cache_logging_getters_and_setter_only_rc_work() {
    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    ch_event.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    let setter_only_rc = go(
        "Object.defineProperty(event, 'rc', { set: function () {}, configurable: true }); \
         event.value = 'applied';",
        &ch_event,
    );
    assert_eq!(setter_only_rc.error, None, "{setter_only_rc:?}");
    assert!(!setter_only_rc.rc, "{setter_only_rc:?}");

    let setter_only_calc = run_shared_calculations(
        "calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(
            0,
            "Object.defineProperty(event, 'rc', { set: function () {} }); \
             event.value = 'blocked';"
                .into(),
        )],
        Limits::default(),
    );
    assert_eq!(setter_only_calc.error, None, "{setter_only_calc:?}");
    assert!(setter_only_calc.changed.is_empty(), "{setter_only_calc:?}");

    let rc_false_then_data_true = run_shared_calculations(
        "calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(
            0,
            "event.value = 'applied'; \
             Object.defineProperty(event, 'rc', { \
                 configurable: true, \
                 get: function () { \
                     Promise.resolve().then(function () { \
                         Object.defineProperty(event, 'rc', { value: true, configurable: true, writable: true }); \
                     }); \
                     return false; \
                 } \
             });"
            .into(),
        )],
        Limits::default(),
    );
    assert_eq!(rc_false_then_data_true.error, None, "{rc_false_then_data_true:?}");
    assert_eq!(rc_false_then_data_true.changed.iter().find(|f| f.name == "c0").unwrap().value, ["applied"]);

    let logging_getter = go(
        "var reads = 0; \
         Object.defineProperty(event, 'value', { get: function () { \
             reads += 1; \
             Promise.resolve().then(function () { app.alert('log'); }); \
             return 'ready'; \
         } });",
        &ch_event,
    );
    assert_eq!(logging_getter.error, None, "{logging_getter:?}");
    assert_eq!(logging_getter.value, "ready");
    assert_eq!(logging_getter.alerts.len(), 1, "{logging_getter:?}");

    let sync_write_in_change = go(
        "var chgReads = 0; \
         var chgObj = { toString: function () { Promise.resolve().then(function () { event.value = 'first'; }); return 'same'; } }; \
         Object.defineProperty(event, 'change', { get: function () { \
             chgReads += 1; \
             if (chgReads === 1) return chgObj; \
             if (chgReads === 3) event.value = 'final'; \
             return 'same'; \
         } });",
        &ch_event,
    );
    assert_eq!(sync_write_in_change.error, None, "{sync_write_in_change:?}");
    assert_eq!(sync_write_in_change.value, "final");
    assert!(sync_write_in_change.value_set, "{sync_write_in_change:?}");
}

#[test]
fn descriptor_replaces_deep_prototypes_and_outer_event_rollback_work() {
    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    ch_event.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    let chg_redefines_value = go(
        "event.value = 'old'; \
         Object.defineProperty(event, 'change', { \
             get: function () { \
                 Object.defineProperty(event, 'value', { value: 'final', configurable: true, writable: true }); \
                 return 'x'; \
             } \
         });",
        &ch_event,
    );
    assert_eq!(chg_redefines_value.error, None, "{chg_redefines_value:?}");
    assert_eq!(chg_redefines_value.value, "final");
    assert!(chg_redefines_value.value_set, "{chg_redefines_value:?}");

    let getter_replaced_after_repeat = go(
        "Object.defineProperty(event, 'value', { \
             configurable: true, \
             get: function () { \
                 Promise.resolve().then(function () { \
                     Object.defineProperty(event, 'value', { value: 'final', configurable: true, writable: true }); \
                 }); \
                 return 'old'; \
             } \
         });",
        &ch_event,
    );
    assert_eq!(getter_replaced_after_repeat.error, None, "{getter_replaced_after_repeat:?}");
    assert_eq!(getter_replaced_after_repeat.value, "final");

    let deep_proto_veto = go(
        "var root = { rc: false }; \
         var cur = root; \
         for (var i = 0; i < 20; i++) { cur = Object.create(cur); } \
         Object.setPrototypeOf(event, cur); \
         event.value = { toString: function () { Promise.resolve().then(function () { delete event.rc; }); return 'ok'; } };",
        &ch_event,
    );
    assert_eq!(deep_proto_veto.error, None, "{deep_proto_veto:?}");
    assert!(!deep_proto_veto.rc, "{deep_proto_veto:?}");

    let failed_calc_restores_outer = run_shared_calculations(
        "var outer = event; calculateNow();",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "Promise.resolve().then(function () { outer.value = 'corrupted'; }); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert_eq!(failed_calc_restores_outer.error, None, "{failed_calc_restores_outer:?}");
    assert_eq!(failed_calc_restores_outer.value, "4");
    assert!(!failed_calc_restores_outer.value_set, "{failed_calc_restores_outer:?}");

    let same_obj_reassigned = go(
        "var runs = 0; \
         var obj = { \
             label: 'old', \
             toString: function () { \
                 runs += 1; \
                 if (runs === 1) Promise.resolve().then(function () { obj.label = 'final'; event.value = obj; }); \
                 return this.label; \
             } \
         }; \
         event.value = obj; \
         void 0;",
        &ch_event,
    );
    assert_eq!(same_obj_reassigned.error, None, "{same_obj_reassigned:?}");
    assert_eq!(same_obj_reassigned.value, "final");
}

#[test]
fn proxy_rc_logging_change_and_outer_rc_rollback_work() {
    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    ch_event.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    let proxy_rc = go(
        "var p = new Proxy({}, { get: function (t, k) { return k === 'rc' ? false : undefined; } }); \
         Object.setPrototypeOf(event, p); \
         event.value = { toString: function () { Promise.resolve().then(function () { delete event.rc; }); return 'ok'; } };",
        &ch_event,
    );
    assert_eq!(proxy_rc.error, None, "{proxy_rc:?}");
    assert!(!proxy_rc.rc, "{proxy_rc:?}");

    let logging_change = go(
        "Object.defineProperty(event, 'change', { get: function () { \
             Promise.resolve().then(function () { console.println('c'); }); \
             return 'x'; \
         } });",
        &ch_event,
    );
    assert_eq!(logging_change.error, None, "{logging_change:?}");
    assert_eq!(logging_change.change, "x");

    let outer_rc_rollback = run_shared_calculations(
        "var outer = event; calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "Promise.resolve().then(function () { outer.rc = false; outer.change = 'bad'; }); Promise.reject('boom');".into())],
        Limits::default(),
    );
    assert_eq!(outer_rc_rollback.error, None, "{outer_rc_rollback:?}");
    assert!(outer_rc_rollback.rc, "{outer_rc_rollback:?}");
    assert_eq!(outer_rc_rollback.change, "init");

    let proxy_value = go(
        "delete event.value; \
         var pv = new Proxy({}, { get: function (t, k) { \
             if (k === 'value') { Promise.resolve().then(function () { console.println('p'); }); return 'x'; } \
             return undefined; \
         } }); \
         Object.setPrototypeOf(event, pv); \
         void 0;",
        &ch_event,
    );
    assert_eq!(proxy_value.error, None, "{proxy_value:?}");
    assert_eq!(proxy_value.value, "x");

    let one_read_change_getter = go(
        "var cReads = 0; \
         Object.defineProperty(event, 'change', { get: function () { \
             cReads += 1; \
             if (cReads > 1) throw new Error('repeated'); \
             Promise.resolve().then(function () { console.println('diag'); }); \
             return 'x'; \
         } }); \
         void 0;",
        &ch_event,
    );
    assert_eq!(one_read_change_getter.error, None, "{one_read_change_getter:?}");
    assert_eq!(one_read_change_getter.change, "x");

    let sync_write_in_tostring = go("event.value = { toString: function () { event.value = 'new'; return 'old'; } }; void 0;", &ch_event);
    assert_eq!(sync_write_in_tostring.error, None, "{sync_write_in_tostring:?}");
    assert_eq!(sync_write_in_tostring.value, "new");

    let nested_outer_rc_rollback = run_shared_calculations(
        "var rootEv = event; calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(
            0,
            "Promise.resolve().then(function () { \
                 Object.defineProperty(rootEv, 'rc', { configurable: true, set: function () { app.alert('setter-called'); } }); \
                 console.println('installed'); \
             }); \
             Promise.reject('fail-with-setter');"
                .into(),
        )],
        Limits::default(),
    );
    assert_eq!(nested_outer_rc_rollback.error, None, "{nested_outer_rc_rollback:?}");
    assert!(nested_outer_rc_rollback.rc, "{nested_outer_rc_rollback:?}");
    assert!(nested_outer_rc_rollback.alerts.is_empty(), "{nested_outer_rc_rollback:?}");
    assert!(nested_outer_rc_rollback.console.iter().any(|l| l == "installed"), "{nested_outer_rc_rollback:?}");
}

#[test]
fn calculation_rollback_restores_event_descriptors_and_prototype() {
    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    ch_event.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    let same_value_assign_in_change = go(
        "event.value = '9'; \
         Object.defineProperty(event, 'change', { get: function () { event.value = '9'; return 'x'; } }); \
         void 0;",
        &ch_event,
    );
    assert_eq!(same_value_assign_in_change.error, None, "{same_value_assign_in_change:?}");
    assert_eq!(same_value_assign_in_change.value, "9");
    assert_eq!(same_value_assign_in_change.change, "x");

    let outer_value_desc_rollback = run_shared_calculations(
        "var rootEv = event; calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(
            0,
            "Object.defineProperty(rootEv, 'value', { value: 'hijacked', configurable: true, writable: true }); \
             Promise.reject('revert-value-desc');"
                .into(),
        )],
        Limits::default(),
    );
    assert_eq!(outer_value_desc_rollback.error, None, "{outer_value_desc_rollback:?}");
    assert_eq!(outer_value_desc_rollback.value, "4");
    assert!(!outer_value_desc_rollback.value_set, "{outer_value_desc_rollback:?}");

    let non_configurable_restore_fails = run_shared_calculations(
        "var rootEv = event; calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![]), FieldState::new("c1", FieldType::Text, vec![])]),
        &[],
        &[
            (
                0,
                "Object.defineProperty(rootEv, 'rc', { value: false, configurable: false }); \
                 throw new Error('inner-orig');"
                    .into(),
            ),
            (1, "event.value = 'should-not-commit';".into()),
        ],
        Limits::default(),
    );
    assert!(non_configurable_restore_fails.error.is_some(), "{non_configurable_restore_fails:?}");
    assert!(non_configurable_restore_fails.console.iter().any(|l| l.contains("inner-orig")), "{non_configurable_restore_fails:?}");
    assert!(non_configurable_restore_fails.changed.is_empty(), "{non_configurable_restore_fails:?}");

    let sync_data_prop_replace = go(
        "Object.defineProperty(event, 'value', { \
             configurable: true, \
             get: function () { \
                 Object.defineProperty(event, 'value', { value: 'final', configurable: true, writable: true }); \
                 return 'old'; \
             } \
         }); \
         void 0;",
        &ch_event,
    );
    assert_eq!(sync_data_prop_replace.error, None, "{sync_data_prop_replace:?}");
    assert_eq!(sync_data_prop_replace.value, "final");

    let proto_rollback = run_shared_calculations(
        "var rootEv = event; calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "delete rootEv.rc; Object.setPrototypeOf(rootEv, { rc: false }); Promise.reject('proto-fail');".into())],
        Limits::default(),
    );
    assert_eq!(proto_rollback.error, None, "{proto_rollback:?}");
    assert!(proto_rollback.rc, "{proto_rollback:?}");

    let undef_proxy_rc = go(
        "var p = new Proxy({}, { get: function (t, k) { return k === 'rc' ? false : undefined; } }); \
         Object.setPrototypeOf(event, p); \
         event.value = { toString: function () { Promise.resolve().then(function () { delete event.rc; }); return 'ok'; } }; \
         void 0;",
        &ch_event,
    );
    assert_eq!(undef_proxy_rc.error, None, "{undef_proxy_rc:?}");
    assert!(!undef_proxy_rc.rc, "{undef_proxy_rc:?}");

    let caught_restore_failure_refused = run_shared_calculations(
        "var rootEv = event; event.value = 'old'; try { calculateNow(); } catch (e) {} void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(
            0,
            "Object.defineProperty(rootEv, 'value', { value: 'hijacked', configurable: false, writable: false }); \
             throw new Error('fail-after-lock');"
                .into(),
        )],
        Limits::default(),
    );
    assert!(caught_restore_failure_refused.execution_refused, "{caught_restore_failure_refused:?}");
    assert!(caught_restore_failure_refused.error.is_some(), "{caught_restore_failure_refused:?}");

    let inherited_rc_rollback = run_shared_calculations(
        "var proto = { rc: true }; delete event.rc; Object.setPrototypeOf(event, proto); calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "proto.rc = false; Promise.reject('inherited-rc-fail');".into())],
        Limits::default(),
    );
    assert_eq!(inherited_rc_rollback.error, None, "{inherited_rc_rollback:?}");
    assert!(inherited_rc_rollback.rc, "{inherited_rc_rollback:?}");

    let stable_obj_getter_with_job = go(
        "var stable = { toString: function () { return 'stable-obj'; } }; \
         Object.defineProperty(event, 'value', { get: function () { \
             Promise.resolve().then(function () { console.println('tick'); }); \
             return stable; \
         } }); \
         void 0;",
        &ch_event,
    );
    assert_eq!(stable_obj_getter_with_job.error, None, "{stable_obj_getter_with_job:?}");
    assert_eq!(stable_obj_getter_with_job.value, "stable-obj");
}

#[test]
fn inherited_change_rollback_and_late_rc_getter_jobs_work() {
    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    ch_event.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    let inherited_change_rollback = run_shared_calculations(
        "var proto = { change: 'x' }; delete event.change; Object.setPrototypeOf(event, proto); calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(0, "proto.change = 'y'; Promise.reject('inherited-change-fail');".into())],
        Limits::default(),
    );
    assert_eq!(inherited_change_rollback.error, None, "{inherited_change_rollback:?}");
    assert_eq!(inherited_change_rollback.change, "x");

    let late_rc_throws = go(
        "event.change = { toString: function () { \
             Object.defineProperty(event, 'rc', { get: function () { throw new Error('late-rc-boom'); } }); \
             return 'c'; \
         } }; void 0;",
        &ch_event,
    );
    assert!(late_rc_throws.error.as_deref().is_some_and(|e| e.contains("late-rc-boom")), "{late_rc_throws:?}");

    let late_rc_queues_value = go(
        "var queued = false; event.change = { toString: function () { \
             Object.defineProperty(event, 'rc', { get: function () { \
                 if (!queued) { queued = true; Promise.resolve().then(function () { event.value = 'from-late-rc'; }); } \
                 return true; \
             } }); \
             return 'c'; \
         } }; void 0;",
        &ch_event,
    );
    assert_eq!(late_rc_queues_value.error, None, "{late_rc_queues_value:?}");
    assert_eq!(late_rc_queues_value.value, "from-late-rc");
}

#[test]
fn outer_promise_reactions_inplace_mutations_and_replacement_rc_getters_work() {
    let mut ch_event = Event::field("Keystroke", "qty", "4");
    ch_event.kind = "Field".into();
    ch_event.change = "init".into();
    let go = |script: &str, event: &Event| {
        run_shared(script, event, &doc(), Arc::new(vec![FieldState::new("qty", FieldType::Text, vec![])]), &[], Limits::default())
    };

    let prim_getter_mutates = go(
        "var cur = 'old'; var once = false; \
         Object.defineProperty(event, 'value', { get: function () { \
             if (!once) { once = true; Promise.resolve().then(function () { cur = 'final'; }); } \
             return cur; \
         } }); void 0;",
        &ch_event,
    );
    assert_eq!(prim_getter_mutates.error, None, "{prim_getter_mutates:?}");
    assert_eq!(prim_getter_mutates.value, "final");

    let mut session = crate::session::ScriptSession::default();
    let refused_timer_job = crate::session::Job {
        script: "app.setTimeOut('kept = true;', 50); calculateNow();".into(),
        event: Event::doc("Console"),
        doc: doc(),
        fields: Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        doc_scripts: Vec::new(),
        calculations: vec![(
            0,
            "app.setTimeOut('leaked = true;', 50); \
             function spin() { Promise.resolve().then(spin); } \
             spin();"
                .into(),
        )],
        timer: None,
    };
    let refused_timer_out = session.run(refused_timer_job, &[]);
    assert!(refused_timer_out.execution_refused, "{refused_timer_out:?}");
    assert_eq!(refused_timer_out.timers.len(), 1, "{refused_timer_out:?}");

    let replacement_rc_getter = go(
        "Object.defineProperty(event, 'rc', { configurable: true, get: function () { \
             Promise.resolve().then(function () { \
                 Object.defineProperty(event, 'rc', { configurable: true, get: function () { return false; } }); \
             }); \
             return true; \
         } }); void 0;",
        &ch_event,
    );
    assert_eq!(replacement_rc_getter.error, None, "{replacement_rc_getter:?}");
    assert!(!replacement_rc_getter.rc, "{replacement_rc_getter:?}");

    let late_rc_updates_value = go(
        "event.value = { toString: function () { \
             Object.defineProperty(event, 'rc', { get: function () { event.value = 'new'; return true; } }); \
             return 'old'; \
         } }; void 0;",
        &ch_event,
    );
    assert_eq!(late_rc_updates_value.error, None, "{late_rc_updates_value:?}");
    assert_eq!(late_rc_updates_value.value, "new");

    let inplace_obj_mutation = go(
        "var ran = false; \
         var obj = { label: 'old', toString: function () { \
             if (!ran) { ran = true; Promise.resolve().then(function () { obj.label = 'final'; }); } \
             return this.label; \
         } }; \
         event.value = obj; void 0;",
        &ch_event,
    );
    assert_eq!(inplace_obj_mutation.error, None, "{inplace_obj_mutation:?}");
    assert_eq!(inplace_obj_mutation.value, "final");

    let calc_replacement_rc_veto = run_shared_calculations(
        "calculateNow(); void 0;",
        &ch_event,
        &doc(),
        Arc::new(vec![FieldState::new("c0", FieldType::Text, vec![])]),
        &[],
        &[(
            0,
            "event.value = { toString: function () { \
                 Promise.resolve().then(function () { \
                     Object.defineProperty(event, 'rc', { configurable: true, get: function () { return false; } }); \
                 }); \
                 return 'vetoed'; \
             } };"
                .into(),
        )],
        Limits::default(),
    );
    assert_eq!(calc_replacement_rc_veto.error, None, "{calc_replacement_rc_veto:?}");
    assert!(calc_replacement_rc_veto.changed.is_empty(), "{calc_replacement_rc_veto:?}");
}
