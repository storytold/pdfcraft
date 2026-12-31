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
    let [a, b, c] = ["fa", "fb", "fc"].map(|n| left_of(&form, 0, n).unwrap_or_else(|| panic!("{n} is on the page: {:?}", names(&form))));
    assert!(a < b && b < c, "each break starts the next column: {a} {b} {c}");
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

/// `startNew="1"` starts a new page even when the current one is still empty: a `breakAfter` then
/// a `startNew` break leave a blank page between (p. 362).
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
    let [a, b] = ["fa", "fb"].map(|n| left_of(&columns, 0, n).unwrap_or_else(|| panic!("{n} is on the page: {:?}", names(&columns))));
    assert!(a < b, "fb starts the next column: {a} {b}");
    let pages = layout_xml(&form(&body("pageArea"), "")).unwrap();
    assert_eq!(names(&pages), vec![vec!["fa".to_string()], vec!["fb".to_string()]]);
}

/// A form whose page areas are `Body` (one content area, at most `body_max` pages when given) and
/// `Other`, with content areas `o1` and `o2` side by side, each 3in wide from 1in down.
fn two_masters(body: &str, body_max: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet>
  <pageArea name="Body">{body_max}<contentArea name="main" x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
  <pageArea name="Other"><contentArea name="o1" x="0.5in" y="1in" w="3in" h="9in"/><contentArea name="o2" x="4.5in" y="1in" w="3in" h="9in"/><medium short="8.5in" long="11in"/></pageArea>
 </pageSet>
 {body}
</subform></template>
</xdp:xdp>"#
    )
}

/// The top edge of widget `name` on page `page`.
fn top_of(form: &Form, page: usize, name: &str) -> Option<f64> {
    form.pages.get(page)?.items.iter().find_map(|i| match i {
        Item::Widget(w) if w.name == name => Some(w.rect.y),
        _ => None,
    })
}

/// `startNew="1"` on a break to a named content area of another page area keeps the empty page
/// a `breakAfter` left, as a page-area break does, and starts one more; without it the empty
/// page is the new one.
#[test]
fn start_new_to_a_named_content_area_keeps_an_empty_page() {
    let body = |start_new: &str| {
        two_masters(
            &format!(
                r#"<subform name="a" layout="tb"><breakAfter targetType="pageArea"/>{}</subform><subform name="b" layout="tb"><breakBefore targetType="contentArea" target="o1" {start_new}/>{}</subform>"#,
                field("fa"),
                field("fb")
            ),
            "",
        )
    };
    let plain = layout_xml(&body("")).unwrap();
    assert_eq!(names(&plain), vec![vec!["fa".to_string()], vec!["fb".to_string()]]);
    let fresh = layout_xml(&body(r#"startNew="1""#)).unwrap();
    assert_eq!(names(&fresh), vec![vec!["fa".to_string()], vec![], vec!["fb".to_string()]]);
}

/// The first subform breaking to the second content area of another page area replaces the empty
/// first page, and the bordered subform round it opens there: its top margin is kept, and its
/// border is drawn on that page.
#[test]
fn a_first_break_to_another_page_areas_later_content_area_reopens_the_frames_there() {
    let xml = two_masters(
        &format!(
            r#"<subform name="w" layout="tb"><margin topInset="0.5in"/><border><fill><color value="200,0,0"/></fill></border><subform name="b" layout="tb"><breakBefore targetType="contentArea" target="o2"/>{}</subform></subform>"#,
            field("fb")
        ),
        "",
    );
    let form = layout_xml(&xml).unwrap();
    assert_eq!(names(&form), vec![vec!["fb".to_string()]]);
    let x = left_of(&form, 0, "fb").unwrap_or_else(|| panic!("fb is on the page"));
    assert!((x - 4.5 * 72.0).abs() < 0.01, "fb is in o2: {x}");
    let y = top_of(&form, 0, "fb").unwrap_or_else(|| panic!("fb is on the page"));
    assert!((y - 1.5 * 72.0).abs() < 0.01, "fb sits below the top margin of w: {y}");
    let filled = form.pages.first().is_some_and(|p| p.items.iter().any(|i| matches!(i, Item::Fill { .. })));
    assert!(filled, "w's border is drawn: {:?}", form.warnings);
}

/// A named content-area target is an explicit choice: the pages its subform overflows onto are of
/// that page area, not of the page area an enclosing subform's `overflow` names.
#[test]
fn a_named_content_area_break_is_kept_for_overflow_pages() {
    let fields: String = (0..120).map(|i| field(&format!("f{i}"))).collect();
    let xml = two_masters(
        &format!(
            r#"<subform name="w" layout="tb"><overflow target="Body"/><subform name="b" layout="tb"><breakBefore targetType="contentArea" target="o1"/>{fields}</subform></subform>"#
        ),
        "",
    );
    let form = layout_xml(&xml).unwrap();
    let areas: Vec<_> = form.pages.iter().map(|p| p.area.clone().unwrap_or_default()).collect();
    assert!(areas.len() > 1, "the fields overflow: {areas:?}");
    assert!(areas.iter().all(|a| a == "Other"), "{areas:?}");
}

/// A break that needs a new page of a page area whose `occur max` is used up does not make one:
/// it moves to the next page instead, and says so.
#[test]
fn a_content_area_break_does_not_exceed_its_page_areas_max() {
    let xml = two_masters(
        &format!(
            r#"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="contentArea" target="main" startNew="1"/>{}</subform>"#,
            field("fa"),
            field("fb")
        ),
        r#"<occur max="1"/>"#,
    );
    let form = layout_xml(&xml).unwrap();
    let areas: Vec<_> = form.pages.iter().map(|p| p.area.clone().unwrap_or_default()).collect();
    assert_eq!(areas, ["Body", "Other"], "{:?}", names(&form));
    assert!(form.warnings.iter().any(|w| w.contains("no page left")), "{:?}", form.warnings);
}

/// A first subform whose `startNew` break names the content area the flow begins in gets a new
/// instance of it, so the first `Body` page stays blank (p. 362).
#[test]
fn a_first_start_new_break_to_the_current_content_area_leaves_it_blank() {
    let xml = two_masters(
        &format!(r#"<subform name="b" layout="tb"><breakBefore targetType="contentArea" target="main" startNew="1"/>{}</subform>"#, field("fb")),
        "",
    );
    let first = layout_xml(&xml).unwrap();
    let areas: Vec<_> = first.pages.iter().map(|p| p.area.clone().unwrap_or_default()).collect();
    assert_eq!(names(&first), [vec![], vec!["fb".to_string()]], "{areas:?}");
    assert_eq!(areas, ["Body", "Body"]);
}

/// A first subform whose `startNew` break names the page area the flow begins in gets a new
/// instance of it, so the first `Body` page stays blank (p. 362); without `startNew` it stays.
#[test]
fn a_first_start_new_break_to_the_current_page_area_leaves_it_blank() {
    for (start_new, want) in [(r#" startNew="1""#, vec![vec![], vec!["fb".to_string()]]), ("", vec![vec!["fb".to_string()]])] {
        let sub = format!(r#"<subform name="b" layout="tb"><breakBefore targetType="pageArea" target="Body"{start_new}/>{}</subform>"#, field("fb"));
        let laid = layout_xml(&two_masters(&sub, "")).unwrap();
        let areas: Vec<_> = laid.pages.iter().map(|p| p.area.clone().unwrap_or_default()).collect();
        assert_eq!(names(&laid), want, "{start_new:?} {areas:?}");
        assert!(areas.iter().all(|a| a == "Body"), "{areas:?}");
    }
}

/// A first subform whose `startNew` break names a content area of another page area gets a new
/// page for it, leaving the first `Body` page blank (p. 362); without `startNew` page 1 switches.
#[test]
fn a_first_start_new_break_to_another_page_areas_content_area_leaves_page_one_blank() {
    let cases =
        [(r#" startNew="1""#, vec![vec![], vec!["fb".to_string()]], vec!["Body", "Other"]), ("", vec![vec!["fb".to_string()]], vec!["Other"])];
    for (start_new, want, want_areas) in cases {
        let sub = format!(r#"<subform name="b" layout="tb"><breakBefore targetType="contentArea" target="o1"{start_new}/>{}</subform>"#, field("fb"));
        let laid = layout_xml(&two_masters(&sub, "")).unwrap();
        let areas: Vec<_> = laid.pages.iter().map(|p| p.area.clone().unwrap_or_default()).collect();
        assert_eq!(names(&laid), want, "{start_new:?} {areas:?}");
        assert_eq!(areas, want_areas, "{start_new:?}");
    }
}

/// A first subform whose `startNew` break to a content area names none moves to the next
/// content area, leaving the first column empty (p. 362); without `startNew` it stays.
#[test]
fn a_first_unnamed_start_new_content_area_break_moves_to_the_next_column() {
    for (start_new, want) in [(r#" startNew="1""#, 3.0), ("", 0.5)] {
        let sub = format!(r#"<subform name="b" layout="tb"><breakBefore targetType="contentArea"{start_new}/>{}</subform>"#, field("fb"));
        let laid = layout_xml(&form(&sub, "")).unwrap();
        let x = left_of(&laid, 0, "fb").unwrap_or_else(|| panic!("fb is on the first page: {:?}", names(&laid)));
        assert!((x - want * 72.0).abs() < 0.01, "{start_new:?}: {x}");
    }
}

/// The root subform always starts a new page and content area, so its own `startNew` adds no
/// blank one, to a page area or to the content area it begins in (p. 362).
#[test]
fn a_root_start_new_adds_no_page() {
    let root = r#"<subform name="form" layout="tb">"#;
    for brk in [r#"targetType="pageArea""#, r#"targetType="contentArea" target="left""#] {
        let xml = form(&field("fa"), "").replace(root, &format!(r#"{root}<breakBefore {brk} startNew="1"/>"#));
        let laid = layout_xml(&xml).unwrap();
        assert_eq!(names(&laid), [vec!["fa".to_string()]], "{brk}");
    }
}

/// `#right` names the content area whose `id` is `right`, not an earlier one named `right`.
#[test]
fn an_id_target_matches_only_an_id() {
    let xml = format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet>
  <pageArea name="Body"><contentArea name="left" x="0.5in" y="0.5in" w="2in" h="10in"/><contentArea name="right" x="3in" y="0.5in" w="2in" h="10in"/><contentArea id="right" x="5.5in" y="0.5in" w="2in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
 </pageSet>
 <subform name="b" layout="tb"><breakBefore targetType="contentArea" target="#right"/>{}</subform>
</subform></template>
</xdp:xdp>"##,
        field("fb")
    );
    let form = layout_xml(&xml).unwrap();
    let x = left_of(&form, 0, "fb").unwrap_or_else(|| panic!("fb is on the first page: {:?}", names(&form)));
    assert!((x - 5.5 * 72.0).abs() < 0.01, "fb is in the area with id right: {x}");
}

/// A break's target and mode come from the same element: a first `breakBefore` to a page area
/// with no target, then one to the content area `#right`, is a page-area break with no target.
#[test]
fn a_break_target_is_read_from_the_element_its_mode_is() {
    let body = format!(
        r##"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="pageArea"/><breakBefore targetType="contentArea" target="#right"/>{}</subform>"##,
        field("fa"),
        field("fb")
    );
    let form = layout_xml(&form(&body, "")).unwrap();
    assert_eq!(names(&form), vec![vec!["fa".to_string()], vec!["fb".to_string()]]);
    let x = left_of(&form, 1, "fb").unwrap_or_else(|| panic!("fb is on the second page"));
    assert!((x - 0.5 * 72.0).abs() < 0.01, "fb starts the new page's first column: {x}");
    assert!(form.warnings.is_empty(), "{:?}", form.warnings);
}

#[test]
fn false_breaks_leave_the_next_condition_in_charge_of_the_target_and_mode() {
    let body = format!(
        r##"{}
        <subform layout="tb">
          <breakBefore targetType="pageArea" startNew="1"><script contentType="application/x-javascript">false;</script></breakBefore>
          <breakBefore targetType="contentArea" target="#right"><script>1</script></breakBefore>
          {}
          <breakAfter targetType="pageArea" startNew="1"><script contentType="application/x-formcalc">0</script></breakAfter>
        </subform>{}"##,
        field("before"),
        field("inside"),
        field("after")
    );
    let laid = layout_xml(&form(&body, "")).unwrap();
    assert_eq!(names(&laid), [vec!["before", "inside", "after"]]);
    assert!(left_of(&laid, 0, "inside").unwrap() > left_of(&laid, 0, "before").unwrap());
    let inside = left_of(&laid, 0, "inside").unwrap();
    assert!((inside - 5.5 * 72.0).abs() < 0.01, "inside is in the area with id right: {inside}");
    assert_eq!(left_of(&laid, 0, "after"), left_of(&laid, 0, "inside"));
    assert!(laid.warnings.is_empty(), "{:?}", laid.warnings);
}

#[test]
fn a_break_condition_cut_short_is_not_read_as_a_constant() {
    for tag in ["breakBefore", "breakAfter"] {
        let script = format!("false{};true", " ".repeat((1 << 20) + 1));
        let body = format!(
            r#"{}<subform layout="tb"><{tag} targetType="pageArea"><script contentType="application/x-javascript">{script}</script></{tag}>{}</subform>"#,
            field("first"),
            field("second")
        );
        let laid = layout_xml(&form(&body, "")).unwrap();
        assert_ne!(names(&laid), [vec!["first", "second"]], "{tag}: the break is kept");
        assert!(laid.warnings.iter().any(|w| w.contains("break condition")), "{tag}: {:?}", laid.warnings);
    }
}

#[test]
fn an_unreadable_break_condition_is_reported_and_keeps_the_existing_break() {
    let body = format!(
        r#"{}<subform layout="tb"><breakBefore targetType="pageArea">
        <script contentType="application/x-javascript">false || this.index &gt; 0</script>
        </breakBefore>{}</subform>"#,
        field("first"),
        field("second")
    );
    let laid = layout_xml(&form(&body, "")).unwrap();
    assert_eq!(names(&laid), [vec!["first"], vec!["second"]]);
    assert!(laid.warnings.iter().any(|w| w.contains("break condition")), "{:?}", laid.warnings);
}

/// Replacing the empty first page gives back the text its master's widgets held: two 600 KB
/// master tooltips, one replacing the other, stay within the 1 MiB test budget.
#[test]
fn replacing_an_empty_page_releases_its_master_widget_text() {
    let master = |name: &str| {
        format!(
            r#"<field name="{name}" x="0.1in" y="0.1in" w="1in" h="0.3in"><ui><textEdit/></ui><assist><toolTip>{}</toolTip></assist></field>"#,
            "tip ".repeat(150_000)
        )
    };
    let xml = form(&format!(r#"<subform name="b" layout="tb"><breakBefore targetType="pageArea" target="Other"/>{}</subform>"#, field("fb")), "")
        .replace(r#"<pageArea name="Body">"#, &format!(r#"<pageArea name="Body">{}"#, master("mb")))
        .replace(r#"<pageArea name="Other">"#, &format!(r#"<pageArea name="Other">{}"#, master("mo")));
    let form = layout_xml(&xml).unwrap_or_else(|e| panic!("only the replacement master's text is kept: {e:?}"));
    assert_eq!(form.pages.len(), 1, "{:?}", names(&form));
}
