use super::*;

/// The `<body>` a rich value opens with (Table 224).
fn body(inner: &str) -> String {
    format!("<body xmlns='http://www.w3.org/1999/xhtml' xmlns:xfa='http://www.xfa.org/schema/xfa-data/1.0/' xfa:spec='2.0.2'>{inner}</body>")
}

fn texts(runs: &[Run]) -> Vec<&str> {
    runs.iter().map(|r| r.text.as_str()).collect()
}

/// Mixed content keeps document order and its spaces, and a style ends with its element.
#[test]
fn mixed_content_becomes_ordered_runs_with_spaces_kept() {
    let runs = parse(&body("<p>Hello <b>bold</b> world</p>"), None).unwrap();
    assert_eq!(texts(&runs), ["Hello ", "bold", " world"]);
    assert!(runs[1].style.weight > runs[0].style.weight.or(Some(400)));
    assert_eq!(runs[2].style.weight, runs[0].style.weight);
}

/// `/DS` fills in what a run leaves unset, and never overrides what it sets.
#[test]
fn ds_defaults_apply_and_a_run_overrides_them() {
    let runs = parse(&body("<p>base <span style='font-size:20pt'>big</span></p>"), Some("font-size: 10pt; color: #FF0000")).unwrap();
    assert!(runs[1].style.size_pt > runs[0].style.size_pt);
    assert!(runs[0].style.color.is_some());
    assert_eq!(runs[0].style.color, runs[1].style.color);
}

/// The nearer declaration wins: an inner element over an outer one, an element's own `style`
/// over the element.
#[test]
fn nearer_styles_win() {
    let runs = parse(&body("<p><b><i>both</i></b><b style='font-weight:normal'>x</b></p>"), None).unwrap();
    assert!(runs[0].style.weight > runs[1].style.weight);
    assert_eq!(runs[0].style.italic, Some(true));
}

/// Empty paragraphs keep their place: a leading one shifts the index, a trailing one is an
/// empty run.
#[test]
fn empty_paragraphs_are_counted() {
    let runs = parse(&body("<p></p><p>a</p><p style='text-align:right'></p>"), None).unwrap();
    let shape: Vec<(&str, usize)> = runs.iter().map(|r| (r.text.as_str(), r.paragraph)).collect();
    assert_eq!(shape, [("a", 1), ("", 2)]);
}

/// Unknown markup and properties keep the text and the other properties, and are listed.
#[test]
fn unknown_markup_keeps_its_text() {
    let rt = parse_noting(&body("<p style='letter-spacing:2pt; font-size:14pt'>a<blink>b</blink>c</p>"), None).unwrap();
    assert_eq!(texts(&rt.runs).concat(), "abc");
    assert!(rt.runs.iter().all(|r| r.style.size_pt.is_some()));
    assert!(rt.ignored.len() >= 2, "{:?}", rt.ignored);
}

/// What isn't a rich value is an error, not an empty one: another root, broken XML, nesting
/// past the limit.
#[test]
fn what_is_not_a_rich_value_is_refused() {
    assert!(matches!(parse("<div><p>x</p></div>", None), Err(RichTextError::RootNotBody { .. })));
    assert!(matches!(parse("<body><p>unclosed", None), Err(RichTextError::MalformedXml(_))));
    let deep = body(&format!("{}x{}", "<span>".repeat(MAX_RICH_DEPTH + 5), "</span>".repeat(MAX_RICH_DEPTH + 5)));
    assert!(parse(&deep, None).is_err());
}

/// A namespace-prefixed serialisation reads like an unprefixed one.
#[test]
fn a_prefixed_body_is_recognised() {
    let rv = "<xhtml:body xmlns:xhtml='http://www.w3.org/1999/xhtml'><xhtml:p><xhtml:b>x</xhtml:b></xhtml:p></xhtml:body>";
    assert_eq!(parse(rv, None).unwrap()[0].style.weight, parse(&body("<b>x</b>"), None).unwrap()[0].style.weight);
}

/// Every modelled property survives writing and reading back.
#[test]
fn written_values_read_back_the_same() {
    let rv = body(
        "<p style='text-align:center'><span style='font-family:Times; font-size:13pt; font-weight:bold; font-style:italic; \
         color:#336699; text-decoration:underline line-through; vertical-align:2pt; font-stretch:condensed'>styled</span></p>\
         <p></p><p>plain &amp; &lt;escaped&gt;</p>",
    );
    let runs = parse(&rv, None).unwrap();
    assert_eq!(parse(&to_xhtml(&runs), None).unwrap(), runs);
}

/// A hostile paragraph index writes a bounded value.
#[test]
fn a_huge_paragraph_gap_is_bounded() {
    let runs = [Run { text: "x".into(), style: Style::default(), paragraph: usize::MAX }];
    assert!(to_xhtml(&runs).len() < MAX_RICH_BYTES);
}

fn bold_middle() -> Vec<Run> {
    parse(&body("<p>one <b>two</b> three</p>"), None).unwrap()
}

/// Typing inside a styled word keeps its style; the untouched runs keep theirs.
#[test]
fn an_edit_keeps_the_styles_around_it() {
    let runs = restyle(&bold_middle(), "one twoo three").unwrap();
    assert_eq!(texts(&runs), ["one ", "twoo", " three"]);
    assert_eq!(runs[1].style, bold_middle()[1].style);
    assert_eq!(runs[0].style, bold_middle()[0].style);
}

/// A line break typed into one paragraph splits it, each half keeping its style.
#[test]
fn a_typed_line_break_starts_a_paragraph() {
    let runs = restyle(&bold_middle(), "one two\nthree").unwrap();
    assert_eq!(flat_text(&runs, FlatText::ParagraphLines), "one two\nthree");
    assert!(runs.last().is_some_and(|r| r.paragraph > runs[0].paragraph));
    assert!(runs.iter().any(|r| r.text.contains("two") && r.style == bold_middle()[1].style));
}

/// Paragraphs flatten to lines (or spaces), the plain `/V` beside the rich value.
#[test]
fn paragraphs_flatten_to_lines() {
    let runs = parse(&body("<p>a</p><p></p><p>b</p>"), None).unwrap();
    assert_eq!(flat_text(&runs, FlatText::ParagraphLines), "a\n\nb");
    assert!(!flat_text(&runs, FlatText::Concatenated).contains('\n'));
}

/// Hostile values are refused or read, never a panic, and what is read writes and edits.
#[test]
fn hostile_rich_values_do_not_panic() {
    let huge = "x".repeat(MAX_RICH_BYTES + 1);
    let inputs = [
        String::new(),
        "<".into(),
        "<!DOCTYPE body [<!ENTITY a \"aaaa\"><!ENTITY b \"&a;&a;&a;&a;\">]><body>&b;</body>".into(),
        body("<p style='font-size:-1e308pt;color:rgb(999,-5,x);font-weight:99999;vertical-align:NaNpt'>x</p>"),
        body("<p style='color:#zz;font:;font-family:\"'>\u{0}\u{10FFFF}</p>"),
        body(&huge),
    ];
    for rv in &inputs {
        if let Ok(runs) = parse(rv, Some("font: 12pt; color: #ff")) {
            let _ = parse(&to_xhtml(&runs), None);
            let _ = restyle(&runs, "edited\n\ntext");
        }
    }
}

#[test]
fn too_many_runs_are_refused() {
    let many = "<b>x</b> ".repeat(MAX_RICH_RUNS);
    assert_eq!(parse(&body(&format!("<p>{many}</p>")), None), Err(RichTextError::TooManyRuns { limit: MAX_RICH_RUNS }));
}

/// The root `<body>`'s own `style` applies to everything inside it.
#[test]
fn the_body_style_is_inherited_by_its_runs() {
    let runs = parse("<body style='font-size:20pt;color:#ff0000'><p>x</p></body>", Some("font-size:9pt")).unwrap();
    assert_eq!(runs[0].style.size_pt, Some(20.0));
    assert!(runs[0].style.color.is_some());
}

/// Every run holds its own copy of the style it inherits, so the copies are bounded together.
#[test]
fn the_font_names_runs_hold_are_bounded_in_total() {
    let family = (0..16).map(|i| format!("{i:X}{}", "F".repeat(60))).collect::<Vec<_>>().join(",");
    let runs = "<b>x</b>".repeat(3000);
    let rv = body(&format!("<p><span style=\"font-family:{family}\">{runs}</span></p>"));
    assert_eq!(parse(&rv, None), Err(RichTextError::StyleTooLarge { limit: MAX_RICH_STYLE_BYTES }));
}

/// Typing into a value that is one styled empty paragraph takes that paragraph's style.
#[test]
fn typing_into_an_empty_styled_paragraph_keeps_its_style() {
    let runs = parse(&body("<p style='font-size:20pt'></p>"), None).unwrap();
    let edited = restyle(&runs, "x").unwrap();
    assert_eq!(edited[0].style.size_pt, Some(20.0));
}

/// An empty paragraph's style survives writing and reading back.
#[test]
fn an_empty_paragraph_keeps_its_style_through_writing() {
    let runs = parse(&body("<p style='font-size:20pt'></p>"), None).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(parse(&to_xhtml(&runs), None).unwrap(), runs);
}

/// The empty last paragraph is a run like any other: it counts against the run limit.
#[test]
fn an_empty_last_paragraph_counts_against_the_run_limit() {
    let runs = |n: usize| body(&format!("<p>{}</p><p></p>", "<b>x</b>".repeat(n)));
    assert_eq!(parse(&runs(MAX_RICH_RUNS - 1), None).map(|r| r.len()), Ok(MAX_RICH_RUNS));
    assert_eq!(parse(&runs(MAX_RICH_RUNS), None), Err(RichTextError::TooManyRuns { limit: MAX_RICH_RUNS }));
}

/// ...and its inherited font names count against the style budget.
#[test]
fn an_empty_last_paragraph_counts_against_the_style_budget() {
    // 16 names of 64 bytes: 1 KiB a run, so 1024 runs spend the whole budget.
    let family = (0..16).map(|i| format!("{i:X}{}", "F".repeat(63))).collect::<Vec<_>>().join(",");
    let rv = |n: usize| format!("<body style=\"font-family:{family}\"><p>{}</p><p></p></body>", "<b>x</b>".repeat(n));
    assert!(parse(&rv(MAX_RICH_STYLE_BYTES / 1024 - 1), None).is_ok());
    assert_eq!(parse(&rv(MAX_RICH_STYLE_BYTES / 1024), None), Err(RichTextError::StyleTooLarge { limit: MAX_RICH_STYLE_BYTES }));
}

/// A value being filled in is read whole: a second root is an error, where a file's is not read.
#[test]
fn a_fill_with_a_second_root_is_refused() {
    let two = "<body><p>first</p></body><body><p>second</p></body>";
    assert_eq!(texts(&parse(two, None).unwrap()), ["first"]);
    assert!(matches!(parse_filled(two, None), Err(RichTextError::MalformedXml(_))));
    assert!(parse_filled("<body><p>first</p></body>", None).is_ok());
}

/// An unreadable declaration after a readable one is dropped, as CSS does: the earlier value stands.
#[test]
fn a_later_unreadable_declaration_keeps_the_earlier_value() {
    let rt = parse(&body("<p style=\"color:#FF0000;color:bogus\">x</p>"), None).unwrap();
    assert_eq!(rt[0].style.color, Some([1.0, 0.0, 0.0]));
    let rt = parse(&body("<p style=\"font-size:12pt;font-size:big\">x</p>"), None).unwrap();
    assert_eq!(rt[0].style.size_pt, Some(12.0));
}

/// An edit that would need more runs, or more font-name bytes, than a rich value may hold builds
/// none of them: `restyle` says `None` rather than allocating the model first.
#[test]
fn an_edit_past_the_run_and_style_budgets_builds_nothing() {
    let plain = parse(&body("<p>x</p>"), None).unwrap();
    assert!(restyle(&plain, &"x\n".repeat(MAX_RICH_RUNS - 2)).is_some());
    assert!(restyle(&plain, &"x\n".repeat(MAX_RICH_RUNS + 1)).is_none(), "one run a line, over the run limit");
    let family = (0..16).map(|i| format!("{i:X}{}", "F".repeat(63))).collect::<Vec<_>>().join(",");
    let styled = parse(&body(&format!("<p style=\"font-family:{family}\">x</p>")), None).unwrap();
    assert!(restyle(&styled, &"x\n".repeat(MAX_RICH_STYLE_BYTES / 1024 - 2)).is_some());
    assert!(restyle(&styled, &"x\n".repeat(MAX_RICH_STYLE_BYTES / 1024 + 1)).is_none(), "1 KiB of font names a run, over the style budget");
}
