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
    assert_eq!(pages_with(&shared, "L"), [1, 3], "one count for both; e moved on whole splits nothing");
    let splits = LayoutOptions::default().with_moved_whole(MovedWhole::ContainerSplits);
    let shared = lay(&proto, &format!("{root}{}{}", tall("d", 4, ""), tall("e", 8, "")), splits);
    assert_eq!(pages_with(&shared, "L"), [1, 2], "moving e on whole splits the root");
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
