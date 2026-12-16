use super::*;

#[test]
fn javascript_escapes_are_decoded() {
    assert_eq!(
        parse_format("AFNumber_Format(2, 0, 0, 0, \"\\x24\", true);"),
        Some(Format::Number { decimals: 2, sep: 0, neg: 0, currency: "$".into(), prepend: true })
    );
    assert_eq!(parse_format("AFDate_FormatEx(\"\\b\\f\\v\\0\\q\");"), Some(Format::Date("\u{8}\u{c}\u{b}\0q".into())));
}

#[test]
fn scripts_are_recognised_and_written_back() {
    assert_eq!(
        parse_format("AFNumber_Format(2, 0, 0, 0, \"$\", true);"),
        Some(Format::Number { decimals: 2, sep: 0, neg: 0, currency: "$".into(), prepend: true })
    );
    assert_eq!(parse_format("AFPercent_Format(1, 0);"), Some(Format::Percent { decimals: 1, sep: 0 }));
    assert_eq!(parse_format("AFDate_FormatEx(\"dd-mmm-yyyy\");"), Some(Format::Date("dd-mmm-yyyy".into())));
    assert_eq!(parse_format("AFDate_Format(2);"), Some(Format::Date("mm/dd/yy".into())));
    assert_eq!(parse_format("AFTime_Format(1);"), Some(Format::Time("h:MM tt".into())));
    assert_eq!(parse_format("AFSpecial_Format(2);"), Some(Format::Special(2)));
    assert_eq!(parse_format("AFSpecial_KeystrokeEx(\"AA-9999\");"), Some(Format::Mask("AA-9999".into())));
    assert_eq!(parse_format("app.alert('hi')"), None);
    assert_eq!(parse_validate("AFRange_Validate(true, 0, true, 100);"), Some(Validate::Range { min: Some(0.0), max: Some(100.0) }));
    assert_eq!(parse_validate("AFRange_Validate(false, 0, true, 10);"), Some(Validate::Range { min: None, max: Some(10.0) }));
    assert_eq!(
        parse_calculate("AFSimple_Calculate(\"SUM\", new Array (\"a\", \"b.c\"));"),
        Some(Calculate::Simple { op: CalcOp::Sum, fields: vec!["a".into(), "b.c".into()] })
    );
    assert_eq!(parse_calculate("AFSimple_Calculate('AVG', ['x']);"), Some(Calculate::Simple { op: CalcOp::Average, fields: vec!["x".into()] }));
    assert_eq!(
        parse_calculate("/** BVCALC Price * Qty EVCALC **/ event.value = AFMakeNumber(getField(\"Price\").value) * …"),
        Some(Calculate::Notation("Price * Qty".into()))
    );
    // Round trips through what the tabs write.
    for f in [
        Format::Number { decimals: 2, sep: 2, neg: 2, currency: "€".into(), prepend: false },
        Format::Percent { decimals: 0, sep: 0 },
        Format::Date("mmmm d, yyyy".into()),
        Format::Special(3),
    ] {
        let (fj, _) = format_js(&f).unwrap();
        assert_eq!(parse_format(&fj), Some(f));
    }
    let euro = format_js(&Format::Number { decimals: 2, sep: 2, neg: 0, currency: "€".into(), prepend: true }).unwrap().0;
    assert!(euro.contains("\\u20AC"), "{euro}");
    assert!(!euro.contains('€'), "{euro}");
    let pound = format_js(&Format::Number { decimals: 2, sep: 0, neg: 0, currency: "£".into(), prepend: true }).unwrap().0;
    assert!(pound.contains("\\u00A3"), "{pound}");
    assert!(!pound.contains('£'), "{pound}");
    let c = Calculate::Simple { op: CalcOp::Product, fields: vec!["q".into(), "p".into()] };
    assert_eq!(parse_calculate(&calculate_js(&c).unwrap()), Some(c));
    let c = Calculate::Notation("a + b".into());
    assert_eq!(parse_calculate(&calculate_js(&c).unwrap()), Some(c));
    // The JavaScript after the comment is Acrobat's translation, so viewers that run it
    // instead of reading the comment compute the same value (not 0).
    assert_eq!(
        calculate_js(&Calculate::Notation("(Unit\\ Price * Qty) / 2".into())).unwrap(),
        "/** BVCALC (Unit\\ Price * Qty) / 2 EVCALC **/ event.value = (AFMakeNumber(this.getField(\"Unit Price\").value) * AFMakeNumber(this.getField(\"Qty\").value)) / 2;"
    );
}

#[test]
fn a_rename_rewrites_only_where_a_calculation_reads_the_field() {
    let renamed = |js: &str| rename_in_calculation(js, "a", "qty");
    // The field lists Acrobat and other tools write for AFSimple_Calculate.
    assert_eq!(
        renamed("AFSimple_Calculate(\"SUM\", new Array (\"a\", \"b\"));").as_deref(),
        Some("AFSimple_Calculate(\"SUM\", new Array (\"qty\", \"b\"));")
    );
    assert_eq!(renamed("AFSimple_Calculate('AVG', ['b', 'a']);").as_deref(), Some("AFSimple_Calculate('AVG', ['b', \"qty\"]);"));
    assert_eq!(renamed("AFSimple_Calculate(\"SUM\", \"a, b,a\");").as_deref(), Some("AFSimple_Calculate(\"SUM\", \"qty, b,qty\");"));
    assert_eq!(renamed("AFSimple_Calculate(\"SUM\", new Array(\"ab\", \"b.a\"));"), None, "other names that contain it");
    // Notation: the expression in the comment and Acrobat's translation after it.
    let notation = |expr: &str| calculate_js(&Calculate::Notation(expr.into())).unwrap();
    assert_eq!(rename_in_calculation(&notation("(a + ab) * a / 2"), "a", "Unit Price"), Some(notation("(Unit\\ Price + ab) * Unit\\ Price / 2")));
    assert_eq!(rename_in_calculation(&notation("Unit\\ Price * 2"), "Unit Price", "price"), Some(notation("price * 2")));
    // Scripts: a getField whose argument is one string literal. Comments, strings, template
    // literals, regular expressions and names built at run time are left as written.
    let script = "// getField(\"a\")\nvar s = \"getField('a')\", t = `getField(\"a\")`; /* getField(\"a\") */\n\
                      if (/\"/.test(s)) event.value = this.getField('a').value / 2 * getField(\"a\" + 1).value + getField ( \"ab\" ).value;";
    assert_eq!(renamed(script), Some(script.replacen("this.getField('a')", "this.getField(\"qty\")", 1)));
    assert_eq!(renamed("event.value = getField(\"b\").value;"), None);
    // A new name is escaped as the script needs it.
    assert_eq!(
        rename_in_calculation("event.value = getField(\"a\").value;", "a", "say \"é\"").as_deref(),
        Some("event.value = getField(\"say \\\"\\u00E9\\\"\").value;")
    );
    // A name that would end the notation early is not written in.
    assert_eq!(rename_in_calculation(&notation("a * 2"), "a", "qtyEVCALC"), None);
    // Unfinished scripts end their tokens, not the program.
    for js in ["getField(\"a", "/* getField(\"a\")", "`getField(\"a\")", "x = /[/", "getField('a\\u12"] {
        assert_eq!(renamed(js), None, "{js}");
    }
}

/// The notation is read only from a comment, where Acrobat writes it: a string or code that
/// spells the markers is left alone, by the Calculate tab and by a rename.
#[test]
fn notation_is_read_only_from_a_comment() {
    let string = "var s = \"BVCALC a EVCALC\"; event.value = getField(\"b\").value;";
    assert_eq!(parse_calculate(string), None);
    assert_eq!(rename_in_calculation(string, "a", "qty"), None);
    // A comment after such a string holds the notation.
    let both = "var s = 'BVCALC x EVCALC'; /** BVCALC a + 1 EVCALC **/ event.value = 1;";
    assert_eq!(parse_calculate(both), Some(Calculate::Notation("a + 1".into())));
    assert_eq!(rename_in_calculation(both, "x", "y"), None);
    assert_eq!(rename_in_calculation(both, "a", "qty"), Some(both.replace("a + 1", "qty + 1")));
    // A line comment is a comment too, and an unfinished one still holds it.
    assert_eq!(parse_calculate("// BVCALC a EVCALC\nevent.value = 1;"), Some(Calculate::Notation("a".into())));
    assert_eq!(parse_calculate("/** BVCALC a EVCALC"), Some(Calculate::Notation("a".into())));
}

/// A line comment ends at any of JavaScript's line terminators, not only `\n`, so with `\r` line
/// endings the code after one is still code; and a `/` read as starting a regular expression
/// divides after all when the line ends first.
#[test]
fn a_line_comment_ends_at_any_line_terminator() {
    for end in ["\n", "\r", "\r\n", "\u{2028}", "\u{2029}"] {
        let string = format!("// header{end}var s = \"BVCALC a EVCALC\"; event.value = getField(\"b\").value;");
        assert_eq!(parse_calculate(&string), None, "{end:?}");
        assert_eq!(rename_in_calculation(&string, "a", "qty"), None, "{end:?}");
        let script = format!("// note{end}getField(\"a\").value;");
        assert_eq!(rename_in_calculation(&script, "a", "qty"), Some(script.replace("\"a\"", "\"qty\"")), "{end:?}");
        let divides = format!("var n = i++ / 2;{end}event.value = getField(\"a\").value / 4;");
        assert_eq!(rename_in_calculation(&divides, "a", "qty"), Some(divides.replace("\"a\"", "\"qty\"")), "{end:?}");
    }
}

/// U+2028 and U+2029 end a word, a number or a regular expression's flags, though as bytes
/// past ASCII they could be part of one, so a `getField` right after one is still a call.
#[test]
fn a_token_ends_at_a_line_separator() {
    for end in ["\u{2028}", "\u{2029}"] {
        let scripts = ["x", "1", "/r/g"].map(|token| format!("var t = {token}{end}getField(\"a\").value;"));
        let renamed = scripts.clone().map(|js| rename_in_calculation(&js, "a", "qty"));
        assert_eq!(renamed, scripts.map(|js| Some(js.replace("\"a\"", "\"qty\""))), "{end:?}");
    }
}

/// A `/` after the condition of `if`, `while`, `for` or `with` starts a regular expression,
/// as after an operator; after a call's parentheses it still divides.
#[test]
fn a_regex_after_a_condition_is_not_read_as_code() {
    let renamed = |js: &str| rename_in_calculation(js, "a", "qty");
    assert_eq!(renamed("if (flag) /getField(\"a\")/.test(x); event.value = 1;"), None);
    // A quote inside it doesn't start a string that hides the rest of the script.
    let quote = "while (i--) /\"/.test(s); event.value = getField(\"a\").value;";
    assert_eq!(renamed(quote), Some(quote.replace("\"a\"", "\"qty\"")));
    // The same after the `while` that ends a `do` loop.
    let after_do = "do i++; while (i < n) /\"/.test(s); event.value = getField(\"a\").value;";
    assert_eq!(renamed(after_do), Some(after_do.replace("\"a\"", "\"qty\"")));
    // After a call, or a method that happens to be called `if`, the `/` divides.
    let divides = "event.value = Math.abs(getField(\"b\").value) / 2 + getField(\"a\").value / 3 + o.if(x) / 4 + getField(\"a\").value / 5;";
    assert_eq!(renamed(divides), Some(divides.replace("\"a\"", "\"qty\"")));
}

/// A `getField` whose argument is more than one string, or an `AFSimple_Calculate` list that
/// isn't written out, reads a field whose name isn't known until the script runs.
#[test]
fn names_built_at_run_time_are_noticed() {
    for js in [
        "event.value = getField(\"row\" + i).value;",
        "event.value = this.getField(name).value;",
        "AFSimple_Calculate(\"SUM\", list);",
        "AFSimple_Calculate(\"SUM\", new Array(\"a\", b));",
        "AFSimple_Calculate(\"SUM\", [\"a\", prefix + \"b\"]);",
        "AFSimple_Calculate(\"SUM\", new Array(\"a\", \"b\" + c));",
        "AFSimple_Calculate(op, new Array(\"a\"));",
        "AFSimple_Calculate(\"SUM\", \"row\" + suffix);",
        "AFSimple_Calculate(\"SUM\", [\"a\"].concat(more));",
        "AFSimple_Calculate(\"SUM\", [\"row\" + i]);",
    ] {
        assert!(reads_built_names(js), "{js}");
    }
    // A string that is only the start of a name or a list isn't read, or renamed, as one.
    for (js, reads) in [
        ("AFSimple_Calculate(\"SUM\", \"row\" + suffix);", vec![]),
        ("AFSimple_Calculate(\"SUM\", [\"row\" + i]);", vec![]),
        ("AFSimple_Calculate(\"SUM\", [\"a\", \"row\" + i]);", vec!["a"]),
        ("AFSimple_Calculate(\"SUM\", [\"a\", \"b\"].concat(more));", vec!["a", "b"]),
    ] {
        assert_eq!(parse_calculate(js), None, "{js} is a script");
        assert_eq!(calculation_reads(js), reads, "{js}");
        assert_eq!(rename_in_calculation(js, "row", "line"), None, "{js}");
    }
    for js in [
        "event.value = getField(\"a\").value + getField('b').value;",
        "AFSimple_Calculate(\"SUM\", new Array(\"a\", \"b\"));",
        "AFSimple_Calculate(\"SUM\", [\"a\", \"b\",]);",
        "AFSimple_Calculate(\"SUM\", \"a, b\");",
        "// getField(\"row\" + i)\nvar s = 'getField(name)'; event.value = 1;",
        "/** BVCALC a + b EVCALC **/ event.value = getField(\"a\").value + getField(\"b\").value;",
    ] {
        assert!(!reads_built_names(js), "{js}");
    }
    // The names it does know are still read and renamed.
    let js = "event.value = getField(\"a\").value + getField(\"row\" + i).value + AFSimple_Calculate(\"SUM\", new Array(\"a\", b));";
    assert_eq!(calculation_reads(js), ["a"]);
    assert_eq!(rename_in_calculation(js, "a", "qty"), Some(js.replace("\"a\"", "\"qty\"")));
    // So are a list's, string or array, with another argument after it.
    for js in ["AFSimple_Calculate(\"SUM\", \"a, b\", x);", "AFSimple_Calculate(\"SUM\", [\"a\", \"b\"], x);"] {
        assert!(reads_built_names(js), "{js}");
        assert_eq!(calculation_reads(js), ["a", "b"], "{js}");
        assert_eq!(rename_in_calculation(js, "a", "qty"), Some(js.replace("\"a", "\"qty")), "{js}");
    }
}

/// Scripts are read in one pass: a line of unfinished regular expressions, or calls nested in
/// one another's field lists, don't make a rename read the rest of the script again for each.
#[test]
fn hostile_scripts_are_read_in_one_pass() {
    let regexes = format!("x = {} getField(\"a\")", "/[".repeat(500_000));
    assert!(rename_in_calculation(&regexes, "a", "b").is_some_and(|js| js.ends_with("getField(\"b\")")));
    let nested = format!("{}\"a\"", "AFSimple_Calculate(\"SUM\", new Array(".repeat(100_000));
    assert_eq!(rename_in_calculation(&nested, "a", "b"), Some(format!("{}\"b\"", "AFSimple_Calculate(\"SUM\", new Array(".repeat(100_000))));
}

/// A notation is stored only when it reads back from the script's comment as itself.
#[test]
fn a_notation_is_stored_only_when_it_reads_back() {
    assert!(notation_storable("Price * Qty"));
    assert!(notation_storable("  a + b  "), "the spaces around it are left out when it is read");
    // A last name that ends in a space keeps it, escaped, when the notation is read back.
    let total = "Qty * Total\\ ";
    assert!(notation_storable(total));
    let read = parse_calculate(&calculate_js(&Calculate::Notation(total.into())).unwrap());
    assert_eq!(read.as_ref().map(Calculate::reads), Some(vec!["Qty".to_owned(), "Total ".to_owned()]));
    for expr in ["", "  ", "a EVCALC b", "a */ x /*", "a */ b", "a\\"] {
        assert!(!notation_storable(expr), "{expr:?}");
    }
}

/// Notation is read through one lexer: field names with escapes, numbers and operators.
#[test]
fn notation_is_read_by_one_lexer() {
    let tokens: Vec<Notation> = notation_tokens("(Unit\\ Price+1.5)*qty_2\\").into_iter().map(|(_, t)| t).collect();
    assert_eq!(
        tokens,
        [
            Notation::Op('('),
            Notation::Name("Unit Price".into()),
            Notation::Op('+'),
            Notation::Number,
            Notation::Op(')'),
            Notation::Op('*'),
            Notation::Name("qty_2\\".into())
        ]
    );
    assert_eq!(notation_js("2 * a\\ b"), "2 * AFMakeNumber(this.getField(\"a b\").value)");
    let values = |name: &str| if name == "Unit Price" { 4.0 } else { 0.5 };
    assert_eq!(eval_notation("(Unit\\ Price + 1.5) * qty", &values), Some(2.75));
    assert_eq!(eval_notation("1.2.3 + a", &values), None, "a number that isn't one");
    assert_eq!(notation_name("2nd + (x)\\"), "\\2nd\\ \\+\\ \\(x\\)\\\\");
}

proptest::proptest! {
    /// Any field name written in notation reads back as that one name.
    #[test]
    fn any_name_written_in_notation_reads_back(name in "\\PC{1,12}") {
        let written = notation_name(&name);
        proptest::prop_assert_eq!(notation_tokens(&written), vec![(0..written.len(), Notation::Name(name))]);
    }

    /// Renaming a field in a formula and back gives the formula as it was.
    #[test]
    fn a_rename_round_trips(old in "\\PC{1,8}", new in "\\PC{1,8}", others in proptest::collection::vec("\\PC{1,8}", 0..4), sum in proptest::bool::ANY) {
        proptest::prop_assume!(old != new && !others.contains(&new) && ![&old, &new].into_iter().chain(&others).any(|n| n.contains("VCALC")));
        let names: Vec<String> = std::iter::once(old.clone()).chain(others).collect();
        let js = if sum {
            calculate_js(&Calculate::Simple { op: CalcOp::Sum, fields: names }).unwrap()
        } else {
            calculate_js(&Calculate::Notation(names.iter().map(|n| notation_name(n)).collect::<Vec<_>>().join(" * "))).unwrap()
        };
        let renamed = rename_in_calculation(&js, &old, &new);
        proptest::prop_assert!(renamed.is_some(), "{js}");
        let back = renamed.as_deref().and_then(|r| rename_in_calculation(r, &new, &old));
        proptest::prop_assert_eq!(back, Some(js));
    }

    /// A notation of any names, written into a script, reads back from it as written.
    #[test]
    fn a_notation_reads_back_as_written(names in proptest::collection::vec("\\PC{1,8}", 1..5)) {
        proptest::prop_assume!(!names.iter().any(|n| n.contains("VCALC")));
        let expr = names.iter().map(|n| notation_name(n)).collect::<Vec<_>>().join(" + ");
        let js = calculate_js(&Calculate::Notation(expr.clone())).unwrap();
        proptest::prop_assert_eq!(parse_calculate(&js), Some(Calculate::Notation(expr.clone())));
        proptest::prop_assert!(notation_storable(&expr), "{expr:?}");
    }

    /// What a formula reads is the same whether it is read from the tab's settings or from
    /// the script they are written as.
    #[test]
    fn a_formula_reads_the_same_fields_as_its_script(names in proptest::collection::vec("\\PC{1,8}", 1..5), sum in proptest::bool::ANY) {
        proptest::prop_assume!(!names.iter().any(|n| n.contains("VCALC")));
        let c = if sum {
            Calculate::Simple { op: CalcOp::Product, fields: names.clone() }
        } else {
            Calculate::Notation(names.iter().map(|n| notation_name(n)).collect::<Vec<_>>().join(" + "))
        };
        let js = calculate_js(&c).unwrap();
        proptest::prop_assert_eq!(calculation_reads(&js), c.reads());
        proptest::prop_assert_eq!(c.reads(), unique(names));
    }
}

#[test]
fn a_calculation_reads_each_named_field_once() {
    assert_eq!(Calculate::Simple { op: CalcOp::Sum, fields: vec!["a".into(), "b".into(), "a".into()] }.reads(), ["a", "b"]);
    assert_eq!(Calculate::Notation("(Unit\\ Price + 2) * qty / qty".into()).reads(), ["Unit Price", "qty"]);
    assert_eq!(Calculate::None.reads(), Vec::<String>::new());
    let script = "var t = getField(\"sub\").value; // getField(\"x\")\nevent.value = t + getField(\"tax\").value + getField(\"row\" + 1).value;";
    assert_eq!(calculation_reads(script), ["sub", "tax"], "names built at run time aren't known");
    assert_eq!(calculation_reads("AFSimple_Calculate(\"SUM\", \"a, b\");"), ["a", "b"]);
}

/// Number formats show separators, decimals, currency and negatives as AFNumber_Format does,
/// and the keystroke check stores the number.
#[test]
fn numbers_format_like_acrobat() {
    let n = |d, s, ng, c: &str, p| Format::Number { decimals: d, sep: s, neg: ng, currency: c.into(), prepend: p };
    assert_eq!(format_value(&n(2, 0, 0, "$", true), "1234.5"), "$1,234.50");
    assert_eq!(format_value(&n(0, 1, 0, "", true), "1234567"), "1234567");
    assert_eq!(format_value(&n(2, 2, 0, " €", false), "1234.5"), "1.234,50 €");
    assert_eq!(format_value(&n(2, 0, 2, "", true), "-12"), "(12.00)");
    assert_eq!(format_value(&n(1, 0, 0, "", true), "-0.25"), "-0.3");
    assert_eq!(format_value(&Format::Percent { decimals: 1, sep: 0 }, "0.125"), "12.5%");
    assert_eq!(make_number("$1,234.50"), Some(1234.5));
    assert_eq!(make_number("1.234,5"), Some(1234.5));
    assert_eq!(make_number("(7)"), Some(-7.0));
    assert_eq!(make_number("abc"), None);
    assert_eq!(keystroke(&n(2, 0, 0, "$", true), "Total", "$1,000"), Ok("1000".into()));
    assert_eq!(keystroke(&n(2, 0, 0, "$", true), "Total", "ten"), Err("The value entered does not match the format of the field [ Total ]".into()));
    // Blank input clears a formatted field (#1323); without a format it is text like any other.
    assert_eq!(keystroke(&n(2, 0, 0, "$", true), "Total", " \t"), Ok(String::new()));
    assert_eq!(keystroke(&Format::None, "Name", " \t"), Ok(" \t".into()));
}

#[test]
fn xfa_time_fields_keep_unrecognized_text_visible() {
    for fmt in ["h:MM tt", "HH:MM:ss"] {
        let xfa = Actions { format: Format::Time(fmt.into()), xfa_date: true, ..Actions::default() };
        assert_eq!(xfa.format_value("after lunch"), "after lunch");
        assert_eq!(xfa.format_value("  pending  "), "  pending  ");
        assert_eq!(xfa.format_value("after 2 hours"), "after 2 hours");
        assert_eq!(xfa.format_value("25:99"), "25:99");
        assert_eq!(xfa.keystroke("Time", "after lunch"), Ok("after lunch".into()));
    }
    let xfa = Actions { format: Format::Time("h:MM tt".into()), xfa_date: true, ..Actions::default() };
    assert_eq!(xfa.format_value("14:30"), "14:30");
    assert_eq!(xfa.format_value("13:30 PM"), "13:30 PM");
    assert_eq!(xfa.format_value("2:30"), "2:30");
    assert_eq!(xfa.format_value("0:30 AM"), "0:30 AM");
    assert_eq!(xfa.format_value("12:30 AM"), "12:30 AM");
    assert_eq!(xfa.format_value("12:30 PM"), "12:30 PM");
    assert_eq!(xfa.format_value("2:30p"), "2:30 PM");
    assert_eq!(xfa.format_value("2.30 pm"), "2.30 pm", "a separator not accepted by the XFA data parser stays visible");
    assert_eq!(format_value(&Format::Time("h:MM tt".into()), "14:30"), "2:30 pm");
    let fallback = Actions { format: Format::Time("HH:MM:ss".into()), xfa_date: true, ..Actions::default() };
    assert_eq!(fallback.format_value("09m05S30"), "09m05S30", "an unsupported picture's original text stays visible");
    let custom = Actions { format: Format::Time("HHxMM".into()), xfa_date: true, ..Actions::default() };
    assert_eq!(custom.format_value("9x5"), "09x05", "a marked widget's custom letter separator keeps its existing coercion");
}

#[test]
fn xfa_time_appearance_and_saved_data_share_the_same_parse_boundary() {
    let fmt = "h:MM tt";
    let actions = Actions { format: Format::Time(fmt.into()), xfa_date: true, ..Actions::default() };
    for text in ["2:30p", "12:30 AM", "12:30 PM", "13:30 PM", "2:30", "2.30 pm", "after 2 hours"] {
        let canonical = pdfcraft_model::time_picture::pattern_to_canonical(text, fmt);
        let shown = actions.format_value(text);
        match canonical {
            Some(expected) => assert_eq!(pdfcraft_model::time_picture::pattern_to_canonical(&shown, fmt), Some(expected), "{text}"),
            None => assert_eq!(shown, text, "unrecognized input stays visible: {text}"),
        }
    }
}

#[test]
fn xfa_time_commit_preserves_unrecognized_text_without_changing_other_fields() {
    let xfa = Actions { format: Format::Time("h:MM tt".into()), xfa_date: true, ..Actions::default() };
    for value in [" 13:30 PM ", " 2:30 ", " 2.30 pm ", " after 2 hours "] {
        assert_eq!(xfa.keystroke("Time", value), Ok(value.to_string()), "{value}");
        assert_eq!(xfa.format_value(value), value);
    }
    assert_eq!(xfa.keystroke("Time", " 2:30p "), Ok("2:30p".into()));
    assert_eq!(xfa.keystroke("Time", "  "), Ok(String::new()));
    let swapped = Actions { edit_time: Some("HH:MM".into()), ..xfa.clone() };
    assert_eq!(swapped.keystroke("Time", " 14:30 "), Ok("14:30".into()));
    assert_eq!(swapped.keystroke("Time", " 13:30 PM "), Ok(" 13:30 PM ".into()));
    let plain = Actions { xfa_date: false, ..xfa };
    assert_eq!(plain.keystroke("Time", " 13:30 PM "), Ok("13:30 PM".into()));
    let custom = Actions { format: Format::Time("HHxMM".into()), xfa_date: true, ..Actions::default() };
    assert_eq!(custom.keystroke("Time", " 9x5 "), Ok("9x5".into()));
}

#[test]
fn xfa_time_with_distinct_edit_and_display_patterns_uses_edit_first() {
    let actions = Actions { format: Format::Time("h:MM tt".into()), xfa_date: true, edit_time: Some("HH:MM".into()), ..Actions::default() };
    assert_eq!(actions.format_value("14:30"), "2:30 PM");
    assert_eq!(actions.format_value("2:30 PM"), "2:30 PM", "display pattern is also accepted");
    assert_eq!(actions.format_value("13:30 PM"), "13:30 PM");
    assert_eq!(parse_time_keystroke("AFTime_KeystrokeEx(\"HH:MM\");").as_deref(), Some("HH:MM"));
}

/// A date field laid out for an XFA form keeps text its pattern doesn't read, as typed, and
/// shows a date only for a value that is one: in the pattern already, or an ISO date. Another
/// viewer keeps and shows such text the same way on a synthetic form; an ordinary date field
/// still refuses it.
#[test]
fn xfa_date_fields_keep_and_show_what_their_pattern_does_not_read() {
    let xfa = |fmt: &str| Actions { format: Format::Date(fmt.into()), xfa_date: true, ..Actions::default() };
    let plain = |fmt: &str| Actions { format: Format::Date(fmt.into()), ..Actions::default() };
    for (fmt, typed) in [("yyyy-mm-dd", "10/18/2016"), ("mm/dd/yyyy", "xyz"), ("yyyymmdd", "10/18/2016")] {
        assert_eq!(xfa(fmt).keystroke("Date", typed), Ok(typed.to_string()), "{typed} in {fmt}");
        assert!(plain(fmt).keystroke("Date", typed).is_err(), "an ordinary date field refuses {typed}");
    }
    assert_eq!(xfa("mm/dd/yyyy").keystroke("Date", "  pending  "), Ok("  pending  ".to_string()), "spaces and all");
    // Shown: in the pattern, as it is; an ISO date, in the pattern; anything else as typed,
    // where an ordinary field's looser reading would show a date the value doesn't hold.
    let ymd = xfa("yyyymmdd");
    assert_eq!(ymd.format_value("20161018"), "20161018");
    assert_eq!(ymd.format_value("2016-10-18"), "20161018");
    assert_eq!(ymd.format_value("26 10 18"), "26 10 18");
    assert_ne!(plain("yyyymmdd").format_value("26 10 18"), "26 10 18", "read loosely as a date");
    let mdy = xfa("mm/dd/yyyy");
    assert_eq!(mdy.format_value("2016-10-18"), "10/18/2016");
    assert_eq!(mdy.format_value("20161018"), "10/18/2016");
    assert_eq!(mdy.format_value("10/18/2016"), "10/18/2016");
    assert_eq!(mdy.format_value("xyz"), "xyz");
    assert_eq!(mdy.format_value("2016-02-30"), "2016-02-30", "not a real day: as typed");
    assert_eq!(xfa("ddmmmyy").format_value("18OCT16"), "18OCT16", "in the pattern, its case kept");
    // Typed in an edit pattern unlike the display pattern: read with the one, shown in the other.
    let swapped = Actions { edit_date: Some("dd/mm/yyyy".into()), ..xfa("mm/dd/yyyy") };
    assert_eq!(swapped.format_value("18/10/2016"), "10/18/2016");
    assert_eq!(swapped.format_value("10/11/2016"), "11/10/2016", "10 November");
    assert_eq!(swapped.format_value("10/18/2016"), "10/18/2016", "not a day-first date: as typed");
    assert_eq!(swapped.format_value("2016-10-18"), "10/18/2016");
    assert_eq!(swapped.keystroke("Date", " 18/10/2016 "), Ok("18/10/2016".to_string()), "checked against the edit pattern");
    assert_eq!(swapped.keystroke("Date", "10/18/2016"), Ok("10/18/2016".to_string()));
}

/// An XFA date field reads a two-digit year in its edit pattern as XFA picture clauses do, with
/// the century split at 30 (`00` to `29` are 2000 to 2029, `30` to `99` are 1930 to 1999), when
/// it shows the date through its display pattern. An ordinary date field keeps AFDate's split at 50.
#[test]
fn an_xfa_date_field_splits_a_two_digit_years_century_at_30() {
    let shown = Actions { format: Format::Date("mmmm d, yyyy".into()), xfa_date: true, edit_date: Some("ddmmmyy".into()), ..Actions::default() };
    for (typed, date) in
        [("18OCT29", "October 18, 2029"), ("18OCT30", "October 18, 1930"), ("18OCT49", "October 18, 1949"), ("18OCT50", "October 18, 1950")]
    {
        assert_eq!(shown.format_value(typed), date, "{typed}");
    }
    assert_eq!(format_value(&Format::Date("mmmm d, yyyy".into()), "10/18/45"), "October 18, 2045", "an ordinary date field");
}

/// Date, time and mask formats show values in their pattern and refuse what doesn't fit.
#[test]
fn dates_times_and_masks() {
    let d = Format::Date("mm/dd/yyyy".into());
    assert_eq!(format_value(&d, "1/2/24"), "01/02/2024");
    assert_eq!(format_value(&Format::Date("mmmm d, yyyy".into()), "10/1/2026"), "October 1, 2026");
    assert_eq!(format_value(&Format::Date("dddd, mmm d, yyyy".into()), "10/1/2026"), "Thursday, Oct 1, 2026");
    assert_eq!(format_value(&Format::Date("dd-mmm-yy".into()), "5-Mar-21"), "05-Mar-21", "month names are read");
    assert!(keystroke(&d, "Due", "2/30/2024").is_err(), "no 30 February");
    assert!(keystroke(&d, "Due", "13/1/2024").is_err());
    // Literal digits in the format (a leave form fixing the year as "dd.mm.26").
    let fixed = Format::Date("dd.mm.26".into());
    assert_eq!(keystroke(&fixed, "Von", "15.05.26"), Ok("15.05.26".into()));
    assert_eq!(format_value(&fixed, "15.05.26"), "15.05.26");
    assert_eq!(format_value(&fixed, "3.1"), "03.01.26", "the literal may be left out");
    assert!(keystroke(&fixed, "Von", "15.05.27").is_err(), "a different number there is not the literal");
    assert!(keystroke(&fixed, "Von", "32.05.26").is_err());
    assert_eq!(format_value(&Format::Time("h:MM tt".into()), "14:05"), "2:05 pm");
    assert_eq!(format_value(&Format::Time("HH:MM".into()), "2:05 pm"), "14:05");
    assert_eq!(format_value(&Format::Special(2), "5551234567"), "(555) 123-4567");
    assert_eq!(format_value(&Format::Special(3), "123-45-6789"), "123-45-6789");
    assert!(keystroke(&Format::Special(0), "Zip", "1234").is_err());
    assert_eq!(format_value(&Format::Mask("AA-9999".into()), "ab1234"), "ab-1234");
    assert!(keystroke(&Format::Mask("AA-9999".into()), "Code", "a11234").is_err());
}

#[test]
fn a_calculation_over_fields_without_values_is_0_for_every_operation() {
    // A blank row: neither field has a value, so the form's lookup returns none.
    let vals = |name: &str| -> Vec<String> { if name == "a" { vec!["2".into()] } else { vec![] } };
    let simple = |op, f: &[&str]| calculate(&Calculate::Simple { op, fields: f.iter().map(|s| s.to_string()).collect() }, &vals);
    for op in CalcOp::ALL {
        assert_eq!(simple(op, &["qty", "price"]), Some("0".into()), "{op:?} of empty fields");
        assert_eq!(simple(op, &[]), Some("0".into()), "{op:?} of no fields");
    }
    assert_eq!(simple(CalcOp::Product, &["a", "qty"]), Some("2".into()), "a field with no value is left out");
}

/// A drop-down's blank option is often a single space, the value it starts with. That is a value
/// worth 0, so a row whose quantity is still blank reads 0 × price = 0. Read as "no value", it
/// would be left out and the row would read the price alone.
#[test]
fn a_blank_option_of_a_single_space_is_a_value_worth_0() {
    let vals = |name: &str| -> Vec<String> {
        match name {
            "qty" => vec![" ".into()],
            "price" => vec!["605".into()],
            _ => vec![],
        }
    };
    let simple = |op, f: &[&str]| calculate(&Calculate::Simple { op, fields: f.iter().map(|s| s.to_string()).collect() }, &vals);
    assert_eq!(simple(CalcOp::Product, &["qty", "price"]), Some("0".into()));
    assert_eq!(simple(CalcOp::Product, &["qty", "none"]), Some("0".into()), "a blank quantity on a row without a price");
}

#[test]
fn validation_and_calculation() {
    let r = Validate::Range { min: Some(0.0), max: Some(100.0) };
    assert!(validate(&r, "50").is_ok() && validate(&r, "").is_ok());
    assert_eq!(validate(&r, "120"), Err("Invalid value: must be greater than or equal to 0 and less than or equal to 100.".into()));
    let vals = |name: &str| -> Vec<String> {
        match name {
            "a" => vec!["2".into()],
            "b" => vec!["$3.50".into()],
            "row" => vec!["1".into(), "2".into(), "3".into()],
            "Unit Price" => vec!["4".into()],
            _ => vec![],
        }
    };
    let simple = |op, f: &[&str]| calculate(&Calculate::Simple { op, fields: f.iter().map(|s| s.to_string()).collect() }, &vals);
    assert_eq!(simple(CalcOp::Sum, &["a", "b"]), Some("5.5".into()));
    assert_eq!(simple(CalcOp::Product, &["a", "b"]), Some("7".into()));
    assert_eq!(simple(CalcOp::Average, &["row"]), Some("2".into()), "groups count every child");
    assert_eq!(simple(CalcOp::Maximum, &["a", "row"]), Some("3".into()));
    assert_eq!(simple(CalcOp::Sum, &["missing"]), Some("0".into()));
    assert_eq!(calculate(&Calculate::Notation("(a + b) * 2 - Unit\\ Price / 4".into()), &vals), Some("10".into()));
    assert_eq!(calculate(&Calculate::Notation("a +".into()), &vals), None);
}

/// Async for-of headers have the same regex-literal contexts as ordinary for-of headers.
#[test]
fn for_await_regex_literals_do_not_become_format_calls() {
    for header in ["for await", "for /* gap */ await"] {
        let js = format!("async function f() {{ {header} (const x of /AFPercent_Format(0, 0)/g) {{}} }} AFPercent_Format(2, 1);");
        assert_eq!(parse_format(&js), Some(Format::Percent { decimals: 2, sep: 1 }));
        let body = format!("async function f() {{ {header} (const x of xs) /AFPercent_Format(0, 0)/.test(x); }} AFPercent_Format(2, 1);");
        assert_eq!(parse_format(&body), Some(Format::Percent { decimals: 2, sep: 1 }));
    }
    assert_eq!(parse_format("obj.await(x) / 2; AFPercent_Format(2, 1); var z = 1 / 2;"), Some(Format::Percent { decimals: 2, sep: 1 }));
}

#[test]
fn identifier_of_in_conditions_keeps_division_and_real_format_calls() {
    for header in [
        "if (of / 2)",
        "while (of / 2)",
        "with (of / 2)",
        "for (of / 2; ; )",
        "for (var x = of / 2; ; )",
        "for (var x = 0; of / 2; )",
        "for (x of of / 2)",
        "for (const x of of / 2)",
        "for (x in of / 2)",
        "for (var of / 2; ; )",
        "for (obj.of / 2; ; )",
    ] {
        let js = format!("{header} AFPercent_Format(2, 1); var z = 1 / 2;");
        assert_eq!(parse_format(&js), Some(Format::Percent { decimals: 2, sep: 1 }), "{header}");
    }
}

#[test]
fn destructured_for_of_targets_keep_regex_iterables_opaque() {
    for header in ["for", "for await"] {
        for target in ["const [x]", "const {x}", "(x)", "const {x = of / 2}", "obj.in", "obj.of", "const of"] {
            let js = format!("async function f() {{ {header} ({target} of /AFPercent_Format(0, 0)/g) {{}} }} AFPercent_Format(2, 1);");
            assert_eq!(parse_format(&js), Some(Format::Percent { decimals: 2, sep: 1 }), "{header} {target}");
        }
    }
}

/// A custom calculation script (#6630) is written as given, a blank one as no script; it reads the
/// fields it names, and running it is the JavaScript engine's, not the AF calculator's.
#[test]
fn a_custom_calculation_script_is_kept_as_written() {
    let js = "event.value = this.getField(\"a\").value * getField(\"b\").value; // getField(\"c\")";
    let c = Calculate::Custom(js.into());
    assert_eq!(calculate_js(&c).as_deref(), Some(js));
    for blank in ["", " \r\n\t"] {
        assert_eq!(calculate_js(&Calculate::Custom(blank.into())), None, "{blank:?}");
    }
    assert_eq!(c.reads(), ["a", "b"]);
    assert_eq!(calculate(&c, &|_| vec!["2".into()]), None);
}

/// `AFSimple_Calculate` reads its first two arguments and takes each item of its field list as a
/// name, as the JavaScript engine's helper does. An extra argument or an item that is not a
/// string still leaves a calculation the form works out (#9885), not one left unread.
#[test]
fn a_simple_calculation_with_an_extra_argument_or_a_non_string_name_is_calculated() {
    let vals = |name: &str| -> Vec<String> {
        match name {
            "a" => vec!["2".into()],
            "b" => vec!["3.5".into()],
            "7" | "true" | "0" | "0.1" | "b,c" | "1e+22" | "1e+21" | "1e-7" | "100000000000000000000" | "0.000001" => vec!["10".into()],
            _ => vec![],
        }
    };
    let total = |js: &str| parse_calculate(js).and_then(|c| calculate(&c, &vals));
    let plain = total("AFSimple_Calculate(\"SUM\", \"a, b\");");
    assert!(plain.is_some());
    for js in [
        "AFSimple_Calculate(\"SUM\", \"a, b\", 0);",
        "AFSimple_Calculate(\"SUM\", new Array(\"a\", \"b\"), true);",
        "AFSimple_Calculate(\"SUM\", [\"a\", \"b\"], [\"c\"], \"d\");",
    ] {
        assert_eq!(total(js), plain, "{js}");
    }
    // An item that isn't a string names the field its JavaScript text names.
    for (js, as_text) in [
        ("AFSimple_Calculate(\"SUM\", [\"a\", 7]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"7\"]);"),
        ("AFSimple_Calculate(\"SUM\", new Array(\"a\", 7.0));", "AFSimple_Calculate(\"SUM\", [\"a\", \"7\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", true]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"true\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", [\"b\"]]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"b\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", [\"b\", \"c\"]]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"b,c\"]);"),
        // A list literal of one number holds that number; only `new Array(7)` doesn't.
        ("AFSimple_Calculate(\"SUM\", [\"a\", [7]]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"7\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", new Array(\"b\")]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"b\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", -0]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"0\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 0.1]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"0.1\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 1e22]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"1e+22\"]);"),
        // JavaScript writes a number in exponent form from 1e21 up and below 1e-6.
        ("AFSimple_Calculate(\"SUM\", [\"a\", 1e21]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"1e+21\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 1e20]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"100000000000000000000\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 1e-7]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"1e-7\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 1e-6]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"0.000001\"]);"),
    ] {
        assert!(total(js).is_some(), "{js}");
        assert_eq!(total(js), total(as_text), "{js}");
        assert_ne!(total(js), total("AFSimple_Calculate(\"SUM\", [\"a\"]);"), "{js} reads its second field");
    }
    assert!(total("AFSimple_Calculate(\"SUM\", new Array(\"b\"));").is_some());
    assert_eq!(total("AFSimple_Calculate(\"SUM\", new Array(\"b\"));"), total("AFSimple_Calculate(\"SUM\", [\"b\"]);"));
    // What can't be read here still isn't: a missing field list, an unknown operation, an
    // argument that is not a literal (its value is known only when the script runs), and
    // `new Array` of one number (an empty list that long, or a RangeError, not a list holding
    // the number), and a number whose shortest digits JavaScript may round otherwise: halfway
    // between two (JavaScript takes the even one), or too large or small to check here.
    for js in [
        "AFSimple_Calculate(\"SUM\");",
        "AFSimple_Calculate(\"TOTAL\", \"a, b\");",
        "AFSimple_Calculate(\"SUM\", \"a, b\", extra);",
        "AFSimple_Calculate(\"SUM\", [\"a\", b]);",
        "AFSimple_Calculate(\"SUM\", new Array(7));",
        "AFSimple_Calculate(\"SUM\", [\"a\", new Array(3)]);",
        "AFSimple_Calculate(\"SUM\", \"a, b\", new Array(1.5));",
        "AFSimple_Calculate(\"SUM\", [\"a\", 1000000000000000.25]);",
        "AFSimple_Calculate(\"SUM\", [\"a\", 1e300]);",
    ] {
        assert_eq!(parse_calculate(js), None, "{js}");
    }
}

/// A number written with a leading zero means what it means in JavaScript: `010` is the legacy
/// octal 8, `08` and `019` are decimal, and octal digits followed by a fraction or an exponent
/// are a syntax error, left unread.
#[test]
fn a_number_with_a_leading_zero_reads_as_javascript_reads_it() {
    for (js, same) in [
        ("AFRange_Validate(true, 01, true, 12);", "AFRange_Validate(true, 1, true, 12);"),
        ("AFRange_Validate(true, 010, true, 012);", "AFRange_Validate(true, 8, true, 10);"),
        ("AFRange_Validate(true, -010, true, 08);", "AFRange_Validate(true, -8, true, 8);"),
        ("AFRange_Validate(true, 0, true, 019.5);", "AFRange_Validate(true, 0, true, 19.5);"),
    ] {
        assert!(parse_validate(js).is_some(), "{js}");
        assert_eq!(parse_validate(js), parse_validate(same), "{js}");
    }
    for (js, same) in [
        ("AFNumber_Format(02, 0, 0, 0, \"\", true);", "AFNumber_Format(2, 0, 0, 0, \"\", true);"),
        ("AFNumber_Format(00, 0, 0, 0, \"\", true);", "AFNumber_Format(0, 0, 0, 0, \"\", true);"),
        ("AFPercent_Format(010, 0);", "AFPercent_Format(8, 0);"),
    ] {
        assert!(parse_format(js).is_some(), "{js}");
        assert_eq!(parse_format(js), parse_format(same), "{js}");
    }
    for (js, same) in [
        ("AFSimple_Calculate(\"SUM\", [\"a\", 010]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"8\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", -010]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"-8\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 08]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"8\"]);"),
        ("AFSimple_Calculate(\"SUM\", [\"a\", 017]);", "AFSimple_Calculate(\"SUM\", [\"a\", \"15\"]);"),
        // A long octal rounds once, from its whole value, as the decimal of that value does.
        ("AFSimple_Calculate(\"SUM\", [\"a\", 010000000000000000021]);", "AFSimple_Calculate(\"SUM\", [\"a\", 144115188075855889]);"),
    ] {
        assert!(parse_calculate(js).is_some(), "{js}");
        assert_eq!(parse_calculate(js), parse_calculate(same), "{js}");
    }
    for js in ["AFSimple_Calculate(\"SUM\", [\"a\", 010.5]);", "AFSimple_Calculate(\"SUM\", [\"a\", 010e1]);", "AFPercent_Format(07.5, 0);"] {
        assert_eq!(parse_calculate(js), None, "{js}");
        assert_eq!(parse_format(js), None, "{js}");
    }
}

/// An octal literal longer than 128 bits still has its value, rounded once as JavaScript rounds
/// it, and an argument the helper ignores doesn't need a value at all: an unused long octal or
/// `new Array(1)` leaves the range checked, while `new Array` of a length JavaScript rejects
/// with a RangeError still leaves the script unread.
#[test]
fn an_unused_or_long_literal_leaves_a_range_checked() {
    let range = parse_validate("AFRange_Validate(true, 0, true, 10);");
    assert!(range.is_some());
    let long_octal = format!("01{}", "0".repeat(45));
    for extra in [long_octal.as_str(), "new Array(1)", "new Array(0)"] {
        let js = format!("AFRange_Validate(true, 0, true, 10, {extra});");
        assert_eq!(parse_validate(&js), range, "{js}");
    }
    for extra in ["new Array(-1)", "new Array(1.5)", "new Array(4294967296)"] {
        let js = format!("AFRange_Validate(true, 0, true, 10, {extra});");
        assert_eq!(parse_validate(&js), None, "{js}");
    }
    // 2^135 + 2^82 (+ 1): 46 octal digits. Exactly halfway between two doubles rounds to the even
    // one, 2^135; any bit further below tips it up to 2^135 + 2^83.
    let octal = |last: char| {
        let mut digits = vec!['0'; 46];
        digits[0] = '1';
        digits[45 - 27] = '2';
        digits[45] = last;
        format!("0{}", digits.into_iter().collect::<String>())
    };
    for (last, max) in [('0', 2f64.powi(135)), ('1', 2f64.powi(135) + 2f64.powi(83))] {
        let js = format!("AFRange_Validate(true, 0, true, {});", octal(last));
        assert_eq!(parse_validate(&js), Some(Validate::Range { min: Some(0.0), max: Some(max) }), "{js}");
    }
}

#[test]
fn simple_calculations_fold_a_repeated_group_without_collecting_it() {
    let group = |_: &str| vec!["2".to_string(); 3];
    let list = |op, n: usize| Calculate::Simple { op, fields: vec!["g".to_string(); n] };
    assert_eq!(calculate(&list(CalcOp::Sum, 4), &group).as_deref(), Some("24"));
    assert_eq!(calculate(&list(CalcOp::Average, 4), &group).as_deref(), Some("2"));
    assert_eq!(calculate(&list(CalcOp::Product, 2), &group).as_deref(), Some("64"));
    assert_eq!(calculate(&list(CalcOp::Maximum, 2), &group).as_deref(), Some("2"));
    assert_eq!(calculate(&list(CalcOp::Sum, 0), &group).as_deref(), Some("0"));
}

#[test]
fn a_simple_calculation_that_expands_past_the_allowance_is_not_calculated() {
    let thousand = |_: &str| vec!["1".to_string(); 1000];
    let within = Calculate::Simple { op: CalcOp::Sum, fields: vec!["g".to_string(); 1000] };
    let past = Calculate::Simple { op: CalcOp::Sum, fields: vec!["g".to_string(); 2000] };
    assert_eq!(calculate(&within, &thousand).as_deref(), Some("1000000"));
    assert_eq!(calculate(&past, &thousand), None);
}
