//! `breakBefore` and `breakAfter`: per instance, to content areas and named content areas, and
//! `startNew` (XFA 3.3, "Break Conditions", pp. 269-270; "Break to Empty pageArea or
//! contentArea", pp. 361-362).

use super::*;

/// A letter page area `Body` with content areas `left`, `mid` and `right` side by side, each
/// 2in wide and 10in tall, and a second page area `Other`; `body` goes in the root subform and
/// `data` in the data root.
fn form(body: &str, data: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet>
  <pageArea name="Body"><contentArea name="left" x="0.5in" y="0.5in" w="2in" h="10in"/><contentArea name="mid" x="3in" y="0.5in" w="2in" h="10in"/><contentArea id="right" x="5.5in" y="0.5in" w="2in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
  <pageArea name="Other"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
 </pageSet>
 {body}
</subform></template>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form>{data}</form></xfa:data></xfa:datasets>
</xdp:xdp>"#
    )
}

/// A field `name`, 1in by 0.3in.
fn field(name: &str) -> String {
    format!(r#"<field name="{name}" w="1in" h="0.3in"><ui><textEdit/></ui></field>"#)
}

/// For each page, the names of its widgets in order.
fn names(form: &Form) -> Vec<Vec<String>> {
    form.pages.iter().map(|p| p.items.iter().filter_map(|i| if let Item::Widget(w) = i { Some(w.name.clone()) } else { None }).collect()).collect()
}

/// The left edge of widget `name` on page `page`.
fn left_of(form: &Form, page: usize, name: &str) -> Option<f64> {
    form.pages.get(page)?.items.iter().find_map(|i| match i {
        Item::Widget(w) if w.name == name => Some(w.rect.x),
        _ => None,
    })
}

/// Every instance of a repeating subform breaks on its own: one record a page, whether the record
/// flows (`tb`) or is positioned with a fixed size.
#[test]
fn every_instance_of_a_repeating_subform_breaks() {
    let data = "<record><customer>a</customer></record><record><customer>b</customer></record><record><customer>c</customer></record>";
    for (layout, size) in [(r#"layout="tb""#, ""), ("", r#"w="2in" h="1in""#)] {
        let body = format!(
            r#"<subform name="record" {layout} {size}><occur min="1" max="-1"/><breakBefore targetType="pageArea"/>{}</subform>"#,
            field("customer")
        );
        let form = layout_xml(&form(&body, data)).unwrap();
        let pages = names(&form);
        assert_eq!(pages.len(), 3, "{layout}{size}: one page a record: {pages:?}");
        assert!(pages.iter().all(|p| p.len() == 1), "{layout}{size}: {pages:?}");
    }
    // breakAfter likewise: the record after each one starts a page.
    let body =
        format!(r#"<subform name="record" layout="tb"><occur min="1" max="-1"/><breakAfter targetType="pageArea"/>{}</subform>"#, field("customer"));
    let form = layout_xml(&form(&body, data)).unwrap();
    let with_records: Vec<_> = names(&form).into_iter().filter(|p| !p.is_empty()).collect();
    assert_eq!(with_records.len(), 3, "{with_records:?}");
}

/// A first subform whose `startNew` break names the content area the flow begins in stays there:
/// nothing is placed yet, so there is nothing to start anew from (p. 362).
#[test]
fn a_first_start_new_break_to_the_current_content_area_stays_there() {
    let body =
        format!(r#"<subform name="b" layout="tb"><breakBefore targetType="contentArea" target="left" startNew="1"/>{}</subform>"#, field("fb"));
    let form = layout_xml(&form(&body, "")).unwrap();
    assert_eq!(names(&form), vec![vec!["fb".to_string()]]);
    assert_eq!(left_of(&form, 0, "fb"), Some(36.0));
}

/// A `contentArea` break moves to the next content area (the next column), not a new page.
#[test]
fn a_content_area_break_moves_to_the_next_column() {
    let body = format!(
        r#"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="contentArea"/>{}</subform><subform name="c" layout="tb"><break before="contentArea"/>{}</subform>"#,
        field("fa"),
        field("fb"),
        field("fc")
    );
    let form = layout_xml(&form(&body, "")).unwrap();
    assert_eq!(form.pages.len(), 1, "{:?}", names(&form));
    let (a, b, c) = (left_of(&form, 0, "fa"), left_of(&form, 0, "fb"), left_of(&form, 0, "fc"));
    assert!(a < b && b < c, "each break starts the next column: {a:?} {b:?} {c:?}");
}

/// A `contentArea` break with a target goes to that content area, by name or `#id`: later on the
/// page when it is there, else on a new page.
#[test]
fn a_content_area_break_goes_to_the_named_content_area() {
    let body = format!(
        r##"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="contentArea" target="#right"/>{}</subform><subform name="c" layout="tb"><breakBefore targetType="contentArea" target="mid"/>{}</subform>"##,
        field("fa"),
        field("fb"),
        field("fc")
    );
    let form = layout_xml(&form(&body, "")).unwrap();
    assert_eq!(names(&form), vec![vec!["fa".to_string(), "fb".to_string()], vec!["fc".to_string()]]);
    let right = left_of(&form, 0, "fb").unwrap_or(0.0);
    let mid = left_of(&form, 1, "fc").unwrap_or(0.0);
    assert!(right > 5.5 * 72.0 - 0.01, "fb is in the right column, skipping mid: {right}");
    assert!(mid > 3.0 * 72.0 - 0.01 && mid < 5.5 * 72.0, "mid is before right, so fc starts a page and goes to its mid column: {mid}");
}

/// Without `startNew`, a break to the page area the flow is already on keeps that page; with it,
/// the break starts a new one.
#[test]
fn a_break_to_the_current_page_area_needs_start_new_to_move() {
    let body = |start_new: &str| {
        format!(
            r#"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="pageArea" target="Body" {start_new}/>{}</subform>"#,
            field("fa"),
            field("fb")
        )
    };
    let stay = layout_xml(&form(&body(""), "")).unwrap();
    assert_eq!(stay.pages.len(), 1, "already on Body: {:?}", names(&stay));
    let moved = layout_xml(&form(&body(r#"startNew="1""#), "")).unwrap();
    assert_eq!(moved.pages.len(), 2, "startNew asks for a new Body page: {:?}", names(&moved));
}

/// `startNew="1"` starts a new page even when the current one is still empty, once the layout has
/// placed something: a `breakAfter` then a `startNew` break leave a blank page between (p. 362).
#[test]
fn start_new_moves_on_from_an_empty_page() {
    let body = |start_new: &str| {
        format!(
            r#"<subform name="a" layout="tb"><breakAfter targetType="pageArea"/>{}</subform><subform name="b" layout="tb"><breakBefore targetType="pageArea" {start_new}/>{}</subform>"#,
            field("fa"),
            field("fb")
        )
    };
    let plain = layout_xml(&form(&body(""), "")).unwrap();
    let fresh = layout_xml(&form(&body(r#"startNew="1""#), "")).unwrap();
    assert!(fresh.pages.len() > plain.pages.len(), "{:?} against {:?}", names(&fresh), names(&plain));
    assert!(names(&fresh).iter().any(Vec::is_empty), "a blank page before fb: {:?}", names(&fresh));
}

/// The legacy `<break after="…"/>` moves on after its subform, as `breakAfter` does: to the next
/// column for `contentArea`, to a new page for `pageArea`.
#[test]
fn a_legacy_break_after_moves_on_after_its_subform() {
    let body = |to: &str| {
        format!(
            r#"<subform name="a" layout="tb"><break after="{to}"/>{}</subform><subform name="b" layout="tb">{}</subform>"#,
            field("fa"),
            field("fb")
        )
    };
    let columns = layout_xml(&form(&body("contentArea"), "")).unwrap();
    assert_eq!(columns.pages.len(), 1, "{:?}", names(&columns));
    let (a, b) = (left_of(&columns, 0, "fa"), left_of(&columns, 0, "fb"));
    assert!(a < b, "fb starts the next column: {a:?} {b:?}");
    let pages = layout_xml(&form(&body("pageArea"), "")).unwrap();
    assert_eq!(names(&pages), vec![vec!["fa".to_string()], vec!["fb".to_string()]]);
}
