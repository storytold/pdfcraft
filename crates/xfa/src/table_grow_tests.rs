//! Table columns that fit their cells, cells spanning the rest of a row, right-to-left rows
//! (XFA 3.3, "Tables", pp. 327-331) and fields without a width that grow with their text
//! ("Growable Containers", pp. 275-277; "Text Layout with Growable Width", p. 278).

use super::*;
use crate::layout::Item;
use crate::model::Rect;

/// A one-page form whose flowed body (`layout="tb"`, 540pt wide) holds `body`.
fn form(body: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
 <subform name="body" layout="tb" w="540pt">{body}</subform>
</subform></template>
</xdp:xdp>"#
    )
}

/// A `w` wide, 20pt tall text field named `name`, holding `text`.
fn cell(name: &str, w: &str, text: &str) -> String {
    let w = if w.is_empty() { String::new() } else { format!(r#" w="{w}""#) };
    format!(r#"<field name="{name}"{w} h="20pt"><ui><textEdit/></ui><value><text>{text}</text></value></field>"#)
}

/// Each laid-out field's name and box.
fn boxes(xml: &str) -> Vec<(String, Rect)> {
    boxes_with(xml, TableOptions::default())
}

/// [`boxes`], laid out with `opts`.
fn boxes_with(xml: &str, opts: TableOptions) -> Vec<(String, Rect)> {
    let (tpl, _) = parse(xml).unwrap();
    let form = layout_with_table_options(&tpl, parse_datasets(xml).as_ref(), None, opts).unwrap();
    form.pages
        .iter()
        .flat_map(|p| p.items.iter())
        .filter_map(|it| if let Item::Widget(w) = it { Some((w.name.clone(), w.rect)) } else { None })
        .collect()
}

fn find(all: &[(String, Rect)], name: &str) -> Rect {
    all.iter().find(|(n, _)| n == name).map(|(_, r)| *r).unwrap_or_else(|| panic!("{name} not laid out: {all:?}"))
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01
}

#[test]
fn an_auto_width_column_takes_its_widest_cell() {
    // The middle column is `-1`; in the second table it is not listed at all.
    for widths in ["72pt -1 72pt", "72pt"] {
        let rows = [
            format!(r#"<subform layout="row">{}{}{}</subform>"#, cell("a1", "72pt", "1"), cell("b1", "100pt", "x"), cell("c1", "72pt", "1")),
            format!(r#"<subform layout="row">{}{}{}</subform>"#, cell("a2", "72pt", "2"), cell("b2", "40pt", "y"), cell("c2", "72pt", "2")),
        ];
        let all = boxes(&form(&format!(r#"<subform name="t" layout="table" columnWidths="{widths}">{}{}</subform>"#, rows[0], rows[1])));
        let (b1, b2, c1, a1) = (find(&all, "b1"), find(&all, "b2"), find(&all, "c1"), find(&all, "a1"));
        assert!(
            near(b1.w, 100.0) && near(b2.w, 100.0),
            "{widths}: the column is as wide as its widest cell, every row stretched to it: {b1:?} {b2:?}"
        );
        assert!(near(c1.x - a1.x, 172.0), "{widths}: the next column starts after it: {a1:?} {c1:?}");
    }
}

#[test]
fn a_table_without_column_widths_fits_every_column() {
    let row = format!(r#"<subform layout="row">{}{}</subform>"#, cell("a", "60pt", "1"), cell("b", "90pt", "2"));
    let all = boxes(&form(&format!(r#"<subform name="t" layout="table">{row}</subform>"#)));
    let (a, b) = (find(&all, "a"), find(&all, "b"));
    assert!(near(a.w, 60.0) && near(b.w, 90.0), "each column fits its cell, not an even share of the table: {a:?} {b:?}");
}

#[test]
fn a_rest_span_covers_the_row_and_hides_the_cells_after_it() {
    let head = format!(r#"<subform layout="row">{}{}{}</subform>"#, cell("h1", "72pt", "1"), cell("h2", "72pt", "2"), cell("h3", "72pt", "3"));
    let note = format!(
        r#"<subform layout="row">{}<field name="rest" colSpan="-1" w="10pt" h="20pt"><ui><textEdit/></ui></field>{}</subform>"#,
        cell("n1", "72pt", "1"),
        cell("hidden", "72pt", "x")
    );
    let all = boxes(&form(&format!(r#"<subform name="t" layout="table" columnWidths="72pt 72pt 72pt">{head}{note}</subform>"#)));
    let (rest, h2) = (find(&all, "rest"), find(&all, "h2"));
    assert!(near(rest.x, h2.x) && near(rest.w, 144.0), "the cell covers the last two columns: {rest:?}");
    assert!(all.iter().all(|(n, _)| n != "hidden"), "the cell after it is not shown: {all:?}");
}

#[test]
fn a_right_to_left_row_starts_in_the_rightmost_column() {
    let row = |layout: &str, p: &str| {
        format!(r#"<subform layout="{layout}">{}{}</subform>"#, cell(&format!("{p}1"), "72pt", "1"), cell(&format!("{p}2"), "144pt", "2"))
    };
    let all =
        boxes(&form(&format!(r#"<subform name="t" layout="table" columnWidths="72pt 144pt">{}{}</subform>"#, row("row", "l"), row("rl-row", "r"))));
    let (l1, r1, r2) = (find(&all, "l1"), find(&all, "r1"), find(&all, "r2"));
    assert!(near(r2.x, l1.x) && near(r1.x, r2.x + r2.w), "the first cell is rightmost, the second left of it: {r1:?} {r2:?}");
    assert!(r1.y > l1.y, "the right-to-left row is a row of the table, under the first: {l1:?} {r1:?}");
    // Both rows share the table's column edges and widths: 72 pt, then 144 pt.
    for (cols, what) in [("72pt 144pt", "listed"), ("-1 -1", "fitted")] {
        let fit = |layout: &str, p: &str, a: &str, b: &str| {
            format!(r#"<subform layout="{layout}">{}{}</subform>"#, cell(&format!("{p}1"), a, "1"), cell(&format!("{p}2"), b, "2"))
        };
        let rows = format!("{}{}", fit("row", "l", "72pt", "144pt"), fit("rl-row", "r", "144pt", "72pt"));
        let all = boxes(&form(&format!(r#"<subform name="t" layout="table" columnWidths="{cols}">{rows}</subform>"#)));
        let (l1, l2, r1, r2) = (find(&all, "l1"), find(&all, "l2"), find(&all, "r1"), find(&all, "r2"));
        assert!(near(l1.w, 72.0) && near(l2.w, 144.0), "{what}: {l1:?} {l2:?}");
        assert!(near(r2.x, l1.x) && near(r2.w, l1.w), "{what}: the last cell is in the first column: {l1:?} {r2:?}");
        assert!(near(r1.x, l2.x) && near(r1.w, l2.w), "{what}: the first cell is in the last column: {l2:?} {r1:?}");
    }
}

/// A table has at most 256 columns. A right-to-left row with more cells keeps those columns'
/// edges, its first cell in the last; a cell past them goes after them, over none of them.
#[test]
fn a_right_to_left_row_longer_than_the_table_keeps_its_columns() {
    let cells: Vec<String> = (0..=256).map(|n| cell(&format!("c{n}"), "2pt", "")).collect();
    let all = boxes(&table("", &[row("rl-row", &cells)]));
    let (first, last, past) = (find(&all, "c0"), find(&all, "c255"), find(&all, "c256"));
    assert!(near(first.x, last.x + 255.0 * 2.0), "the first cell is in the last column: {first:?} {last:?}");
    assert!(past.x >= first.x + first.w - 1e-6, "the cell past the columns goes after them: {first:?} {past:?}");
}

#[test]
fn a_short_right_to_left_row_starts_in_the_tables_rightmost_column() {
    let full = format!(r#"<subform layout="row">{}{}{}</subform>"#, cell("l1", "72pt", "1"), cell("l2", "72pt", "2"), cell("l3", "72pt", "3"));
    let short = format!(r#"<subform layout="rl-row">{}</subform>"#, cell("r1", "72pt", "1"));
    let all = boxes(&form(&format!(r#"<subform name="t" layout="table" columnWidths="72pt 72pt 72pt">{full}{short}</subform>"#)));
    let (l3, r1) = (find(&all, "l3"), find(&all, "r1"));
    assert!(near(r1.x, l3.x), "a one-cell right-to-left row puts its cell under the last column, not the first: {l3:?} {r1:?}");
}

#[test]
fn a_field_without_a_width_is_as_wide_as_its_text() {
    let line = |text: &str| {
        boxes(&form(&format!(r#"<subform name="line" layout="lr-tb" w="540pt">{}{}</subform>"#, cell("part", "", text), cell("next", "100pt", "n"))))
    };
    let short = line("A-12");
    let (part, next) = (find(&short, "part"), find(&short, "next"));
    assert!(part.w < 100.0, "a short value keeps the field short: {part:?}");
    assert!(near(next.y, part.y) && next.x >= part.x + part.w - 0.01, "the next field sits beside it: {part:?} {next:?}");
    let long = find(&line("A-12 with a longer part number"), "part");
    assert!(long.w > part.w, "a longer value widens it: {part:?} {long:?}");
}

#[test]
fn a_growing_field_stays_within_min_w_and_max_w() {
    let one = |attrs: &str, text: &str| {
        let value = if text.is_empty() { String::new() } else { format!("<value><text>{text}</text></value>") };
        find(&boxes(&form(&format!(r#"<field name="f" h="20pt" {attrs}><ui><textEdit/></ui>{value}</field>"#))), "f")
    };
    assert!(near(one(r#"minW="36pt" maxW="216pt""#, "").w, 36.0), "an empty field starts at its minW");
    assert!(near(one(r#"minW="36pt" maxW="72pt""#, "a part number far longer than seventy-two points").w, 72.0), "a long value stops at maxW");
}

#[test]
fn typing_into_a_field_without_a_width_lays_the_form_out_again() {
    let (tpl, _) = parse(&form(&format!("{}{}", cell("grows", "", "x"), cell("fixed", "100pt", "x")))).unwrap();
    assert!(script::field_grows_with_text(&tpl, "form[0].body[0].grows[0]"));
    assert!(!script::field_grows_with_text(&tpl, "form[0].body[0].fixed[0]"));
}

/// A table of `columnWidths="{widths}"` (no attribute when empty) whose rows are `rows`.
fn table(widths: &str, rows: &[String]) -> String {
    let widths = if widths.is_empty() { String::new() } else { format!(r#" columnWidths="{widths}""#) };
    form(&format!(r#"<subform name="t" layout="table"{widths}>{}</subform>"#, rows.concat()))
}

fn row(layout: &str, cells: &[String]) -> String {
    format!(r#"<subform layout="{layout}">{}</subform>"#, cells.concat())
}

#[test]
fn an_empty_field_without_a_width_does_not_fill_its_column_or_line() {
    let empty = |name: &str, attrs: &str| format!(r#"<field name="{name}" h="20pt" {attrs}><ui><textEdit/></ui></field>"#);
    let min_w = TableOptions::default().with_empty_field_width(EmptyFieldWidth::MinW);
    for cols in ["72pt -1 72pt", "72pt"] {
        let three =
            |attrs: &str, opt| boxes_with(&table(cols, &[row("row", &[cell("a", "72pt", "1"), empty("e", attrs), cell("c", "72pt", "3")])]), opt);
        let all = three("", TableOptions::default());
        let (a, e, c) = (find(&all, "a"), find(&all, "e"), find(&all, "c"));
        assert!(e.w >= 1.0 && e.w < 20.0, "{cols}: an empty field keeps room for its widget, not the table: {e:?}");
        assert!(near(c.x, a.x + 72.0 + e.w), "{cols}: its column is as wide as it: {a:?} {e:?} {c:?}");
        let all = three("", min_w);
        let (a, c) = (find(&all, "a"), find(&all, "c"));
        assert!(near(c.x, a.x + 72.0), "{cols}: MinW without a minW gives the column no width: {a:?} {c:?}");
        for opt in [TableOptions::default(), min_w] {
            assert!(near(find(&three(r#"minW="36pt""#, opt), "e").w, 36.0), "{opt:?} {cols}: a minW holds it open");
        }
    }
    let line = boxes(&form(&format!(r#"<subform name="line" layout="lr-tb" w="540pt">{}{}</subform>"#, empty("e", ""), cell("next", "100pt", "n"))));
    let (e, next) = (find(&line, "e"), find(&line, "next"));
    assert!(near(next.y, e.y) && e.w < 20.0, "in a flowed line the next field sits beside it: {e:?} {next:?}");
}

#[test]
fn the_layout_reference_reading_lays_row_cells_right_to_left_too() {
    let cells = |p: &str| [cell(&format!("{p}1"), "72pt", "1"), cell(&format!("{p}2"), "144pt", "2")];
    let xml = table("72pt 144pt", &[row("row", &cells("l")), row("rl-row", &cells("r"))]);
    let opt = TableOptions::default().with_row_direction(RowDirection::LayoutReference);
    for (o, rtl_row) in [(TableOptions::default(), false), (opt, true)] {
        let all = boxes_with(&xml, o);
        let (l1, l2, r1, r2) = (find(&all, "l1"), find(&all, "l2"), find(&all, "r1"), find(&all, "r2"));
        assert!(near(r1.x, r2.x + r2.w), "{o:?}: rl-row is right to left: {r1:?} {r2:?}");
        assert_eq!(near(l1.x, l2.x + l2.w), rtl_row, "{o:?}: row's direction: {l1:?} {l2:?}");
        assert_eq!(near(l1.x, r1.x), rtl_row, "{o:?}: the rows' first cells share a column only when both run the same way: {l1:?} {r1:?}");
    }
}

#[test]
fn a_spanning_cell_widens_its_columns_only_when_asked() {
    let wide = r#"<field name="wide" colSpan="2" w="200pt" h="20pt"><ui><textEdit/></ui></field>"#.to_string();
    let xml = table("-1 -1", &[row("row", &[cell("a", "40pt", "1"), cell("b", "40pt", "2")]), row("row", &[wide])]);
    let all = boxes(&xml);
    let (a, w) = (find(&all, "a"), find(&all, "wide"));
    assert!(near(a.w, 40.0) && near(w.w, 80.0), "by default a spanning cell takes the columns it covers: {a:?} {w:?}");
    let all = boxes_with(&xml, TableOptions::default().with_spanning_cells(SpanningCells::Widen));
    let (a, b, w) = (find(&all, "a"), find(&all, "b"), find(&all, "wide"));
    assert!(near(a.w, 100.0) && near(b.w, 100.0) && near(w.w, 200.0), "Widen shares what it lacks evenly: {a:?} {b:?} {w:?}");
}

#[test]
fn hostile_spans_and_widths_lay_out_within_bounds() {
    let span = |name: &str, v: &str| format!(r#"<field name="{name}" colSpan="{v}" w="10pt" h="20pt"><ui><textEdit/></ui></field>"#);
    let many = vec!["5pt"; 300].join(" ");
    for (cols, rows) in [
        ("-5pt abc -1 72pt", vec![row("row", &[span("huge", "999999999999"), span("zero", "0")])]),
        (many.as_str(), vec![row("row", &[span("a", "1")])]),
        (
            "72pt 72pt",
            vec![row("row", &[span("z", "0"), span("n", "-3"), span("u", "two")]), row("row", &[cell("p", "72pt", "1"), cell("q", "72pt", "2")])],
        ),
    ] {
        let all = boxes(&table(cols, &rows));
        assert!(!all.is_empty(), "{cols}: laid out");
        for (n, r) in &all {
            assert!(r.x.is_finite() && r.w.is_finite() && r.w >= 0.0 && r.x + r.w <= 576.01, "{cols}: {n} stays on the page: {r:?}");
        }
    }
    let all = boxes(&table(
        "72pt 72pt",
        &[row("row", &[span("z", "0"), span("n", "-3"), span("u", "two")]), row("row", &[cell("p", "72pt", "1"), cell("q", "72pt", "2")])],
    ));
    let (z, n, p, q) = (find(&all, "z"), find(&all, "n"), find(&all, "p"), find(&all, "q"));
    assert!(near(z.w, 72.0) && near(z.x, p.x) && near(n.x, q.x), "an unusable colSpan covers one column: {z:?} {n:?} {p:?} {q:?}");
}

#[test]
fn a_later_instance_of_a_repeating_row_widens_its_column() {
    let long = "A-12 with a far longer part number";
    let item = format!(r#"<subform name="item" layout="row"><occur max="-1"/>{}{}</subform>"#, cell("part", "", ""), cell("next", "100pt", "n"));
    let widths = ["-1 100pt", ""];
    for w in widths {
        let tpl = table(w, std::slice::from_ref(&item));
        let data = format!(
            r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><body><t><item><part>A</part></item><item><part>{long}</part></item></t></body></form></xfa:data></xfa:datasets>
</xdp:xdp>"#
        );
        let xml = tpl.replace("</xdp:xdp>", &data);
        let all = boxes(&xml);
        let parts: Vec<Rect> = all.iter().filter(|(n, _)| n.starts_with("part")).map(|(_, r)| *r).collect();
        let nexts: Vec<Rect> = all.iter().filter(|(n, _)| n.starts_with("next")).map(|(_, r)| *r).collect();
        let alone = find(&boxes(&form(&cell("part", "", long))), "part");
        assert_eq!((parts.len(), nexts.len()), (2, 2), "{w:?}: both instances laid out: {all:?}");
        for (p, n) in parts.iter().zip(&nexts) {
            assert!(p.w >= alone.w - 0.01, "{w:?}: the column fits the second instance's value: {p:?} vs {alone:?}");
            assert!(n.x >= p.x + alone.w - 0.01, "{w:?}: the next column starts past it: {p:?} {n:?}");
        }
    }
}

#[test]
fn a_later_instance_of_a_repeating_row_widens_the_columns_its_spanning_cell_covers() {
    let long = "A-12 with a far longer part number";
    let wide = r#"<field name="wide" colSpan="2" h="20pt"><ui><textEdit/></ui></field>"#;
    let item = format!(r#"<subform name="item" layout="row"><occur max="-1"/>{wide}</subform>"#);
    let tpl = table("-1 -1", &[row("row", &[cell("a", "40pt", "1"), cell("b", "40pt", "2")]), item]);
    let data = format!(
        r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><body><t><item><wide>A</wide></item><item><wide>{long}</wide></item></t></body></form></xfa:data></xfa:datasets>
</xdp:xdp>"#
    );
    let all = boxes_with(&tpl.replace("</xdp:xdp>", &data), TableOptions::default().with_spanning_cells(SpanningCells::Widen));
    let alone = find(&boxes(&form(&cell("wide", "", long))), "wide");
    let (a, b) = (find(&all, "a"), find(&all, "b"));
    assert!(a.w + b.w >= alone.w - 0.01, "the columns fit the second instance's value: {a:?} {b:?} vs {alone:?}");
}

#[test]
fn a_caption_beside_a_field_without_a_width_keeps_the_room_it_was_fitted_with() {
    let caption = r#"<caption placement="left"><value><text>Account holder's full name</text></value></caption>"#;
    let field = |w: &str| format!(r#"<field name="f"{w} h="20pt"><ui><textEdit/></ui>{caption}<value><text>x</text></value></field>"#);
    let fixed = find(&boxes(&form(&field(r#" w="400pt""#))), "f");
    let grown = find(&boxes(&form(&field(""))), "f");
    assert!(grown.w < fixed.w, "the field is fitted, not given the whole line: {grown:?}");
    assert!(near(grown.x, fixed.x), "its caption keeps all the room it takes in a wide field: {grown:?} vs {fixed:?}");
}

#[test]
fn a_table_of_two_long_text_cells_stays_inside_the_content_area() {
    let long = "a value far longer than the content area is wide, so that its column, fitted to it, would be \
                as wide as the whole table and push the next column off the page";
    let text = |name: &str| format!(r#"<field name="{name}"><ui><textEdit multiLine="1"/></ui><value><text>{long}</text></value></field>"#);
    let alone = find(&boxes(&table("", &[row("row", &[text("a")])])), "a");
    let all = boxes(&table("", &[row("row", &[text("a"), text("b")])]));
    let (a, b) = (find(&all, "a"), find(&all, "b"));
    assert!(b.x + b.w <= 36.0 + 540.0 + 0.01, "the second column ends inside the content area: {a:?} {b:?}");
    assert!(near(a.w, b.w), "the columns share the room in proportion to their fitted widths: {a:?} {b:?}");
    assert!(a.h > alone.h, "the text wraps to the narrower column: {a:?} vs {alone:?}");
}

#[test]
fn a_caption_above_a_field_without_a_width_widens_it() {
    let caption = r#"<caption placement="top"><value><text>Name of the account holder as it appears on the statement</text></value></caption>"#;
    let bare = find(&boxes(&form(&cell("f", "", "x"))), "f");
    let captioned =
        find(&boxes(&form(&format!(r#"<field name="f" h="30pt"><ui><textEdit/></ui>{caption}<value><text>x</text></value></field>"#))), "f");
    assert!(captioned.w > bare.w + 100.0, "the field is as wide as its caption above, not its short value: {captioned:?} vs {bare:?}");
}

/// Each laid-out field's name and box, and the layout's warnings.
fn laid_out(xml: &str) -> (Vec<(String, Rect)>, Vec<String>) {
    let (tpl, _) = parse(xml).unwrap();
    let form = layout_with_table_options(&tpl, parse_datasets(xml).as_ref(), None, TableOptions::default()).unwrap();
    let all =
        form.pages.iter().flat_map(|p| p.items.iter()).filter_map(|it| if let Item::Widget(w) = it { Some((w.name.clone(), w.rect)) } else { None });
    (all.collect(), form.warnings)
}

#[test]
fn a_short_column_keeps_its_width_beside_long_ones() {
    let long = "a description long enough to need far more than a quarter of the table on its own line";
    let alone = find(&boxes(&table("", &[row("row", &[cell("a", "", "Invoice")])])), "a");
    let all = boxes(&table("", &[row("row", &[cell("a", "", "Invoice"), cell("b", "", long), cell("c", "", long), cell("d", "", long)])]));
    let (a, d) = (find(&all, "a"), find(&all, "d"));
    assert!(near(a.w, alone.w), "the short column fits its text, only the long ones narrow: {a:?} vs {alone:?}");
    assert!(d.x + d.w <= 36.0 + 540.0 + 0.01, "the table stays inside the content area: {d:?}");
}

#[test]
fn cells_that_do_not_size_themselves_leave_a_fitted_column_its_width() {
    let empty = r#"<draw name="blank"/>"#.to_string();
    let list = r#"<field name="pick" h="20pt"><ui><choiceList/></ui><items><text>One</text></items></field>"#.to_string();
    let all = boxes(&table("", &[row("row", &[cell("a", "100pt", "1"), empty, cell("c", "100pt", "3")])]));
    let (a, c) = (find(&all, "a"), find(&all, "c"));
    assert!(near(a.w, 100.0) && near(c.x, a.x + 100.0), "an empty cell takes no width: {a:?} {c:?}");
    let all = boxes(&table("", &[row("row", &[cell("a", "100pt", "1"), list])]));
    let (a, pick) = (find(&all, "a"), find(&all, "pick"));
    assert!(near(a.w, 100.0), "a choice list without a width doesn't squeeze its neighbour: {a:?} {pick:?}");
    assert!(pick.w >= 1.0 && pick.w < 440.0, "it gets a share of the table, not all of what is left: {pick:?}");
}

#[test]
fn a_field_in_columns_only_spanning_cells_cover_is_laid_out() {
    let span = r#"<field name="s" colSpan="2" w="100pt" h="20pt"><ui><textEdit/></ui></field>"#.to_string();
    for (widths, cells) in [("", vec![span.clone()]), ("100pt", vec![cell("a", "", "1"), span])] {
        let all = boxes(&table(widths, &[row("row", &cells)]));
        assert!(find(&all, "s").w >= 1.0, "{widths:?}: the spanning field gets room: {all:?}");
    }
}

#[test]
fn a_content_sized_table_counts_its_rows_margins_and_subform_sets() {
    let in_line = |table: &str| boxes(&form(&format!(r#"<subform name="line" layout="lr-tb" w="540pt">{table}</subform>"#)));
    let margin = r#"<margin leftInset="10pt" rightInset="10pt"/>"#;
    let all = in_line(&format!(r#"<subform name="t" layout="table"><subform layout="row">{margin}{}</subform></subform>"#, cell("a", "100pt", "1")));
    assert!(near(find(&all, "a").w, 100.0), "the row's margins are added to the table, not taken from its column: {all:?}");
    let all = in_line(&format!(r#"<subform name="t" layout="table"><subformSet>{}</subformSet></subform>"#, row("row", &[cell("a", "100pt", "1")])));
    assert!(find(&all, "a").w >= 1.0, "rows in a subformSet still give the table a width: {all:?}");
}

#[test]
fn a_grown_field_has_room_for_its_widget_border() {
    let field = |border: &str| {
        let ui = format!(r#"<ui><textEdit>{border}</textEdit></ui>"#);
        find(&boxes(&form(&format!(r#"<field name="f" h="20pt">{ui}<value><text>A-12 part</text></value></field>"#))), "f")
    };
    let (plain, bordered) = (field(""), field(r#"<border><edge thickness="3pt"/></border>"#));
    assert!(bordered.w >= plain.w + 5.9, "the text sits inside the border on each side: {plain:?} {bordered:?}");
}

#[test]
fn a_date_field_is_as_wide_as_its_displayed_date() {
    let field = |format: &str| {
        let xml = format!(r#"<field name="d" h="20pt"><ui><dateTimeEdit/></ui>{format}<value><date>2026-12-12</date></value></field>"#);
        find(&boxes(&form(&xml)), "d")
    };
    let (raw, shown) = (field(""), field("<format><picture>date{MMMM D, YYYY}</picture></format>"));
    assert!(shown.w > raw.w + 10.0, "the month's name is measured, not the ISO date: {raw:?} {shown:?}");
}

#[test]
fn spans_past_the_listed_columns_neither_hide_cells_nor_pass_silently() {
    let wide = r#"<field name="w" colSpan="3" h="20pt"><ui><textEdit/></ui></field>"#.to_string();
    let all = boxes(&table("100pt 100pt 100pt", &[row("rl-row", &[cell("a", "", "1"), cell("b", "", "2"), wide])]));
    let (a, b) = (find(&all, "a"), find(&all, "b"));
    assert!(near(a.w, 100.0) && near(b.w, 100.0), "the row's first cells keep the listed columns: {a:?} {b:?}");
    let (all, warnings) = laid_out(&table("270pt 270pt", &[row("row", &[cell("a", "", "1"), cell("b", "", "2"), cell("c", "", "3")])]));
    assert!(all.iter().all(|(n, _)| n != "c") && warnings.iter().any(|w| w.contains("no width")), "a cell with no room is reported: {warnings:?}");
}
