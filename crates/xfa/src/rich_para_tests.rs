//! Rich-text paragraph properties: a `p`'s margins (and the `margin` shorthand), first-line
//! indent, line height and the space above and below it (XFA 3.3, "Rich Text Reference",
//! pp. 1190-1196).

use super::*;
use crate::model::{AdjacentMargins, PercentBasis, UnitlessLineHeight};

/// The draw holding the rich text `body`, 200pt wide, in Arial 10pt with lines 10pt apart and
/// `para` attributes, then a 20pt draw `MARK` under it in a top-to-bottom flow. `h` is the first
/// draw's height attribute (empty: as tall as its text).
fn form(body: &str, para: &str, h: &str) -> Form {
    layout_xml(&xdp(body, para, h)).unwrap()
}

/// The template [`form`] lays out.
fn xdp(body: &str, para: &str, h: &str) -> String {
    format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <draw name="rich" w="200pt" {h}><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml">{body}</body></exData></value><font typeface="Arial" size="10pt"/><para lineHeight="10pt" {para}/></draw>
 <draw name="mark" w="200pt" h="20pt"><value><text>MARK</text></value><font typeface="Arial" size="10pt"/></draw>
</subform>
</template></xdp:xdp>"##
    )
}

/// The lines `body` draws, top to bottom, as (left edge from the box, baseline, text); `MARK` is
/// left out.
fn lines(body: &str, para: &str) -> Vec<(f64, f64, String)> {
    lines_of(&form(body, para, r#"h="5in""#))
}

/// [`lines`], laid out with `opts`.
fn lines_with(body: &str, opts: LayoutOptions) -> Vec<(f64, f64, String)> {
    let xml = xdp(body, "", r#"h="5in""#);
    let (tpl, _) = parse(&xml).unwrap();
    lines_of(&layout_with_options(&tpl, None, opts).unwrap())
}

/// The lines of the rich draw in `form` (see [`lines`]).
fn lines_of(form: &Form) -> Vec<(f64, f64, String)> {
    let mut out: Vec<(f64, f64, String)> = Vec::new();
    for item in &form.pages[0].items {
        let Item::Text(s) = item else { continue };
        if s.text == "MARK" {
            continue;
        }
        match out.iter_mut().find(|(_, b, _)| (b - s.baseline).abs() < 1e-6) {
            Some((x, _, t)) => {
                *x = x.min(s.x - 36.0);
                t.push_str(&s.text);
            }
            None => out.push((s.x - 36.0, s.baseline, s.text.clone())),
        }
    }
    out.sort_by(|a, b| a.1.total_cmp(&b.1));
    out
}

/// The height the draw holding `body` takes when it has no height of its own: how far `MARK`
/// moves down, against one 10pt line.
fn height(body: &str, para: &str) -> f64 {
    let mark = |body: &str, para: &str| {
        form(body, para, "").pages[0]
            .items
            .iter()
            .find_map(|i| if let Item::Text(s) = i { (s.text == "MARK").then_some(s.baseline) } else { None })
            .expect("the mark")
    };
    mark(body, para) - mark("<p>A</p>", "") + 10.0
}

fn starts(lines: &[(f64, f64, String)]) -> Vec<f64> {
    lines.iter().map(|l| l.0).collect()
}

fn gaps(lines: &[(f64, f64, String)]) -> Vec<f64> {
    lines.windows(2).map(|w| w[1].1 - w[0].1).collect()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

const LONG: &str = "Several short words that wrap onto more than one line";

/// A `p`'s left and right margins move only that paragraph's lines: they start at its left
/// margin and wrap short of its right one; the next paragraph is set as the container says.
#[test]
fn a_paragraph_margin_moves_its_own_lines_only() {
    let body = format!(r#"<p style="margin-left:20pt;margin-right:100pt">{LONG}</p><p>Next</p>"#);
    let got = lines(&body, "");
    let (first, next) = got.split_at(got.len() - 1);
    assert!(first.len() >= 3, "wraps in the 80pt left between the margins: {got:?}");
    assert!(first.iter().all(|l| near(l.0, 20.0)), "{got:?}");
    let face = text::Face::of(&model::Font { typeface: "Arial".into(), size: 10.0, ..model::Font::default() });
    assert!(first.iter().all(|l| face.width(l.2.trim_end()) <= 80.0 + 1e-6), "{got:?}");
    assert!(near(next[0].0, 0.0) && next[0].2 == "Next", "{got:?}");
    // A margin the `p` leaves out takes the container's.
    let got = lines(r#"<p style="margin-right:4pt">A</p><p>B</p>"#, r#"marginLeft="7pt""#);
    assert_eq!(starts(&got), [7.0, 7.0]);
}

/// The `margin` shorthand sets the four sides in the order top, right, bottom, left, with fewer
/// values repeating as CSS repeats them; a side set after it wins.
#[test]
fn the_margin_shorthand_sets_each_side() {
    for (style, left) in [
        ("margin:15pt", 15.0),
        ("margin:4pt 12pt", 12.0),
        ("margin:4pt 6pt 8pt", 6.0),
        ("margin:0pt 0pt 0pt 9pt", 9.0),
        ("margin:0pt 0pt 0pt 9pt;margin-left:3pt", 3.0),
        ("margin-left:3pt;margin:0pt 0pt 0pt 9pt", 9.0),
    ] {
        let got = lines(&format!(r#"<p style="{style}">A</p>"#), "");
        assert!(near(got[0].0, left), "{style}: {got:?}");
    }
    // Top and bottom are the space above and below: 4pt above B, 8pt below it.
    let got = lines(r#"<p>A</p><p style="margin:4pt 6pt 8pt">B</p><p>C</p>"#, "");
    let g = gaps(&got);
    assert!(near(g[0], 14.0) && near(g[1], 18.0), "{g:?}");
}

/// A `p`'s `text-indent` moves its first line: in, or out as a hanging indent against its left
/// margin. A line after a `br` in the paragraph is not a first line.
#[test]
fn a_paragraph_text_indent_moves_its_first_line() {
    let got = lines(&format!(r#"<p style="text-indent:10pt">{LONG}</p>"#), "");
    assert!(got.len() >= 2 && near(got[0].0, 10.0) && got[1..].iter().all(|l| near(l.0, 0.0)), "{got:?}");
    let got = lines(&format!(r#"<p style="margin-left:30pt;text-indent:-18pt">{LONG}</p>"#), "");
    assert!(got.len() >= 2 && near(got[0].0, 12.0) && got[1..].iter().all(|l| near(l.0, 30.0)), "{got:?}");
    // In em, against the font size: 2em of 10pt.
    let got = lines(r#"<p style="text-indent:2em">A</p><p>B</p>"#, "");
    assert_eq!(starts(&got), [20.0, 0.0]);
    // A `br` goes on with the paragraph: its margin, no indent, no space between.
    let got = lines(r#"<p style="margin-left:5pt;text-indent:10pt;margin-top:6pt;margin-bottom:6pt">A<br/>B</p>"#, "");
    assert_eq!(starts(&got), [15.0, 5.0]);
    assert!(near(gaps(&got)[0], 10.0), "{got:?}");
    // An indent on an element around the `p` carries into it.
    let got = lines(r#"<span style="text-indent:8pt"><p>A</p></span>"#, "");
    assert_eq!(starts(&got), [8.0]);
}

/// The space above and below a `p` (`margin-top`, `margin-bottom`) goes between it and the
/// paragraphs around it, and the text's height takes it in.
#[test]
fn paragraph_space_above_and_below_goes_between_paragraphs() {
    let body = r#"<p>A</p><p style="margin-top:12pt;margin-bottom:6pt">B</p><p>C</p>"#;
    let got = lines(body, "");
    assert_eq!(got.iter().map(|l| l.2.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
    let g = gaps(&got);
    assert!(near(g[0], 22.0) && near(g[1], 16.0), "{g:?}");
    assert!(near(height(body, ""), 48.0), "{}", height(body, ""));
}

/// A `p`'s `line-height` sets the distance between its lines: a length, or a bare number times
/// the font size. The other paragraphs keep the container's.
#[test]
fn a_paragraph_line_height_spaces_its_own_lines() {
    for style in ["line-height:20pt", "line-height:2", "line-height:200%", "line-height:2em"] {
        let body = format!(r#"<p style="{style}">A<br/>B</p><p>C</p><p>D</p>"#);
        let g = gaps(&lines(&body, ""));
        // A baseline sits lower in a taller line, so only lines of one height are compared.
        assert!(near(g[0], 20.0) && near(g[2], 10.0), "{style}: {g:?}");
        assert!(near(height(&body, ""), 60.0), "{style}: {}", height(&body, ""));
    }
}

/// The container's space above and below goes around each of its paragraphs, where the text
/// is drawn as well as in the height it takes.
#[test]
fn container_space_goes_around_each_paragraph_as_measured() {
    let para = r#"spaceAbove="5pt" spaceBelow="3pt""#;
    let got = lines("<p>A</p><p>B</p>", para);
    assert!(near(gaps(&got)[0], 18.0), "{got:?}");
    assert!(near(height("<p>A</p><p>B</p>", para), 36.0), "{}", height("<p>A</p><p>B</p>", para));
}

/// Values that are not CSS lengths change nothing: a word, a bare number other than 0, a
/// line height not above 0, a shorthand with five values.
#[test]
fn unreadable_paragraph_values_are_ignored() {
    let body = r#"<p style="margin-left:wide;text-indent:5;line-height:-3;margin:1pt 2pt 3pt 4pt 5pt">A<br/>B</p><p>C</p>"#;
    let got = lines(body, "");
    assert_eq!(starts(&got), [0.0, 0.0, 0.0]);
    assert_eq!(gaps(&got), [10.0, 10.0]);
    // A huge value is held to the measurement limit rather than overflowing.
    let got = lines(r#"<p style="text-indent:1e308em">A</p>"#, "");
    assert!(got.iter().all(|l| l.0.is_finite()), "{got:?}");
}

/// The spans of a draw with no width holding the rich text `body`, set 1in into a 7.5in box in
/// Arial 10pt, laid out with `opts`, grouped into lines top to bottom as (left edge, text).
fn widthless(body: &str, para: &str, opts: LayoutOptions) -> Vec<(f64, String)> {
    let xdp = format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="box" w="7.5in" h="3in"><draw name="a" x="1in" y="0"><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml">{body}</body></exData></value><font typeface="Arial" size="10pt"/><para {para}/></draw></subform>
</subform>
</template></xdp:xdp>"##
    );
    let (tpl, _) = parse(&xdp).unwrap();
    let form = layout_with_options(&tpl, None, opts).unwrap();
    let mut out: Vec<(f64, f64, String)> = Vec::new();
    for item in &form.pages[0].items {
        let Item::Text(s) = item else { continue };
        match out.iter_mut().find(|(_, b, _)| (b - s.baseline).abs() < 0.005) {
            Some((x, _, t)) => {
                *x = x.min(s.x);
                t.push_str(&s.text);
            }
            None => out.push((s.x, s.baseline, s.text.clone())),
        }
    }
    out.sort_by(|a, b| a.1.total_cmp(&b.1));
    out.into_iter().map(|(x, _, t)| (x, t)).collect()
}

/// Within the 0.01pt of slack a box without a width is given, and rounding.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.05
}

/// A draw without a width is as wide as its paragraphs with their own margins, so a
/// right-aligned paragraph with a left margin stays on one line, starting past the margin.
#[test]
fn a_draw_without_a_width_takes_in_paragraph_margins() {
    let got = widthless(r#"<p style="margin-left:20pt">Total balance</p>"#, r#"hAlign="right""#, LayoutOptions::default());
    assert!(got.len() == 1 && close(got[0].0, 36.0 + 72.0 + 20.0), "one line, past the margin: {got:?}");
    // A margin in `%` is of the box the text sizes: a quarter of it leaves the text three
    // quarters, so the box is 4/3 of the text and the margin a third of it.
    let got = widthless(r#"<p style="margin-left:25%">Total balance</p>"#, r#"hAlign="right""#, LayoutOptions::default());
    assert!(got.len() == 1 && close(got[0].0, 36.0 + 72.0 + width("Total balance") / 3.0), "one line, past a % margin: {got:?}");
}

/// A line after a `br` keeps its paragraph's margin as resolved for the first line, in a box
/// without a width too: with a space's width as the `%` basis, a big first word sets the margin
/// and the longer line after the `br`, in small text, fits beside that margin.
#[test]
fn a_draw_without_a_width_measures_a_line_after_a_break_with_its_paragraphs_margin() {
    let body = r#"<p style="margin-left:1000%"><span style="font-size:30pt">A</span><br/><span style="font-size:8pt">a much longer line of small text</span></p>"#;
    let got = widthless(body, "", LayoutOptions::default().with_percent_basis(PercentBasis::SpaceWidth));
    assert_eq!(got.len(), 2, "the line after the break does not wrap: {got:?}");
    assert!(close(got[0].0, got[1].0), "both lines start at one margin: {got:?}");
}

/// The width `text` takes in the tests' Arial 10pt.
fn width(text: &str) -> f64 {
    text::Face::of(&model::Font { typeface: "Arial".into(), size: 10.0, ..model::Font::default() }).width(text)
}

/// A line after a `br` in a centred paragraph is centred too, across the whole box, with no
/// first-line indent; the first line is centred in the room its indent leaves.
#[test]
fn a_line_after_a_break_keeps_its_paragraph_centred() {
    let got = lines(r#"<p style="text-align:center;text-indent:10pt">Wide words<br/>B</p>"#, "");
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(near(got[0].0, 10.0 + (190.0 - width("Wide words")) / 2.0), "{got:?}");
    assert!(near(got[1].0, (200.0 - width("B")) / 2.0), "{got:?}");
}

/// A `text-align` on a `div` or `span` around a `p` carries into it; one on the `p` itself wins.
#[test]
fn text_align_carries_through_enclosing_elements() {
    let body = r#"<div style="text-align:right"><p>A</p><p style="text-align:left">L</p></div><span style="text-align:center"><p>B</p></span>"#;
    let got = lines(body, "");
    assert_eq!(got.iter().map(|l| l.2.as_str()).collect::<Vec<_>>(), ["A", "L", "B"]);
    assert!(near(got[0].0, 200.0 - width("A")), "{got:?}");
    assert!(near(got[1].0, 0.0), "{got:?}");
    assert!(near(got[2].0, (200.0 - width("B")) / 2.0), "{got:?}");
}

/// Indents, margins and line heights at the measurement limit, or far past it, lay out in
/// bounded time: every line lands at a finite place, a line of at least one character each, and
/// a box without a height stays finite too.
#[test]
fn huge_paragraph_values_lay_out_bounded() {
    let text = "Several words";
    for style in [
        "text-indent:100000pt;line-height:100000pt",
        "margin-left:100000pt;margin-right:100000pt",
        "text-indent:-100000pt;margin-left:100000pt",
        "line-height:1e308",
        "line-height:1e308em",
        "text-indent:1e308em",
    ] {
        let body = format!(r#"<p style="{style}">{text}</p><p>C</p>"#);
        let got = lines(&body, "");
        assert!(got.len() <= text.chars().count() + 1, "{style}: {got:?}");
        assert!(got.iter().all(|l| l.0.is_finite() && l.1.is_finite()), "{style}: {got:?}");
        let form = layout_xml(&xdp(&body, "", ""));
        assert!(form.is_ok(), "{style}");
        let ys =
            form.iter().flat_map(|f| &f.pages).flat_map(|p| &p.items).filter_map(|i| if let Item::Text(s) = i { Some(s.baseline) } else { None });
        assert!(ys.into_iter().all(f64::is_finite), "{style}");
    }
}

/// By default a margin or indent in `%` is of the box's width, as CSS reads it: in the 200pt
/// box, 25% is 50pt and 10% is 20pt, from the `margin` shorthand too.
#[test]
fn a_percent_margin_or_indent_is_of_the_box_width_by_default() {
    assert_eq!(LayoutOptions::default().percent_basis, PercentBasis::BoxWidth);
    let body = r#"<p style="margin-left:25%;text-indent:10%">A</p><p style="margin:0 0 0 25%">B</p>"#;
    let got = lines(body, "");
    assert!(got.len() == 2 && near(got[0].0, 70.0) && near(got[1].0, 50.0), "{got:?}");
    assert_eq!(lines_with(body, LayoutOptions::default().with_percent_basis(PercentBasis::BoxWidth)), got);
}

/// With the XFA reading a margin or indent in `%` is of a space's width: an Arial 10pt space is
/// 2.78pt, so 1000% is 27.8pt and 500% is 13.9pt.
#[test]
fn a_percent_margin_or_indent_can_be_of_a_space_width() {
    let body = r#"<p style="margin-left:1000%;text-indent:500%">A</p>"#;
    let got = lines_with(body, LayoutOptions::default().with_percent_basis(PercentBasis::SpaceWidth));
    assert!(got.len() == 1 && near(got[0].0, 41.7), "{got:?}");
}

/// A length in points after one in `%` wins, as a later declaration does: in one style, and from
/// a `p` inside a `div` whose indent is in `%`.
#[test]
fn a_later_length_wins_over_a_percent() {
    let got = lines(r#"<p style="margin-left:50%;margin-left:10pt;text-indent:50%;text-indent:2pt">A</p>"#, "");
    assert!(got.len() == 1 && near(got[0].0, 12.0), "{got:?}");
    let got = lines(r#"<div style="text-indent:50%"><p style="margin-left:10pt;text-indent:2pt">A</p></div>"#, "");
    assert!(got.len() == 1 && near(got[0].0, 12.0), "{got:?}");
}

/// Every paragraph hangs alike: how far a hanging indent reaches is set by the widest glyph of
/// all the text, so the lines after the first start at one place in a paragraph of small text
/// and in one of large text.
#[test]
fn every_paragraph_hangs_alike() {
    let narrow = ["iii"; 30].join(" ");
    let wide = ["W"; 12].join(" ");
    let got = lines(&format!(r#"<p>{narrow}</p><p><span style="font-size:30pt">{wide}</span></p>"#), r#"textIndent="-195pt""#);
    let hung: Vec<&(f64, f64, String)> = got.iter().filter(|l| l.0 > 1.0).collect();
    assert!(hung.iter().any(|l| l.2.contains('i')) && hung.iter().any(|l| l.2.contains('W')), "{got:?}");
    assert!(hung.iter().all(|l| near(l.0, hung[0].0)), "{got:?}");
}

/// A `br` is a line break: without a `p` around it, the line after it takes neither the
/// container's first-line indent nor its space between paragraphs.
#[test]
fn a_line_after_a_bare_break_goes_on_with_its_paragraph() {
    let para = r#"textIndent="12pt" spaceAbove="5pt" spaceBelow="5pt""#;
    let got = lines("A<br/>B", para);
    assert_eq!(got.iter().map(|l| l.2.as_str()).collect::<Vec<_>>(), ["A", "B"]);
    assert_eq!(starts(&got), [12.0, 0.0]);
    assert!(near(gaps(&got)[0], 10.0), "{got:?}");
    assert!(near(height("A<br/>B", para), 30.0), "{}", height("A<br/>B", para));
}

/// Text that starts with a `br` still starts a paragraph: its first line takes the first-line
/// indent and the space above. A `br` at the end adds nothing.
#[test]
fn a_leading_or_trailing_break_keeps_the_paragraph_space() {
    let para = r#"textIndent="12pt" spaceAbove="5pt" spaceBelow="7pt""#;
    let plain = lines("A", para);
    let led = lines("<br/>A", para);
    assert_eq!(starts(&led), starts(&plain));
    assert!(near(led[0].1, plain[0].1), "{led:?} {plain:?}");
    assert!(near(height("A<br/>", para), height("A", para)), "{} {}", height("A<br/>", para), height("A", para));
}

/// How far `MARK` sits below a draw of plain `text` with `para` attributes and no height.
fn plain_mark(text: &str, para: &str) -> f64 {
    let xdp = format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <draw name="plain" w="200pt"><value><text>{text}</text></value><font typeface="Arial" size="10pt"/><para lineHeight="10pt" {para}/></draw>
 <draw name="mark" w="200pt" h="20pt"><value><text>MARK</text></value><font typeface="Arial" size="10pt"/></draw>
</subform>
</template></xdp:xdp>"##
    );
    let form = layout_xml(&xdp).unwrap();
    form.pages[0].items.iter().find_map(|i| if let Item::Text(s) = i { (s.text == "MARK").then_some(s.baseline) } else { None }).expect("the mark")
}

/// An empty last paragraph of plain text (a text ending in a line break) draws no line but
/// still takes the container's space above and below, as every paragraph does.
#[test]
fn an_empty_last_paragraph_takes_its_space() {
    let para = r#"spaceAbove="5pt" spaceBelow="7pt""#;
    let grown = plain_mark("A&#10;", para) - plain_mark("A", para);
    assert!(near(grown, 12.0), "{grown}");
}

/// By default one paragraph's bottom margin and the next one's top margin collapse into the
/// larger, as CSS reads them, in the lines and in the height the text takes; the container's own
/// space around them still adds.
#[test]
fn adjacent_paragraph_margins_collapse_by_default() {
    assert_eq!(LayoutOptions::default().adjacent_margins, AdjacentMargins::Collapse);
    let body = r#"<p style="margin-bottom:12pt">A</p><p style="margin-top:6pt">B</p>"#;
    let got = lines(body, "");
    assert!(near(gaps(&got)[0], 22.0), "{got:?}");
    assert!(near(height(body, ""), 32.0), "{}", height(body, ""));
    let collapsed = lines_with(body, LayoutOptions::default().with_adjacent_margins(AdjacentMargins::Collapse));
    assert_eq!(collapsed, got);
}

/// With the other reading the two margins add, as the `para` element's space does.
#[test]
fn adjacent_paragraph_margins_can_add() {
    let body = r#"<p style="margin-bottom:12pt">A</p><p style="margin-top:6pt">B</p>"#;
    let got = lines_with(body, LayoutOptions::default().with_adjacent_margins(AdjacentMargins::Add));
    assert!(near(gaps(&got)[0], 28.0), "{got:?}");
}

/// By default a unitless `line-height` passes on as a number, as CSS reads it: inside an element
/// with a font size of its own it is that many times the inner size. A length, `em` or `%` passes
/// on as the length it came to.
#[test]
fn an_inherited_unitless_line_height_is_of_the_inner_font_size_by_default() {
    assert_eq!(LayoutOptions::default().unitless_line_height, UnitlessLineHeight::Multiple);
    let inner = |lh: &str| format!(r#"<div style="font-size:10pt;line-height:{lh}"><p style="font-size:20pt">A<br/>B</p></div>"#);
    let got = lines(&inner("2"), "");
    assert!(near(gaps(&got)[0], 40.0), "2 × 20pt: {got:?}");
    let multiple = lines_with(&inner("2"), LayoutOptions::default().with_unitless_line_height(UnitlessLineHeight::Multiple));
    assert_eq!(multiple, got);
    for lh in ["20pt", "2em", "200%"] {
        let got = lines(&inner(lh), "");
        assert!(near(gaps(&got)[0], 20.0), "{lh} is 20pt where it is set: {got:?}");
    }
    let redeclared = lines(r#"<div style="font-size:10pt;line-height:2"><p style="font-size:20pt;line-height:15pt">A<br/>B</p></div>"#, "");
    assert!(near(gaps(&redeclared)[0], 15.0), "the p's own line height wins: {redeclared:?}");
}

/// With the other reading an inherited unitless `line-height` is the length it came to where it
/// was set.
#[test]
fn an_inherited_unitless_line_height_can_be_a_length() {
    let body = r#"<div style="font-size:10pt;line-height:2"><p style="font-size:20pt">A<br/>B</p></div>"#;
    let got = lines_with(body, LayoutOptions::default().with_unitless_line_height(UnitlessLineHeight::Length));
    assert!(near(gaps(&got)[0], 20.0), "2 × 10pt: {got:?}");
}

/// A later `text-indent` or `line-height` that can't be read leaves the earlier one in force.
#[test]
fn an_unreadable_later_indent_or_line_height_keeps_the_earlier() {
    let got = lines(r#"<p style="text-indent:2pt;text-indent:abc;line-height:20pt;line-height:abc">A<br/>B</p>"#, "");
    assert_eq!(starts(&got), [2.0, 0.0]);
    assert!(near(gaps(&got)[0], 20.0), "{got:?}");
}

/// The lines of the rich draw laid out from `xml`, the template of [`xdp`] edited.
fn lines_xml(xml: &str) -> Vec<(f64, f64, String)> {
    lines_of(&layout_xml(xml).unwrap())
}

/// An `em` is of the text's font size: the draw's when the `p` sets none, its own `font-size`
/// when it does.
#[test]
fn an_em_is_of_the_texts_font_size() {
    let at_30 = |body: &str| lines_xml(&xdp(body, "", r#"h="5in""#).replacen(r#"size="10pt""#, r#"size="30pt""#, 1));
    let got = at_30(r#"<p style="margin-left:1em;line-height:1.5em">A<br/>B</p>"#);
    assert!(near(got[0].0, 30.0), "a 1em margin in 30pt text: {got:?}");
    assert!(near(gaps(&got)[0], 45.0), "a 1.5em line height in 30pt text: {got:?}");
    let own = at_30(r#"<p style="font-size:20pt;margin-left:1em">A</p>"#);
    assert!(near(own[0].0, 20.0), "a 1em margin in a p of 20pt: {own:?}");
    let inherited = at_30(r#"<div style="font-size:20pt"><p style="margin-left:1em">A</p></div>"#);
    assert!(near(inherited[0].0, 20.0), "a 1em margin in a p inside a div of 20pt: {inherited:?}");
}

/// Text with no `p` around it is set in the style of the elements it is in, its line after a
/// `br` too; the `body`'s own style counts.
#[test]
fn text_outside_a_paragraph_takes_the_style_it_is_in() {
    let left = lines("A<br/>B", "");
    for (before, after) in [
        ("", ""),
        (
            "
 ", "",
        ),
        (
            "<p>P</p>
",
            "",
        ),
    ] {
        let div = lines(&format!(r#"{before}<div style="text-align:right">A<br/>B</div>{after}"#), "");
        let div = &div[div.len().saturating_sub(2)..];
        assert_eq!(div.len(), 2, "{div:?}");
        assert!(div.iter().zip(&left).all(|(r, l)| r.0 > l.0 + 100.0), "both lines are set right after {before:?}: {div:?}");
    }
    let body = xdp("<p>A</p>", "", r#"h="5in""#).replacen(
        r#"<body xmlns="http://www.w3.org/1999/xhtml">"#,
        r#"<body xmlns="http://www.w3.org/1999/xhtml" style="text-align:right">"#,
        1,
    );
    let got = lines_xml(&body);
    assert!(got[0].0 > lines("<p>A</p>", "")[0].0 + 100.0, "the body's alignment reaches its p: {got:?}");
}

/// A line after a `br` goes on with its paragraph, so a `%` of a space's width is the one its
/// first line took, whatever font the later line starts in.
#[test]
fn a_line_after_a_break_keeps_its_paragraphs_percent_margin() {
    let body = r#"<p style="margin-left:1000%">A<br/><span style="font-size:20pt">B</span></p>"#;
    let got = lines_with(body, LayoutOptions::default().with_percent_basis(PercentBasis::SpaceWidth));
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(near(got[0].0, got[1].0), "both lines start at the margin: {got:?}");
}
