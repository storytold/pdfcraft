//! Overflow leaders and trailers, bookends, and break leaders and trailers (XFA 3.3, "Adding
//! Leaders and Trailers", pp. 318-327; "Break Leaders and Trailers", pp. 363-365).

use super::*;

/// A letter page with one content area 10in (720pt) tall; `body` in the root subform, after a
/// `<proto>` holding `proto`.
fn form(proto: &str, body: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="f" layout="tb">
 <pageSet><pageArea name="P"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <proto>{proto}</proto>
 {body}
</subform></template>
</xdp:xdp>"#
    )
}

/// A subform `id` holding one field `id`, `h` points tall: a leader or trailer, used `max` times
/// when given.
fn part(id: &str, h: u32, max: Option<u32>) -> String {
    let occur = max.map(|m| format!(r#"<occur max="{m}"/>"#)).unwrap_or_default();
    format!(
        r#"<subform id="{id}" name="{id}" w="10pt" h="{h}pt">{occur}<field name="{id}" w="10pt" h="{h}pt"><ui><textEdit/></ui></field></subform>"#
    )
}

/// A flowed subform `name` of `n` fields 300pt tall, two to a page, `extra` its first child.
fn tall(name: &str, n: usize, extra: &str) -> String {
    let fields: String = (1..=n).map(|i| format!(r#"<field name="{name}{i}" w="10pt" h="300pt"><ui><textEdit/></ui></field>"#)).collect();
    format!(r#"<subform name="{name}" layout="tb">{extra}{fields}</subform>"#)
}

/// For each page, the names of its widgets in order, without the suffix that keeps a repeated
/// leader's field name unique.
fn names(form: &Form) -> Vec<Vec<String>> {
    form.pages
        .iter()
        .map(|p| p.items.iter().filter_map(|i| if let Item::Widget(w) = i { w.name.split('_').next().map(str::to_string) } else { None }).collect())
        .collect()
}

/// The indexes of the pages with a widget `name`.
fn pages_with(form: &Form, name: &str) -> Vec<usize> {
    names(form).iter().enumerate().filter(|(_, p)| p.iter().any(|n| n == name)).map(|(i, _)| i).collect()
}

fn lay(proto: &str, body: &str, options: LayoutOptions) -> Form {
    let (tpl, mut warnings) = parse(&form(proto, body)).unwrap();
    let mut out = layout_with_options(&tpl, None, options).unwrap();
    warnings.append(&mut out.warnings);
    out.warnings = warnings;
    out
}

fn lay_default(proto: &str, body: &str) -> Form {
    lay(proto, body, LayoutOptions::default())
}

/// The trailer closes the part being left and the leader opens the next, until each has been
/// used as often as its `occur` allows; one with no `occur` takes the option's reading.
#[test]
fn overflow_leaders_and_trailers_repeat_until_their_occurrences_run_out() {
    let proto = format!("{}{}", part("L", 20, Some(2)), part("T", 30, Some(1)));
    let f = lay_default(&proto, &tall("d", 8, r##"<overflow leader="#L" trailer="#T"/>"##));
    assert_eq!(names(&f), [vec!["d1", "d2", "T"], vec!["L", "d3", "d4"], vec!["L", "d5", "d6"], vec!["d7", "d8"]]);
    assert!(f.warnings.is_empty(), "{:?}", f.warnings);
    let unlimited = lay_default(&part("L", 20, None), &tall("d", 8, r##"<overflow leader="#L"/>"##));
    assert_eq!(pages_with(&unlimited, "L"), [1, 2, 3]);
    let once = LayoutOptions::default().with_leader_without_occur(LeaderWithoutOccur::Once);
    let once = lay(&part("L", 20, None), &tall("d", 8, r##"<overflow leader="#L"/>"##), once);
    assert_eq!(pages_with(&once, "L"), [1]);
}

/// Room is kept at the foot of the area for the trailer, so content that would just fit
/// without it moves on.
#[test]
fn the_room_kept_for_a_trailer_can_force_a_split() {
    let body = r##"<subform name="d" layout="tb"><overflow trailer="#T"/><field name="d1" w="10pt" h="300pt"/><field name="d2" w="10pt" h="300pt"/><field name="d3" w="10pt" h="100pt"/></subform>"##;
    let f = lay_default(&part("T", 30, None), body);
    assert_eq!(names(&f), [vec!["d1", "d2", "T"], vec!["d3"]]);
    let without = lay_default(&part("T", 30, None), &body.replace(r##"<overflow trailer="#T"/>"##, ""));
    assert_eq!(names(&without), [vec!["d1", "d2", "d3"]], "the same content fits with no trailer");
}

/// A list of targets is used in order, each until spent; one that names nothing is skipped with
/// a warning.
#[test]
fn a_trailer_list_spends_each_target_and_skips_a_bad_one() {
    let proto = format!("{}{}", part("X", 30, Some(1)), part("Y", 30, Some(1)));
    let f = lay_default(&proto, &tall("d", 8, r##"<overflow trailer="#X #nope #Y #X"/>"##));
    assert_eq!(pages_with(&f, "X"), [0]);
    assert_eq!(pages_with(&f, "Y"), [1]);
    assert!(f.warnings.iter().any(|w| w.contains("#nope")), "{:?}", f.warnings);
}

/// A subform asserting no leader uses its container's, sharing the container's count; one
/// asserting the same leader counts afresh; `leader=""` blocks inheritance; and a spent leader
/// of its own falls back to the container's. A subform moved on whole, before any of it is
/// placed, is not split.
#[test]
fn leaders_are_inherited_blocked_and_fall_back_upward() {
    let proto = format!("{}{}", part("L", 20, Some(2)), part("M", 20, Some(1)));
    let root = r##"<overflow leader="#L"/>"##;
    let own = lay_default(&proto, &format!("{root}{}{}", tall("d", 8, ""), tall("e", 4, root)));
    assert_eq!(pages_with(&own, "L"), [1, 2, 5]);
    let shared = lay_default(&proto, &format!("{root}{}{}", tall("d", 4, ""), tall("e", 8, "")));
    assert_eq!(pages_with(&shared, "L"), [1, 2], "moving e on whole splits the root");
    let not_split = LayoutOptions::default().with_moved_whole(MovedWhole::NotSplit);
    let shared = lay(&proto, &format!("{root}{}{}", tall("d", 4, ""), tall("e", 8, "")), not_split);
    assert_eq!(pages_with(&shared, "L"), [1, 3], "one count for both; e moved on whole splits nothing");
    let blocked = lay_default(&proto, &format!("{root}{}", tall("d", 8, r#"<overflow leader=""/>"#)));
    assert!(pages_with(&blocked, "L").is_empty());
    let m = r##"<overflow leader="#M"/>"##;
    let fallback = lay_default(&proto, &format!("{m}{}", tall("d", 8, m)));
    assert_eq!(pages_with(&fallback, "M"), [1, 2], "its own use, then the container's");
}

const BOOKEND: &str = r##"<bookend leader="#BL" trailer="#BT"/>"##;

/// A subform's bookend leader opens it and its bookend trailer closes it, once each however many
/// parts it splits into, and they combine with its overflow leader and trailer.
#[test]
fn bookends_open_and_close_a_split_subform_once() {
    let bookends = format!("{}{}", part("BL", 20, None), part("BT", 30, None));
    let f = lay_default(&bookends, &tall("d", 4, BOOKEND));
    assert_eq!(names(&f), [vec!["BL", "d1", "d2"], vec!["d3", "d4", "BT"]]);
    let proto = format!("{bookends}{}{}", part("L", 20, None), part("T", 30, None));
    let both = lay_default(&proto, &tall("d", 4, &format!(r##"{BOOKEND}<overflow leader="#L" trailer="#T"/>"##)));
    assert_eq!(names(&both), [vec!["BL", "d1", "d2", "T"], vec!["L", "d3", "d4", "BT"]]);
}

/// A bookend naming nothing, or laid out inside itself, is left out with a warning.
#[test]
fn a_bad_or_cyclic_bookend_is_left_out_with_a_warning() {
    let proto = r##"<subform id="C" name="C" layout="tb" w="10pt"><bookend leader="#C"/><field name="c" w="10pt" h="10pt"/></subform>"##;
    let f = lay_default(proto, r##"<subform name="s" layout="tb"><bookend leader="#C" trailer="#nope"/></subform>"##);
    assert_eq!(names(&f), [vec!["c"]]);
    assert!(f.warnings.iter().any(|w| w.contains("#nope")), "{:?}", f.warnings);
    assert!(f.warnings.iter().any(|w| w.contains("#C") && w.contains("inside itself")), "{:?}", f.warnings);
}

/// A break's leader and trailer go on either side of the move: by default the trailer closes the
/// page being left and the leader opens the new one; the option swaps them.
#[test]
fn break_leaders_and_trailers_go_either_side_of_the_move() {
    let proto = format!("{}{}", part("BL", 20, None), part("BT", 30, None));
    let field = |n: &str| format!(r#"<field name="{n}" w="10pt" h="20pt"/>"#);
    let new = format!(
        r##"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="pageArea" leader="#BL" trailer="#BT"/>{}</subform>"##,
        field("fa"),
        field("fb")
    );
    let swapped = LayoutOptions::default().with_break_leaders(BreakLeaders::LeaderThenTrailer);
    assert_eq!(names(&lay_default(&proto, &new)), [vec!["fa", "BT"], vec!["BL", "fb"]]);
    assert_eq!(names(&lay(&proto, &new, swapped)), [vec!["fa", "BL"], vec!["BT", "fb"]]);
}

/// A break's leader and trailer come from the break element it moves by, not from an earlier one
/// of the same kind that doesn't move.
#[test]
fn a_break_takes_its_leader_from_the_element_it_moves_by() {
    let proto = format!("{}{}{}{}", part("XL", 20, None), part("XT", 30, None), part("BL", 20, None), part("BT", 30, None));
    let field = |n: &str| format!(r#"<field name="{n}" w="10pt" h="20pt"/>"#);
    let body = format!(
        r##"<subform name="a" layout="tb">{}</subform><subform name="b" layout="tb"><breakBefore targetType="auto" leader="#XL" trailer="#XT"/><breakBefore targetType="pageArea" leader="#BL" trailer="#BT"/>{}</subform>"##,
        field("fa"),
        field("fb")
    );
    assert_eq!(names(&lay_default(&proto, &body)), [vec!["fa", "BT"], vec!["BL", "fb"]]);
}

/// A break that does not move, as the page has nothing on it yet or the flow is on its target
/// already, still lays its trailer and leader, where the flow is; a trailer with no room left in the area being left goes to the top
/// of the new one, before the leader.
#[test]
fn break_leaders_and_trailers_are_laid_without_a_move_and_where_they_fit() {
    let proto = format!("{}{}", part("BL", 20, None), part("BT", 30, None));
    let field = |n: &str, h: u32| format!(r#"<field name="{n}" w="10pt" h="{h}pt"/>"#);
    let b =
        format!(r##"<subform name="b" layout="tb"><breakBefore targetType="pageArea" leader="#BL" trailer="#BT"/>{}</subform>"##, field("fb", 20));
    assert_eq!(names(&lay_default(&proto, &b)), [vec!["BT", "BL", "fb"]]);
    let full = format!(r#"<subform name="a" layout="tb">{}</subform>{b}"#, field("fa", 700));
    assert_eq!(names(&lay_default(&proto, &full)), [vec!["fa"], vec!["BT", "BL", "fb"]]);
    let after = format!(
        r##"<subform name="a" layout="tb"><breakAfter targetType="pageArea" target="P" leader="#BL" trailer="#BT"/>{}</subform><subform name="b" layout="tb">{}</subform>"##,
        field("fa", 20),
        field("fb", 20)
    );
    assert_eq!(names(&lay_default(&proto, &after)), [vec!["fa", "BT", "BL", "fb"]], "a breakAfter to the page area it is on");
}

/// A part's top margin after an overflow is cut so that what comes next ends above the room kept
/// for the trailer, not in it: the area runs from 36pt to 756pt down the page, less 30pt kept.
#[test]
fn a_top_margin_after_an_overflow_leaves_room_above_the_trailer() {
    let body = r##"<subform name="d" layout="tb"><margin topInset="430pt"/><overflow trailer="#T"/><field name="d1" w="10pt" h="200pt"/><field name="d2" w="10pt" h="280pt"/></subform>"##;
    let f = lay_default(&part("T", 30, Some(9)), body);
    assert_eq!(names(&f), [vec!["d1", "T"], vec!["d2"]]);
    let d2 = f.pages.get(1).and_then(|p| {
        p.items.iter().find_map(|i| {
            if let Item::Widget(w) = i
                && w.name == "d2"
            {
                Some(w.rect)
            } else {
                None
            }
        })
    });
    let bottom = d2.map(|r| r.y + r.h);
    assert!(bottom.is_some_and(|b| b <= 726.01), "{bottom:?}");
}

/// The legacy `<break>` element's `overflowLeader`, `overflowTrailer`, `bookendLeader` and
/// `bookendTrailer` are read as `overflow` and `bookend` are (XFA 3.3 p. 632).
#[test]
fn the_legacy_break_element_gives_overflow_and_bookend_leaders() {
    let proto = format!("{}{}{}{}", part("L", 20, None), part("T", 30, None), part("BL", 20, None), part("BT", 20, None));
    let overflow = lay_default(&proto, &tall("d", 4, r##"<break overflowLeader="#L" overflowTrailer="#T"/>"##));
    assert_eq!(names(&overflow), [vec!["d1", "d2", "T"], vec!["L", "d3", "d4"]]);
    let bookend = lay_default(&proto, &tall("d", 4, r##"<break bookendLeader="#BL" bookendTrailer="#BT"/>"##));
    assert_eq!(names(&bookend), [vec!["BL", "d1", "d2"], vec!["d3", "d4", "BT"]]);
}

/// Leaders and trailers that can't leave room for content still end: a leader with no `occur`
/// as tall as the area, a trailer taller than the area, and a subform with a trailer whose
/// content is taller than any area each lay out a bounded number of pages without an error.
#[test]
fn leaders_and_trailers_that_leave_no_room_still_end() {
    let leader = lay_default(&part("L", 720, None), &tall("d", 6, r##"<overflow leader="#L"/>"##));
    assert!(leader.pages.len() < 20, "{} pages", leader.pages.len());
    assert!(pages_with(&leader, "d6").len() == 1, "the content is all laid out: {:?}", names(&leader));
    let trailer = lay_default(&part("T", 800, None), &tall("d", 6, r##"<overflow trailer="#T"/>"##));
    assert!(trailer.pages.len() < 20, "{} pages", trailer.pages.len());
    assert!(pages_with(&trailer, "d6").len() == 1, "{:?}", names(&trailer));
    let huge = r##"<subform name="d" layout="tb"><overflow trailer="#T"/><field name="d1" w="10pt" h="900pt"/><field name="d2" w="10pt" h="900pt"/></subform>"##;
    let never = lay_default(&part("T", 30, None), huge);
    assert!(never.pages.len() < 20, "{} pages", never.pages.len());
    assert!(pages_with(&never, "d2").len() == 1, "{:?}", names(&never));
}

/// When nested subforms split together, by default only the innermost lays a trailer; with the
/// option each one asserting its own lays it too, innermost first.
#[test]
fn nested_subforms_split_together_lay_the_innermost_or_each_trailer() {
    let proto = format!("{}{}", part("X", 30, None), part("T", 30, None));
    let body = format!(r##"<subform name="o" layout="tb"><overflow trailer="#T"/>{}</subform>"##, tall("d", 4, r##"<overflow trailer="#X"/>"##));
    let first = |f: &Form| names(f).into_iter().next().unwrap_or_default();
    assert_eq!(first(&lay_default(&proto, &body)), ["d1", "d2", "X"]);
    let each = LayoutOptions::default().with_nested_overflow(NestedOverflow::EachAsserting);
    assert_eq!(first(&lay(&proto, &body, each)), ["d1", "d2", "X", "T"]);
}

/// A leader kept in a `<proto>` may itself be built from another prototype by `use`.
#[test]
fn a_leader_built_from_another_prototype_is_found() {
    let proto = format!(r##"{}<subform id="L" name="L" use="#Base"/>"##, part("Base", 20, None));
    let f = lay_default(&proto, &tall("d", 4, r##"<overflow leader="#L"/>"##));
    assert_eq!(pages_with(&f, "Base"), [1]);
    assert!(f.warnings.is_empty(), "{:?}", f.warnings);
}

/// The room kept for a trailer is its height at the width it is drawn at: the innermost flowed
/// subform's. Two 200pt fields side by side in 540pt go one under the other in 300pt.
#[test]
fn the_room_kept_for_a_trailer_is_measured_where_it_is_drawn() {
    let field = |n: &str| format!(r#"<field name="{n}" w="200pt" h="30pt"><ui><textEdit/></ui></field>"#);
    let proto = format!(r#"<subform id="T" name="T" layout="lr-tb">{}{}</subform>"#, field("Ta"), field("Tb"));
    let inner = r#"<subform name="d" layout="tb" w="300pt"><field name="d1" w="10pt" h="300pt"/><field name="d2" w="10pt" h="300pt"/><field name="d3" w="10pt" h="80pt"/><field name="d4" w="10pt" h="300pt"/></subform>"#;
    let body = format!(r##"<subform name="o" layout="tb"><overflow trailer="#T"/>{inner}</subform>"##);
    let f = lay_default(&proto, &body);
    assert_eq!(names(&f).first().cloned(), Some(vec!["d1".into(), "d2".into(), "Ta".into(), "Tb".into()]), "{:?}", names(&f));
    for page in &f.pages {
        for item in &page.items {
            if let Item::Widget(w) = item {
                assert!(w.rect.bottom() <= 756.0 + 0.01, "{} is below the content area: {:?}", w.name, w.rect);
            }
        }
    }
}

/// The room kept for a trailer is its height at the width it is drawn at, even when that width is
/// a hair narrower than the one it was first measured at and the hair wraps it onto a second row.
#[test]
fn the_room_kept_for_a_trailer_follows_a_hairline_change_of_width() {
    let field = |n: &str, w: &str| format!(r#"<field name="{n}" w="{w}" h="30pt"><ui><textEdit/></ui></field>"#);
    // 540.046pt in all: one row across o (540pt), two inside d (539.992pt).
    let proto = format!(r#"<subform id="T" name="T" layout="lr-tb">{}{}</subform>"#, field("Ta", "270pt"), field("Tb", "270.046pt"));
    let inner = r#"<subform name="d" layout="tb" w="539.992pt"><field name="d1" w="10pt" h="300pt"/><field name="d2" w="10pt" h="300pt"/><field name="d3" w="10pt" h="80pt"/><field name="d4" w="10pt" h="300pt"/></subform>"#;
    let body = format!(r##"<subform name="o" layout="tb"><overflow trailer="#T"/>{inner}</subform>"##);
    let f = lay_default(&proto, &body);
    assert_eq!(names(&f).first().cloned(), Some(vec!["d1".into(), "d2".into(), "Ta".into(), "Tb".into()]), "{:?}", names(&f));
    for page in &f.pages {
        for item in &page.items {
            if let Item::Widget(w) = item {
                assert!(w.rect.bottom() <= 756.0 + 0.01, "{} is below the content area: {:?}", w.name, w.rect);
            }
        }
    }
}

/// A leader kept inside a prototype that a subform uses is copied into that subform with its
/// `id`; the copy and the prototype are one leader. Two different subforms with one `id` are
/// still no single leader.
#[test]
fn a_leader_copied_by_use_is_still_found_once() {
    let proto = format!(r#"<subform id="P" name="P">{}</subform>"#, part("H", 20, None));
    let body = format!(r##"<subform name="u" use="#P"/>{}"##, tall("d", 4, r##"<overflow leader="#H"/>"##));
    let f = lay_default(&proto, &body);
    assert!(f.warnings.is_empty(), "{:?}", f.warnings);
    assert_eq!(pages_with(&f, "H"), [0, 1], "the copy in u, then the leader on page 2");
    let two = format!("{}{}", part("H", 20, None), part("H", 30, None));
    let f = lay_default(&two, &tall("d", 4, r##"<overflow leader="#H"/>"##));
    assert!(f.warnings.iter().any(|w| w.contains("#H")), "{:?}", f.warnings);
    // Two separate declarations equal in content are still two subforms, by id or by name.
    let same = format!("{}{}", part("H", 20, None), part("H", 20, None));
    for spec in ["#H", "H"] {
        let f = lay_default(&same, &tall("d", 4, &format!(r#"<overflow leader="{spec}"/>"#)));
        assert!(f.warnings.iter().any(|w| w.contains(&format!(" {spec} names no single subform"))), "{spec}: {:?}", f.warnings);
        assert!(pages_with(&f, "H").is_empty(), "{spec}: no leader is laid");
    }
}

/// A table's bookend leader and trailer open and close it once, as a top-to-bottom subform's do.
#[test]
fn a_table_has_its_bookends() {
    let proto = format!("{}{}", part("BL", 20, None), part("BT", 20, None));
    let row = |n: &str| format!(r#"<subform name="r{n}" layout="row"><field name="c{n}" w="100pt" h="300pt"><ui><textEdit/></ui></field></subform>"#);
    let body = format!(r##"<subform name="t" layout="table" columnWidths="100pt">{BOOKEND}{}{}{}</subform>"##, row("1"), row("2"), row("3"));
    let f = lay_default(&proto, &body);
    assert_eq!(names(&f), [vec!["BL", "c1", "c2"], vec!["c3", "BT"]]);
    assert!(f.warnings.is_empty(), "{:?}", f.warnings);
}

/// A table whose bookend leader moves it to a page area with a narrower content area further
/// right lays its rows across that content area, not the one it started in.
#[test]
fn a_table_moved_by_its_bookend_leader_takes_the_new_content_areas_width() {
    let xml = format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="f" layout="tb">
 <pageSet>
  <pageArea name="P"><occur max="1"/><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
  <pageArea name="Q"><contentArea x="4in" y="0.5in" w="3in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
 </pageSet>
 <proto>{}</proto>
 <field name="pre" w="10pt" h="700pt"><ui><textEdit/></ui></field>
 <subform name="t" layout="table"><bookend leader="#BL"/><subform name="r" layout="row"><field name="c1" w="10pt" h="20pt"><ui><textEdit/></ui></field><field name="c2" w="10pt" h="20pt"><ui><textEdit/></ui></field></subform></subform>
</subform></template>
</xdp:xdp>"##,
        part("BL", 30, None)
    );
    let (tpl, _) = parse(&xml).unwrap();
    let f = layout_with_options(&tpl, None, LayoutOptions::default()).unwrap();
    assert_eq!(names(&f), [vec!["pre"], vec!["BL", "c1", "c2"]], "{:?}", f.warnings);
    let x = |name: &str| {
        f.pages.get(1).and_then(|p| {
            p.items.iter().find_map(|i| match i {
                Item::Widget(w) if w.name == name => Some(w.rect.x),
                _ => None,
            })
        })
    };
    assert!(x("c1").is_some_and(|x| (x - 288.0).abs() < 0.01), "c1 starts Q's content area: {:?}", x("c1"));
    assert!(x("c2").is_some_and(|x| (x - 396.0).abs() < 0.01), "two columns share Q's 3in: {:?}", x("c2"));
}

/// A table without column widths that its bookend leader moves to a narrower content area
/// divides that area's width among its columns for its overflow trailer row too, so the trailer
/// stays inside the content area.
#[test]
fn a_moved_tables_overflow_trailer_row_takes_the_new_columns() {
    let cell = |n: &str| format!(r#"<field name="{n}" w="10pt" h="20pt"><ui><textEdit/></ui></field>"#);
    let xml = format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="f" layout="tb">
 <pageSet>
  <pageArea name="P"><occur max="1"/><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
  <pageArea name="Q"><contentArea x="4in" y="0.5in" w="3in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
 </pageSet>
 <proto>{}<subform id="OT" name="OT" layout="row">{}{}</subform></proto>
 <field name="pre" w="10pt" h="700pt"><ui><textEdit/></ui></field>
 <subform name="t" layout="table"><bookend leader="#BL"/><overflow trailer="#OT"/><subform name="r" layout="row"><occur min="60" initial="60" max="60"/>{}{}</subform></subform>
</subform></template>
</xdp:xdp>"##,
        part("BL", 30, None),
        cell("o1"),
        cell("o2"),
        cell("c1"),
        cell("c2")
    );
    let (tpl, _) = parse(&xml).unwrap();
    let f = layout_with_options(&tpl, None, LayoutOptions::default()).unwrap();
    assert!(pages_with(&f, "o2").contains(&1), "the table overflows Q's first page: {:?}", names(&f));
    let o2 = f.pages.get(1).and_then(|p| {
        p.items.iter().find_map(|i| match i {
            Item::Widget(w) if w.name.starts_with("o2") => Some(w.rect.x),
            _ => None,
        })
    });
    assert!(o2.is_some_and(|x| (x - 396.0).abs() < 0.01), "o2 starts Q's second 1.5in column: {o2:?}");
}

/// A first break to another page area replaces the empty first page, so only the half of the
/// break's leader and trailer that goes on the new page is laid, there: by default the leader.
/// A break to a named content area of that page area lays it in that content area.
#[test]
fn a_break_that_replaces_the_empty_first_page_lays_its_incoming_half() {
    let page = |body: &str| {
        format!(
            r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="f" layout="tb">
 <pageSet>
  <pageArea name="P"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
  <pageArea name="Q"><contentArea name="q1" x="0.5in" y="0.5in" w="3in" h="10in"/><contentArea name="q2" x="4in" y="0.5in" w="3in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>
 </pageSet>
 <proto>{}{}</proto>
 {body}
</subform></template>
</xdp:xdp>"#,
            part("BL", 20, None),
            part("BT", 30, None)
        )
    };
    let lay_page = |body: &str, options: LayoutOptions| {
        let (tpl, _) = parse(&page(body)).unwrap();
        layout_with_options(&tpl, None, options).unwrap()
    };
    let to_q = r##"<subform name="b" layout="tb"><breakBefore targetType="pageArea" target="Q" leader="#BL" trailer="#BT"/><field name="fb" w="10pt" h="20pt"/></subform>"##;
    assert_eq!(names(&lay_page(to_q, LayoutOptions::default())), [vec!["BL", "fb"]]);
    let swapped = LayoutOptions::default().with_break_leaders(BreakLeaders::LeaderThenTrailer);
    assert_eq!(names(&lay_page(to_q, swapped)), [vec!["BT", "fb"]]);
    let to_q2 = r##"<subform name="b" layout="tb"><breakBefore targetType="contentArea" target="q2" leader="#BL" trailer="#BT"/><field name="fb" w="10pt" h="20pt"/></subform>"##;
    let f = lay_page(to_q2, LayoutOptions::default());
    assert_eq!(names(&f), [vec!["BL", "fb"]]);
    let x = f.pages[0].items.iter().find_map(|i| if let Item::Widget(w) = i { w.name.starts_with("BL").then_some(w.rect.x) } else { None });
    assert!(x.is_some_and(|x| (x - 4.0 * 72.0).abs() < 0.01), "the leader is in q2: {x:?}");
}

/// Where each trailer `T` or `X` laid ends; the content area ends at 756pt.
fn trailer_ends(f: &Form) -> Vec<f64> {
    f.pages
        .iter()
        .flat_map(|p| p.items.iter())
        .filter_map(|i| match i {
            Item::Widget(w) if w.name.starts_with(['T', 'X']) => Some(w.rect.y + w.rect.h),
            _ => None,
        })
        .collect()
}

/// Content of an inner subform with a short trailer, laid near the foot of the area, still
/// leaves room for its container's taller trailer: once the inner subform ends, the next overflow
/// splits only the container and lays its trailer there.
#[test]
fn the_room_kept_covers_a_containers_trailer_after_an_inner_subform_ends() {
    let proto = format!("{}{}", part("T", 60, None), part("X", 10, None));
    let fields: String = (0..345).map(|i| format!(r#"<field name="d{i}" w="10pt" h="2pt"/>"#)).collect();
    let body = format!(
        r##"<subform name="o" layout="tb"><overflow trailer="#T"/><subform name="d" layout="tb"><overflow trailer="#X"/>{fields}</subform><field name="after" w="10pt" h="100pt"/></subform>"##
    );
    for moved in [MovedWhole::NotSplit, MovedWhole::ContainerSplits] {
        let f = lay(&proto, &body, LayoutOptions::default().with_moved_whole(moved));
        let ends = trailer_ends(&f);
        assert!(!ends.is_empty() && ends.iter().all(|&b| b <= 756.01), "{moved:?}: {ends:?}");
    }
}

/// The room kept for a moved table's trailer row is measured with the columns it is drawn with:
/// on a later page as wide as the first, its text wraps at the moved table's narrower columns.
#[test]
fn the_room_kept_for_a_moved_tables_trailer_row_uses_its_new_columns() {
    let words = "word ".repeat(20);
    let text = |n: &str| format!(r#"<field name="{n}" minH="1pt"><ui><textEdit multiLine="1"/></ui><value><text>{words}</text></value></field>"#);
    let cell = |n: &str| format!(r#"<field name="{n}" w="10pt" h="2pt"><ui><textEdit/></ui></field>"#);
    let area = |name: &str, x: &str, w: &str, max: &str| {
        format!(r#"<pageArea name="{name}">{max}<contentArea x="{x}" y="0.5in" w="{w}" h="10in"/><medium short="8.5in" long="11in"/></pageArea>"#)
    };
    let xml = format!(
        r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="f" layout="tb">
 <pageSet>{}{}{}</pageSet>
 <proto>{}<subform id="OT" name="OT" layout="row">{}{}</subform></proto>
 <field name="pre" w="10pt" h="700pt"><ui><textEdit/></ui></field>
 <subform name="t" layout="table"><bookend leader="#BL"/><overflow trailer="#OT"/><subform name="r" layout="row"><occur min="1000" initial="1000" max="1000"/>{}{}</subform></subform>
</subform></template>
</xdp:xdp>"##,
        area("P", "0.5in", "7.5in", r#"<occur max="1"/>"#),
        area("Q", "4in", "3in", r#"<occur max="1"/>"#),
        area("R", "0.5in", "7.5in", ""),
        part("BL", 30, None),
        text("o1"),
        text("o2"),
        cell("c1"),
        cell("c2")
    );
    let (tpl, _) = parse(&xml).unwrap();
    let f = layout_with_options(&tpl, None, LayoutOptions::default()).unwrap();
    assert!(pages_with(&f, "o1").contains(&2), "the table overflows the first wide page after the move: {:?}", names(&f));
    let bottom = f.pages.get(2).and_then(|p| {
        p.items.iter().find_map(|i| match i {
            Item::Widget(w) if w.name.starts_with("o1") => Some(w.rect.y + w.rect.h),
            _ => None,
        })
    });
    assert!(bottom.is_some_and(|b| b <= 36.0 + 720.0 + 0.01), "the trailer row ends inside the area: {bottom:?}");
}

/// Looking leaders and trailers up has one budget for the whole layout, not one per name: a
/// template of many subforms each naming its own leader stops looking, with a warning, instead
/// of walking the template once for each of them.
#[test]
fn looking_up_many_leader_names_walks_the_template_a_bounded_number_of_times() {
    let n = 1500;
    let proto: String = (0..n).map(|i| part(&format!("L{i}"), 10, None)).collect();
    let body: String = (0..n)
        .map(|i| format!(r##"<subform name="d{i}" layout="tb"><overflow leader="#L{i}"/><field name="x{i}" w="10pt" h="1pt"/></subform>"##))
        .collect();
    let f = lay_default(&proto, &body);
    let unfound = f.warnings.iter().filter(|w| w.contains("names no single subform")).count();
    assert!(unfound > 0 && unfound < n, "{unfound} of {n} names were left out");
}

/// A trailer sits inside the open subforms, above the bottom inset each adds when it ends: the
/// room kept for it covers those insets (the area ends at 756pt, the inset is 36pt).
#[test]
fn a_trailer_is_laid_above_the_bottom_inset_of_the_subform_it_closes() {
    let body = r##"<subform name="d" layout="tb"><margin bottomInset="36pt"/><overflow trailer="#T"/><field name="d1" w="10pt" h="340pt"/><field name="d2" w="10pt" h="340pt"/><field name="d3" w="10pt" h="100pt"/></subform>"##;
    let f = lay_default(&part("T", 30, None), body);
    let ends = trailer_ends(&f);
    assert!(!ends.is_empty() && ends.iter().all(|&b| b <= 756.0 - 36.0 + 0.01), "{ends:?}");
}

/// A trailer that cannot fit what is left of the area is left out with a warning, not drawn
/// below the area.
#[test]
fn a_trailer_that_does_not_fit_is_not_drawn_below_the_content_area() {
    let f = lay_default(&part("T", 800, None), &tall("d", 6, r##"<overflow trailer="#T"/>"##));
    assert!(trailer_ends(&f).iter().all(|&b| b <= 756.01), "{:?}", trailer_ends(&f));
    assert!(f.warnings.iter().any(|w| w.contains("trailer does not fit")), "{:?}", f.warnings);
}

/// Moving the next row to the next area, between two rows, lays the container's trailer, as the
/// room kept for it implies; the row after the break is not preceded by a gap.
#[test]
fn a_break_between_rows_lays_the_containers_trailer() {
    let row = |n: &str| format!(r#"<subform name="{n}" layout="tb"><field name="{n}f" w="10pt" h="300pt"/></subform>"#);
    let body = format!(r##"<subform name="d" layout="tb"><overflow trailer="#T"/>{}{}{}</subform>"##, row("r1"), row("r2"), row("r3"));
    let f = lay_default(&part("T", 30, None), &body);
    assert_eq!(names(&f), [vec!["r1f", "r2f", "T"], vec!["r3f"]]);
    let repeated = r##"<subform name="d" layout="tb"><overflow trailer="#T"/><subform name="r" layout="tb"><occur min="3" max="3"/><field name="rf" w="10pt" h="300pt"/></subform></subform>"##;
    let f = lay_default(&part("T", 30, None), repeated);
    assert_eq!(names(&f), [vec!["rf", "rf", "T"], vec!["rf"]]);
}

/// A break that stays in the area it is in lays its trailer where it fits; with too little room
/// left it moves on to the next area first.
#[test]
fn a_break_that_does_not_move_lays_its_halves_only_where_they_fit() {
    let proto = format!("{}{}", part("BL", 20, None), part("BT", 30, None));
    let b = r##"<subform name="b" layout="tb"><breakBefore targetType="pageArea" target="P" leader="#BL" trailer="#BT"/><field name="fb" w="10pt" h="20pt"/></subform>"##;
    let a = |h: u32| format!(r#"<subform name="a" layout="tb"><field name="fa" w="10pt" h="{h}pt"/></subform>"#);
    assert_eq!(names(&lay_default(&proto, &format!("{}{b}", a(600)))), [vec!["fa", "BT", "BL", "fb"]]);
    assert_eq!(names(&lay_default(&proto, &format!("{}{b}", a(710)))), [vec!["fa"], vec!["BT", "BL", "fb"]]);
}

/// A leader or trailer name is looked up from the subform that names it, outward: two tables
/// that each hold a `FooterRow` each use their own.
#[test]
fn a_name_is_looked_up_from_the_subform_that_uses_it() {
    let table = |n: &str, foot: &str| {
        let fields: String = (1..=4).map(|i| format!(r#"<field name="{n}{i}" w="10pt" h="300pt"/>"#)).collect();
        format!(
            r#"<subform name="{n}" layout="tb"><overflow trailer="FooterRow"/><proto><subform name="FooterRow" w="10pt" h="30pt"><field name="{foot}" w="10pt" h="30pt"/></subform></proto>{fields}</subform>"#
        )
    };
    let f = lay_default("", &format!("{}{}", table("a", "FA"), table("b", "FB")));
    assert_eq!(pages_with(&f, "FA"), [0]);
    assert_eq!(pages_with(&f, "FB"), [2]);
    assert!(f.warnings.iter().all(|w| !w.contains("names no single subform")), "{:?}", f.warnings);
}
